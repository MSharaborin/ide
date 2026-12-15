mod tree;
use crate::runner::{Job, Kind, Log};
use crate::{
    diff::{Diff, Source, Version},
    review::History,
};
use std::{
    ffi::OsStr,
    io::{self, BufWriter, Seek, Write},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
};
pub use tree::{Entry, Group};

pub struct File {
    pub status: String,
    pub path: PathBuf,
    pub old: Option<PathBuf>,
}
impl File {
    pub fn staged(&self) -> bool {
        !self.status.starts_with([' ', '?'])
            && !self.status.contains('U')
            && !matches!(self.status.as_str(), "AA" | "DD")
    }
    pub fn name(&self) -> String {
        if let Some(old) = &self.old {
            format!("{} → {}", old.display(), self.path.display())
        } else {
            self.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        }
    }
}
#[derive(Default)]
pub struct Git {
    pub branch: String,
    pub upstream: bool,
    pub unborn: bool,
    pub files: Vec<File>,
    pub changes: tree::Changes,
    pub log: Log,
    pub job: Option<Job>,
    pub raw: Vec<u8>,
    pub root: PathBuf,
    pub diff: Option<Diff>,
    pub history: Option<History>,
    pub pending: Option<Source>,
    pub refresh_diff: bool,
}
pub enum Action {
    Status,
    Toggle,
    Stage,
    Unstage,
    Diff(bool),
    Inspect(Source),
    History(usize),
    Files(String),
    Commit(String),
    Push,
    Pull,
    Branches,
    Switch(String),
    Create(String),
}
pub fn path(b: &[u8]) -> PathBuf {
    OsStr::from_bytes(b).into()
}
pub fn command() -> Command {
    let mut cmd = Command::new("git");
    cmd.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_LITERAL_PATHSPECS", "1")
        .env("GIT_EDITOR", "true")
        .env("LC_ALL", "C")
        .args(["--no-pager", "-c", "color.ui=false"]);
    cmd
}
impl Git {
    pub fn new(dir: &Path) -> Self {
        let root = dir
            .ancestors()
            .find(|p| p.join(".git").exists())
            .unwrap_or(dir);
        Self {
            root: root.into(),
            ..Self::default()
        }
    }
    pub fn status(&mut self) {
        let mut files = Vec::new();
        let mut fields = self.raw.split(|&b| b == 0);
        if let Some(head) = fields.next() {
            let line = String::from_utf8_lossy(head);
            self.unborn = line.starts_with("## No commits yet on ")
                || line.starts_with("## Initial commit on ");
            let name = line
                .trim_start_matches("## ")
                .trim_start_matches("No commits yet on ")
                .trim_start_matches("Initial commit on ");
            self.upstream = name.contains("...");
            self.branch = name.split("...").next().unwrap_or("").into();
        }
        while let Some(field) = fields.next() {
            if field.len() < 4 {
                continue;
            }
            let status = String::from_utf8_lossy(&field[..2]).into_owned();
            let old = if status.contains(['R', 'C']) {
                fields.next().map(path)
            } else {
                None
            };
            files.push(File {
                status,
                path: path(&field[3..]),
                old,
            })
        }
        self.replace_files(files);
    }
    pub fn start(&mut self, a: Action) -> io::Result<()> {
        use Action::*;
        if self.job.is_some() {
            return Err(io::Error::other("Git занят"));
        }
        let mut cmd = command();
        let mut kind = Kind::Git;
        match a {
            Status => {
                kind = Kind::Status;
                cmd.args([
                    "--no-optional-locks",
                    "status",
                    "--porcelain=v1",
                    "-zb",
                    "-uall",
                ]);
            }
            Branches => {
                kind = Kind::Branches;
                cmd.args(["branch", "--format=%(refname:short)"]);
            }
            History(page) => {
                kind = Kind::History(page);
                cmd.args([
                    "log",
                    "-z",
                    "--format=%H%x00%as%x00%an%x00%s",
                    "--no-show-signature",
                    "-n101",
                    &format!("--skip={}", page * 100),
                ]);
            }
            Files(id) => {
                kind = Kind::Files;
                cmd.args([
                    "show",
                    "--no-show-signature",
                    "--format=",
                    "--diff-merges=first-parent",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    &id,
                ]);
            }
            Diff(staged) => {
                let (_, entry) = self
                    .selected()
                    .ok_or_else(|| io::Error::other("Выберите файл"))?;
                let source = Source {
                    path: entry.path.clone(),
                    version: if staged {
                        Version::Index
                    } else {
                        Version::Work
                    },
                    untracked: !staged && entry.status == "??",
                };
                return self.start(Inspect(source));
            }
            Inspect(source) => {
                kind = Kind::Diff;
                cmd = source.command();
                self.pending = Some(source);
            }
            Toggle | Stage | Unstage => {
                let (group, files) = self
                    .index_targets()
                    .filter(|(_, files)| !files.is_empty())
                    .ok_or_else(|| io::Error::other("Нет файлов для обработки"))?;
                let stage = group != Group::Staged;
                if matches!(a, Stage) && !stage {
                    return Err(io::Error::other("Уже в Staged · u снять с подготовки"));
                }
                if matches!(a, Unstage) && stage {
                    return Err(io::Error::other("Снять с подготовки можно в Staged"));
                }
                kind = Kind::Index {
                    stage,
                    count: files.len(),
                };
                if stage {
                    cmd.arg("add");
                    if group == Group::Unstaged {
                        cmd.arg("--update");
                    }
                } else {
                    // Path-limited reset only touches the index, even before the first commit.
                    cmd.args(["reset", "-q"]);
                }
                // Avoid ARG_MAX and preserve literal paths, including newlines and non-UTF8.
                let mut paths = BufWriter::new(tempfile::tempfile()?);
                for file in files {
                    paths.write_all(file.path.as_os_str().as_bytes())?;
                    paths.write_all(&[0])?;
                    let rename = if stage {
                        file.status.ends_with('R')
                    } else {
                        file.status.starts_with('R')
                    };
                    if rename && let Some(old) = &file.old {
                        paths.write_all(old.as_os_str().as_bytes())?;
                        paths.write_all(&[0])?;
                    }
                }
                paths.rewind()?;
                cmd.args(["--pathspec-from-file=-", "--pathspec-file-nul"])
                    .stdin(paths.into_inner()?);
            }
            Commit(message) => {
                cmd.args(["commit", "-m", &message]);
            }
            Push => {
                if self.upstream {
                    cmd.arg("push");
                } else {
                    cmd.args(["push", "-u", "origin", "HEAD"]);
                }
            }
            Pull => {
                cmd.args(["pull", "--ff-only"]);
            }
            Switch(name) => {
                cmd.args(["switch", "--", &name]);
            }
            Create(name) => {
                cmd.args(["switch", "-c", &name]);
            }
        }
        self.raw.clear();
        if !matches!(kind, Kind::Status) {
            self.log = Log::default()
        }
        self.job = Some(Job::spawn(&mut cmd, kind, &self.root)?);
        Ok(())
    }
}
