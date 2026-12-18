use super::{
    Action, File, command,
    operations::{Target, common_dir, short_ref},
    path,
};
use crate::{
    App, Key, View,
    diff::{Source, Version},
    review::History,
    runner::{Job, Kind},
};
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, Debug)]
pub enum Phase {
    Status,
    Files,
    Preview,
    Log(usize),
}

pub struct Change {
    pub path: PathBuf,
    pub status: char,
    pub predicted: bool,
    pub conflict: bool,
}

pub struct Comparison {
    pub reference: Option<String>,
    pub work: bool,
    pub files: Vec<Change>,
    pub selected: usize,
    pub log: Option<History>,
    pub preview: Option<usize>,
    // merge-tree writes result objects. Keep them out of the user's repository.
    scratch: Option<tempfile::TempDir>,
}

impl Comparison {
    pub fn new(reference: Option<String>, work: bool) -> Self {
        Self {
            reference,
            work,
            files: vec![],
            selected: 0,
            log: None,
            preview: None,
            scratch: None,
        }
    }

    pub fn first(&self, height: usize) -> usize {
        self.selected.saturating_sub(height.saturating_sub(1))
    }

    pub fn title(&self, branch: &str) -> String {
        match self.reference.as_deref() {
            None => format!("Конфликты · {branch} · {}", self.files.len()),
            Some(name) => {
                let mode = if self.work && self.log.is_none() {
                    " + на диске"
                } else {
                    ""
                };
                format!("{} ↔ {branch}{mode}", short_ref(name))
            }
        }
    }

    // With --no-renames each record is exactly status NUL path NUL.
    fn read_changes(&mut self, data: &[u8], files: &[File]) {
        let mut paths = BTreeMap::new();
        let mut fields = data.split(|b| *b == 0);
        while let (Some(status), Some(name)) = (fields.next(), fields.next()) {
            if let Some(&code) = status.first()
                && !name.is_empty()
            {
                paths.insert(path(name), code as char);
            }
        }
        if self.work {
            for f in files.iter().filter(|f| f.status == "??") {
                paths.entry(f.path.clone()).or_insert('?');
            }
        }
        self.files = paths
            .into_iter()
            .map(|(path, status)| Change {
                path,
                status,
                predicted: false,
                conflict: false,
            })
            .collect();
    }

    fn preview_command(&mut self, root: &Path) -> io::Result<Command> {
        let scratch = tempfile::tempdir()?;
        let mut cmd = command();
        let objects = common_dir(root)?.join("objects").canonicalize()?;
        cmd.env("GIT_OBJECT_DIRECTORY", scratch.path())
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects)
            .args([
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                "-z",
                "HEAD",
            ])
            .arg(self.reference.as_ref().unwrap());
        self.scratch = Some(scratch);
        Ok(cmd)
    }

    fn read_preview(&mut self, data: &[u8], code: i32) {
        self.scratch = None;
        let mut parts = data.split(|b| *b == 0);
        let tree = parts.next().unwrap_or_default();
        if !matches!(code, 0 | 1)
            || !matches!(tree.len(), 40 | 64)
            || !tree.iter().all(u8::is_ascii_hexdigit)
        {
            return;
        }
        let mut conflicts: std::collections::BTreeSet<_> =
            parts.take_while(|p| !p.is_empty()).map(path).collect();
        if code == 1 && conflicts.is_empty() {
            return;
        }
        self.preview = Some(conflicts.len());
        for change in &mut self.files {
            change.predicted = conflicts.remove(&change.path);
        }
        self.files.extend(conflicts.into_iter().map(|path| Change {
            path,
            status: '!',
            predicted: true,
            conflict: false,
        }));
        self.files.sort_by_key(|file| !file.predicted);
    }

    pub fn sync_conflicts(&mut self, status: &[File]) {
        if !status.iter().any(File::conflicted) && !self.files.iter().any(|f| f.conflict) {
            return;
        }
        let old = self
            .files
            .get(self.selected)
            .filter(|c| c.conflict)
            .map(|c| c.path.clone());
        self.files.retain(|f| f.status != 'U');
        let mut live: std::collections::BTreeSet<_> = status
            .iter()
            .filter(|f| f.conflicted())
            .map(|f| f.path.clone())
            .collect();
        for change in &mut self.files {
            change.conflict = live.remove(&change.path);
        }
        self.files.extend(live.into_iter().map(|path| Change {
            path,
            status: 'U',
            predicted: false,
            conflict: true,
        }));
        self.files
            .sort_by_key(|file| (!file.conflict, !file.predicted));
        self.selected = old
            .and_then(|path| self.files.iter().position(|f| f.conflict && f.path == path))
            .unwrap_or(0);
    }
}

impl App {
    pub fn compare(&mut self, reference: Option<String>, work: bool) -> io::Result<()> {
        self.check_git()?;
        self.git.start(Action::Compare(reference, work))
    }

    fn compare_job(&mut self, cmd: &mut Command, phase: Phase) -> io::Result<()> {
        self.check_git()?;
        self.git.raw.clear();
        self.git.job = Some(Job::spawn(cmd, Kind::Compare(phase), &self.git.root)?);
        Ok(())
    }

    pub fn comparison_result(&mut self, phase: Phase, code: i32) -> io::Result<()> {
        if !matches!(phase, Phase::Preview)
            && (code != 0 || matches!(phase, Phase::Status) && self.git.raw.is_empty())
        {
            self.git.comparing = None;
            return Err(io::Error::other(
                self.git
                    .log
                    .lines
                    .back()
                    .cloned()
                    .unwrap_or_else(|| format!("Сравнение Git · exit {code}")),
            ));
        }
        if let Phase::Log(page) = phase {
            if let Some(c) = &mut self.git.compare {
                c.log = Some(History::parse(&self.git.raw, page));
            }
            return Ok(());
        }
        let Some(mut c) = self.git.comparing.take() else {
            return Ok(());
        };
        match phase {
            Phase::Status => {
                self.git.status();
                if let Some(name) = &c.reference {
                    let mut cmd = command();
                    cmd.args([
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--no-renames",
                        "--name-status",
                        "-z",
                        name,
                    ]);
                    if !c.work {
                        cmd.arg("HEAD");
                    }
                    cmd.arg("--");
                    self.compare_job(&mut cmd, Phase::Files)?;
                    self.git.comparing = Some(c);
                    return Ok(());
                }
            }
            Phase::Files => {
                c.read_changes(&self.git.raw, &self.git.files);
                if self.git.progress.is_none()
                    && !self.git.files.iter().any(File::conflicted)
                    && let Ok(mut cmd) = c.preview_command(&self.git.root)
                {
                    self.compare_job(&mut cmd, Phase::Preview)?;
                    self.git.comparing = Some(c);
                    return Ok(());
                }
            }
            Phase::Preview => c.read_preview(&self.git.raw, code),
            Phase::Log(_) => unreachable!(),
        }
        c.sync_conflicts(&self.git.files);
        if let Some(prev) = &self.git.compare
            && prev.reference == c.reference
            && let Some(file) = prev.files.get(prev.selected)
            && let Some(i) = c.files.iter().position(|f| f.path == file.path)
        {
            c.selected = i;
        }
        let restored = self.restoring.compare.take();
        if let Some(saved) = &restored
            && let Some(path) = &saved.selected
            && let Some(i) = c.files.iter().position(|f| f.path == *path)
        {
            c.selected = i;
        }
        self.git.compare = Some(c);
        if restored.is_none() || self.restoring.active == Some(View::Compare) {
            self.restoring.active = None;
            self.show_review(View::Compare);
        }
        Ok(())
    }

    pub fn conflict_view(&mut self, path: &Path, key: Key) -> io::Result<()> {
        if !self.git.focus_conflict(path) {
            return Err(io::Error::other("Конфликт уже решён · r обновить"));
        }
        match key {
            Key::Ch('O' | 'T') => self.choose_conflict_file(key == Key::Ch('O')),
            Key::Ch('d') => self.inspect_conflict(),
            _ => self.open_conflict(),
        }
    }

    pub fn inspect_conflict(&mut self) -> io::Result<()> {
        let Some((super::Group::Conflicts, f)) = self.git.selected() else {
            return Err(io::Error::other("Выберите файл с конфликтом"));
        };
        let missing = match f.status.as_str() {
            "UU" | "AA" => None,
            "DU" | "UA" => Some("ours отсутствует"),
            "UD" | "AU" => Some("theirs отсутствует"),
            _ => Some("Обе версии отсутствуют"),
        };
        if let Some(side) = missing {
            return Err(io::Error::other(format!(
                "{side} · O ours · T theirs · o открыть файл"
            )));
        }
        self.git.start(Action::Inspect(Source {
            version: Version::Conflict,
            path: f.path.clone(),
            untracked: false,
        }))
    }

    pub fn merge_comparison(&mut self, reference: &str) -> io::Result<()> {
        if self.git.progress.is_some() || self.git.files.iter().any(File::conflicted) {
            return Err(io::Error::other(
                "Сначала решите текущие конфликты · Space g x",
            ));
        }
        self.select_git_target(Target::Merge, reference)
    }

    pub fn comparison_key(&mut self, key: Key, height: usize) -> io::Result<()> {
        use Key::*;
        let Some(c) = &mut self.git.compare else {
            return Ok(());
        };
        let key = match key {
            Mouse(x, 2, 0) if x < 9 => Esc,
            Mouse(x, 2, 0) if x < 24 => Tab,
            Mouse(x, 2, 0) if x < 37 => Ch('w'),
            Mouse(_, y, 0) if y >= 3 => {
                let row = c.first(height) + y - 3;
                if row >= c.files.len() {
                    return Ok(());
                }
                c.selected = row;
                Enter
            }
            other => other,
        };
        match key {
            Esc | Back | Left => self.close_review(),
            Ch('b') => self.git_targets(Target::Compare)?,
            Tab if c.reference.is_some() => self.git.start(Action::CompareLog(0))?,
            Ch('m') if c.reference.is_some() => {
                let name = c.reference.clone().unwrap();
                self.merge_comparison(&name)?;
            }
            Ch('w' | 'r') => {
                let name = c.reference.clone();
                let work = name.is_some() && (c.work ^ (key == Ch('w')));
                self.compare(name, work)?;
            }
            Enter | Right | Ch('o' | 'd' | 'O' | 'T') => {
                let Some(f) = c.files.get(c.selected) else {
                    return Ok(());
                };
                let path = f.path.clone();
                if f.conflict {
                    return self.conflict_view(
                        &path,
                        if matches!(key, Enter | Right) {
                            Ch('d')
                        } else {
                            key
                        },
                    );
                }
                if key == Ch('o') {
                    self.edit_git_file(path)?;
                } else if let Some(name) = &c.reference
                    && matches!(key, Enter | Right | Ch('d'))
                {
                    let source = Source {
                        path,
                        version: Version::Branch {
                            reference: name.clone(),
                            work: c.work,
                        },
                        untracked: f.status == '?',
                    };
                    self.git.start(Action::Inspect(source))?;
                }
            }
            _ => {
                let delta = match key {
                    Up | Ch('k') => -1,
                    Down | Ch('j') => 1,
                    Mouse(_, _, 64) => -3,
                    Mouse(_, _, 65) => 3,
                    PgUp => -(height as isize),
                    PgDn => height as isize,
                    Home => isize::MIN,
                    End | Ch('G') => isize::MAX,
                    _ => return Ok(()),
                };
                c.selected = c
                    .selected
                    .saturating_add_signed(delta)
                    .min(c.files.len().saturating_sub(1));
            }
        }
        Ok(())
    }
}
