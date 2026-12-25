use super::*;
use diff::{Source, Version};
use git::Action;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    File,
    Diff,
    History,
    Compare,
    Commit,
}

pub struct Commit {
    pub id: String,
    pub merge: bool,
    pub date: String,
    pub author: String,
    pub subject: String,
}

pub struct History {
    pub commits: Vec<Commit>,
    pub page: usize,
    pub more: bool,
    pub selected: usize,
    pub files: Option<Vec<PathBuf>>,
    pub file: usize,
}
impl History {
    pub fn parse(raw: &[u8], page: usize) -> Self {
        let mut fields = raw
            .split(|&b| b == 0)
            .map(|s| String::from_utf8_lossy(s).into_owned());
        let mut commits = vec![];
        while let (Some(id), Some(parents), Some(date), Some(author), Some(subject)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) {
            if id.len() >= 8 && id.bytes().all(|c| c.is_ascii_hexdigit()) {
                commits.push(Commit {
                    id,
                    merge: parents.contains(' '),
                    date,
                    author,
                    subject,
                });
            }
        }
        let more = commits.len() > 100;
        commits.truncate(100);
        Self {
            commits,
            page,
            more,
            selected: 0,
            file: 0,
            files: None,
        }
    }
    pub fn cursor(&self) -> usize {
        if self.files.is_some() {
            self.file
        } else {
            self.selected
        }
    }
    pub fn set(&mut self, n: usize) {
        if let Some(paths) = &self.files {
            self.file = n.min(paths.len().saturating_sub(1))
        } else {
            self.selected = n.min(self.commits.len().saturating_sub(1))
        }
    }
    pub fn first(&self, height: usize) -> usize {
        self.cursor().saturating_sub(height.saturating_sub(1))
    }
}

impl App {
    pub fn tab_labels(&self, full: bool) -> Vec<String> {
        let name = |path: &Path| {
            if full {
                path.strip_prefix(&self.tree.root)
                    .unwrap_or(path)
                    .display()
                    .to_string()
            } else {
                path.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            }
        };
        let mut labels: Vec<_> = self
            .tabs
            .iter()
            .map(|b| {
                let warning = if b.disk_warning().is_some() { "! " } else { "" };
                let dirty = if b.dirty() { "● " } else { "" };
                format!("{warning}{dirty}{}", name(&b.path))
            })
            .collect();
        if self.git.history.is_some() {
            labels.push(
                if full {
                    "История Git"
                } else {
                    "История"
                }
                .into(),
            );
        }
        if let Some(c) = &self.git.compare {
            labels.push(
                if c.reference.is_some() {
                    "Сравнение"
                } else {
                    "Конфликты"
                }
                .into(),
            );
        }
        if let Some(d) = &self.git.diff {
            labels.push(format!("Diff · {}", name(&d.source.path)));
        }
        if let Some(c) = &self.blame.card {
            labels.push(format!("Коммит · {}", &c.id[..8]));
        }
        labels
    }

    pub fn find_tab(&mut self) {
        let items = self.tab_labels(true);
        if items.is_empty() {
            self.message = "Нет открытых вкладок".into();
            return;
        }
        self.prefix.clear();
        self.completion = None;
        self.ask(
            Ask::Tabs {
                was_insert: self.insert,
            },
            "Вкладки",
            items,
        );
        self.prompt.as_mut().unwrap().index = self.view_index();
    }

    fn reviews(&self) -> impl Iterator<Item = View> + use<> {
        [
            self.git.history.as_ref().map(|_| View::History),
            self.git.compare.as_ref().map(|_| View::Compare),
            self.git.diff.as_ref().map(|_| View::Diff),
            self.blame.card.as_ref().map(|_| View::Commit),
        ]
        .into_iter()
        .flatten()
    }
    pub fn view_index(&self) -> usize {
        self.reviews()
            .position(|v| v == self.view)
            .map_or(self.tab, |i| self.tabs.len() + i)
    }
    pub fn select_view(&mut self, i: usize) {
        self.view = if i < self.tabs.len() {
            self.tab = i;
            View::File
        } else {
            self.reviews()
                .nth(i - self.tabs.len())
                .unwrap_or(View::File)
        };
        self.editor_focus()
    }
    pub fn cycle_view(&mut self, back: bool) {
        let n = self.tabs.len() + self.reviews().count();
        if n > 0 {
            self.select_view((self.view_index() + if back { n - 1 } else { 1 }) % n)
        }
    }
    pub fn show_review(&mut self, view: View) {
        self.view = view;
        self.panel = None;
        self.prefix.clear();
        self.editor_focus();
    }
    pub fn edit_git_file(&mut self, relative: PathBuf) -> io::Result<()> {
        let path = self.git.root.join(&relative);
        if !path.is_file() {
            return Err(io::Error::other(format!(
                "Нет файла в рабочей копии · {}",
                relative.display()
            )));
        }
        self.open(&path)
    }
    pub fn close_review(&mut self) {
        if self.view == View::Commit {
            if let Some(c) = self.blame.card.take()
                && let Some(i) = self.tabs.iter().position(|b| b.path == c.origin)
            {
                self.tab = i;
            }
            self.show_review(View::File);
            return;
        }
        let mut return_to_history = false;
        if self.view == View::Diff {
            if let Some(d) = self.git.diff.take() {
                if self.git.diff_from_compare && self.git.compare.is_some() {
                    self.show_review(View::Compare);
                    return;
                }
                return_to_history = matches!(d.source.version, Version::Commit(_))
            }
        } else if self.view == View::Compare {
            self.git.compare = None;
        } else {
            self.git.history = None;
        }
        self.view = View::File;
        if return_to_history && self.git.history.is_some() {
            self.show_review(View::History)
        } else {
            self.editor_focus();
            self.panel(Panel::Git, true)
        }
    }
    pub fn apply_hunk(&mut self, discard: bool) -> io::Result<()> {
        if !self.git.root.join(".git").exists() {
            return Err(io::Error::other(
                "Репозиторий недоступен · Space g r выбрать другой",
            ));
        }
        if self.git.job.is_some() {
            return Err(io::Error::other("Git занят"));
        }
        let Some(d) = &self.git.diff else {
            return Ok(());
        };
        let path = self.git.root.join(&d.source.path);
        if self.tabs.iter().any(|b| b.path == path && b.dirty()) {
            return Err(io::Error::other(
                "Сохраните файл и обновите diff клавишей r",
            ));
        }
        d.apply(&self.git.root, discard)?;
        if discard {
            self.reload()?;
        }
        self.refresh_diff()?;
        Ok(())
    }
    fn refresh_diff(&mut self) -> io::Result<()> {
        self.git.start(Action::Status)?;
        self.git.refresh_diff = true;
        Ok(())
    }
    pub fn active_diff(&self) -> Option<&diff::Diff> {
        match self.view {
            View::Commit => self.blame.card.as_ref()?.diff.as_ref(),
            View::Diff => self.git.diff.as_ref(),
            _ => None,
        }
    }
    pub(crate) fn diff_key(&mut self, key: Key, height: usize) -> io::Result<()> {
        use Key::*;
        let diff = if self.view == View::Commit {
            self.blame.card.as_mut().and_then(|c| c.diff.as_mut())
        } else {
            self.git.diff.as_mut()
        };
        let Some(d) = diff else { return Ok(()) };
        if let Mouse(_, y, 0) = key
            && y >= 3
        {
            let row = d.top + y - 3;
            if row < d.rows.len() {
                d.current = d.at(row)
            }
            return Ok(());
        }
        let key = match key {
            Mouse(x, 2, 0) if x < 12 && d.source.version == Version::Conflict => Enter,
            Mouse(x, 2, 0) if x < 24 && d.source.version == Version::Conflict => {
                Ch(if x < 18 { 'O' } else { 'T' })
            }
            Mouse(x, 2, 0) if x < 12 && matches!(d.source.version, Version::Branch { .. }) => {
                Ch('m')
            }
            Mouse(x, 2, 0) if x < 12 => Ch('s'),
            Mouse(x, 2, 0) if x < 24 => Ch('x'),
            Mouse(x, 2, 0) if x < 30 => Ch('['),
            Mouse(x, 2, 0) if x < 36 => Ch(']'),
            other => other,
        };
        match key {
            Enter | Ch('o' | 'O' | 'T') if d.source.version == Version::Conflict => {
                let path = d.source.path.clone();
                self.conflict_view(&path, key)?;
            }
            Ch('m') => {
                if let Version::Branch { reference, .. } = &d.source.version {
                    let name = reference.clone();
                    self.merge_comparison(&name)?;
                }
            }
            Ch('o') if self.view != View::Commit => {
                let path = d.source.path.clone();
                self.edit_git_file(path)?;
            }
            Ch('a' | 's' | 'u') if d.writable => {
                if key == Ch('u') && d.source.version != Version::Index
                    || key == Ch('a') && d.source.version == Version::Index
                {
                    return Ok(());
                }
                self.apply_hunk(false)?
            }
            Ch('x') | Delete if d.writable => {
                if self.git.job.is_some() {
                    return Err(io::Error::other("Git занят"));
                }
                let label = if d.added {
                    "Удалить добавленный файл с диска? [y/N]".into()
                } else if d.source.version == Version::Index {
                    format!(
                        "Откатить фрагмент {} в индексе и файле? [y/N]",
                        d.current + 1
                    )
                } else {
                    format!("Откатить фрагмент {} на диске? [y/N]", d.current + 1)
                };
                self.ask(Ask::Discard, &label, vec![])
            }
            Ch('r') if self.view != View::Commit => self.refresh_diff()?,
            Ch('[' | 'p') => d.select(d.current.saturating_sub(1)),
            Ch(']' | 'n') => d.select(d.current + 1),
            Right | Ch('l') => d.horizontal += 8,
            Left | Ch('h') => d.horizontal = d.horizontal.saturating_sub(8),
            _ => {
                let delta = match key {
                    Up | Ch('k') => -1,
                    Down | Ch('j') => 1,
                    Mouse(_, _, 64) => -3,
                    Mouse(_, _, 65) => 3,
                    PgUp => -(height as isize),
                    PgDn => height as isize,
                    _ => return Ok(()),
                };
                d.top = d
                    .top
                    .saturating_add_signed(delta)
                    .min(d.rows.len().saturating_sub(1));
                d.current = d.at(d.top)
            }
        }
        Ok(())
    }
    fn history_key(&mut self, key: Key, height: usize) -> io::Result<()> {
        use Key::*;
        if self
            .git
            .job
            .as_ref()
            .is_some_and(|job| matches!(job.kind, runner::Kind::Files(_)))
        {
            return Ok(());
        }
        let comparing = self.view == View::Compare;
        let load_page = if comparing {
            Action::CompareLog
        } else {
            Action::History
        };
        if comparing && key == Tab {
            if let Some(c) = &mut self.git.compare {
                c.log = None;
            }
            return Ok(());
        }
        let history = if comparing {
            self.git.compare.as_mut().and_then(|c| c.log.as_mut())
        } else {
            self.git.history.as_mut()
        };
        let Some(h) = history else {
            return Ok(());
        };
        let key = match key {
            Mouse(_, y, 0) if y >= 3 => {
                let idx = h.first(height) + y - 3;
                h.set(idx);
                if h.cursor() != idx {
                    return Ok(());
                }
                Enter
            }
            Mouse(x, 2, 0) if x < 9 => Back,
            Mouse(x, 2, 0) if x < 17 => Ch('['),
            Mouse(x, 2, 0) if x < 25 => Ch(']'),
            other => other,
        };
        match key {
            Ch('o') => {
                if let Some(path) = h
                    .files
                    .as_ref()
                    .and_then(|files| files.get(h.file))
                    .cloned()
                {
                    self.edit_git_file(path)?;
                }
            }
            Back | Left | Esc if h.files.is_some() => h.files = None,
            Back | Esc if comparing => self.git.compare.as_mut().unwrap().log = None,
            Back | Esc => self.close_review(),
            Ch('p' | 's' | 'v' | 'b') if comparing => (),
            Ch('b') if h.files.is_none() => self.git_targets(git::operations::Target::History)?,
            Ch(c @ ('p' | 's' | 'v')) if h.files.is_none() => self.history_operation(c)?,
            Ch('r') => self.git.start(load_page(0))?,
            Ch(']') if h.more && h.files.is_none() => {
                let page = h.page + 1;
                self.git.start(load_page(page))?
            }
            Ch('[') if h.page > 0 && h.files.is_none() => {
                let page = h.page - 1;
                self.git.start(load_page(page))?
            }
            Enter | Right => {
                let Some(commit) = h.commits.get(h.selected) else {
                    return Ok(());
                };
                let id = commit.id.clone();
                if let Some(files) = &h.files {
                    if let Some(path) = files.get(h.file).cloned() {
                        self.git.start(Action::Inspect(Source {
                            path,
                            version: Version::Commit(id),
                            untracked: false,
                        }))?
                    }
                } else {
                    self.git.start(Action::Files(id, comparing))?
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
                    _ => return Ok(()),
                };
                h.set(h.cursor().saturating_add_signed(delta))
            }
        }
        Ok(())
    }
    pub fn review_key(&mut self, key: Key) -> io::Result<()> {
        let height = self.layout().1.saturating_sub(3);
        match (self.view, key) {
            (_, Key::Ch('q')) | (View::Diff, Key::Esc | Key::Back) => self.close_review(),
            (View::Compare, key) if self.git.compare.as_ref().is_some_and(|c| c.log.is_some()) => {
                self.history_key(key, height)?
            }
            (View::Compare, key) => self.comparison_key(key, height)?,
            (View::History, key) => self.history_key(key, height)?,
            (View::Commit, key) => self.card_key(key)?,
            (View::Diff, key) => self.diff_key(key, height)?,
            _ => (),
        }
        Ok(())
    }
}
