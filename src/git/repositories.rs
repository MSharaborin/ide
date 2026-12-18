use super::{Git, Group, STATUS_ARGS, command};
use crate::{
    App, Ask, Panel, Prompt, View, explorer,
    runner::{Job, Kind, Msg},
};
use std::{
    collections::HashSet,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, TryRecvError},
    },
    thread,
    time::Duration,
};

// Keep the link name for the UI, but deduplicate and run Git by physical path.
pub struct Repository {
    pub root: PathBuf,
    service: Option<PathBuf>,
}

impl Repository {
    fn resolve(project: &Path, service: Option<&Path>) -> Option<Self> {
        let root = match service {
            None => Git::enclosing(project).unwrap_or(project).to_owned(),
            Some(relative) => {
                if relative.as_os_str().is_empty()
                    || !relative
                        .components()
                        .all(|c| matches!(c, Component::Normal(_)))
                {
                    return None;
                }
                let path = project.join(relative).canonicalize().ok()?;
                if !path.is_dir() {
                    return None;
                }
                Git::enclosing(&path)?.to_owned()
            }
        };
        Some(Self {
            root,
            service: service.map(Path::to_owned),
        })
    }

    fn summary(&self, cancelled: &AtomicBool) -> Option<String> {
        if !self.root.join(".git").exists() {
            return Some("без Git".into());
        }
        let mut cmd = command();
        cmd.args(["-c", "core.fsmonitor=false"]).args(STATUS_ARGS);
        let mut job = Job::spawn(&mut cmd, Kind::Status(None), &self.root).ok()?;
        let mut git = Git::default();
        while !cancelled.load(Ordering::Relaxed) {
            match job.rx.recv_timeout(Duration::from_millis(40)) {
                Ok(Msg::Raw(data)) => git.raw = data,
                Ok(_) | Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => match job.finished().ok()? {
                    None => thread::sleep(Duration::from_millis(2)),
                    Some(0) if !git.raw.is_empty() => {
                        let files = git.read_status();
                        let count =
                            |group: Group| files.iter().filter(|f| group.includes(f)).count();
                        let conflicts = count(Group::Conflicts);
                        let warn = if conflicts == 0 {
                            String::new()
                        } else {
                            format!(" !{conflicts}")
                        };
                        return Some(format!(
                            "{} · +{} ~{} ?{}{warn}",
                            git.branch,
                            count(Group::Staged),
                            count(Group::Unstaged),
                            count(Group::Untracked)
                        ));
                    }
                    _ => return None,
                },
            }
        }
        None
    }
}

impl Git {
    pub fn for_repository(
        project: &Path,
        service: Option<&Path>,
        expected_root: &Path,
    ) -> io::Result<Self> {
        let repo = Repository::resolve(project, service)
            .filter(|repo| repo.root == expected_root)
            .ok_or_else(|| io::Error::other("Путь к репозиторию изменился · Space g r обновить"))?;
        Ok(Self {
            root: repo.root,
            service: repo.service,
            ..Self::default()
        })
    }

    pub fn label(&self) -> String {
        let name = self
            .service
            .as_deref()
            .or_else(|| self.root.file_name().map(Path::new))
            .unwrap_or(&self.root);
        if self.branch.is_empty() {
            name.display().to_string()
        } else {
            format!("{} · {}", name.display(), self.branch)
        }
    }
}

// One worker for the lifetime of the picker. Never recurse into linked trees.
fn scan(project: PathBuf, tx: mpsc::Sender<(Repository, String)>, cancelled: Arc<AtomicBool>) {
    let mut seen = HashSet::new();
    let mut report = |service: Option<&Path>| {
        let Some(repo) = Repository::resolve(&project, service) else {
            return;
        };
        if !seen.insert(repo.root.clone()) {
            return;
        }
        let summary = repo
            .summary(&cancelled)
            .unwrap_or_else(|| "статус недоступен".into());
        let name = match service {
            None => format!(
                "{} [проект]",
                repo.root.file_name().unwrap_or_default().to_string_lossy()
            ),
            Some(path) if project.join(path).is_symlink() => format!("{} ↗", path.display()),
            Some(path) => path.display().to_string(),
        };
        let _ = tx.send((repo, format!("{name} · {summary}")));
    };
    report(None);
    let mut stack = vec![project.clone()];
    while let Some(dir) = stack.pop() {
        if cancelled.load(Ordering::Relaxed) {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut dirs = Vec::new();
        for entry in entries.flatten() {
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            if explorer::excluded(&entry.file_name()) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() || kind.is_symlink() {
                dirs.push((entry.path(), kind.is_symlink()));
            }
        }
        dirs.sort_unstable();
        for (path, link) in dirs {
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            if link || path.join(".git").exists() {
                report(path.strip_prefix(&project).ok());
            }
            if !link {
                stack.push(path);
            }
        }
    }
}

pub struct Picker {
    pub repos: Vec<Repository>,
    rx: Receiver<(Repository, String)>,
    pub scanning: bool,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl App {
    fn check_repository_switch(&self) -> io::Result<()> {
        if self.git.refresh_diff
            || self
                .git
                .job
                .as_ref()
                .is_some_and(|j| !matches!(j.kind, Kind::Status(None)))
        {
            return Err(io::Error::other("Дождитесь завершения операции Git"));
        }
        Ok(())
    }

    pub fn pick_repository(&mut self) -> io::Result<()> {
        self.check_repository_switch()?;
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let project = self.tree.root.clone();
        thread::Builder::new().spawn(move || scan(project, tx, stop))?;
        let picker = Picker {
            repos: vec![],
            rx,
            scanning: true,
            cancelled,
        };
        self.ask(Ask::Repositories(picker), "Репозитории", vec![]);
        Ok(())
    }

    pub fn poll_repositories(&mut self) -> bool {
        let Some(Prompt {
            ask: Ask::Repositories(picker),
            items,
            ..
        }) = &mut self.prompt
        else {
            return false;
        };
        let mut changed = false;
        while picker.scanning {
            match picker.rx.try_recv() {
                Ok((repo, row)) => {
                    picker.repos.push(repo);
                    items.push(row);
                }
                Err(TryRecvError::Disconnected) => picker.scanning = false,
                Err(TryRecvError::Empty) => break,
            }
            changed = true;
        }
        changed
    }

    pub fn switch_repository(&mut self, repo: &Repository) -> io::Result<()> {
        self.check_repository_switch()?;
        let mut next = Git::for_repository(&self.tree.root, repo.service.as_deref(), &repo.root)?;
        if self.git.root != next.root || self.git.service != next.service {
            if next.root.join(".git").exists() {
                next.start(super::Action::Status)?;
            }
            if !self.git.commit_draft.is_empty() {
                self.git_drafts.insert(
                    self.git.root.clone(),
                    std::mem::take(&mut self.git.commit_draft),
                );
            }
            next.commit_draft = self.git_drafts.remove(&next.root).unwrap_or_default();
            self.git = next;
            self.restoring = Default::default();
            self.view = View::File;
        } else if self.git.job.is_none() && self.git.root.join(".git").exists() {
            self.git.start(super::Action::Status)?;
        }
        self.panel(Panel::Git, true);
        Ok(())
    }
}
