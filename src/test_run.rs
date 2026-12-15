mod rust;

use super::*;
use runner::Kind;
use serde_json::json;
use std::{ffi::OsString, process::Command};

#[derive(Clone, Copy, PartialEq)]
pub enum Scope {
    All,
    File,
    Cursor,
    Last,
}

#[derive(Default)]
pub struct Runs {
    pending: Option<Selection>,
    last: Option<Run>,
}

// Resolve selectors asynchronously. Repeating a test keeps its name even when
// the cursor, line numbers or current tab have changed.
enum Selection {
    Python(PathBuf),
    Rust(rust::Request),
}

#[derive(Clone)]
enum Run {
    Pytest(Vec<OsString>),
    Cargo(PathBuf, Vec<String>),
}

fn no_test() -> io::Error {
    io::Error::other("Поставьте курсор на тест или внутрь его функции")
}

impl App {
    pub fn test_roots(&self) -> Vec<PathBuf> {
        let root = &self.tree.root;
        self.settings
            .project_value(root, "test_roots")
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str().map(|p| root.join(p)))
            .collect()
    }

    pub fn toggle_test_root(&mut self) -> io::Result<()> {
        let Some((path, _, true)) = self
            .tree
            .rows
            .get(self.tree.index)
            .filter(|_| self.focus == Focus::Tree)
        else {
            return Err(io::Error::other("Выберите папку тестов в Explorer"));
        };
        let mut roots = self.test_roots();
        let action = if roots.contains(path) {
            roots.retain(|p| p != path);
            "Папка тестов снята"
        } else {
            roots.push(path.clone());
            "Папка тестов добавлена"
        };
        let root = &self.tree.root;
        let message = format!("{action} · {}", python::project_path(root, path).display());
        let relative: Vec<_> = roots
            .iter()
            .map(|p| python::project_path(root, p))
            .collect();
        self.change_project_config("test_roots", json!(relative))?;
        self.message = message;
        Ok(())
    }

    pub fn run_tests(&mut self, scope: Scope) -> io::Result<()> {
        if self.job.is_some() {
            return Err(io::Error::other("Уже запущено · Space r s"));
        }
        let root = &self.tree.root;
        let tab = self.tabs.get(self.tab).filter(|_| self.view == View::File);
        let selected = self
            .tree
            .rows
            .get(self.tree.index)
            .filter(|(_, _, dir)| self.focus == Focus::Tree && !dir && scope != Scope::Cursor);
        let path = selected.map(|r| &r.0).or_else(|| tab.map(|b| &b.path));
        let python = match path.and_then(|p| p.extension()).and_then(|s| s.to_str()) {
            Some("py" | "pyw") => true,
            Some("rs") => false,
            _ if scope == Scope::File || scope == Scope::Cursor => {
                return Err(io::Error::other("Откройте файл тестов .py или .rs"));
            }
            _ => !root.join("Cargo.toml").is_file(),
        };
        let line = tab.filter(|_| scope == Scope::Cursor).map(|b| b.y + 1);
        let path = path.cloned().unwrap_or_else(|| root.join("Cargo.toml"));
        let last = if scope == Scope::Last {
            Some(
                self.test_runs
                    .last
                    .clone()
                    .ok_or_else(|| io::Error::other("В этом проекте ещё не запускали тесты"))?,
            )
        } else {
            None
        };
        self.save_all()?;
        self.log = Log::default();
        self.panel(Panel::Output, false);
        self.editor_focus();
        if let Some(run) = last {
            return self.start_tests(run);
        }
        let root = &self.tree.root;
        let mut roots = self.test_roots();
        if scope == Scope::All {
            if let Some(missing) = roots.iter().find(|p| !p.is_dir()) {
                return Err(io::Error::other(format!(
                    "Нет папки тестов · {}",
                    missing.display()
                )));
            }
            // Avoid collecting a nested folder twice.
            roots.sort();
            roots.dedup_by(|child, parent| child.starts_with(parent));
        }
        let (mut cmd, dir, selection) = if python {
            if scope == Scope::All {
                if roots.is_empty() {
                    let tests = root.join("tests");
                    if !tests.is_dir() {
                        return Err(io::Error::other(
                            "Нет папки tests · отметьте папку в Explorer через Shift+T",
                        ));
                    }
                    roots.push(tests);
                }
                return self.start_tests(Run::Pytest(
                    roots.into_iter().map(PathBuf::into_os_string).collect(),
                ));
            }
            let Some(line) = line else {
                return self.start_tests(Run::Pytest(vec![path.into_os_string()]));
            };
            let mut cmd = Command::new(self.settings.python(root));
            cmd.args(["-I", "-S", "-c", include_str!("test_run/pytest_node.py")])
                .arg(&path)
                .arg(line.to_string());
            (cmd, root.clone(), Selection::Python(path))
        } else {
            let dir = self
                .cargo_project_dir(&path)
                .ok_or_else(|| io::Error::other("Нет Cargo.toml для запуска тестов"))?;
            let request = rust::Request {
                dir: dir.clone(),
                file: (scope != Scope::All).then_some(path),
                line,
                roots,
            };
            let mut cmd = Command::new(self.settings.tool("cargo").unwrap_or("cargo"));
            cmd.args(["metadata", "--no-deps", "--format-version=1"]);
            (cmd, dir, Selection::Rust(request))
        };
        self.raw.clear();
        self.job = Some(Job::spawn(&mut cmd, Kind::TestSelection, &dir)?);
        self.test_runs.pending = Some(selection);
        self.log.push("Выбор тестов…");
        Ok(())
    }

    pub fn finish_test_selection(&mut self, code: i32, cancelled: bool) -> io::Result<()> {
        let selection = self
            .test_runs
            .pending
            .take()
            .expect("pending test selection");
        let data = std::mem::take(&mut self.raw);
        if cancelled || code != 0 {
            self.log
                .push(&format!("Process finished with exit code {code}"));
            return Ok(());
        }
        let run = match selection {
            Selection::Python(path) => {
                let name: Option<String> = serde_json::from_slice(&data)?;
                let mut node = path.into_os_string();
                node.push("::");
                node.push(name.ok_or_else(no_test)?);
                Run::Pytest(vec![node])
            }
            Selection::Rust(request) => request.resolve(&serde_json::from_slice(&data)?)?,
        };
        self.start_tests(run)
    }

    fn start_tests(&mut self, run: Run) -> io::Result<()> {
        let root = &self.tree.root;
        let (mut cmd, dir) = match &run {
            Run::Pytest(nodes) => {
                let mut cmd = Command::new(self.settings.python(root));
                cmd.envs(self.settings.python_env(root)?)
                    .args(["-u", "-m", "pytest", "-v", "-s", "--color=no"])
                    .args(nodes);
                (cmd, root)
            }
            Run::Cargo(dir, args) => {
                let mut cmd = Command::new(self.settings.tool("cargo").unwrap_or("cargo"));
                cmd.arg("test").args(args);
                // Exact test filters already include the separator for libtest.
                if !args.iter().any(|arg| arg == "--") {
                    cmd.arg("--");
                }
                cmd.arg("--nocapture");
                (cmd, dir)
            }
        };
        self.log.push(&format!(
            "$ {} {}",
            cmd.get_program().to_string_lossy(),
            cmd.get_args()
                .map(|s| s.to_string_lossy())
                .collect::<Vec<_>>()
                .join(" ")
        ));
        self.job = Some(Job::spawn(&mut cmd, Kind::Run, dir)?);
        self.test_runs.last = Some(run);
        Ok(())
    }
}
