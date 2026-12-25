use super::*;
use diff::{Source, Version};
use runner::Kind;
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use tempfile::NamedTempFile;

// The session contains locations only. File contents and Git data are reloaded.
fn session_path(root: &Path) -> io::Result<PathBuf> {
    let mut hash = DefaultHasher::new();
    root.hash(&mut hash);
    Ok(settings::config_dir()?
        .join("sessions")
        .join(format!("{:016x}.json", hash.finish())))
}

fn number(value: &Value) -> usize {
    value.as_u64().unwrap_or_default() as usize
}

fn branch_ref(value: &Value) -> Option<String> {
    let s = value.as_str()?;
    ((s.starts_with("refs/heads/") || s.starts_with("refs/remotes/"))
        && !s.contains("..")
        && !s.contains([':', '^', '~', '\0', ' ']))
    .then(|| s.to_owned())
}

pub struct CompareLocation {
    reference: Option<String>,
    work: bool,
    pub selected: Option<PathBuf>,
}

#[derive(Default)]
pub struct Reviews {
    pub active: Option<View>,
    pub history: Option<(usize, usize)>,
    pub compare: Option<CompareLocation>,
    pub diff: Option<(Source, usize)>,
}

impl Reviews {
    fn read(data: &Value) -> Self {
        let history = data["history"]["page"].as_u64().map(|page| {
            (
                (page as usize).min(usize::MAX / 100),
                number(&data["history"]["selected"]),
            )
        });
        let compare = data["compare"].as_object().map(|_| {
            let c = &data["compare"];
            CompareLocation {
                reference: branch_ref(&c["branch"]),
                work: c["work"] == true,
                selected: c["path"].as_str().map(PathBuf::from),
            }
        });
        let diff = &data["diff"];
        let diff = diff["path"].as_str().and_then(|path| {
            let path = PathBuf::from(path);
            if path.as_os_str().is_empty()
                || !path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return None;
            }
            let version = match diff["version"].as_str()? {
                "work" => Version::Work,
                "index" => Version::Index,
                "conflict" => Version::Conflict,
                "branch" => Version::Branch {
                    reference: branch_ref(&diff["branch"])?,
                    work: diff["work"] == true,
                },
                id if matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    Version::Commit(id.into())
                }
                _ => return None,
            };
            Some((
                Source {
                    path,
                    version,
                    untracked: false,
                },
                number(&diff["hunk"]),
            ))
        });
        let active = match data["view"].as_str() {
            Some("history") if history.is_some() => Some(View::History),
            Some("compare") if compare.is_some() => Some(View::Compare),
            Some("diff") if diff.is_some() => Some(View::Diff),
            _ => None,
        };
        Self {
            active,
            history,
            compare,
            diff,
        }
    }
}

impl App {
    pub fn check_leave_project(&self) -> io::Result<()> {
        if self.job.is_some() {
            return Err(io::Error::other("Сначала остановите запуск · Space r s"));
        }
        self.check_git_idle()
    }

    pub fn check_git_idle(&self) -> io::Result<()> {
        if self.git.job.as_ref().is_some_and(|job| {
            matches!(
                job.kind,
                Kind::Git
                    | Kind::Fetch
                    | Kind::GitInit
                    | Kind::AddOrigin
                    | Kind::Commit
                    | Kind::Index { .. }
                    | Kind::Branches
                    | Kind::CheckGit
                    | Kind::SquashRange
                    | Kind::SquashObject
            )
        }) {
            return Err(io::Error::other("Дождитесь завершения операции Git"));
        }
        Ok(())
    }

    pub fn request_restart(&mut self, confirmed: bool) -> io::Result<()> {
        self.check_leave_project()?;
        let executable = env::current_exe()?.canonicalize()?;
        if !self.tree.root.is_dir() {
            return Err(io::Error::other("Папка проекта недоступна"));
        }
        if self.tabs.iter().any(Buffer::dirty) {
            if !confirmed {
                self.ask(
                    Ask::Restart,
                    "Сохранить все правки и перезапустить IDE? [y/N]",
                    vec![],
                );
                return Ok(());
            }
            self.save_all()?;
        }
        if self.confirm_shell(shell::Action::Restart) {
            return Ok(());
        }
        self.save_session()?;
        self.restart = Some(executable);
        self.exit = true;
        Ok(())
    }

    pub fn save_session(&self) -> io::Result<()> {
        let file = session_path(&self.tree.root)?;
        let parent = file.parent().unwrap();
        fs::create_dir_all(parent)?;
        let tmp = NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(tmp.as_file(), &self.snapshot())?;
        tmp.persist(file)?;
        Ok(())
    }

    fn snapshot(&self) -> Value {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .filter_map(|b| {
                Some(json!({
                    "path": b.path.to_str()?, "row": b.y, "col": b.x,
                    "top": b.top, "left": b.left, "points": b.points
                }))
            })
            .collect();
        let history = self
            .git
            .history
            .as_ref()
            .map(|h| (h.page, h.selected))
            .or(self.restoring.history)
            .map(|(page, selected)| json!({"page": page, "selected": selected}));
        let compare = self.git.compare.as_ref().map(|c| {
            json!({"branch": c.reference, "work": c.work,
                "path": c.files.get(c.selected).and_then(|f| f.path.to_str())})
        });
        let diff = self
            .git
            .diff
            .as_ref()
            .map(|d| (&d.source, d.current))
            .or_else(|| self.restoring.diff.as_ref().map(|(s, h)| (s, *h)))
            .map(|(source, hunk)| {
                let version = match &source.version {
                    Version::Work => "work",
                    Version::Index => "index",
                    Version::Commit(id) => id.as_str(),
                    Version::Conflict => "conflict",
                    Version::Branch { reference, work } => {
                        return json!({"path": source.path.to_str(),
                        "version": "branch", "branch": reference, "work": work, "hunk": hunk});
                    }
                };
                json!({"path": source.path.to_str(), "version": version, "hunk": hunk})
            });
        let view = match self.restoring.active.unwrap_or(self.view) {
            View::File | View::Commit => "file",
            View::History => "history",
            View::Compare => "compare",
            View::Diff => "diff",
        };
        json!({
            "root": self.tree.root.to_str(), "tabs": tabs,
            "git_service": self.git.service.as_deref().and_then(Path::to_str),
            "git_root": self.git.root.to_str(),
            "history_ref": self.git.history_ref,
            "active": self.tabs.get(self.tab).and_then(|b| b.path.to_str()),
            "view": view, "history": history, "compare": compare, "diff": diff,
            "diff_from_compare": self.git.diff_from_compare
        })
    }

    pub fn load_session(&mut self) {
        let read = || -> io::Result<Value> {
            let data = fs::read(session_path(&self.tree.root)?)?;
            Ok(serde_json::from_slice(&data)?)
        };
        match read() {
            Ok(data) => self.restore(&data),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => self.message = format!("Не удалось открыть сессию · {e}"),
        }
    }

    fn restore(&mut self, data: &Value) {
        if data["root"].as_str().map(Path::new) != Some(&self.tree.root) {
            return;
        }
        let mut active = None;
        for entry in data["tabs"].as_array().into_iter().flatten() {
            let Some(path) = entry["path"].as_str().map(Path::new) else {
                continue;
            };
            if !path.is_absolute() || self.tabs.iter().any(|b| b.path == path) {
                continue;
            }
            let Ok(mut b) = Buffer::load(path) else {
                continue;
            };
            b.go(number(&entry["row"]), number(&entry["col"]));
            b.top = number(&entry["top"]).min(b.y);
            b.left = number(&entry["left"]).min(b.col());
            if let Some(points) = entry["points"].as_array() {
                b.points = points
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|p| p as usize)
                    .filter(|&p| p < b.lines.len())
                    .collect();
            }
            if entry["path"] == data["active"] {
                active = Some(self.tabs.len());
            }
            self.tabs.push(b);
        }
        if !self.tabs.is_empty() {
            self.tab = active.unwrap_or(self.tabs.len() - 1);
            self.editor_focus();
            let _ = self.tree.reveal(&self.tabs[self.tab].path);
        }
        // Never replay a service's Diff or history against the parent project.
        if let Some(root) = data["git_root"].as_str().map(Path::new) {
            if let Some(service) = data["git_service"].as_str().map(Path::new) {
                match Git::for_repository(&self.tree.root, Some(service), root) {
                    Ok(mut git) => {
                        git.status_pending = true;
                        self.git = git;
                    }
                    Err(e) => {
                        self.message = e.to_string();
                        return;
                    }
                }
            } else if root != self.git.root {
                return;
            }
        }
        if self.git.root.join(".git").exists() {
            self.git.history_ref = branch_ref(&data["history_ref"]);
            self.git.diff_from_compare = data["diff_from_compare"] == true;
            self.restoring = Reviews::read(data);
        }
    }

    // Reuse normal background Git jobs, after status has identified untracked files.
    pub fn resume_reviews(&mut self) -> io::Result<()> {
        if self.git.job.is_some() {
            return Ok(());
        }
        if let Some((page, _)) = self.restoring.history {
            self.git.start(git::Action::History(page))?;
        } else if let Some(c) = &self.restoring.compare {
            self.compare(c.reference.clone(), c.work)?;
        } else if let Some((source, _)) = &mut self.restoring.diff {
            if source.version == Version::Conflict
                && !self
                    .git
                    .files
                    .iter()
                    .any(|f| f.conflicted() && f.path == source.path)
            {
                self.restoring.diff = None;
                if self.git.compare.is_some() && self.restoring.active.take() == Some(View::Diff) {
                    self.show_review(View::Compare);
                }
                return Ok(());
            }
            source.update_untracked(&self.git.files);
            self.git.start(git::Action::Inspect(source.clone()))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn tab_order_active_file_and_positions_survive_disk_changes() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let files = ["removed.py", "папка/код.py", "last.rs"].map(|p| root.join(p));
        fs::create_dir(root.join("папка")).unwrap();
        let mut before = App::new(root.into()).unwrap();
        for path in &files {
            fs::write(path, "first\nsecond\nтретья строка").unwrap();
            before.open(path).unwrap();
        }
        before.tab = 1;
        let b = &mut before.tabs[1];
        b.go(2, 6);
        b.top = 1;
        b.left = 2;
        b.points.insert(2);
        before.tabs[2].go(2, 5);
        before.tabs[2].points.insert(1);
        before.tabs[2].insert("private draft");
        let data = before.snapshot();
        assert!(!data.to_string().contains("private draft"));
        fs::remove_file(&files[0]).unwrap();
        fs::write(&files[2], "x").unwrap();
        let mut after = App::new(root.into()).unwrap();
        after.restore(&data);
        assert_eq!(after.tabs.len(), 2);
        assert_eq!(after.tab, 0);
        let b = &after.tabs[0];
        assert_eq!(b.path, files[1]);
        assert_eq!((b.y, b.x, b.top, b.left), (2, 6, 1, 2));
        assert!(b.points.contains(&2));
        assert!(after.tree.open.contains(&root.join("папка")));
        let last = &after.tabs[1];
        assert_eq!(last.path, files[2]);
        assert_eq!((last.y, last.x, last.line()), (0, 1, "x"));
        assert!(last.points.is_empty());
        assert!(!last.dirty());
    }

    #[test]
    fn session_ignores_wrong_project_and_invalid_review_data() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("test.py");
        fs::write(&file, "print(42)").unwrap();
        let mut app = App::new(dir.path().into()).unwrap();
        app.restore(&json!({"root": "/", "tabs": [{"path": file}]}));
        assert!(app.tabs.is_empty());
        for (path, version) in [
            ("../other.py", "work"),
            ("/tmp/file", "index"),
            ("test.py", "--help"),
        ] {
            let r =
                Reviews::read(&json!({"view": "diff", "diff":{"path":path,"version": version}}));
            assert!(r.diff.is_none() && r.active.is_none());
        }
    }
}
