use super::*;
use runner::Kind;
use std::{
    io::{Seek, Write},
    process::Command,
};

impl App {
    pub(super) fn build_c(&mut self, path: &Path, debug: bool) -> io::Result<()> {
        let dir = tempfile::Builder::new().prefix("ide-c-").tempdir()?;
        let mut cmd = Command::new(self.settings.tool("clang").unwrap_or("clang"));
        if debug {
            cmd.args(["-g", "-O0"]);
        }
        cmd.arg(path).arg("-o").arg(dir.path().join("program"));
        self.log.push(&format!(
            "$ clang {}{}",
            if debug { "-g -O0 " } else { "" },
            path.display()
        ));
        let mut job = Job::spawn(&mut cmd, Kind::CBuild(debug), &self.tree.root)
            .map_err(|e| io::Error::other(format!("clang · проверьте tools.clang · {e}")))?;
        job.build_dir = Some(dir);
        self.job = Some(job);
        Ok(())
    }

    pub(super) fn run_c(&mut self, dir: tempfile::TempDir, debug: bool) -> io::Result<()> {
        let exe = dir.path().join("program");
        let root = &self.tree.root;
        let mut job = if debug {
            self.log.push("Debug C · LLDB");
            self.debug.start(root, &exe, false, &self.settings)?
        } else {
            self.log.push("Run C");
            Job::spawn(&mut Command::new(exe), Kind::Run, root)?
        };
        // Keep the executable and its dSYM alive until the program or adapter exits.
        job.build_dir = Some(dir);
        self.job = Some(job);
        Ok(())
    }

    pub(super) fn format_c(&mut self) -> io::Result<()> {
        let Some(b) = self
            .tabs
            .get(self.tab)
            .filter(|b| self.view == View::File && b.lang() == "C")
        else {
            return Err(io::Error::other(":fmt · откройте файл .c или .h"));
        };
        if self.job.is_some() {
            return Err(io::Error::other(
                "Дождитесь завершения процесса или нажмите Space r s",
            ));
        }
        // Format the unsaved buffer with the project's .clang-format. Never pass -i.
        let mut input = tempfile::tempfile()?;
        input.write_all(b.lines.join("\n").as_bytes())?;
        input.rewind()?;
        let mut cmd = if let Some(bin) = self.settings.tool("clang_format") {
            Command::new(bin)
        } else if cfg!(target_os = "macos") {
            let mut cmd = Command::new("xcrun");
            cmd.arg("clang-format");
            cmd
        } else {
            Command::new("clang-format")
        };
        cmd.arg("--style=file")
            .arg("--assume-filename")
            .arg(&b.path)
            .stdin(input);
        let job = Job::spawn(&mut cmd, Kind::Format, &self.tree.root).map_err(|e| {
            io::Error::other(format!("clang-format · проверьте tools.clang_format · {e}"))
        })?;
        self.raw.clear();
        self.format_target = Some((b.path.clone(), b.changed));
        self.job = Some(job);
        self.message = "Форматирование C…".into();
        Ok(())
    }

    pub(super) fn finish_format_c(&mut self, code: i32, cancelled: bool) -> io::Result<()> {
        let data = std::mem::take(&mut self.raw);
        let Some((path, changed)) = self.format_target.take() else {
            return Ok(());
        };
        if cancelled || code != 0 {
            return Err(io::Error::other(
                "clang-format · форматирование прервано, подробности в OUTPUT",
            ));
        }
        let Some(b) = self
            .tabs
            .iter_mut()
            .find(|b| b.path == path && b.changed == changed)
        else {
            self.message = "Форматирование отменено · файл изменился или закрыт".into();
            return Ok(());
        };
        let text = String::from_utf8(data).map_err(io::Error::other)?;
        if text.contains('\0')
            || (text.trim().is_empty() && b.lines.iter().any(|s| !s.trim().is_empty()))
        {
            return Err(io::Error::other("clang-format вернул некорректный текст"));
        }
        let lines: Vec<_> = text
            .split('\n')
            .map(|s| s.trim_end_matches('\r').to_owned())
            .collect();
        if lines != b.lines {
            b.replace(0, b.lines.len(), lines, (b.y, b.x));
            self.completion = None;
            self.message = "Файл отформатирован · u отменить · Ctrl+S сохранить".into();
        } else {
            self.message = "Форматирование не требуется".into();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_uses_only_the_requested_buffer_revision_and_supports_undo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.c");
        fs::write(&path, "int  n;").unwrap();
        let mut app = App::new(dir.path().into()).unwrap();
        app.open(&path).unwrap();
        app.format_target = Some((path.clone(), app.tabs[0].changed));
        app.raw = b"int n;".to_vec();
        app.tabs[0].insert("static ");
        app.finish_format_c(0, false).unwrap();
        assert_eq!(app.tabs[0].line(), "static int  n;");
        app.format_target = Some((path.clone(), app.tabs[0].changed));
        app.raw = b"static int n;".to_vec();
        app.finish_format_c(0, false).unwrap();
        assert_eq!(app.tabs[0].line(), "static int n;");
        assert_eq!(fs::read_to_string(&path).unwrap(), "int  n;");
        app.tabs[0].undo();
        assert_eq!(app.tabs[0].line(), "static int  n;");
    }

    #[test]
    fn clangd_uses_light_defaults_and_accepts_explicit_overrides() {
        let old = settings::Settings(serde_json::json!({"lsp":{"ty":{"enabled":false}}}), None);
        let config = old.section("lsp");
        assert_eq!(config["idle_timeout"], 60);
        assert_eq!(config["clangd"]["enabled"], true);
        assert_eq!(
            config["clangd"]["args"],
            serde_json::json!([
                "-j=2",
                "--background-index=false",
                "--clang-tidy=false",
                "--pch-storage=disk"
            ])
        );
        let mut custom = old;
        custom.0["lsp"]["clangd"] = serde_json::json!({"enabled":false, "args":[]});
        assert_eq!(custom.section("lsp")["clangd"], custom.0["lsp"]["clangd"]);
    }
}
