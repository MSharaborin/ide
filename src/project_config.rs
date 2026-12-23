use super::*;
use serde_json::{Value, json};
use std::{io::Write, path::Component, process::Stdio};
use tempfile::NamedTempFile;

const LOCAL: &str = ".ide/project.json";
const SHARED: &str = ".ide/shared.json";

fn relative(path: &Path) -> bool {
    !path.starts_with("~")
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

fn parse(name: &str, text: &str) -> io::Result<Value> {
    let data: Value =
        serde_json::from_str(text).map_err(|e| io::Error::other(format!("{name} · {e}")))?;
    if !data.is_object()
        || data.get("source_roots").is_some_and(|roots| {
            !roots.as_array().is_some_and(|a| {
                a.iter().all(|s| {
                    s.as_str()
                        .is_some_and(|p| !p.is_empty() && (name == LOCAL || relative(Path::new(p))))
                })
            })
        })
    {
        return Err(io::Error::other(format!(
            "{name} · проверьте список source_roots"
        )));
    }
    if name == SHARED {
        if data
            .as_object()
            .unwrap()
            .keys()
            .any(|k| k != "source_roots")
        {
            return Err(io::Error::other(
                "В shared.json допустим только source_roots",
            ));
        }
    } else if data.get("test_roots").is_some_and(|roots| {
        !roots.as_array().is_some_and(|a| {
            a.iter().all(|s| {
                s.as_str()
                    .is_some_and(|p| !p.is_empty() && relative(Path::new(p)))
            })
        })
    }) {
        return Err(io::Error::other(
            "project.json · test_roots должен содержать относительные пути внутри проекта",
        ));
    } else if !data["venv"].is_null() && !data["venv"].as_str().is_some_and(|s| !s.is_empty()) {
        return Err(io::Error::other(
            "project.json · venv должен быть путём или null",
        ));
    }
    Ok(data)
}

fn read(root: &Path, name: &str) -> io::Result<Value> {
    let path = root.join(name);
    if root.join(".ide").is_symlink() || path.is_symlink() {
        return Err(io::Error::other(format!(
            "{name} · недопустима символическая ссылка"
        )));
    }
    match fs::read_to_string(path) {
        Ok(text) => parse(name, &text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e),
    }
}

// Install the exclusion before writing any private data, even before git init.
// The ignore file excludes itself and works in subprojects and linked worktrees.
fn protect_local(root: &Path) -> io::Result<()> {
    let dir = root.join(".ide");
    if dir.is_symlink() || root.join(LOCAL).is_symlink() || dir.join(".gitignore").is_symlink() {
        return Err(io::Error::other("Проверьте символические ссылки в .ide"));
    }
    fs::create_dir_all(&dir)?;
    let ignore = dir.join(".gitignore");
    if !ignore.try_exists()? {
        let mut tmp = NamedTempFile::new_in(&dir)?;
        tmp.write_all(b"/.gitignore\n/.tmp*\n/project.json\n")?;
        tmp.persist_noclobber(&ignore)?;
    }
    let ignored = if root.ancestors().any(|p| p.join(".git").exists()) {
        git::command()
            .env_remove("GIT_LITERAL_PATHSPECS")
            .current_dir(root)
            .args(["check-ignore", "-q", "--", LOCAL])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success()
    } else {
        // Without Git, only trust an explicit final rule that cannot be negated later.
        matches!(
            fs::read_to_string(ignore)?
                .lines()
                .rev()
                .find(|l| !l.is_empty() && !l.starts_with('#')),
            Some("/project.json" | "project.json" | "*")
        )
    };
    if !ignored {
        return Err(io::Error::other(
            "Git отслеживает .ide/project.json или файл не исключён · проверьте .ide/.gitignore",
        ));
    }
    Ok(())
}

impl App {
    pub fn reload_project_config(&mut self) -> io::Result<()> {
        let root = &self.tree.root;
        let mut data = read(root, SHARED)?;
        if root.join(LOCAL).try_exists()? {
            protect_local(root)?;
            let local = read(root, LOCAL)?;
            data.as_object_mut()
                .unwrap()
                .extend(local.as_object().unwrap().clone());
        }
        let next = Some((root.clone(), data));
        if self.settings.1 != next {
            let old = (self.settings.sources(root), self.settings.venv(root));
            self.settings.1 = next;
            if old != (self.settings.sources(root), self.settings.venv(root)) {
                self.reset_servers(false, true, false);
            }
        }
        for name in [LOCAL, SHARED] {
            let path = self.tree.root.join(name);
            if path.exists() {
                self.update_settings_tab(&path)?;
            }
        }
        Ok(())
    }

    fn write_project_config(&mut self, name: &str, data: &Value) -> io::Result<()> {
        let file = self.tree.root.join(name);
        if self.tabs.iter().any(|b| b.path == file && b.dirty()) {
            return Err(io::Error::other(format!(
                "Сначала сохраните правки в {name}"
            )));
        }
        if name == LOCAL {
            protect_local(&self.tree.root)?;
        }
        let dir = file.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut tmp = NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut tmp, data)?;
        writeln!(tmp)?;
        tmp.persist(&file)?;
        self.reload_project_config()
    }

    pub fn change_project_config(&mut self, key: &str, value: Value) -> io::Result<()> {
        let mut data = read(&self.tree.root, LOCAL)?;
        data[key] = value;
        self.write_project_config(LOCAL, &data)
    }

    pub fn open_project_config(&mut self) -> io::Result<()> {
        let file = self.tree.root.join(LOCAL);
        if !file.try_exists()? {
            let root = &self.tree.root;
            let legacy = &self.settings.0["projects"][root.to_string_lossy().as_ref()];
            let mut initial = json!({"venv": legacy["venv"]});
            if !root.join(SHARED).try_exists()? {
                initial["source_roots"] = legacy.get("source_roots").cloned().unwrap_or(json!([]));
            }
            self.write_project_config(LOCAL, &initial)?;
        } else {
            protect_local(&self.tree.root)?;
        }
        self.open(&file)?;
        self.panel = None;
        self.message = "Локальные настройки проекта · Ctrl+S применить".into();
        Ok(())
    }

    pub fn share_project_config(&mut self) -> io::Result<()> {
        if self
            .tabs
            .iter()
            .any(|b| b.path == self.tree.root.join(LOCAL) && b.dirty())
        {
            return Err(io::Error::other("Сначала сохраните project.json"));
        }
        self.reload_project_config()?;
        let root = &self.tree.root;
        let paths = self.settings.sources(root);
        let roots: Vec<_> = paths
            .iter()
            .map(|p| python::project_path(root, p))
            .collect();
        if !roots.iter().all(|p| relative(p)) {
            return Err(io::Error::other(
                "Передавать можно только папки внутри проекта",
            ));
        }
        self.write_project_config(SHARED, &json!({"source_roots": roots}))?;
        if self.git.root.join(".git").exists() && self.git.job.is_none() {
            self.git.start(git::Action::Status)?;
        }
        self.message =
            "Корни импорта записаны в .ide/shared.json · добавьте файл в Git вручную".into();
        Ok(())
    }

    pub fn save_project_config(&mut self, index: usize) -> io::Result<bool> {
        let b = &mut self.tabs[index];
        let Some(name) = [LOCAL, SHARED]
            .into_iter()
            .find(|name| b.path == self.tree.root.join(name))
        else {
            return Ok(false);
        };
        parse(name, &b.lines.join("\n"))?;
        if name == LOCAL {
            protect_local(&self.tree.root)?;
        }
        b.save()?;
        self.reload_project_config()?;
        Ok(true)
    }
}
