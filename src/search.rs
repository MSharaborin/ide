use super::*;
use regex::{Regex, RegexBuilder};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader},
    sync::{
        Arc,
        atomic::AtomicBool,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::Duration,
};

pub const LIMIT: usize = 1000;

pub struct Hit {
    pub path: PathBuf,
    pub row: usize,
    pub col: usize,
    pub preview: String,
}

struct Scan {
    rx: Receiver<Hit>,
    cancelled: Arc<AtomicBool>,
}
impl Drop for Scan {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

pub struct Search {
    pub project: bool,
    pub text: String,
    pub hits: Vec<Hit>,
    pub index: usize,
    pattern: Option<Regex>,
    file: Option<PathBuf>,
    scan: Option<Scan>,
    jump_when_ready: bool,
}

fn hits<'a>(
    pattern: &'a Regex,
    path: &'a Path,
    row: usize,
    line: &'a str,
) -> impl Iterator<Item = Hit> + 'a {
    let (mut offset, mut col) = (0, 0);
    pattern.find_iter(line).map(move |m| {
        col += line[offset..m.start()].chars().count();
        offset = m.start();
        let start = line[..offset]
            .char_indices()
            .rev()
            .nth(30)
            .map_or(0, |(i, _)| i);
        let preview = line[start..].trim_start().chars().take(180).collect();
        Hit {
            path: path.to_owned(),
            row,
            col,
            preview,
        }
    })
}

impl Scan {
    fn start(root: PathBuf, open: HashSet<PathBuf>, pattern: Regex) -> Self {
        let (tx, rx) = mpsc::sync_channel(64);
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        thread::spawn(move || {
            // Wait for a pause in typing before walking the project.
            thread::sleep(Duration::from_millis(100));
            let mut stack = vec![root];
            while let Some(dir) = stack.pop() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(entries) = explorer::children(&dir) else {
                    continue;
                };
                for (path, is_dir) in entries {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if is_dir {
                        stack.push(path);
                        continue;
                    }
                    if open.contains(&path) {
                        continue;
                    }
                    let Ok(file) = fs::File::open(&path) else {
                        continue;
                    };
                    let mut reader = BufReader::new(file);
                    if !matches!(reader.fill_buf(),Ok(bytes) if !bytes.contains(&0)) {
                        continue;
                    }
                    let mut line = String::new();
                    for row in 0.. {
                        if stop.load(Ordering::Relaxed) {
                            return;
                        }
                        line.clear();
                        let Ok(n) = reader.read_line(&mut line) else {
                            break;
                        };
                        if n == 0 || line.contains('\0') {
                            break;
                        }
                        for hit in hits(&pattern, &path, row, line.trim_end_matches(['\n', '\r'])) {
                            if tx.send(hit).is_err() {
                                return;
                            }
                        }
                    }
                }
            }
        });
        Self { rx, cancelled }
    }
}
impl Search {
    pub fn running(&self) -> bool {
        self.scan.is_some()
    }

    fn update(&mut self, root: &Path, tabs: &[Buffer]) -> io::Result<()> {
        self.scan = None;
        self.hits.clear();
        self.index = 0;
        self.jump_when_ready = false;
        self.pattern = None;
        if self.text.is_empty() {
            return Ok(());
        }
        let pattern = RegexBuilder::new(&regex::escape(&self.text))
            .case_insensitive(!self.text.chars().any(char::is_uppercase))
            .build()
            .map_err(io::Error::other)?;
        let mut open = HashSet::new();
        // Open buffers take precedence over their older copies on disk.
        for b in tabs {
            let include = if self.project {
                b.path.starts_with(root)
            } else {
                self.file.as_ref() == Some(&b.path)
            };
            if !include {
                continue;
            }
            open.insert(b.path.clone());
            for (row, line) in b.lines.iter().enumerate() {
                self.hits
                    .extend(hits(&pattern, &b.path, row, line).take(LIMIT - self.hits.len()));
                if self.hits.len() == LIMIT {
                    break;
                }
            }
            if self.hits.len() == LIMIT {
                break;
            }
        }
        if self.project && self.hits.len() < LIMIT {
            self.scan = Some(Scan::start(root.to_owned(), open, pattern.clone()));
        }
        self.pattern = Some(pattern);
        Ok(())
    }

    pub fn layout(&self, h: usize) -> (usize, usize, usize) {
        let rows = h.saturating_sub(5).clamp(1, 10);
        let top = h.saturating_sub(rows + 2);
        (top, self.index / rows * rows, rows)
    }

    fn poll(&mut self) -> bool {
        let Some(scan) = &self.scan else { return false };
        let before = self.hits.len();
        loop {
            match scan.rx.try_recv() {
                Ok(hit) => {
                    self.hits.push(hit);
                    if self.hits.len() == LIMIT {
                        self.scan = None;
                        return true;
                    }
                }
                Err(TryRecvError::Empty) => return self.hits.len() != before,
                Err(TryRecvError::Disconnected) => {
                    self.scan = None;
                    return true;
                }
            }
        }
    }
}

impl App {
    pub fn begin_search(&mut self, project: bool) {
        let file = self.tabs.get(self.tab).map(|b| b.path.clone());
        if !project && file.is_none() {
            self.message = "Откройте файл".into();
            return;
        }
        self.insert = false;
        self.prefix.clear();
        self.search = Some(Search {
            file,
            project,
            text: String::new(),
            hits: vec![],
            index: 0,
            pattern: None,
            scan: None,
            jump_when_ready: false,
        })
    }

    fn jump_to_hit(&mut self, mut search: Search) -> io::Result<()> {
        let Some(hit) = search.hits.get(search.index) else {
            search.jump_when_ready = search.running();
            self.search = Some(search);
            return Ok(());
        };
        self.open(&hit.path)?;
        self.tree.reveal(&hit.path)?;
        let b = &mut self.tabs[self.tab];
        b.go(hit.row, hit.col);
        b.query = search.pattern;
        self.center_editor_cursor();
        Ok(())
    }

    pub fn poll_search(&mut self) -> io::Result<bool> {
        let Some(search) = &mut self.search else {
            return Ok(false);
        };
        let changed = search.poll();
        if search.jump_when_ready && !search.hits.is_empty() {
            let search = self.search.take().unwrap();
            self.jump_to_hit(search)?;
        }
        Ok(changed)
    }

    pub fn search_key(&mut self, key: Key) -> io::Result<()> {
        use Key::*;
        let mut search = self.search.take().unwrap();
        let (top, first, rows) = search.layout(self.size.1);
        let last = search.hits.len().saturating_sub(1);
        match key {
            Esc | Ctrl('c') => return Ok(()),
            Enter => return self.jump_to_hit(search),
            Mouse(_, y, 0) if y >= top && y < top + rows && first + y - top < search.hits.len() => {
                search.index = first + y - top;
                return self.jump_to_hit(search);
            }
            Up | Ctrl('p') | Mouse(_, _, 64) => search.index = search.index.saturating_sub(1),
            Down | Ctrl('n') | Mouse(_, _, 65) => search.index = (search.index + 1).min(last),
            PgUp => search.index = search.index.saturating_sub(rows),
            PgDn => search.index = (search.index + rows).min(last),
            _ => {
                match key {
                    Ch(c) if !c.is_control() => search.text.push(c),
                    Paste(s) => search.text.push_str(s.lines().next().unwrap_or("")),
                    Back => {
                        search.text.pop();
                    }
                    Ctrl('u') => search.text.clear(),
                    Tab if search.file.is_some() => search.project = !search.project,
                    _ => {
                        self.search = Some(search);
                        return Ok(());
                    }
                }
                search.update(&self.tree.root, &self.tabs)?;
            }
        }
        self.search = Some(search);
        Ok(())
    }
}
