mod card;
pub use card::Card;

use super::{Git, command, path};
use crate::{
    App, Buffer, Focus, Panel, View,
    runner::{Job, Kind, Msg},
};
use std::{
    fs, io,
    ops::Range,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant, SystemTime},
};

// Reads here never take ownership of the Git panel's repository, job or log.
struct Read {
    job: Job,
    data: Vec<u8>,
    error: String,
}

impl Read {
    fn start(root: &Path, cmd: &mut Command, input: Option<String>) -> io::Result<Self> {
        cmd.env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_OPTIONAL_LOCKS", "0");
        let kind = if input.is_some() {
            Kind::Blame
        } else {
            Kind::Diff
        };
        let mut job = Job::spawn(cmd, kind, root)?;
        if let Some(text) = input {
            job.write_contents(text);
        }
        Ok(Self {
            job,
            data: vec![],
            error: String::new(),
        })
    }

    fn poll(read: &mut Option<Self>) -> Option<io::Result<Vec<u8>>> {
        let task = read.as_mut()?;
        loop {
            match task.job.rx.try_recv() {
                Ok(Msg::Raw(data)) => task.data = data,
                Ok(Msg::Error(err) | Msg::Line(err)) => task.error = err,
                Ok(_) => (),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        let status = task.job.finished().transpose()?;
        let task = read.take().unwrap();
        Some(status.and_then(|code| {
            if code == 0 && (task.error.is_empty() || !task.data.is_empty()) {
                Ok(task.data)
            } else if task.error.is_empty() {
                Err(io::Error::other(format!("Git · exit {code}")))
            } else {
                Err(io::Error::other(task.error))
            }
        }))
    }
}

pub struct Line {
    pub id: String,
    pub author: String,
    pub date: String,
    pub summary: String,
    original: usize,
    path: PathBuf,
}

impl Line {
    pub fn committed(&self) -> bool {
        !self.id.bytes().all(|b| b == b'0')
    }
}

// Use the author's calendar day, including timezones that cross midnight.
fn date(timestamp: i64, zone: &str) -> String {
    let z = zone.parse::<i64>().unwrap_or(0).clamp(-1400, 1400);
    let time = timestamp.saturating_add((z / 100 * 60 + z % 100) * 60);
    let mut tm = std::mem::MaybeUninit::uninit();
    // SAFETY: gmtime_r writes a complete tm on success, without using shared storage.
    let tm = unsafe {
        if libc::gmtime_r(&time, tm.as_mut_ptr()).is_null() {
            return String::new();
        }
        tm.assume_init()
    };
    format!(
        "{:02}.{:02}.{}",
        tm.tm_mday,
        tm.tm_mon + 1,
        i64::from(tm.tm_year) + 1900
    )
}

// Even with core.quotePath=false Git C-quotes tabs, quotes and backslashes.
fn filename(raw: &[u8]) -> PathBuf {
    let Some(quoted) = raw.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")) else {
        return path(raw);
    };
    let mut bytes = quoted.iter().copied();
    let mut name = Vec::new();
    while let Some(c) = bytes.next() {
        name.push(if c == b'\\' {
            match bytes.next() {
                Some(b't') => b'\t',
                Some(b'n') => b'\n',
                Some(b'r') => b'\r',
                Some(b'a') => 7,
                Some(b'b') => 8,
                Some(b'v') => 11,
                Some(b'f') => 12,
                Some(c @ b'0'..=b'3') => {
                    let one = bytes.next().unwrap_or(b'0');
                    let two = bytes.next().unwrap_or(b'0');
                    ((c & 3) << 6) | ((one & 7) << 3) | (two & 7)
                }
                Some(c) => c,
                None => break,
            }
        } else {
            c
        });
    }
    path(&name)
}

fn parse(data: &[u8], range: &Range<usize>) -> io::Result<Vec<Line>> {
    let mut rows = Vec::new();
    let mut lines = data.split(|b| *b == b'\n');
    let invalid = || io::Error::other("Некорректный ответ git blame");
    for row in range.clone() {
        let header =
            std::str::from_utf8(lines.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
        let mut fields = header.split_ascii_whitespace();
        let id = fields.next().ok_or_else(invalid)?;
        let original = fields
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(invalid)?;
        if !matches!(id.len(), 40 | 64)
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || fields.next().and_then(|s| s.parse().ok()) != Some(row + 1)
        {
            return Err(invalid());
        }
        let mut line = Line {
            id: id.into(),
            original,
            author: String::new(),
            date: String::new(),
            summary: String::new(),
            path: PathBuf::new(),
        };
        let mut timestamp = 0;
        for field in lines.by_ref() {
            if field.starts_with(b"\t") {
                break;
            }
            let Some(sep) = field.iter().position(|b| *b == b' ') else {
                continue;
            };
            let value = &field[sep + 1..];
            let text = || String::from_utf8_lossy(value);
            match &field[..sep] {
                b"author" => line.author = text().into_owned(),
                b"author-time" => timestamp = text().parse().unwrap_or(0),
                b"author-tz" => line.date = date(timestamp, &text()),
                b"summary" => line.summary = text().into_owned(),
                b"filename" => line.path = filename(value),
                _ => (),
            }
        }
        if line.path.as_os_str().is_empty() {
            return Err(invalid());
        }
        rows.push(line);
    }
    Ok(rows)
}

fn location(file: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let physical = file.canonicalize()?;
    let root = Git::enclosing(physical.parent().unwrap_or(&physical))
        .ok_or_else(|| io::Error::other("Файл вне Git"))?;
    Ok((
        root.to_owned(),
        physical.strip_prefix(root).unwrap().to_owned(),
    ))
}

// Detect an external commit even when the editor text did not change.
fn head_stamp(root: &Path) -> (String, Option<SystemTime>, Option<SystemTime>) {
    let dot = root.join(".git");
    let dir = if dot.is_file() {
        fs::read_to_string(&dot)
            .ok()
            .and_then(|s| s.trim().strip_prefix("gitdir: ").map(|d| root.join(d)))
            .unwrap_or(dot)
    } else {
        dot
    };
    let head = fs::read_to_string(dir.join("HEAD")).unwrap_or_default();
    let common = fs::read_to_string(dir.join("commondir"))
        .map(|d| dir.join(d.trim()))
        .unwrap_or(dir);
    let modified = |p| fs::metadata(p).and_then(|m| m.modified()).ok();
    let branch = head
        .trim()
        .strip_prefix("ref: ")
        .and_then(|r| modified(common.join(r)));
    (head, branch, modified(common.join("packed-refs")))
}

struct Window {
    file: PathBuf,
    changed: Instant,
    location: Result<(PathBuf, PathBuf), String>,
    stamp: (String, Option<SystemTime>, Option<SystemTime>),
    checked: Instant,
    range: Range<usize>,
    ready: Instant,
    read: Option<Read>,
    rows: Vec<Line>,
    error: Option<String>,
}

impl Window {
    fn current(&mut self, b: &Buffer, force: bool) -> bool {
        if self.file != b.path || self.changed != b.changed {
            return false;
        }
        if let Ok((root, _)) = &self.location
            && (self.read.is_some() || !self.rows.is_empty() || self.error.is_some())
            && (force || self.checked.elapsed() >= Duration::from_secs(1))
        {
            self.checked = Instant::now();
            return self.stamp == head_stamp(root);
        }
        true
    }

    fn load(&mut self, b: &Buffer) -> io::Result<()> {
        let (root, file) = self
            .location
            .as_ref()
            .map_err(|e| io::Error::other(e.clone()))?;
        self.stamp = head_stamp(root);
        let mut cmd = command();
        cmd.args([
            "-c",
            "core.quotePath=false",
            "blame",
            "--line-porcelain",
            "--no-textconv",
            "-L",
        ])
        .arg(format!("{},{}", self.range.start + 1, self.range.end))
        .args(["--contents", "-", "--"])
        .arg(file);
        self.read = Some(Read::start(root, &mut cmd, Some(b.contents()))?);
        Ok(())
    }

    fn poll(&mut self, b: &Buffer, immediate: bool) -> io::Result<bool> {
        if self.error.is_some() || !self.rows.is_empty() {
            return Ok(false);
        }
        if self.read.is_none() && (immediate || Instant::now() >= self.ready) {
            self.load(b)?;
        }
        if let Some(result) = Read::poll(&mut self.read) {
            self.rows = parse(&result?, &self.range)?;
            return Ok(true);
        }
        Ok(false)
    }
}

#[derive(Default)]
pub struct Blame {
    window: Option<Window>,
    requested: Option<usize>,
    pub card: Option<Card>,
}

impl Blame {
    pub fn cancel_request(&mut self) {
        self.requested = None;
    }

    pub fn invalidate(&mut self) {
        self.window = None;
        self.requested = None;
    }

    pub fn running(&self) -> bool {
        self.window.as_ref().is_some_and(|w| w.read.is_some())
            || self.card.as_ref().is_some_and(Card::running)
    }

    pub fn line(&self, b: &Buffer, row: usize) -> Option<&Line> {
        let w = self.window.as_ref()?;
        if w.file != b.path || w.changed != b.changed {
            return None;
        }
        w.rows.get(row.checked_sub(w.range.start)?)
    }

    pub fn error(&self) -> Option<&str> {
        self.window.as_ref()?.error.as_deref()
    }
}

impl App {
    fn wants_blame_status(&self) -> bool {
        self.settings.blame_status_line()
            && self.view == View::File
            && self.focus == Focus::Editor
            && self.panel != Some(Panel::Help)
            && self.menu.is_none()
            && self.prompt.is_none()
            && self.search.is_none()
    }

    pub(crate) fn shows_blame_status(&self) -> bool {
        self.wants_blame_status()
            && self.tabs.get(self.tab).is_some_and(|b| {
                self.blame
                    .window
                    .as_ref()
                    .is_some_and(|w| w.file == b.path && w.location.is_ok())
            })
    }

    pub fn toggle_blame(&mut self) -> io::Result<()> {
        let enabled = self.settings.0["git_blame"]["enabled"] != true;
        self.change_settings(|s| s["git_blame"]["enabled"] = enabled.into())?;
        self.message = if enabled {
            "Авторы строк · Space g B открыть коммит"
        } else {
            "Колонка авторов скрыта"
        }
        .into();
        Ok(())
    }

    pub fn line_commit(&mut self) -> io::Result<()> {
        let Some(b) = self.tabs.get(self.tab) else {
            return Ok(());
        };
        self.blame.requested = Some(b.y);
        self.poll_blame().map(|_| ())
    }

    pub fn poll_blame(&mut self) -> io::Result<bool> {
        let changed = self.blame.card.as_mut().is_some_and(Card::poll);
        let column = self.settings.0["git_blame"]["enabled"] == true;
        let Some(b) = self.tabs.get(self.tab).filter(|_| self.view == View::File) else {
            self.blame.invalidate();
            return Ok(changed);
        };
        if self.focus != Focus::Editor || self.prompt.is_some() || self.blame.requested != Some(b.y)
        {
            self.blame.requested = None;
        }
        let manual = self.blame.requested.is_some();
        if !column && !manual && !self.wants_blame_status() {
            self.blame.invalidate();
            return Ok(changed);
        }
        let count = b.lines.len() - usize::from(b.lines.last().is_some_and(String::is_empty));
        if manual && b.y >= count {
            self.blame.requested = None;
            self.message = "Не закоммичено".into();
            return Ok(true);
        }
        let height = self.layout().1.saturating_sub(2).max(1);
        // A jump can precede follow() by one frame. Never request every line
        // between the old viewport and a distant cursor.
        let top = b.screen_top();
        let start = b.wrap.part(top).row;
        let last = b.wrap.part(top + height - 1).row;
        let (first, end, margin) = if !column || count == 0 {
            (b.y.min(count), (b.y + 1).min(count), 0)
        } else if (start..=last).contains(&b.y) {
            (start.min(count - 1), (last + 1).min(count), height)
        } else {
            (b.y.min(count - 1), (b.y + 1).min(count), height)
        };
        let fresh = self.blame.window.as_mut().is_some_and(|w| {
            w.current(b, manual && w.read.is_none()) && w.range.start <= first && end <= w.range.end
        });
        if !fresh {
            let delay = self.settings.0["git_blame"]["delay_ms"]
                .as_u64()
                .unwrap_or(400);
            // Resolve the repository once per file, including linked services.
            // The footer must keep its position while a new line is loading.
            let location = self
                .blame
                .window
                .take()
                .filter(|w| w.file == b.path && (w.changed == b.changed || b.dirty()))
                .map(|w| w.location)
                .unwrap_or_else(|| location(&b.path).map_err(|e| e.to_string()));
            self.blame.window = Some(Window {
                file: b.path.clone(),
                changed: b.changed,
                location,
                checked: Instant::now(),
                stamp: Default::default(),
                range: first.saturating_sub(margin)..(end + margin).min(count),
                ready: Instant::now() + Duration::from_millis(delay),
                read: None,
                rows: vec![],
                error: None,
            });
        }
        let window = self.blame.window.as_mut().unwrap();
        // The extra line after a trailing newline has no corresponding Git row.
        if window.range.is_empty() {
            return Ok(changed || !fresh);
        }
        let updated = match window.poll(b, manual) {
            Ok(loaded) => loaded,
            Err(e) => {
                let error = e.to_string();
                window.error = Some(
                    if error.contains("no such path")
                        || error.contains("no such ref: HEAD")
                        || error.contains("bad revision 'HEAD'")
                    {
                        "Нет истории Git".into()
                    } else {
                        error
                    },
                );
                true
            }
        };
        if manual && (window.error.is_some() || !window.rows.is_empty()) {
            self.blame.requested = None;
            if let Some(err) = &window.error {
                self.message.clone_from(err);
            } else {
                let line = &window.rows[b.y - window.range.start];
                if line.committed() {
                    let (root, _) = window.location.as_ref().unwrap();
                    self.blame.card = Some(Card::new(root, &b.path, line)?);
                    self.show_review(View::Commit);
                } else {
                    self.message = "Не закоммичено".into();
                }
            }
            return Ok(true);
        }
        Ok(changed || updated || !fresh)
    }
}
