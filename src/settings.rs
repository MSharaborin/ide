use super::*;
use serde_json::{Value, json};
use std::{io::Write, sync::LazyLock};
use tempfile::NamedTempFile;

pub fn config_dir() -> io::Result<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .map(|p| p.join("ide"))
        .ok_or_else(|| io::Error::other("Не найден домашний каталог"))
}

fn path() -> io::Result<PathBuf> {
    Ok(config_dir()?.join("settings.json"))
}

static DEFAULTS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../settings.json")).expect("settings.json")
});

const COLOR_FIELDS: &[(&str, &str)] = &[
    ("git_blame", "color"),
    ("git_colors", "staged"),
    ("git_colors", "unstaged"),
    ("git_colors", "untracked"),
    ("indent_guides", "color"),
    ("scrollbar", "track_color"),
    ("scrollbar", "cursor_color"),
    ("scrollbar", "change_color"),
    ("scrollbar", "error_color"),
];

fn migrate_colors(data: &mut Value) {
    for &(section, key) in COLOR_FIELDS {
        // The first 16 colors depend on the terminal theme. Keep them dynamic.
        if let Some(color @ Color::Indexed(16..)) = Color::parse(&data[section][key]) {
            let [r, g, b] = color.rgb();
            data[section][key] = Value::String(format!("#{r:02X}{g:02X}{b:02X}"));
        }
    }
}

// Only the first field belongs to global settings.json.
pub struct Settings(pub Value, pub(crate) Option<(PathBuf, Value)>);

pub fn install_ty() -> io::Result<()> {
    use std::process::Command;

    let settings = Settings::load(&path()?)?;
    let lsp = settings.section("lsp");
    if lsp["enabled"] == false || lsp["ty"]["enabled"] == false {
        println!("ty отключён в settings.json. Установка пропущена.");
        return Ok(());
    }

    let available = || {
        Command::new(settings.executable("ty"))
            .arg("--version")
            .status()
            .is_ok_and(|status| status.success())
    };
    if available() {
        return Ok(());
    }
    if let Some(bin) = settings.tool("ty").filter(|bin| *bin != "ty") {
        return Err(io::Error::other(format!(
            "Не удалось запустить {bin}. Проверьте tools.ty в settings.json."
        )));
    }

    let home = env::var_os("HOME").ok_or_else(|| io::Error::other("Не задан HOME"))?;
    println!("Устанавливаю ty через uv…");
    let status = Command::new("uv")
        .env("UV_TOOL_BIN_DIR", PathBuf::from(home).join(".local/bin"))
        .args(["tool", "install", "ty"])
        .status()
        .map_err(|e| {
            io::Error::other(format!(
                "Не удалось запустить uv ({e}). Установите uv и повторите ide --install-ty."
            ))
        })?;
    if !status.success() || !available() {
        return Err(io::Error::other(
            "ty недоступен. Проверьте вывод uv и повторите ide --install-ty.",
        ));
    }
    Ok(())
}

fn with_defaults(value: &mut Value, defaults: &Value) {
    if let Some(fields) = defaults.as_object() {
        for (key, default) in fields {
            if value.get(key).is_none() {
                value[key] = default.clone();
            } else if value[key].is_object() {
                with_defaults(&mut value[key], default);
            }
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self(DEFAULTS.clone(), None)
    }
}

impl Settings {
    fn parse(text: &str) -> io::Result<Self> {
        let data: Value = serde_json::from_str(text)
            .map_err(|e| io::Error::other(format!("settings.json · {e}")))?;
        if !data.is_object() {
            return Err(io::Error::other("settings.json · ожидается объект JSON"));
        }
        for key in [
            "docker",
            "line_wrap",
            "git_blame",
            "git_colors",
            "indent_guides",
            "scrollbar",
            "fonts/docker",
            "fonts",
            "fonts/editor",
            "fonts/explorer",
            "fonts/git",
            "fonts/terminal",
            "terminal",
            "lsp",
            "ruff",
            "lsp/rust_analyzer",
            "lsp/clangd",
            "lsp/ty",
            "lsp/rust_analyzer/settings",
            "lsp/ty/settings",
            "lsp/ty/settings/configuration",
            "lsp/ty/settings/configuration/environment",
            "lsp/rust_analyzer/settings/diagnostics",
        ] {
            if data
                .pointer(&format!("/{key}"))
                .is_some_and(|v| !v.is_object())
            {
                return Err(io::Error::other(format!(
                    "settings.json · {key} должен быть объектом"
                )));
            }
        }
        for key in [
            "line_wrap/output",
            "line_wrap/debug",
            "line_wrap/terminal",
            "line_wrap/docker",
            "line_wrap/markdown",
            "line_wrap/txt",
            "git_blame/enabled",
            "git_blame/show_status_line",
            "git_blame/show_author",
            "git_blame/show_date",
            "git_blame/show_hash",
            "git_blame/show_message",
            "indent_guides/enabled",
            "scrollbar/enabled",
            "scrollbar/show_changes",
            "scrollbar/show_errors",
            "docker/enabled",
            "docker/auto_start",
            "docker/group_by_compose",
            "docker/follow_logs",
            "terminal/enabled",
            "terminal/auto_start",
            "terminal/activate_venv",
            "terminal/use_source_roots",
            "terminal/copy_on_select",
            "lsp/enabled",
            "lsp/completion",
            "lsp/diagnostics",
            "lsp/rust_analyzer/enabled",
            "lsp/clangd/enabled",
            "lsp/ty/enabled",
            "ruff/on_save",
        ] {
            if data
                .pointer(&format!("/{key}"))
                .is_some_and(|v| !v.is_boolean())
            {
                return Err(io::Error::other(format!(
                    "settings.json · {key} ожидает true или false"
                )));
            }
        }
        if let Some(args) = data.pointer("/lsp/clangd/args")
            && !args.as_array().is_some_and(|args| {
                args.iter().all(|arg| {
                    arg.as_str()
                        .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0'))
                })
            })
        {
            return Err(io::Error::other(
                "settings.json · lsp.clangd.args ожидает массив аргументов",
            ));
        }
        for &(section, key) in COLOR_FIELDS {
            if let Some(value) = data[section].get(key)
                && Color::parse(value).is_none()
            {
                return Err(io::Error::other(format!(
                    "settings.json · {section}.{key} ожидает цвет в формате #RRGGBB"
                )));
            }
        }
        for pane in DEFAULTS["fonts"].as_object().unwrap().keys() {
            let font = &data["fonts"][pane];
            if !font["family"].is_null()
                && !font["family"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
            {
                return Err(io::Error::other(format!(
                    "settings.json · fonts.{pane}.family ожидает имя шрифта или null"
                )));
            }
            if !font["size"].is_null()
                && !font["size"]
                    .as_f64()
                    .is_some_and(|n| (8.0..=20.0).contains(&n))
            {
                return Err(io::Error::other(format!(
                    "settings.json · fonts.{pane}.size от 8 до 20 или null"
                )));
            }
        }
        let docker = &data["docker"];
        for (key, max) in [
            ("refresh_interval", 3600),
            ("log_tail", 5000),
            ("max_log_memory_mb", 32),
        ] {
            if docker
                .get(key)
                .is_some_and(|v| !v.as_u64().is_some_and(|n| (1..=max).contains(&n)))
            {
                return Err(io::Error::other(format!(
                    "settings.json · docker.{key} от 1 до {max}"
                )));
            }
        }
        if !docker["socket"].is_null()
            && !docker["socket"].as_str().is_some_and(|s| {
                let path = s.strip_prefix("unix://").unwrap_or(s);
                Path::new(path).is_absolute() && !s.contains(char::is_control)
            })
        {
            return Err(io::Error::other(
                "settings.json · docker.socket ожидает абсолютный путь или null",
            ));
        }
        let term = &data["terminal"];
        if term
            .get("shell")
            .is_some_and(|s| !s.as_str().is_some_and(|s| !s.trim().is_empty()))
            || term
                .get("scrollback")
                .is_some_and(|v| !matches!(v.as_u64(), Some(0..=100_000)))
            || term
                .get("start_directory")
                .is_some_and(|v| v != "project" && v != "file")
        {
            return Err(io::Error::other(
                "settings.json · terminal: проверьте shell, scrollback (0-100000) и start_directory (project/file)",
            ));
        }
        if data["lsp"].get("idle_timeout").is_some_and(|v| !v.is_u64()) {
            return Err(io::Error::other(
                "settings.json · lsp.idle_timeout в целых секундах",
            ));
        }
        if data["lsp"]["ty"]["settings"]
            .get("diagnosticMode")
            .is_some_and(|v| v != "openFilesOnly" && v != "off")
        {
            return Err(io::Error::other(
                "settings.json · diagnosticMode допускает openFilesOnly или off",
            ));
        }
        if data["ruff"].get("select").is_some_and(|v| {
            !v.as_array().is_some_and(|a| {
                !a.is_empty()
                    && a.iter().all(|v| {
                        v.as_str().is_some_and(|s| {
                            !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric())
                        })
                    })
            })
        }) {
            return Err(io::Error::other(
                "settings.json · ruff.select ожидает список правил",
            ));
        }
        if let Some(projects) = data.get("projects") {
            let projects = projects
                .as_object()
                .ok_or_else(|| io::Error::other("settings.json · projects должен быть объектом"))?;
            for (root, p) in projects {
                if !p.is_object()
                    || !(p["venv"].is_null() || p["venv"].as_str().is_some_and(|s| !s.is_empty()))
                    || p.get("source_roots").is_some_and(|v| {
                        !v.as_array().is_some_and(|a| {
                            a.iter()
                                .all(|s| s.as_str().is_some_and(|path| !path.is_empty()))
                        })
                    })
                {
                    return Err(io::Error::other(format!(
                        "settings.json · проверьте venv и source_roots для {root}"
                    )));
                }
            }
        }
        if let Some(size) = data.get("tab_size")
            && !matches!(size.as_u64(), Some(1..=8))
        {
            return Err(io::Error::other("settings.json · tab_size от 1 до 8"));
        }
        if let Some(delay) = data.pointer("/git_blame/delay_ms")
            && !matches!(delay.as_u64(), Some(0..=10000))
        {
            return Err(io::Error::other(
                "settings.json · git_blame.delay_ms ожидает целое число от 0 до 10000",
            ));
        }
        if let Some(step) = data.pointer("/indent_guides/step")
            && !matches!(step.as_str(), Some("auto" | "tab_size"))
            && !matches!(step.as_u64(), Some(1..=8))
        {
            return Err(io::Error::other(
                "settings.json · indent_guides.step ожидает auto, tab_size или целое число от 1 до 8",
            ));
        }
        if let Some(limit) = data.get("max_line_length")
            && !matches!(limit.as_u64(), Some(0..=65535))
        {
            return Err(io::Error::other(
                "settings.json · max_line_length ожидает целое число от 0 до 65535",
            ));
        }
        for key in [
            "auto_pairs",
            "surround_selection",
            "highlight_git",
            "highlight_unused",
        ] {
            if data.get(key).is_some_and(|v| !v.is_boolean()) {
                return Err(io::Error::other(format!(
                    "settings.json · {key} ожидает true или false"
                )));
            }
        }
        for group in ["layout", "tools"] {
            let Some(values) = data.get(group) else {
                continue;
            };
            if !values.is_object() {
                return Err(io::Error::other(format!(
                    "settings.json · {group} должен быть объектом"
                )));
            }
            for key in DEFAULTS[group].as_object().unwrap().keys() {
                let v = &values[key];
                if v.is_null() {
                    continue;
                }
                let valid = match group {
                    "layout" => matches!(v.as_u64(), Some(1..=65535)),
                    _ => v.as_str().is_some_and(|s| !s.trim().is_empty()),
                };
                if !valid {
                    return Err(io::Error::other(format!(
                        "settings.json · неверное значение {group}.{key}"
                    )));
                }
            }
        }
        Ok(Self(data, None))
    }

    fn load(file: &Path) -> io::Result<Self> {
        match fs::read_to_string(file) {
            Ok(text) => Self::parse(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut settings = Self::default();
                let mut legacy = file.with_file_name("config.toml");
                if !legacy.exists()
                    && let Some(home) = env::var_os("HOME")
                {
                    legacy = PathBuf::from(home).join(".config/ide/config.toml");
                }
                if let Ok(text) = fs::read_to_string(legacy)
                    && let Ok(old) = text.parse::<toml::Table>()
                    && let Some(n) = old.get("tab_size").and_then(toml::Value::as_integer)
                {
                    settings.0["tab_size"] = json!(n.clamp(1, 8));
                }
                settings.write(file, true)?;
                Ok(settings)
            }
            Err(e) => Err(e),
        }
    }

    fn write(&self, file: &Path, create: bool) -> io::Result<()> {
        let parent = file.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut tmp = NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut tmp, &self.0)?;
        writeln!(tmp)?;
        if create {
            tmp.persist_noclobber(file)?;
        } else {
            tmp.persist(file)?;
        }
        Ok(())
    }

    pub fn tab_size(&self) -> usize {
        self.0["tab_size"].as_u64().unwrap_or(4) as usize
    }

    pub fn max_line_length(&self) -> usize {
        self.0["max_line_length"]
            .as_u64()
            .unwrap_or_else(|| DEFAULTS["max_line_length"].as_u64().unwrap()) as usize
    }

    pub fn indent_guides(&self, b: &mut Buffer) -> Option<(usize, Color)> {
        let config = &self.0["indent_guides"];
        if config["enabled"] == false {
            return None;
        }
        let step = &config["step"];
        let size = if let Some(n) = step.as_u64() {
            n as usize
        } else if step == "tab_size" {
            self.tab_size()
        } else {
            b.detected_indent().unwrap_or_else(|| self.tab_size())
        };
        Some((size, self.color("indent_guides", "color")))
    }

    pub fn blame_status_line(&self) -> bool {
        self.0["git_blame"]["show_status_line"] != false
    }

    pub fn highlight_git(&self) -> bool {
        self.0["highlight_git"] != false
    }

    pub(crate) fn color(&self, section: &str, key: &str) -> Color {
        Color::parse(&self.0[section][key])
            .or_else(|| Color::parse(&DEFAULTS[section][key]))
            .expect("valid default color")
    }

    pub fn scrollbar(&self) -> Option<scrollbar::Style> {
        let config = &self.0["scrollbar"];
        if config["enabled"] == false {
            return None;
        }
        let color = |key: &str| self.color("scrollbar", key);
        Some(scrollbar::Style {
            track: color("track_color"),
            cursor: color("cursor_color"),
            changes: (config["show_changes"] != false).then(|| color("change_color")),
            errors: (config["show_errors"] != false).then(|| color("error_color")),
        })
    }

    pub fn docker_enabled(&self) -> bool {
        self.0["docker"]["enabled"] != false
    }

    pub fn line_wrap(&self, key: &str) -> bool {
        self.0["line_wrap"][key] != false
    }

    pub fn wrap_file(&self, path: &Path) -> bool {
        let ext = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
        if ext.eq_ignore_ascii_case("txt") {
            self.line_wrap("txt")
        } else {
            (ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
                && self.line_wrap("markdown")
        }
    }

    pub fn git_color(&self, group: git::Group) -> Color {
        let key = match group {
            git::Group::Untracked | git::Group::Conflicts => "untracked",
            git::Group::Staged => "staged",
            git::Group::Unstaged => "unstaged",
        };
        self.color("git_colors", key)
    }

    pub fn tool(&self, name: &str) -> Option<&str> {
        self.0["tools"][name].as_str()
    }

    pub fn section(&self, key: &str) -> Value {
        let mut section = self.0[key].clone();
        with_defaults(&mut section, &DEFAULTS[key]);
        section
    }

    pub fn executable(&self, key: &str) -> PathBuf {
        if let Some(path) = self.tool(key) {
            return path.into();
        }
        let name = key.replace('_', "-");
        if let Some(home) = env::var_os("HOME") {
            for dir in [".local/share/nvim/mason/bin", ".local/bin"] {
                let path = Path::new(&home).join(dir).join(&name);
                if path.is_file() {
                    return path;
                }
            }
        }
        name.into()
    }
}

impl App {
    pub fn reload_settings(&mut self) -> io::Result<()> {
        let file = path()?;
        self.apply_settings(Settings::load(&file)?);
        self.reload_project_config()?;
        self.lsp.retry();
        self.update_settings_tab(&file)?;
        self.message = format!("Настройки загружены · {}", file.display());
        Ok(())
    }

    pub fn open_settings(&mut self) -> io::Result<()> {
        let file = path()?;
        if !file.exists() {
            self.reload_settings()?;
        }
        if !self.tabs.iter().any(|b| b.path == file && b.dirty()) {
            let latest = Settings::load(&file)?;
            let mut next = latest.0.clone();
            next["highlight_git"] = json!(latest.highlight_git());
            next["max_line_length"] = json!(latest.max_line_length());
            next["surround_selection"] = json!(latest.0["surround_selection"] != false);
            for key in [
                "lsp",
                "line_wrap",
                "ruff",
                "tools",
                "git_blame",
                "git_colors",
                "indent_guides",
                "scrollbar",
                "terminal",
                "fonts",
                "docker",
            ] {
                next[key] = latest.section(key);
            }
            migrate_colors(&mut next);
            for key in [
                "terminal_height",
                "docker_height",
                "docker_containers_width",
            ] {
                if next["layout"].get(key).is_none() {
                    next["layout"][key] = DEFAULTS["layout"][key].clone();
                }
            }
            if next != latest.0 {
                Settings(next, None).write(&file, false)?;
                self.reload_settings()?;
            }
        }
        self.open(&file)?;
        self.panel = None;
        self.message = format!("Ctrl+S применить · {}", file.display());
        Ok(())
    }

    pub(crate) fn update_settings_tab(&mut self, file: &Path) -> io::Result<()> {
        if let Some(b) = self.tabs.iter_mut().find(|b| b.path == file && !b.dirty()) {
            let mut next = Buffer::load(file)?;
            next.go(b.y, b.x);
            *b = next;
        }
        Ok(())
    }

    pub fn save_buffer(&mut self, index: usize) -> io::Result<()> {
        if !self.tabs[index].dirty() {
            return Ok(());
        }
        self.git.status_pending = true;
        if self.save_project_config(index)? {
            return Ok(());
        }
        let b = &mut self.tabs[index];
        if path().is_ok_and(|p| p == b.path) {
            let settings = Settings::parse(&b.lines.join("\n"))?;
            b.save()?;
            self.apply_settings(settings);
        } else {
            let check = b.lang() == "Python" && self.settings.0["ruff"]["on_save"] != false;
            b.save()?;
            if check {
                self.ruff.enqueue(b);
            }
        }
        Ok(())
    }

    pub fn save_all(&mut self) -> io::Result<()> {
        for i in 0..self.tabs.len() {
            self.save_buffer(i)?;
        }
        Ok(())
    }

    pub fn toggle_git_highlight(&mut self) -> io::Result<()> {
        let enabled = !self.settings.highlight_git();
        self.change_settings(|settings| settings["highlight_git"] = json!(enabled))?;
        self.message = if enabled {
            "Подсветка Git включена"
        } else {
            "Подсветка Git отключена"
        }
        .into();
        Ok(())
    }

    pub fn change_settings(&mut self, edit: impl FnOnce(&mut Value)) -> io::Result<()> {
        let file = path()?;
        if self.tabs.iter().any(|b| b.path == file && b.dirty()) {
            return Err(io::Error::other("Сначала сохраните правки в settings.json"));
        }
        let mut latest = Settings::load(&file)?;
        edit(&mut latest.0);
        latest.write(&file, false)?;
        self.apply_settings(latest);
        self.update_settings_tab(&file)
    }

    fn apply_settings(&mut self, mut next: Settings) {
        next.1 = self.settings.1.take();
        let old = &self.settings.0;
        if old["docker"] != next.0["docker"] {
            self.docker = Default::default();
        }
        #[cfg(target_os = "macos")]
        if old["fonts"] != next.0["fonts"]
            || self.settings.docker_enabled() != next.docker_enabled()
        {
            let mut fonts = next.0["fonts"].clone();
            if !next.docker_enabled()
                && let Some(map) = fonts.as_object_mut()
            {
                map.remove("docker");
            }
            self.fonts = fonts::Renderer::new(&fonts);
        }
        let reset_ruff =
            old["ruff"] != next.0["ruff"] || self.settings.tool("ruff") != next.tool("ruff");
        let before = self.settings.section("lsp");
        let after = next.section("lsp");
        let both =
            before["enabled"] != after["enabled"] || before["diagnostics"] != after["diagnostics"];
        let python = both
            || before["ty"] != after["ty"]
            || old["projects"] != next.0["projects"]
            || self.settings.tool("python") != next.tool("python")
            || self.settings.tool("ty") != next.tool("ty");
        let rust = both
            || before["rust_analyzer"] != after["rust_analyzer"]
            || self.settings.tool("rust_analyzer") != next.tool("rust_analyzer");
        let c = both
            || before["clangd"] != after["clangd"]
            || self.settings.tool("clangd") != next.tool("clangd");
        if rust || python || c {
            self.reset_servers(rust, python, c);
        }
        if reset_ruff {
            self.ruff = Default::default();
            for tab in &mut self.tabs {
                tab.diagnostics.retain(|d| d.source != "ruff");
            }
        }
        let disable = self.settings.0["terminal"]["enabled"] != false
            && next.0["terminal"]["enabled"] == false;
        self.settings = next;
        if !self.settings.docker_enabled() && self.panel == Some(Panel::Docker) {
            self.close_panel();
        }
        if disable && self.shell.is_some() {
            self.confirm_shell(shell::Action::Stop);
        }
    }

    pub fn save_layout(&mut self, original: Option<&Value>) -> io::Result<()> {
        let layout = self.settings.0["layout"].clone();
        self.change_settings(|latest| {
            for key in DEFAULTS["layout"].as_object().unwrap().keys() {
                match original {
                    Some(old) if old[key] == layout[key] => continue,
                    Some(_) => latest["layout"][key] = layout[key].clone(),
                    None => latest["layout"][key] = Value::Null,
                }
            }
        })?;
        self.message = if original.is_some() {
            "Размеры сохранены в settings.json"
        } else {
            "Автоматические размеры восстановлены"
        }
        .into();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Color::{Indexed, Rgb};

    #[test]
    fn line_wrap_is_independent_and_defaults_on_for_older_configs() {
        let old = Settings::parse("{}").unwrap();
        let custom = Settings::parse(r#"{"line_wrap":{"markdown":false,"debug":false}}"#).unwrap();
        for key in ["output", "debug", "terminal", "docker", "markdown", "txt"] {
            assert!(old.line_wrap(key));
            assert_eq!(custom.line_wrap(key), !matches!(key, "markdown" | "debug"));
        }
        for name in ["notes.md", "doc.Markdown"] {
            assert!(old.wrap_file(Path::new(name)));
            assert!(!custom.wrap_file(Path::new(name)));
        }
        assert!(custom.wrap_file(Path::new("log.TXT")));
        for name in ["main.py", "lib.rs", "settings.json", "README"] {
            assert!(!old.wrap_file(Path::new(name)));
        }
        assert!(Settings::parse(r#"{"line_wrap":false}"#).is_err());
        assert!(Settings::parse(r#"{"line_wrap":{"output":"on"}}"#).is_err());
    }

    #[test]
    fn indent_guide_modes_colors_and_old_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.yml");
        std::fs::write(&path, "root:\n  child:\n    leaf: true").unwrap();
        let mut b = Buffer::load(&path).unwrap();
        let old = Settings::parse("{}").unwrap();
        assert_eq!(old.indent_guides(&mut b), Some((2, Rgb([85, 90, 112]))));
        for (step, size) in [
            (json!("auto"), 2),
            (json!("tab_size"), 3),
            (json!(1), 1),
            (json!(8), 8),
        ] {
            let config = json!({"tab_size":3, "indent_guides":{"step":step,"color":"#10abEF"}});
            let settings = Settings::parse(&config.to_string()).unwrap();
            assert_eq!(
                settings.indent_guides(&mut b),
                Some((size, Rgb([16, 171, 239])))
            );
        }
        let disabled = Settings::parse(r#"{"indent_guides":{"enabled":false}}"#).unwrap();
        assert_eq!(disabled.indent_guides(&mut b), None);
        for step in [
            json!(0),
            json!(9),
            json!(2.5),
            json!(null),
            json!("4"),
            json!("tab"),
        ] {
            let config = json!({"indent_guides":{"step":step}});
            assert!(Settings::parse(&config.to_string()).is_err());
        }
    }

    #[test]
    fn scrollbar_defaults_overrides_and_disabled_state() {
        let old = Settings::parse("{}").unwrap();
        let style = old.scrollbar().unwrap();
        assert_eq!(
            (style.track, style.cursor, style.changes, style.errors),
            (
                Rgb([78; 3]),
                Rgb([135, 175, 255]),
                Some(Rgb([255, 175, 95])),
                Some(Rgb([255, 135, 135]))
            )
        );
        let custom = Settings::parse(
            r#"{"scrollbar":{"cursor_color":0,"error_color":255,"show_changes":false}}"#,
        )
        .unwrap();
        let style = custom.scrollbar().unwrap();
        assert_eq!(
            (style.track, style.cursor, style.changes, style.errors),
            (Rgb([78; 3]), Indexed(0), None, Some(Indexed(255)))
        );
        assert!(
            Settings::parse(r#"{"scrollbar":{"enabled":false}}"#)
                .unwrap()
                .scrollbar()
                .is_none()
        );
    }

    #[test]
    fn colors_accept_mixed_case_and_preserve_full_rgb() {
        let config = json!({
            "scrollbar":{"track_color":"#0a1B2c","cursor_color":"#000000","change_color":"#FFFFFF"},
            "git_colors":{"staged":"#F3b100","unstaged":208}
        });
        let settings = Settings::parse(&config.to_string()).unwrap();
        let style = settings.scrollbar().unwrap();
        assert_eq!(style.track, Rgb([10, 27, 44]));
        assert_eq!(style.cursor, Rgb([0; 3]));
        assert_eq!(style.changes, Some(Rgb([255; 3])));
        assert_eq!(settings.git_color(git::Group::Staged), Rgb([243, 177, 0]));
        assert_eq!(settings.git_color(git::Group::Unstaged), Indexed(208));

        for &(group, key) in COLOR_FIELDS {
            for value in [
                "#fff",
                "aabbcc",
                "#+abcde",
                "#д1234",
                "#12345678",
                "#123ggg",
                "255",
                "",
            ] {
                let mut invalid = config.clone();
                invalid[group][key] = json!(value);
                let error = Settings::parse(&invalid.to_string())
                    .err()
                    .unwrap()
                    .to_string();
                assert!(error.contains(&format!("{group}.{key}")) && error.contains("#RRGGBB"));
            }
        }
    }

    #[test]
    fn opening_settings_migrates_palette_colors_without_changing_their_rgb() {
        let mut data = json!({
            "scrollbar":{"track_color":239, "cursor_color":111, "change_color":205, "error_color":210, "enabled":false},
            "git_colors":{"untracked":203,"staged":78,"unstaged":208}
        });
        migrate_colors(&mut data);
        assert_eq!(data["git_colors"], DEFAULTS["git_colors"]);
        assert_eq!(data["scrollbar"]["change_color"], "#FF5FAF");
        assert_eq!(data["scrollbar"]["enabled"], false);
        for i in 0..=255u8 {
            data["git_colors"]["staged"] = json!(i);
            migrate_colors(&mut data);
            let migrated = Color::parse(&data["git_colors"]["staged"]).unwrap();
            if i < 16 {
                assert_eq!(migrated, Indexed(i));
            } else {
                assert_eq!(migrated, Rgb(Indexed(i).rgb()));
            }
        }
        let before = data.clone();
        migrate_colors(&mut data);
        assert_eq!(data, before);
    }

    #[test]
    fn line_length_defaults_to_80_and_zero_hides_the_guide() {
        assert_eq!(Settings::parse("{}").unwrap().max_line_length(), 80);
        for n in [0, 1, 100, 120, 65535] {
            let settings = Settings::parse(&json!({"max_line_length": n}).to_string()).unwrap();
            assert_eq!(settings.max_line_length(), n);
        }
        for value in [
            json!(-1),
            json!(65536),
            json!(80.5),
            json!("80"),
            json!(false),
            Value::Null,
        ] {
            assert!(Settings::parse(&json!({"max_line_length": value}).to_string()).is_err());
        }
    }

    #[test]
    fn git_blame_defaults_to_status_only_and_checks_customizations() {
        let legacy = Settings::parse("{}").unwrap().section("git_blame");
        assert_eq!(legacy["enabled"], false);
        assert_eq!(legacy["show_status_line"], true);
        assert_eq!(legacy["delay_ms"], 400);
        let partial = Settings::parse(r#"{"git_blame":{"enabled":true,"show_date":false}}"#)
            .unwrap()
            .section("git_blame");
        assert_eq!(partial["enabled"], true);
        assert_eq!(partial["show_date"], false);
        assert_eq!(partial["show_author"], true);
        for value in [
            json!(false),
            json!({"show_hash":0}),
            json!({"show_status_line":"true"}),
            json!({"delay_ms":10001}),
            json!({"enabled":"yes"}),
        ] {
            assert!(Settings::parse(&json!({"git_blame":value}).to_string()).is_err());
        }
    }

    #[test]
    fn git_colors_accept_palette_indices_and_fill_missing_defaults() {
        use git::Group::*;
        let settings = Settings::parse(r#"{"git_colors":{"staged":0,"unstaged":255}}"#).unwrap();
        assert_eq!(settings.git_color(Staged), Indexed(0));
        assert_eq!(settings.git_color(Unstaged), Indexed(255));
        assert_eq!(settings.git_color(Untracked), Rgb([255, 95, 95]));
        assert_eq!(
            Settings::parse("{}").unwrap().git_color(Unstaged),
            Rgb([255, 135, 0])
        );
        assert!(settings.highlight_git());
        assert!(
            !Settings::parse(r#"{"highlight_git":false}"#)
                .unwrap()
                .highlight_git()
        );
    }

    #[test]
    fn settings_validate_layout_and_tools() {
        for input in [
            "[]",
            r#"{"layout": 1}"#,
            r#"{"scrollbar":true}"#,
            r#"{"indent_guides":true}"#,
            r#"{"indent_guides":{"enabled":0}}"#,
            r#"{"indent_guides":{"color":false}}"#,
            r#"{"scrollbar":{"enabled":1}}"#,
            r#"{"scrollbar":{"show_errors":"true"}}"#,
            r#"{"scrollbar":{"show_changes":null}}"#,
            r#"{"scrollbar":{"cursor_color":256}}"#,
            r#"{"scrollbar":{"track_color":-1}}"#,
            r#"{"scrollbar":{"change_color":1.5}}"#,
            r#"{"scrollbar":{"error_color":"red"}}"#,
            r#"{"docker":false}"#,
            r#"{"docker":{"enabled":1}}"#,
            r#"{"docker":{"follow_logs":"true"}}"#,
            r#"{"docker":{"socket":"tcp://example.org"}}"#,
            r#"{"docker":{"log_tail":0}}"#,
            r#"{"docker":{"max_log_memory_mb":-1}}"#,
            r#"{"docker":{"refresh_interval":0}}"#,
            r#"{"fonts": []}"#,
            r#"{"fonts": {"editor": 17}}"#,
            r#"{"fonts": {"git": {"size": 21}}}"#,
            r#"{"fonts": {"editor": {"size": 7}}}"#,
            r#"{"fonts": {"terminal": {"family": "  "}}}"#,
            r#"{"fonts": {"explorer": {"size": "14"}}}"#,
            r#"{"git_colors": "red"}"#,
            r#"{"git_colors": {"untracked": -1}}"#,
            r#"{"git_colors": {"unstaged": 256}}"#,
            r#"{"git_colors": {"staged": 3.5}}"#,
            r#"{"terminal": false}"#,
            r#"{"terminal": {"enabled": "false"}}"#,
            r#"{"terminal": {"shell": " "}}"#,
            r#"{"terminal": {"start_directory": "home"}}"#,
            r#"{"terminal": {"scrollback": 100001}}"#,
            r#"{"layout": {"terminal_height": 0}}"#,
            r#"{"layout": {"git_height": -1}}"#,
            r#"{"layout": {"sidebar_width": 1.5}}"#,
            r#"{"tab_size": 0}"#,
            r#"{"highlight_unused": 1}"#,
            r#"{"highlight_git": "false"}"#,
            r#"{"auto_pairs": "false"}"#,
            r#"{"surround_selection": "false"}"#,
            r#"{"tools": {"python": ""}}"#,
            r#"{"lsp": {"enabled": "true"}}"#,
            r#"{"lsp": {"clangd": false}}"#,
            r#"{"lsp": {"clangd": {"enabled": 1}}}"#,
            r#"{"lsp": {"clangd": {"args": "-j=2"}}}"#,
            r#"{"lsp": {"clangd": {"args": ["-j=2", 7]}}}"#,
            r#"{"tools": {"clang": ""}}"#,
            r#"{"lsp": {"idle_timeout": -1}}"#,
            r#"{"lsp": {"ty":{"settings":{"diagnosticMode":"workspace"}}}}"#,
            r#"{"lsp": {"ty":{"settings":{"configuration":42}}}}"#,
            r#"{"ruff":{"on_save":1}}"#,
            r#"{"ruff":{"select":["--fix"]}}"#,
        ] {
            assert!(Settings::parse(input).is_err(), "{input}");
        }
        let settings = Settings::parse(r#"{"tools":{"python":"/my/env/bin/python"}}"#).unwrap();
        assert_eq!(
            settings.python(Path::new(".")),
            Path::new("/my/env/bin/python")
        );
        assert_eq!(settings.tab_size(), 4);
        assert!(settings.tool("lldb_dap").is_none());
    }
}
