use crate::terminal::{columns, width};
mod angles;
mod guides;
mod newline;
use std::{
    collections::{BTreeSet, VecDeque},
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

type Pos = (usize, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selection {
    Lines(usize),
    Text(usize, usize),
}

impl Selection {
    fn row(self) -> usize {
        match self {
            Self::Lines(y) | Self::Text(y, _) => y,
        }
    }
}

pub enum Register {
    Lines(String),
    Text(String),
}

fn word_class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

struct Change {
    start: usize,
    old: Vec<String>,
    marks: Vec<usize>,
    count: usize,
    pos: Pos,
    rev: u64,
    points: BTreeSet<usize>,
}

impl Change {
    fn bytes(&self) -> usize {
        self.old.iter().map(String::len).sum::<usize>() + self.marks.len() * size_of::<usize>()
    }
}

// Editors can write in place or atomically replace a file with another inode.
#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileStamp {
    fn read(path: &Path) -> io::Result<Self> {
        let m = path.metadata()?;
        if !m.is_file() {
            return Err(io::Error::other("Нужен обычный файл"));
        }
        Ok(Self {
            inode: m.ino(),
            size: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiskState {
    Current(FileStamp),
    Conflict(FileStamp),
    Unavailable(Option<FileStamp>),
}

pub struct Buffer {
    analysis: std::cell::OnceCell<crate::analysis::Index>,
    guides: guides::Cache,
    syntax: std::cell::RefCell<crate::syntax::Cache>,
    pub path: PathBuf,
    pub changed: std::time::Instant,
    pub last_save: Option<std::time::Instant>,
    pub diagnostics: Vec<crate::lsp::Diagnostic>,
    pub lines: Vec<String>,
    pub y: usize,
    pub x: usize,
    pub top: usize,
    pub wrap: crate::wrap::Layout,
    pub wrap_skip: usize,
    pub left: usize,
    pub anchor: Option<Selection>,
    pub points: BTreeSet<usize>,
    // Sorted edit locations for this open buffer. A deletion can sit at EOF.
    pub changed_rows: Vec<usize>,
    pub query: Option<regex::Regex>,
    original: String,
    disk: DiskState,
    crlf: bool,
    rev: u64,
    saved: u64,
    next: u64,
    undo: VecDeque<Change>,
    redo: Vec<Change>,
    bytes: usize,
}

pub fn byte(s: &str, x: usize) -> usize {
    s.char_indices().nth(x).map(|p| p.0).unwrap_or(s.len())
}

fn closing(c: char) -> Option<char> {
    match c {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '\'' | '"' => Some(c),
        _ => None,
    }
}

fn escaped(before: &str) -> bool {
    before.bytes().rev().take_while(|&b| b == b'\\').count() % 2 == 1
}

fn literal_apostrophe(before: &str, lang: &str) -> bool {
    // Rust lifetimes and apostrophes in words have no closing quote.
    if lang == "Rust" && before.trim_end().ends_with(['&', '<', '+']) {
        return true;
    }
    let word = before
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .next()
        .unwrap();
    if word.is_empty() || (lang == "Rust" && word == "b") {
        return false;
    }
    !(lang == "Python"
        && matches!(
            word.to_ascii_lowercase().as_str(),
            "f" | "b" | "r" | "u" | "fr" | "rf" | "br" | "rb"
        ))
}

impl Buffer {
    pub fn load(path: &Path) -> io::Result<Self> {
        let stamp = FileStamp::read(path)?;
        Ok(Self::from_text(path, stamp, Self::read_text(path)?))
    }
    fn read_text(path: &Path) -> io::Result<String> {
        let original = fs::read_to_string(path)?;
        if original.contains('\0') {
            return Err(io::Error::other("Двоичный файл"));
        }
        Ok(original)
    }
    fn from_text(path: &Path, stamp: FileStamp, original: String) -> Self {
        let crlf = original.contains("\r\n") && !original.replace("\r\n", "").contains('\n');
        let lines = original
            .split(if crlf { "\r\n" } else { "\n" })
            .map(String::from)
            .collect();
        Self {
            analysis: Default::default(),
            guides: Default::default(),
            syntax: Default::default(),
            path: path.into(),
            changed: std::time::Instant::now(),
            last_save: None,
            diagnostics: vec![],
            lines,
            original,
            disk: DiskState::Current(stamp),
            crlf,
            x: 0,
            y: 0,
            top: 0,
            wrap: Default::default(),
            wrap_skip: 0,
            left: 0,
            anchor: None,
            points: BTreeSet::new(),
            changed_rows: Vec::new(),
            query: None,
            rev: 0,
            saved: 0,
            next: 0,
            undo: VecDeque::new(),
            redo: vec![],
            bytes: 0,
        }
    }

    pub fn disk_warning(&self) -> Option<&'static str> {
        match self.disk {
            DiskState::Current(_) => None,
            DiskState::Conflict(_) => Some(
                "Файл изменён извне · Вкладка содержит ваши правки · :e! отбросит их и загрузит файл с диска",
            ),
            DiskState::Unavailable(_) => {
                Some("Файл недоступен · Во вкладке остался последний доступный текст")
            }
        }
    }

    pub fn poll_disk(&mut self) -> bool {
        let stamp = FileStamp::read(&self.path).ok();
        match self.disk {
            DiskState::Current(s) if Some(s) == stamp => return false,
            DiskState::Conflict(s) if Some(s) == stamp && self.dirty() => return false,
            DiskState::Unavailable(s) if s == stamp => return false,
            _ => {}
        }
        let Some(stamp) = stamp else {
            self.disk = DiskState::Unavailable(None);
            return true;
        };
        let text = Self::read_text(&self.path);
        // A writer raced the read. Try the next snapshot instead of showing a partial edit.
        if FileStamp::read(&self.path).ok() != Some(stamp) {
            return false;
        }
        let Ok(text) = text else {
            self.disk = DiskState::Unavailable(Some(stamp));
            return true;
        };
        // A save or a metadata change must not discard undo history.
        if text == self.original {
            let had_warning = self.disk_warning().is_some();
            self.disk = DiskState::Current(stamp);
            return had_warning;
        }
        if self.dirty() {
            self.disk = DiskState::Conflict(stamp);
        } else {
            self.replace_from_disk(Self::from_text(&self.path, stamp, text));
        }
        true
    }

    pub fn replace_from_disk(&mut self, mut next: Self) {
        next.go(self.y, self.x);
        next.top = self.top.min(next.y);
        next.left = self.left.min(next.col());
        next.query = self.query.take();
        next.points = std::mem::take(&mut self.points);
        next.points.retain(|&row| row < next.lines.len());
        *self = next;
    }
    pub fn contents(&self) -> String {
        self.lines.join(if self.crlf { "\r\n" } else { "\n" })
    }
    pub fn dirty(&self) -> bool {
        self.rev != self.saved
    }
    pub fn analysis(&self) -> &crate::analysis::Index {
        self.analysis
            .get_or_init(|| crate::analysis::index(self.lang(), &self.lines))
    }
    pub fn rename(&mut self, path: PathBuf) {
        self.analysis.take();
        self.syntax = Default::default();
        self.path = path;
        self.diagnostics.clear();
    }
    pub fn check_disk(&self) -> io::Result<()> {
        if fs::read_to_string(&self.path)? != self.original {
            return Err(io::Error::other("Файл изменён извне. Сохранение отменено"));
        }
        Ok(())
    }
    pub fn save(&mut self) -> io::Result<()> {
        if !self.dirty() {
            return Ok(());
        }
        self.check_disk()?;
        let data = self.contents();
        fs::write(&self.path, &data)?;
        self.original = data;
        self.saved = self.rev;
        self.last_save = Some(std::time::Instant::now());
        Ok(())
    }
    pub fn line(&self) -> &str {
        &self.lines[self.y]
    }
    pub fn len(&self) -> usize {
        self.line().chars().count()
    }
    pub fn go(&mut self, y: usize, x: usize) {
        self.y = y.min(self.lines.len() - 1);
        self.x = x.min(self.len());
    }
    pub fn shift(&mut self, delta: isize) {
        self.go(self.y.saturating_add_signed(delta), self.x)
    }
    pub fn page(&mut self, height: usize, down: bool) {
        let top = self.screen_top();
        if down {
            // A centered jump near EOF can already put the last line above the bottom.
            let last_top = self.screen_len().saturating_sub(height);
            self.set_screen_top((top + height).min(last_top.max(top)));
            self.move_screen(height as isize);
        } else {
            self.set_screen_top(top.saturating_sub(height));
            self.move_screen(-(height as isize));
        }
    }
    pub fn word(&mut self, back: bool) {
        if back {
            loop {
                let mut chars = self.line()[..byte(self.line(), self.x)]
                    .chars()
                    .rev()
                    .peekable();
                let mut x = self.x;
                while chars.next_if(|c| c.is_whitespace()).is_some() {
                    x -= 1;
                }
                if let Some(&c) = chars.peek() {
                    let class = word_class(c);
                    self.x = x - chars.take_while(|&ch| word_class(ch) == class).count();
                    return;
                }
                if self.y == 0 {
                    self.x = 0;
                    return;
                }
                self.y -= 1;
                self.x = self.len();
            }
        }
        let mut chars = self.line().chars().skip(self.x).peekable();
        if let Some(&c) = chars.peek() {
            let class = word_class(c);
            let mut x = self.x;
            while chars.next_if(|&ch| word_class(ch) == class).is_some() {
                x += 1;
            }
            if let Some(skip) = chars.position(|ch| !ch.is_whitespace()) {
                self.x = x + skip;
                return;
            }
        }
        for row in self.y + 1..self.lines.len() {
            if let Some(x) = self.lines[row].chars().position(|c| !c.is_whitespace()) {
                self.y = row;
                self.x = x;
                return;
            }
        }
        self.x = self.x.max(self.len().saturating_sub(1));
    }

    pub fn word_end(&mut self) {
        (self.y, self.x) = self.word_end_position();
    }

    pub fn word_end_position(&self) -> Pos {
        for row in self.y..self.lines.len() {
            // Start past the cursor so another e advances to the next word.
            let start = if row == self.y { self.x + 1 } else { 0 };
            let mut chars = self.lines[row].chars().enumerate().skip(start);
            if let Some((x, c)) = chars.find(|(_, c)| !c.is_whitespace()) {
                let class = word_class(c);
                let end = x + chars.take_while(|&(_, ch)| word_class(ch) == class).count();
                return (row, end);
            }
        }
        (self.y, self.x)
    }

    pub fn select_word(&mut self) {
        let x = self.x.min(self.len().saturating_sub(1));
        let (left, right) = self.line().split_at(byte(self.line(), x));
        let Some(c) = right.chars().next() else {
            return;
        };
        let class = word_class(c);
        let same = |c: &char| word_class(*c) == class;
        let first = x - left.chars().rev().take_while(same).count();
        let last = x + right.chars().take_while(same).count() - 1;
        self.anchor = Some(Selection::Text(self.y, first));
        self.x = last;
    }
    pub fn col(&self) -> usize {
        columns(&self.line()[..byte(self.line(), self.x)])
    }
    pub fn click(&mut self, y: usize, col: usize) {
        self.y = y.min(self.lines.len() - 1);
        let part = self.wrap.part(self.wrap.visual(self.y, col));
        let mut n = part.col;
        self.x = part.character
            + part
                .text(self.line())
                .chars()
                .take_while(|&c| {
                    n += width(c);
                    n <= col
                })
                .count();
    }
    pub fn follow(&mut self, h: usize, w: usize) {
        let (row, col) = self.screen_cursor();
        self.set_screen_top(self.screen_top().min(row).max((row + 1).saturating_sub(h)));
        self.left = if self.wrap.width > 0 {
            0
        } else {
            self.left.min(col).max((col + 1).saturating_sub(w))
        };
    }
    fn swap(&mut self, c: Change) -> Change {
        self.analysis.take();
        self.guides.invalidate(c.start);
        self.syntax.get_mut().invalidate(c.start);
        self.wrap.invalidate(c.start);
        self.anchor = None;
        let count = c.old.len();
        // Include the boundary just after the edit so a deletion can leave a
        // mark even when the replacement has no lines. Undo restores that edge.
        let first = self.changed_rows.partition_point(|&row| row < c.start);
        let end = self
            .changed_rows
            .partition_point(|&row| row <= c.start + c.count);
        if count != c.count {
            for row in &mut self.changed_rows[end..] {
                *row = *row - c.count + count;
            }
        }
        let marks = self.changed_rows.splice(first..end, c.marks).collect();
        let old = self.lines.splice(c.start..c.start + c.count, c.old);
        let old = old.collect::<Vec<_>>();

        let inverse = Change {
            old,
            marks,
            count,
            start: c.start,
            pos: (self.y, self.x),
            rev: self.rev,
            points: std::mem::replace(&mut self.points, c.points),
        };
        self.rev = c.rev;
        self.changed = std::time::Instant::now();
        self.diagnostics.clear();
        self.go(c.pos.0, c.pos.1);
        inverse
    }
    fn remember(&mut self, c: Change) {
        self.bytes += c.bytes();
        self.undo.push_back(c);
        while self.undo.len() > 1 && (self.undo.len() > 2000 || self.bytes > 4 * 1024 * 1024) {
            self.bytes -= self.undo.pop_front().unwrap().bytes();
        }
    }
    pub fn undo(&mut self) {
        if let Some(c) = self.undo.pop_back() {
            self.bytes -= c.bytes();
            let inv = self.swap(c);
            self.redo.push(inv);
        }
    }
    pub fn redo(&mut self) {
        if let Some(c) = self.redo.pop() {
            let inv = self.swap(c);
            self.remember(inv)
        }
    }
    pub(crate) fn replace(&mut self, start: usize, count: usize, lines: Vec<String>, pos: Pos) {
        let old = &self.lines[start..start + count];
        let mut marks = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            // A file-wide substitution can leave many intervening lines intact.
            if old.get(i) != Some(line) || self.changed_rows.binary_search(&(start + i)).is_ok() {
                marks.push(start + i);
            }
        }
        if lines.len() < count && marks.is_empty() {
            marks.push(start);
        }
        if self.changed_rows.binary_search(&(start + count)).is_ok()
            && marks.last() != Some(&(start + lines.len()))
        {
            marks.push(start + lines.len());
        }
        let diff = lines.len() as isize - count as isize;
        let points = self
            .points
            .iter()
            .filter_map(|&y| {
                if y >= start + count {
                    Some(y.saturating_add_signed(diff))
                } else if y < start + lines.len() {
                    Some(y)
                } else {
                    None
                }
            })
            .collect();
        self.next += 1;
        let change = self.swap(Change {
            start,
            count,
            old: lines,
            marks,
            pos,
            rev: self.next,
            points,
        });
        self.remember(change);
        self.redo.clear();
    }
    pub fn insert(&mut self, s: &str) {
        self.insert_at(self.x, s);
    }

    pub fn type_char(&mut self, c: char, auto_pairs: bool) {
        if auto_pairs && (closing(c).is_some() || matches!(c, ')' | ']' | '}' | '<' | '>')) {
            let (before, after) = self.line().split_at(byte(self.line(), self.x));
            if !escaped(before) {
                let rust = self.lang() == "Rust";
                if after.starts_with(c)
                    && (matches!(c, ')' | ']' | '}' | '\'' | '"')
                        || c == '>'
                            && rust
                            && !before.ends_with(['-', '='])
                            && self.rust_angles(before).inside)
                {
                    self.x += 1;
                    return;
                }
                let close = match c {
                    '<' if rust && !after.starts_with(['=', '<']) => {
                        let angles = self.rust_angles(before);
                        (angles.open && (angles.inside || !after.starts_with('>'))).then_some('>')
                    }
                    '\'' if literal_apostrophe(before, self.lang())
                        || rust
                            && before.trim_end().ends_with(',')
                            && self.rust_angles(before).inside =>
                    {
                        None
                    }
                    _ => closing(c),
                };
                if let Some(close) = close {
                    self.insert(&format!("{c}{close}"));
                    self.x -= 1;
                    return;
                }
            }
        }
        self.insert(&c.to_string());
    }

    fn empty_pair(&self, x: usize) -> Option<char> {
        let (before, after) = self.line().split_at(byte(self.line(), x));
        let open = before.chars().next_back()?;
        let close = if open == '<' && after.starts_with('>') && self.lang() == "Rust" {
            self.rust_angles(&before[..before.len() - 1])
                .open
                .then_some('>')?
        } else {
            closing(open)?
        };
        (after.starts_with(close) && !escaped(&before[..before.len() - 1])).then_some(open)
    }

    pub fn backspace(&mut self, auto_pairs: bool) {
        if auto_pairs && self.empty_pair(self.x).is_some() {
            let at = byte(self.line(), self.x);
            let mut line = self.line().to_owned();
            // Both delimiters are ASCII, even when the surrounding text is not.
            line.replace_range(at - 1..at + 1, "");
            self.replace(self.y, 1, vec![line], (self.y, self.x - 1));
        } else {
            self.erase(true);
        }
    }

    fn insert_at(&mut self, x: usize, s: &str) {
        let (a, b) = self.line().split_at(byte(self.line(), x));
        let mut lines: Vec<String> = s.split('\n').map(String::from).collect();
        lines[0].insert_str(0, a);
        let pos = (
            self.y + lines.len() - 1,
            lines.last().unwrap().chars().count(),
        );
        lines.last_mut().unwrap().push_str(b);
        self.replace(self.y, 1, lines, pos)
    }
    pub fn selected_rows(&self) -> std::ops::RangeInclusive<usize> {
        let start = self.anchor.map_or(self.y, Selection::row);
        start.min(self.y)..=start.max(self.y)
    }

    fn text_span(&self) -> Option<(Pos, Pos)> {
        let Selection::Text(y, x) = self.anchor? else {
            return None;
        };
        let a = (y, x);
        let b = (self.y, self.x);
        Some((a.min(b), a.max(b)))
    }

    pub fn selected_columns(&self, row: usize) -> Option<std::ops::RangeInclusive<usize>> {
        let ((start, left), (end, right)) = self.text_span()?;
        if !(start..=end).contains(&row) {
            return None;
        }
        let from = if row == start { left } else { 0 };
        let to = if row == end { right } else { usize::MAX };
        Some(from..=to)
    }

    // Row and byte offsets, with an exclusive end. Without a selection
    // these commands act on the single character under the cursor.
    fn edit_bounds(&self) -> (Pos, Pos) {
        if matches!(self.anchor, Some(Selection::Lines(_))) {
            let rows = self.selected_rows();
            let end = *rows.end();
            return ((*rows.start(), 0), (end, self.lines[end].len()));
        }
        let pos = (self.y, self.x);
        let ((start, left), (end, right)) = self.text_span().unwrap_or((pos, pos));
        (
            (start, byte(&self.lines[start], left)),
            (end, byte(&self.lines[end], right + 1)),
        )
    }

    pub fn replace_char(&mut self, c: char) {
        self.replace_at_cursor(c.encode_utf8(&mut [0; 4]));
    }

    pub(crate) fn replace_at_cursor(&mut self, text: &str) {
        let ((start, left), (end, right)) = self.edit_bounds();
        if start == end && left == right && !matches!(self.anchor, Some(Selection::Lines(_))) {
            return;
        }
        let before = &self.lines[start][..left];
        let mut lines: Vec<String> = text.split('\n').map(String::from).collect();
        lines[0].insert_str(0, before);
        lines
            .last_mut()
            .unwrap()
            .push_str(&self.lines[end][right..]);
        let x = before.chars().count();
        if lines == self.lines[start..=end] {
            self.anchor = None;
            self.go(start, x);
            return;
        }
        self.replace(start, end - start + 1, lines, (start, x));
    }

    pub fn toggle_case(&mut self) {
        let ((start, left), (end, right)) = self.edit_bounds();
        let range = |y: usize| {
            let from = if y == start { left } else { 0 };
            let to = if y == end { right } else { self.lines[y].len() };
            from..to
        };
        let upper = (start..=end).any(|y| self.lines[y][range(y)].chars().any(char::is_lowercase));
        let mut lines = self.lines[start..=end].to_vec();
        let mut anchor = self.anchor;
        let mut x = self.x;
        for (y, line) in (start..=end).zip(&mut lines) {
            let span = range(y);
            let text = &line[span.clone()];
            let changed = if upper {
                text.to_uppercase()
            } else {
                text.to_lowercase()
            };
            // Unicode case mappings can expand a character, e.g. ß → SS.
            if y == end
                && let Some(Selection::Text(ay, ax)) = &mut anchor
            {
                let delta = changed.chars().count() as isize - text.chars().count() as isize;
                let last = if (*ay, *ax) > (self.y, self.x) {
                    ax
                } else {
                    &mut x
                };
                *last = last.saturating_add_signed(delta);
            }
            line.replace_range(span, &changed);
        }
        if lines != self.lines[start..=end] {
            self.replace(start, lines.len(), lines, (self.y, x));
            self.anchor = anchor;
        }
    }

    pub fn surround_selection(&mut self, open: char) -> bool {
        let (Some(_), Some(close)) = (self.anchor, closing(open)) else {
            return false;
        };
        let ((start, left), (end, right)) = self.edit_bounds();
        let mut lines = self.lines[start..=end].to_vec();
        let last = &mut lines[end - start];
        let cursor = last[..right].chars().count() + usize::from(start == end);
        // Insert the closing delimiter first so both offsets refer to the original text.
        last.insert(right, close);
        lines[0].insert(left, open);
        self.replace(start, lines.len(), lines, (end, cursor));
        true
    }

    pub fn selected_register(&self) -> Register {
        let Some(((start, left), (end, right))) = self.text_span() else {
            return Register::Lines(self.lines[self.selected_rows()].join("\n"));
        };
        let mut text = String::new();
        for (i, line) in self.lines[start..=end].iter().enumerate() {
            let from = if i == 0 { byte(line, left) } else { 0 };
            let to = if start + i == end {
                byte(line, right + 1)
            } else {
                line.len()
            };
            if i > 0 {
                text.push('\n');
            }
            text.push_str(&line[from..to]);
        }
        Register::Text(text)
    }

    pub fn take_selection(&mut self, cut: bool) -> Register {
        let register = self.selected_register();
        let rows = self.selected_rows();
        let (start, end) = (*rows.start(), *rows.end());
        let span = self.text_span();
        let col = span.map_or(0, |((_, left), _)| left);
        self.anchor = None;
        if cut {
            let count = end - start + 1;
            let replacement = if let Some((_, (_, right))) = span {
                let first = &self.lines[start];
                let last = &self.lines[end];
                vec![format!(
                    "{}{}",
                    &first[..byte(first, col)],
                    &last[byte(last, right + 1)..]
                )]
            } else if count == self.lines.len() {
                vec![String::new()]
            } else {
                vec![]
            };
            self.replace(start, count, replacement, (start, col));
        } else {
            self.go(start, col);
        }
        register
    }

    // A block edit is one undo step. Only ASCII indentation and delimiters change.
    fn edit_rows<'a>(&mut self, edit: impl Fn(&str) -> (usize, usize, &'a str)) {
        let rows = self.selected_rows();
        let start = *rows.start();
        let mut anchor = self.anchor;
        let mut x = self.x;
        let mut lines = self.lines[rows.clone()].to_vec();
        for (i, line) in lines.iter_mut().enumerate() {
            let (at, remove, add) = edit(line);
            line.replace_range(at..at + remove, add);
            let adjust = |col: &mut usize| {
                if *col >= at {
                    *col = col.saturating_sub(remove).max(at) + add.len();
                }
            };
            if start + i == self.y {
                adjust(&mut x);
            }
            if let Some(Selection::Text(row, col)) = &mut anchor
                && start + i == *row
            {
                adjust(col);
            }
        }
        if lines != self.lines[rows] {
            self.replace(start, lines.len(), lines, (self.y, x));
            self.anchor = anchor;
        }
    }

    pub fn toggle_comment(&mut self) -> io::Result<()> {
        let (marker, prefix) = match self.lang() {
            "Python" | "TOML" | "YAML" | "Dockerfile" | "Docker Compose" => ("#", "# "),
            "Rust" | "C" | "Go" | "MongoDB" => ("//", "// "),
            "SQL" | "PostgreSQL" => ("--", "-- "),
            _ => {
                return Err(io::Error::other(
                    "Комментарии недоступны для этого типа файла",
                ));
            }
        };
        let rows = self.selected_rows();
        let single = rows.start() == rows.end();
        let uncomment = self.lines[rows]
            .iter()
            .map(|s| s.trim_start_matches([' ', '\t']))
            .filter(|s| single || !s.is_empty())
            .all(|s| s.starts_with(marker));
        self.edit_rows(|line| {
            let code = line.trim_start_matches([' ', '\t']);
            let at = line.len() - code.len();
            if code.is_empty() && !single {
                (0, 0, "")
            } else if uncomment {
                (at, marker.len() + usize::from(code.starts_with(prefix)), "")
            } else {
                (at, 0, prefix)
            }
        });
        Ok(())
    }

    pub fn indent(&mut self, size: usize, less: bool) {
        let spaces = " ".repeat(size);
        let block = self.anchor.is_some_and(|a| a.row() != self.y);
        self.edit_rows(|line| {
            if less {
                let count = if line.starts_with('\t') {
                    1
                } else {
                    line.bytes().take(size).take_while(|&b| b == b' ').count()
                };
                (0, count, "")
            } else if block && line.is_empty() {
                (0, 0, "")
            } else {
                (0, 0, &spaces)
            }
        });
    }

    pub fn back_tab(&mut self, size: usize) {
        let at = byte(self.line(), self.x);
        let before = &self.line()[..at];
        if !before.trim().is_empty() && before.ends_with(&" ".repeat(size)) {
            let mut line = self.line().to_owned();
            line.replace_range(at - size..at, "");
            self.replace(self.y, 1, vec![line], (self.y, self.x - size));
        } else {
            self.indent(size, true);
        }
    }

    pub fn substitute(&mut self, old: &str, new: &str) -> usize {
        let Some(start) = self.lines.iter().position(|s| s.contains(old)) else {
            return 0;
        };
        let end = self.lines.iter().rposition(|s| s.contains(old)).unwrap();
        let mut count = 0;
        let lines = self.lines[start..=end]
            .iter()
            .map(|line| {
                count += line.matches(old).count();
                line.replace(old, new)
            })
            .collect();
        self.replace(start, end - start + 1, lines, (self.y, self.x));
        count
    }

    fn content_rows(&self) -> usize {
        // A trailing newline creates an extra empty entry in the buffer.
        self.lines.len() - usize::from(self.lines.last().is_some_and(String::is_empty))
    }

    pub fn cut_neighbor(&mut self, down: bool) -> Option<Register> {
        let row = if down {
            self.y + 1
        } else {
            self.y.checked_sub(1)?
        };
        if row >= self.content_rows() {
            return None;
        }
        let cut = Register::Lines(self.lines[row].clone());
        self.replace(row, 1, vec![], (self.y.min(row), self.x));
        Some(cut)
    }

    pub fn move_rows(&mut self, down: bool) {
        let (first, last) = self.selected_rows().into_inner();
        let end = self.content_rows();
        if last >= end || (down && last + 1 >= end) || (!down && first == 0) {
            return;
        }
        let (start, neighbor, dest, step) = if down {
            (first, last + 1, first, 1)
        } else {
            (first - 1, first - 1, last, -1)
        };
        let shift = |y: usize| y.saturating_add_signed(step);
        let count = last - first + 2;
        let mut lines = self.lines[start..start + count].to_vec();
        if down {
            lines.rotate_right(1);
        } else {
            lines.rotate_left(1);
        }
        let anchor = self.anchor;
        self.replace(start, count, lines, (shift(self.y), self.x));
        self.anchor = anchor.map(|a| match a {
            Selection::Lines(y) => Selection::Lines(shift(y)),
            Selection::Text(y, x) => Selection::Text(shift(y), x),
        });
        self.points = self
            .points
            .iter()
            .map(|&y| {
                if y == neighbor {
                    dest
                } else if (first..=last).contains(&y) {
                    shift(y)
                } else {
                    y
                }
            })
            .collect();
    }
    pub fn open_above(&mut self) {
        let indent: String = self
            .line()
            .chars()
            .take_while(|c| c.is_whitespace())
            .collect();
        let x = indent.chars().count();
        self.replace(self.y, 0, vec![indent], (self.y, x));
    }
    pub fn split_line(&mut self, insert: bool) {
        // NORMAL points at a character, INSERT at the gap before it.
        self.insert_at(self.x + usize::from(!insert), "\n");
    }
    pub fn newline(&mut self, tab_size: usize, auto_pairs: bool) {
        self.newline_at(self.x, tab_size, auto_pairs);
    }
    fn newline_at(&mut self, x: usize, tab_size: usize, auto_pairs: bool) {
        let indent: String = self
            .line()
            .chars()
            .take(x)
            .take_while(|c| c.is_whitespace())
            .collect();
        let pair = auto_pairs && matches!(self.empty_pair(x), Some('(' | '[' | '{' | '<'));
        let extra = if pair
            || self.line()[..byte(self.line(), x)]
                .trim_end()
                .ends_with(['{', ':', '[', '('])
        {
            " ".repeat(tab_size)
        } else {
            String::new()
        };
        if pair {
            self.insert_at(x, &format!("\n{indent}{extra}\n{indent}"));
            self.go(self.y - 1, indent.chars().count() + tab_size);
        } else {
            self.insert_at(x, &format!("\n{indent}{extra}"));
        }
    }
    pub fn paste(&mut self, register: &Register, below: bool) {
        let text = match register {
            Register::Text(s) if !below => return self.insert_at(self.x + 1, s),
            Register::Lines(s) | Register::Text(s) => s,
        };
        if below && self.anchor.is_some() {
            return self.replace_at_cursor(text);
        }
        let row = self.y + 1;
        // The last empty entry represents a trailing newline. Keep it intact.
        let fill = below && row + 1 < self.lines.len() && self.lines[row].is_empty();
        let lines = text.split('\n').map(String::from).collect();
        self.replace(row, usize::from(fill), lines, (row, 0));
    }
    pub fn erase_char(&mut self, back: bool) -> Option<char> {
        let x = self.x.checked_sub(usize::from(back))?;
        let (offset, _) = self.line().char_indices().nth(x)?;
        let mut line = self.line().to_owned();
        let removed = line.remove(offset);
        self.replace(self.y, 1, vec![line], (self.y, x));
        Some(removed)
    }
    pub fn erase(&mut self, back: bool) {
        if self.erase_char(back).is_some() || (back && self.y == 0) {
            return;
        }
        let i = self.y - usize::from(back);
        if i + 1 >= self.lines.len() {
            return;
        }
        self.replace(
            i,
            2,
            vec![format!("{}{}", self.lines[i], self.lines[i + 1])],
            (i, self.lines[i].chars().count()),
        );
    }
    pub fn find(&mut self, reverse: bool) -> bool {
        let Some(query) = &self.query else {
            return false;
        };
        let start = byte(self.line(), self.x);
        for n in 0..=self.lines.len() {
            let step = if reverse { self.lines.len() - n } else { n };
            let y = (self.y + step) % self.lines.len();
            let line = &self.lines[y];
            let hit = if reverse {
                query
                    .find_iter(line)
                    .take_while(|m| n != 0 || m.start() < start)
                    .last()
            } else {
                query.find_iter(line).find(|m| n != 0 || m.start() > start)
            };
            if let Some(m) = hit {
                self.go(y, line[..m.start()].chars().count());
                return true;
            }
        }
        false
    }
    pub fn syntax_at(&self, row: usize) -> crate::syntax::State {
        self.syntax
            .borrow_mut()
            .before(self.lang(), &self.lines, row)
    }

    pub fn syntax_at_top(&self) -> crate::syntax::State {
        self.syntax_at(self.top)
    }

    pub fn lang(&self) -> &'static str {
        match self.path.extension().and_then(|s| s.to_str()) {
            Some("rs") => "Rust",
            Some("c" | "h") => "C",
            Some("go") => "Go",
            Some("py" | "pyw" | "pyi") => "Python",
            Some("toml") => "TOML",
            Some(ext) if ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml") => {
                if crate::syntax::is_compose(&self.path) {
                    "Docker Compose"
                } else {
                    "YAML"
                }
            }
            Some(ext) if ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown") => {
                "Markdown"
            }
            Some(ext) if ext.eq_ignore_ascii_case("txt") => "Text",
            _ if crate::syntax::is_dockerfile(&self.path) => "Dockerfile",
            _ => crate::syntax::database::language(&self.path).unwrap_or("Text"),
        }
    }
}
