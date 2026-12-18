use crate::git::command;
use std::{
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, PartialEq, Eq)]
pub enum Version {
    Work,
    Index,
    Commit(String),
    Branch { reference: String, work: bool },
    Conflict,
}

#[derive(Clone)]
pub struct Source {
    pub path: PathBuf,
    pub version: Version,
    pub untracked: bool,
}

impl Source {
    pub fn update_untracked(&mut self, files: &[crate::git::File]) {
        self.untracked = matches!(
            self.version,
            Version::Work | Version::Branch { work: true, .. }
        ) && files
            .iter()
            .any(|f| f.path == self.path && f.status == "??");
    }

    pub fn command(&self) -> Command {
        let mut cmd = command();
        if let Version::Commit(id) = &self.version {
            cmd.args([
                "show",
                "--no-show-signature",
                "--format=",
                "--diff-merges=first-parent",
                id,
            ]);
        } else {
            cmd.arg("diff");
            if self.version == Version::Index {
                cmd.arg("--cached");
            }
            if self.untracked {
                cmd.arg("--no-index");
            } else if let Version::Branch { reference, work } = &self.version {
                cmd.arg(reference);
                if !work {
                    cmd.arg("HEAD");
                }
            }
        }
        cmd.args([
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--full-index",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--unified=3",
        ]);
        if self.version == Version::Conflict {
            for stage in [":2:", ":3:"] {
                let mut blob = std::ffi::OsString::from(stage);
                blob.push(&self.path);
                cmd.arg(blob);
            }
            cmd.arg("--");
            return cmd;
        }
        cmd.arg("--");
        if self.untracked {
            cmd.arg("/dev/null");
        }
        cmd.arg(&self.path);
        cmd
    }
    pub fn success(&self, code: i32) -> bool {
        code == 0 || (code == 1 && self.untracked)
    }
}

pub struct Row {
    pub left: Option<(usize, String)>,
    pub right: Option<(usize, String)>,
    pub changed: bool,
}
pub struct Hunk {
    pub start: usize,
    offset: usize,
}
pub struct Diff {
    pub source: Source,
    raw: Vec<u8>,
    pub rows: Vec<Row>,
    pub hunks: Vec<Hunk>,
    pub current: usize,
    pub top: usize,
    pub horizontal: usize,
    pub note: String,
    pub writable: bool,
    pub added: bool,
}

fn number(field: &str) -> Option<usize> {
    field.get(1..)?.split(',').next()?.parse().ok()
}

impl Diff {
    pub fn parse(source: Source, raw: Vec<u8>) -> io::Result<Self> {
        let mut rows: Vec<Row> = vec![];
        let mut hunks = vec![];
        let (mut left, mut right, mut offset, mut pair) = (0, 0, 0, 0);
        let mut writable = matches!(source.version, Version::Work | Version::Index);
        let mut note = String::new();
        let mut headers = 0;
        let mut added = false;
        for bytes in raw.split_inclusive(|&c| c == b'\n') {
            let start = offset;
            offset += bytes.len();
            let text = String::from_utf8_lossy(bytes);
            let line = text.trim_end_matches(['\n', '\r']);
            if line.starts_with("diff --git ") {
                headers += 1;
            }
            if line.starts_with("@@ ") {
                let mut fields = line.split_whitespace().skip(1);
                left = fields
                    .next()
                    .and_then(number)
                    .ok_or_else(|| io::Error::other("Некорректный diff"))?;
                right = fields
                    .next()
                    .and_then(number)
                    .ok_or_else(|| io::Error::other("Некорректный diff"))?;
                hunks.push(Hunk {
                    start: rows.len(),
                    offset: start,
                });
                rows.push(Row {
                    left: None,
                    right: None,
                    changed: false,
                });
                pair = rows.len();
            } else if hunks.is_empty() {
                added |= line.starts_with("new file mode ");
                if line.starts_with("Binary files") || line.starts_with("GIT binary patch") {
                    note = "Двоичный файл".into();
                } else if line.starts_with("old mode") || line.starts_with("new mode") {
                    writable = false;
                    note = "Изменились права файла".into();
                } else if line.ends_with(" 160000") || line.ends_with(" 120000") {
                    writable = false;
                }
            } else {
                let content = || line.get(1..).unwrap_or_default().to_owned();
                match bytes[0] {
                    b' ' => {
                        rows.push(Row {
                            left: Some((left, content())),
                            right: Some((right, content())),
                            changed: false,
                        });
                        left += 1;
                        right += 1;
                        pair = rows.len();
                    }
                    b'-' => {
                        rows.push(Row {
                            left: Some((left, content())),
                            right: None,
                            changed: true,
                        });
                        left += 1;
                    }
                    b'+' => {
                        if pair < rows.len() {
                            rows[pair].right = Some((right, content()))
                        } else {
                            rows.push(Row {
                                left: None,
                                right: Some((right, content())),
                                changed: true,
                            })
                        }
                        pair += 1;
                        right += 1;
                    }
                    b'\\' => (), // Git's missing-newline marker stays in the raw patch.
                    _ => writable = false,
                }
            }
            if rows.len() > 100_000 {
                return Err(io::Error::other("Diff больше 100 000 строк"));
            }
        }
        if headers != 1 || hunks.is_empty() {
            writable = false
        }
        if hunks.is_empty() && note.is_empty() {
            note = if raw.is_empty() {
                "Нет изменений"
            } else {
                "Нет текстовых фрагментов"
            }
            .into()
        }
        Ok(Self {
            source,
            raw,
            rows,
            hunks,
            current: 0,
            top: 0,
            horizontal: 0,
            note,
            writable,
            added,
        })
    }
    pub fn select(&mut self, n: usize) {
        self.current = n.min(self.hunks.len().saturating_sub(1));
        self.top = self.hunks.get(self.current).map_or(0, |h| h.start);
    }
    pub fn at(&self, row: usize) -> usize {
        self.hunks
            .partition_point(|h| h.start <= row)
            .saturating_sub(1)
    }
    pub fn apply(&self, root: &Path, discard: bool) -> io::Result<()> {
        if !self.writable {
            return Err(io::Error::other("Только просмотр"));
        }
        // Never reconstruct a patch from the rendered text: it may be clipped or lossy.
        let snapshot = self.source.command().current_dir(root).output()?;
        if !self.source.success(snapshot.status.code().unwrap_or(-1)) || snapshot.stdout != self.raw
        {
            return Err(io::Error::other("Diff устарел. Нажмите r для обновления"));
        }
        let start = self.hunks[self.current].offset;
        let end = self
            .hunks
            .get(self.current + 1)
            .map_or(self.raw.len(), |h| h.offset);
        let mut patch = tempfile::tempfile()?;
        patch.write_all(&self.raw[..self.hunks[0].offset])?;
        patch.write_all(&self.raw[start..end])?;
        patch.rewind()?;
        let mut cmd = command();
        cmd.current_dir(root).args(["apply", "--whitespace=nowarn"]);
        if !discard {
            cmd.arg("--cached");
        }
        if discard || self.source.version == Version::Index {
            cmd.arg("--reverse");
        }
        if discard && self.source.version == Version::Index {
            cmd.arg("--index");
        }
        let result = cmd.stdin(patch).output()?;
        if !result.status.success() {
            return Err(io::Error::other(
                String::from_utf8_lossy(&result.stderr).trim().to_owned(),
            ));
        }
        Ok(())
    }
}
