use super::{Line, Read, command, path};
use crate::{
    App, Ask, Key,
    diff::{Diff, Source, Version},
};
use std::{
    io,
    path::{Path, PathBuf},
};

pub struct File {
    pub path: PathBuf,
    pub status: char,
    pub stats: String,
}

pub struct Card {
    root: PathBuf,
    pub origin: PathBuf,
    original_path: PathBuf,
    original_line: usize,
    pub id: String,
    pub author: String,
    pub date: String,
    pub message: String,
    pub branches: Vec<String>,
    pub files: Vec<File>,
    pub selected: usize,
    pub diff: Option<Diff>,
    pub error: String,
    details: Option<Read>,
    refs: Option<Read>,
    patch: Option<Read>,
}

fn files(data: &[u8]) -> io::Result<Vec<File>> {
    // With --no-renames, --raw and --numstat each emit one entry per path,
    // in the same order. Only the first two tabs delimit a numstat record.
    let mut fields = data.split(|b| *b == 0).filter(|s| !s.is_empty()).peekable();
    let mut out = vec![];
    let invalid = || io::Error::other("Некорректный список файлов коммита");
    while let Some(header) = fields.next_if(|s| s.trim_ascii_start().starts_with(b":")) {
        let status = *header.last().ok_or_else(invalid)? as char;
        out.push(File {
            path: path(fields.next().ok_or_else(invalid)?),
            status,
            stats: String::new(),
        });
    }
    for file in &mut out {
        let mut fields = fields
            .next()
            .ok_or_else(invalid)?
            .splitn(3, |b| *b == b'\t');
        let added = fields.next().ok_or_else(invalid)?;
        let deleted = fields.next().ok_or_else(invalid)?;
        if path(fields.next().ok_or_else(invalid)?) != file.path {
            return Err(invalid());
        }
        file.stats = if added == b"-" {
            "binary".into()
        } else {
            format!(
                "+{}  -{}",
                String::from_utf8_lossy(added),
                String::from_utf8_lossy(deleted)
            )
        };
    }
    Ok(out)
}

impl Card {
    pub(super) fn new(root: &Path, origin: &Path, line: &Line) -> io::Result<Self> {
        let mut cmd = command();
        cmd.args([
            "show",
            "--no-show-signature",
            "--format=%ai%x00%B%x00",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--diff-merges=first-parent",
            "--raw",
            "--numstat",
            "-z",
            &line.id,
            "--",
        ]);
        let details = Read::start(root, &mut cmd, None)?;
        let mut cmd = command();
        cmd.args([
            "for-each-ref",
            "--contains",
            &line.id,
            "--format=%(refname)%09%(symref)",
            "refs/heads",
            "refs/remotes",
        ]);
        let refs = Read::start(root, &mut cmd, None)?;
        Ok(Self {
            root: root.into(),
            origin: origin.into(),
            original_path: line.path.clone(),
            original_line: line.original,
            id: line.id.clone(),
            author: line.author.clone(),
            date: line.date.clone(),
            message: line.summary.clone(),
            files: vec![],
            selected: 0,
            branches: vec![],
            diff: None,
            error: String::new(),
            details: Some(details),
            refs: Some(refs),
            patch: None,
        })
    }

    pub fn running(&self) -> bool {
        self.details.is_some() || self.refs.is_some() || self.patch.is_some()
    }

    pub fn branches_pending(&self) -> bool {
        self.refs.is_some()
    }

    fn details(&mut self, data: Vec<u8>) -> io::Result<()> {
        let mut parts = data.splitn(3, |b| *b == 0);
        let invalid = || io::Error::other("Нет данных коммита");
        self.date = String::from_utf8_lossy(parts.next().ok_or_else(invalid)?).into_owned();
        self.message = String::from_utf8_lossy(parts.next().ok_or_else(invalid)?)
            .trim_end()
            .into();
        self.files = files(parts.next().ok_or_else(invalid)?)?;
        self.selected = self
            .files
            .iter()
            .position(|f| f.path == self.original_path)
            .unwrap_or(0);
        Ok(())
    }

    fn source(&self) -> Source {
        Source {
            path: self.files[self.selected].path.clone(),
            version: Version::Commit(self.id.clone()),
            untracked: false,
        }
    }

    fn load_diff(&mut self, data: Vec<u8>) -> io::Result<()> {
        let mut diff = Diff::parse(self.source(), data)?;
        // Blame reports the line and filename in that commit, before later moves.
        if diff.source.path == self.original_path
            && let Some(row) = diff.rows.iter().position(|r| {
                r.right
                    .as_ref()
                    .is_some_and(|(n, _)| *n == self.original_line)
            })
        {
            diff.select(diff.at(row));
            diff.top = diff.top.max(row.saturating_sub(2));
        }
        self.diff = Some(diff);
        Ok(())
    }

    pub(super) fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(result) = Read::poll(&mut self.details) {
            if let Err(e) = result.and_then(|data| self.details(data)) {
                self.error = e.to_string();
            }
            changed = true;
        }
        if let Some(result) = Read::poll(&mut self.refs) {
            match result {
                Ok(data) => {
                    self.branches = String::from_utf8_lossy(&data)
                        .lines()
                        .filter_map(|line| line.strip_suffix('\t'))
                        .filter_map(|name| {
                            name.strip_prefix("refs/heads/")
                                .map(str::to_owned)
                                .or_else(|| {
                                    name.strip_prefix("refs/remotes/").map(|s| format!("↗ {s}"))
                                })
                        })
                        .collect()
                }
                Err(e) => self.error = e.to_string(),
            }
            changed = true;
        }
        if let Some(result) = Read::poll(&mut self.patch) {
            if let Err(e) = result.and_then(|data| self.load_diff(data)) {
                self.error = e.to_string();
            }
            changed = true;
        }
        changed
    }

    // Leave at least one file visible in a short terminal.
    pub fn list_top(&self, bottom: usize) -> usize {
        let lines = self.message.lines().count().clamp(1, 3);
        (6 + lines).min(bottom.saturating_sub(1))
    }

    pub fn first(&self, bottom: usize) -> usize {
        (self.selected + 1).saturating_sub(bottom - self.list_top(bottom))
    }
}

impl App {
    pub fn card_key(&mut self, key: Key) -> io::Result<()> {
        use Key::*;
        let bottom = self.layout().1;
        let Some(card) = &mut self.blame.card else {
            return Ok(());
        };
        match key {
            Esc | Back | Mouse(0..=8, 2, 0) => {
                if card.patch.take().is_none() && card.diff.take().is_none() {
                    self.close_review();
                }
            }
            _ if card.diff.is_some() => return self.diff_key(key, bottom.saturating_sub(3)),
            Ch('b') | Mouse(_, 4, 0) => {
                if !card.branches.is_empty() {
                    let names = card.branches.clone();
                    self.ask(Ask::CommitBranches, "Ветки с коммитом", names);
                } else {
                    self.message = if card.branches_pending() {
                        "Загрузка веток…"
                    } else {
                        "Нет веток с этим коммитом"
                    }
                    .into();
                }
            }
            _ if card.files.is_empty() || card.patch.is_some() => (),
            Enter | Right => {
                card.error.clear();
                card.patch = Some(Read::start(&card.root, &mut card.source().command(), None)?);
            }
            Mouse(_, y, 0) if y >= card.list_top(bottom) => {
                let index = card.first(bottom) + y - card.list_top(bottom);
                if index < card.files.len() {
                    card.selected = index;
                    return self.card_key(Enter);
                }
            }
            _ => {
                let height = (bottom - card.list_top(bottom)) as isize;
                let delta = match key {
                    Ch('k') | Up => -1,
                    Ch('j') | Down => 1,
                    Mouse(_, _, 64) => -3,
                    Mouse(_, _, 65) => 3,
                    PgUp => -height,
                    PgDn => height,
                    Home => -(card.selected as isize),
                    End | Ch('G') => card.files.len() as isize,
                    _ => return Ok(()),
                };
                card.selected = card
                    .selected
                    .saturating_add_signed(delta)
                    .min(card.files.len() - 1);
            }
        }
        Ok(())
    }
}
