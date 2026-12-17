pub mod repositories;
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

const STATUS_ARGS: [&str; 5] = [
    "--no-optional-locks",
    "status",
    "--porcelain=v1",
    "-zb",
    "-uall",
];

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
pub struct SyncStatus {
    pub label: &'static str,
    pub exit: Option<i32>,
}

#[derive(Default)]
pub struct Git {
    pub branch: String,
    pub upstream: bool,
    pub unborn: bool,
    pub files: Vec<File>,
    unstaged: Vec<usize>,
    pub changes: tree::Changes,
    pub commit_draft: String,
    pub sync: Option<SyncStatus>,
    pub log: Log,
    pub job: Option<Job>,
    pub status_pending: bool,
    pub raw: Vec<u8>,
    pub root: PathBuf,
    // Project-relative entry point. Git commands always use the physical root.
    pub service: Option<PathBuf>,
    pub diff: Option<Diff>,
    pub history: Option<History>,
    pub pending: Option<Source>,
    pub refresh_diff: bool,
}
pub enum Action {
    Init,
    AddOrigin(String),
    Status,
    Toggle,
    Stage,
    Unstage,
    Diff(bool),
    Inspect(Source),
    History(usize),
    Files(String),
    Commit(String),
    Fetch,
    Push,
    Pull,
    Branches,
    Switch(String),
    Create(String),
}
// Accept clone URLs and SSH's user@host:path syntax, not shell commands or
// external remote helpers. Avoid saving embedded HTTPS credentials in .git/config.
pub fn valid_origin(url: &str) -> bool {
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    if let Some((scheme, rest)) = url.split_once("://") {
        let Some((host, path)) = rest.split_once('/') else {
            return false;
        };
        return !path.is_empty()
            && match scheme {
                "https" | "http" | "git" => !host.is_empty() && !host.contains('@'),
                "ssh" => !host.is_empty() && !host.ends_with('@'),
                "file" => host.is_empty() || host == "localhost",
                _ => false,
            };
    }
    url.split_once(':').is_some_and(|(host, path)| {
        !host.is_empty()
            && !host.starts_with('-')
            && !host.contains('/')
            && !host.ends_with('@')
            && !path.is_empty()
            && !path.starts_with(':')
    })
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
    fn enclosing(dir: &Path) -> Option<&Path> {
        dir.ancestors().find(|p| p.join(".git").exists())
    }

    pub fn new(dir: &Path) -> Self {
        let root = Self::enclosing(dir).unwrap_or(dir);
        Self {
            root: root.into(),
            ..Self::default()
        }
    }
    fn read_status(&mut self) -> Vec<File> {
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
        files
    }
    pub fn status(&mut self) {
        let files = self.read_status();
        self.replace_files(files);
    }
    pub fn start(&mut self, a: Action) -> io::Result<()> {
        use Action::*;
        // These operations refresh status themselves when done.
        if matches!(a, Init | AddOrigin(_) | Commit(_))
            && !self.refresh_diff
            && self
                .job
                .as_ref()
                .is_some_and(|job| matches!(job.kind, Kind::Status))
        {
            self.job = None;
        }
        if self.job.is_some() {
            return Err(io::Error::other("Git занят"));
        }
        // A removed submodule must never make Git fall back to its parent.
        if self.service.is_some() && !self.root.join(".git").exists() {
            return Err(io::Error::other(
                "Репозиторий недоступен · Space g r выбрать другой",
            ));
        }
        let mut cmd = command();
        let mut kind = Kind::Git;
        let mut sync_label = None;
        match a {
            Init if self.root.join(".git").exists() => {
                kind = Kind::Remotes;
                cmd.arg("remote");
            }
            Init => {
                kind = Kind::GitInit;
                cmd.args(["init", "-b", "main"]);
            }
            AddOrigin(url) => {
                if !valid_origin(&url) {
                    return Err(io::Error::other("Нужна ссылка HTTPS или SSH без пароля"));
                }
                kind = Kind::AddOrigin;
                cmd.args(["remote", "add", "origin", &url]);
            }
            Status => {
                self.status_pending = false;
                kind = Kind::Status;
                cmd.args(STATUS_ARGS);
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
                kind = Kind::Commit;
                cmd.args(["commit", "-m", &message]);
            }
            Fetch => {
                kind = Kind::Fetch;
                sync_label = Some("f  Fetch");
                cmd.args(["fetch", "origin"]);
            }
            Push => {
                sync_label = Some("P  Push");
                if self.upstream {
                    cmd.arg("push");
                } else {
                    cmd.args(["push", "-u", "origin", "HEAD"]);
                }
            }
            Pull => {
                sync_label = Some("p  Pull");
                cmd.args(["pull", "--ff-only"]);
            }
            Switch(name) => {
                cmd.args(["switch", "--", &name]);
            }
            Create(name) => {
                cmd.args(["switch", "-c", &name]);
            }
        }
        let job = Job::spawn(&mut cmd, kind, &self.root)?;
        self.raw.clear();
        // A background status refresh preserves both the log and its heading.
        if !matches!(kind, Kind::Status) {
            self.log = Log::default();
            self.sync = sync_label.map(|label| SyncStatus { label, exit: None });
        }
        self.job = Some(job);
        Ok(())
    }
}
