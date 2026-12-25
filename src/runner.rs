use serde_json::Value;
use std::{
    collections::VecDeque,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

#[derive(Default)]
pub struct Log {
    pub lines: VecDeque<String>,
    bytes: usize,
    pub scroll: usize,
    pub wrap: crate::wrap::Layout,
    pub drag: Option<crate::log_selection::Drag>,
    pub output: crate::log_selection::Output,
    partial: bool,
    max_bytes: Option<usize>,
}
impl Log {
    pub fn with_limit(bytes: usize) -> Self {
        Self {
            max_bytes: Some(bytes),
            ..Self::default()
        }
    }

    pub fn first_visible(&self, height: usize) -> usize {
        self.screen_len().saturating_sub(height + self.scroll)
    }

    pub fn screen_len(&self) -> usize {
        self.wrap.len(self.lines.len())
    }

    pub fn sync_wrap(&mut self, width: usize) {
        if width == self.wrap.width {
            return;
        }
        let anchor = (self.scroll > 0).then(|| self.wrap.part(self.first_visible(1)));
        self.wrap.sync(
            width,
            self.lines
                .iter()
                .map(|line| crate::log_selection::plain(line)),
        );
        if width > 0 {
            self.output.left = 0;
        }
        if let Some(part) = anchor {
            self.scroll = self
                .screen_len()
                .saturating_sub(self.wrap.visual(part.row, part.col) + 1);
        }
    }

    pub fn append(&mut self, s: &str) {
        if self.partial
            && let Some(mut tail) = self.lines.pop_back()
        {
            self.bytes -= tail.len();
            tail.push_str(s);
            self.push_lines(&tail, true);
        } else {
            self.push(s);
        }
        self.partial = !s.ends_with('\n');
    }
    pub fn push(&mut self, s: &str) {
        self.push_lines(s, false);
    }
    fn push_lines(&mut self, s: &str, replacing_tail: bool) {
        self.partial = false;
        for (i, line) in s.lines().enumerate() {
            let replacing = replacing_tail && i == 0;
            let before = self.screen_len() + usize::from(replacing);
            if replacing {
                self.wrap.invalidate(self.lines.len());
            }
            let limit = self.max_bytes.unwrap_or(2 * 1024 * 1024);
            let mut end = line.len().min(limit);
            while !line.is_char_boundary(end) {
                end -= 1
            }
            if self.wrap.width > 0 {
                self.wrap.push(&crate::log_selection::plain(&line[..end]));
            }
            self.lines.push_back(line[..end].to_owned());
            self.bytes += end;
            if self.scroll > 0 || self.drag.is_some() || self.output.cursor.is_some() {
                self.scroll = (self.scroll + self.screen_len()).saturating_sub(before);
            }
            while self.bytes > limit || self.lines.len() > 5000 {
                self.bytes -= self.lines.pop_front().unwrap().len();
                self.wrap.discard_first();
                self.output.discard_first_row();
                if self.drag.as_mut().is_some_and(|d| !d.discard_first_row()) {
                    self.drag = None;
                }
            }
        }
        self.scroll = self.scroll.min(self.screen_len().saturating_sub(1));
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Run,
    Build,
    CBuild(bool),
    Format,
    Metadata(bool),
    TestSelection,
    Dap,
    LanguageServer,
    Ruff,
    Status(Option<crate::git::AfterStatus>),
    GitInit,
    Remotes,
    AddOrigin,
    Commit,
    Fetch,
    Git,
    Index { stage: bool, count: usize },
    Diff,
    Blame,
    History(usize),
    Files(bool),
    Compare(crate::git::compare::Phase),
    Branches,
    Targets(crate::git::operations::Target),
    CheckGit,
    SquashRange,
    SquashObject,
}
pub enum Msg {
    Line(String),
    Stream(String),
    Packet(Value),
    Raw(Vec<u8>),
    Error(String),
}
pub struct Job {
    pub kind: Kind,
    child: Child,
    pub rx: Receiver<Msg>,
    pub cancelled: bool,
    pub build_dir: Option<tempfile::TempDir>,
}
impl Job {
    pub fn spawn(cmd: &mut Command, kind: Kind, dir: &Path) -> io::Result<Self> {
        let protocol = matches!(kind, Kind::Dap | Kind::LanguageServer);
        if matches!(kind, Kind::Dap) {
            // debugpy's launcher calls tcsetpgrp on /dev/tty even with piped stdio.
            // A new session detaches the adapter and its children from our terminal
            // and also creates the process group used by stop().
            // SAFETY: setsid is async-signal-safe. Do not call setpgid first:
            // a process group leader cannot create a session.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        } else {
            cmd.process_group(0);
        }
        // Index operations and clang-format supply their own input files.
        if !matches!(kind, Kind::Index { .. } | Kind::Format) {
            cmd.stdin(if protocol || matches!(kind, Kind::Blame) {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        }
        let mut child = cmd
            .current_dir(dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let (tx, rx) = mpsc::sync_channel(256);
        let err = child.stderr.take().unwrap();
        let other = tx.clone();
        thread::spawn(move || lines(err, &other));
        let out = child.stdout.take().unwrap();
        let mode = kind;
        thread::spawn(move || {
            let result = match mode {
                Kind::Dap | Kind::LanguageServer => packets(out, &tx),
                Kind::Run => stream(out, |text| tx.send(Msg::Stream(text)).is_ok()),
                Kind::Format
                | Kind::Blame
                | Kind::Ruff
                | Kind::Status(_)
                | Kind::Remotes
                | Kind::Branches
                | Kind::Targets(_)
                | Kind::CheckGit
                | Kind::SquashRange
                | Kind::SquashObject
                | Kind::Metadata(_)
                | Kind::TestSelection
                | Kind::History(_)
                | Kind::Files(_)
                | Kind::Compare(_)
                | Kind::Diff => capture(out, &tx),
                _ => {
                    lines(out, &tx);
                    Ok(())
                }
            };
            if let Err(e) = result {
                let _ = tx.send(Msg::Error(e.to_string()));
            }
        });
        Ok(Self {
            child,
            kind,
            rx,
            cancelled: false,
            build_dir: None,
        })
    }
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    // A slow language server must never stall keyboard input on a full pipe.
    pub fn packet_writer(&mut self) -> SyncSender<Value> {
        let mut stdin = self.child.stdin.take().unwrap();
        let (tx, rx) = mpsc::sync_channel(32);
        thread::spawn(move || {
            for packet in rx {
                if write_packet(&mut stdin, packet).is_err() {
                    break;
                }
            }
        });
        tx
    }
    pub fn write_contents(&mut self, contents: String) {
        let mut input = self.child.stdin.take().expect("piped input");
        thread::spawn(move || {
            // A cancelled read can close the pipe before the whole buffer is sent.
            let _ = input.write_all(contents.as_bytes());
        });
    }
    pub fn send(&mut self, v: Value) -> io::Result<()> {
        let w = self
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| io::Error::other("Канал процесса закрыт"))?;
        write_packet(w, v)
    }
    pub fn stop(&mut self) {
        self.cancelled = true;
        // A separate group also covers cargo's subprocesses.
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
    }
    pub fn finished(&mut self) -> io::Result<Option<i32>> {
        Ok(self.child.try_wait()?.map(|s| s.code().unwrap_or(-1)))
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            self.stop();
            let _ = self.child.wait();
        }
    }
}
// Keep incomplete UTF-8 characters across reads, but never wait for a newline.
pub fn stream(mut input: impl Read, mut send: impl FnMut(String) -> bool) -> io::Result<()> {
    let mut buf = [0; 8192];
    let mut carry = 0;
    loop {
        let n = input.read(&mut buf[carry..])?;
        let total = carry + n;
        let mut start = 0;
        while start < total {
            match std::str::from_utf8(&buf[start..total]) {
                Ok(_) => {
                    start = total;
                    break;
                }
                Err(e) => {
                    start += e.valid_up_to();
                    if let Some(len) = e.error_len() {
                        start += len
                    } else {
                        break;
                    }
                }
            }
        }
        if n == 0 {
            start = total
        }
        if start > 0 && !send(String::from_utf8_lossy(&buf[..start]).into_owned()) {
            break;
        }
        if n == 0 {
            break;
        }
        buf.copy_within(start..total, 0);
        carry = total - start;
    }
    Ok(())
}
fn lines(input: impl Read, tx: &SyncSender<Msg>) {
    let mut r = BufReader::new(input);
    loop {
        let mut buf = Vec::new();
        match r.by_ref().take(65536).read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                if tx
                    .send(Msg::Line(String::from_utf8_lossy(&buf).into_owned()))
                    .is_err()
                {
                    break;
                }
            }
            Err(e) => {
                let _ = tx.send(Msg::Error(e.to_string()));
                break;
            }
        }
    }
}
fn capture(input: impl Read, tx: &SyncSender<Msg>) -> io::Result<()> {
    let mut buf = vec![];
    input.take(16 * 1024 * 1024 + 1).read_to_end(&mut buf)?;
    if buf.len() > 16 * 1024 * 1024 {
        return Err(io::Error::other("Ответ больше 16 МБ"));
    }
    let _ = tx.send(Msg::Raw(buf));
    Ok(())
}
fn write_packet(w: &mut impl Write, v: Value) -> io::Result<()> {
    let data = v.to_string();
    write!(w, "Content-Length: {}\r\n\r\n{}", data.len(), data)?;
    w.flush()
}
fn packets(input: impl Read, tx: &SyncSender<Msg>) -> io::Result<()> {
    let mut r = BufReader::new(input);
    loop {
        let mut len = None;
        loop {
            let mut header = String::new();
            if r.read_line(&mut header)? == 0 {
                return Ok(());
            }
            if header.trim().is_empty() {
                break;
            }
            if let Some(n) = header.strip_prefix("Content-Length:") {
                len = n.trim().parse::<usize>().ok()
            }
        }
        let mut data = vec![
            0;
            len.filter(|&n| n <= 16 * 1024 * 1024).ok_or_else(|| {
                io::Error::other("Некорректный заголовок сообщения")
            })?
        ];
        r.read_exact(&mut data)?;
        if tx
            .send(Msg::Packet(serde_json::from_slice(&data)?))
            .is_err()
        {
            return Ok(());
        }
    }
}
pub fn python(root: &Path) -> PathBuf {
    let venv = root.join(".venv/bin/python");
    if venv.is_file() {
        venv
    } else {
        "python3".into()
    }
}
pub fn binaries(data: &[u8]) -> io::Result<Vec<(String, String)>> {
    let m: Value = serde_json::from_slice(data)?;
    let mut bins = vec![];
    for package in m["packages"].as_array().into_iter().flatten() {
        for target in package["targets"].as_array().into_iter().flatten() {
            if target["kind"][0] == "bin" {
                bins.push((
                    package["name"].as_str().unwrap().into(),
                    target["name"].as_str().unwrap().into(),
                ))
            }
        }
    }
    Ok(bins)
}
