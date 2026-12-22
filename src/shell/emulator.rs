use super::selection::Selection;
use std::collections::VecDeque;
use unicode_width::UnicodeWidthChar;

const FG: u8 = 252;
const BG: u8 = 234;
#[derive(Clone, Copy)]
pub struct Cell {
    pub ch: char,
    pub fg: u8,
    pub bg: u8,
}
const BLANK: Cell = Cell {
    ch: ' ',
    fg: FG,
    bg: BG,
};

pub struct Row {
    pub cells: Vec<Cell>,
    pub wrapped: bool,
}
impl Row {
    fn new(w: usize) -> Self {
        Self {
            cells: vec![BLANK; w],
            wrapped: false,
        }
    }
}

#[derive(Default)]
enum State {
    #[default]
    Text,
    Escape,
    Csi,
    String,
    StringEscape,
    Charset,
}

pub struct Grid {
    pub w: usize,
    pub h: usize,
    pub x: usize,
    pub y: usize,
    pub cursor: bool,
    pub bracketed: bool,
    pub application: bool,
    pub offset: usize,
    pub selection: Option<Selection>,
    pub(super) lines: VecDeque<Row>,
    limit: usize,
    saved: (usize, usize),
    fg: u8,
    bg: u8,
    inverse: bool,
    bold: bool,
    wrap: bool,
    pub allow_wrap: bool,
    state: State,
    seq: Vec<u8>,
    utf8: Vec<u8>,
}

impl Grid {
    pub fn new(w: usize, h: usize, limit: usize) -> Self {
        Self {
            w,
            h,
            x: 0,
            y: 0,
            cursor: true,
            bracketed: false,
            application: false,
            offset: 0,
            selection: None,
            lines: (0..h).map(|_| Row::new(w)).collect(),
            limit,
            saved: (0, 0),
            fg: FG,
            bg: BG,
            inverse: false,
            bold: false,
            wrap: true,
            allow_wrap: true,
            state: State::Text,
            seq: Vec::new(),
            utf8: Vec::new(),
        }
    }
    fn top(&self) -> usize {
        self.lines.len() - self.h
    }
    fn current(&mut self) -> &mut Row {
        let at = self.top() + self.y;
        &mut self.lines[at]
    }
    pub fn first_visible(&self) -> usize {
        self.top() - self.offset
    }
    pub fn visible(&self, y: usize) -> &Row {
        &self.lines[self.first_visible() + y]
    }
    pub fn scroll(&mut self, delta: isize) {
        self.offset = self.offset.saturating_add_signed(delta).min(self.top());
    }
    fn trim(&mut self) {
        // Cap history in cells as well as rows for very wide windows.
        let max = self.limit.min(1_000_000 / self.w);
        self.discard_history(self.top().saturating_sub(max));
    }
    fn discard_history(&mut self, rows: usize) {
        if rows > 0 {
            self.lines.drain(..rows);
            if let Some(sel) = &mut self.selection {
                if sel.start.0 < rows || sel.end.0 < rows {
                    self.selection = None;
                } else {
                    sel.start.0 -= rows;
                    sel.end.0 -= rows;
                }
            }
        }
        self.offset = self.offset.min(self.top());
    }
    pub fn resize(&mut self, w: usize, h: usize) {
        self.selection = None;
        self.offset = 0;
        if w != self.w {
            // Trim before growing rows to avoid a temporary history many
            // times larger than the normal cell budget on a window resize.
            self.w = w;
            self.trim();
            for row in &mut self.lines {
                row.cells.resize(w, BLANK);
                if row.cells.capacity() > 2 * w {
                    row.cells.shrink_to_fit();
                }
            }
            self.x = self.x.min(w - 1);
        }
        while self.h > h {
            if self.y + 1 < self.h {
                self.lines.pop_back();
            } else {
                self.y -= 1;
            }
            self.h -= 1;
        }
        while self.h < h {
            if self.top() > 0 {
                self.y += 1;
            } else {
                self.lines.push_back(Row::new(w));
            }
            self.h += 1;
        }
        self.trim();
    }
    fn down(&mut self) {
        if self.y + 1 < self.h {
            self.y += 1;
        } else {
            self.lines.push_back(Row::new(self.w));
            if self.offset > 0 || self.selection.is_some() {
                self.offset += 1;
            }
            self.trim();
        }
    }
    fn put(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let width = ch.width().unwrap_or(1);
        if width == 0 {
            return;
        }
        if self.x + width > self.w {
            if !self.allow_wrap {
                // Ignore overflow until the program moves the cursor.
                self.x = self.w;
                return;
            }
            if self.wrap {
                self.current().wrapped = true;
                self.down();
                self.x = 0;
            } else {
                self.x = self.w - width;
            }
        }
        let x = self.x;
        let mut fg = if self.bold && self.fg < 8 {
            self.fg + 8
        } else {
            self.fg
        };
        let mut bg = self.bg;
        if self.inverse {
            std::mem::swap(&mut fg, &mut bg);
        }
        let row = self.current();
        if row.cells[x].ch == '\0' && x > 0 {
            row.cells[x - 1] = BLANK;
        }
        if x + width < row.cells.len() && row.cells[x + width].ch == '\0' {
            row.cells[x + width] = BLANK;
        }
        row.cells[x] = Cell { ch, fg, bg };
        if width == 2 {
            row.cells[x + 1] = Cell { ch: '\0', fg, bg };
        }
        self.x += width;
        if !self.wrap {
            self.x = self.x.min(self.w - 1);
        }
    }
    fn erase(&mut self, mode: usize) {
        let x = self.x.min(self.w - 1);
        let row = self.current();
        match mode {
            0 => {
                row.cells[x..].fill(BLANK);
                row.wrapped = false;
            }
            1 => row.cells[..=x].fill(BLANK),
            2 => {
                row.cells.fill(BLANK);
                row.wrapped = false;
            }
            _ => (),
        }
    }
    fn style(&mut self, p: &[usize]) {
        let mut params = p.iter().copied();
        while let Some(n) = params.next() {
            match n {
                0 => {
                    self.fg = FG;
                    self.bg = BG;
                    self.bold = false;
                    self.inverse = false;
                }
                1 | 22 => self.bold = n == 1,
                7 | 27 => self.inverse = n == 7,
                30..=37 => self.fg = (n - 30) as u8,
                40..=47 => self.bg = (n - 40) as u8,
                90..=97 => self.fg = (n - 90 + 8) as u8,
                100..=107 => self.bg = (n - 100 + 8) as u8,
                39 => self.fg = FG,
                49 => self.bg = BG,
                38 | 48 => {
                    let color = match params.next() {
                        Some(5) => params.next().unwrap_or(0).min(255) as u8,
                        Some(2) => {
                            let mut component = || (params.next().unwrap_or(0).min(255) / 51) as u8;
                            16 + 36 * component() + 6 * component() + component()
                        }
                        _ => continue,
                    };
                    if n == 38 {
                        self.fg = color
                    } else {
                        self.bg = color
                    }
                }
                _ => (),
            }
        }
    }
    fn csi(&mut self, end: u8, reply: &mut Vec<u8>) {
        let seq = std::str::from_utf8(&self.seq).unwrap_or("");
        let private = seq.starts_with('?');
        let p: Vec<usize> = seq
            .trim_start_matches('?')
            .split(';')
            .map(|v| v.parse::<u16>().unwrap_or(0) as usize)
            .collect();
        let n = p[0].max(1);
        if private {
            for mode in p {
                if matches!(end, b'h' | b'l') {
                    let on = end == b'h';
                    match mode {
                        1 => self.application = on,
                        7 => self.wrap = on,
                        25 => self.cursor = on,
                        2004 => self.bracketed = on,
                        _ => (),
                    }
                }
            }
            return;
        }
        let x = self.x.min(self.w - 1);
        let top = self.top();
        match end {
            b'm' => self.style(&p),
            b'A' => self.y = self.y.saturating_sub(n),
            b'B' | b'e' => self.y = (self.y + n).min(self.h - 1),
            b'C' | b'a' => self.x = (x + n).min(self.w - 1),
            b'D' => self.x = x.saturating_sub(n),
            b'G' | b'`' => self.x = (n - 1).min(self.w - 1),
            b'd' => self.y = (n - 1).min(self.h - 1),
            b'H' | b'f' => {
                self.y = (n - 1).min(self.h - 1);
                self.x = p
                    .get(1)
                    .copied()
                    .unwrap_or(1)
                    .saturating_sub(1)
                    .min(self.w - 1);
            }
            b'K' => self.erase(p[0]),
            b'J' => {
                if p[0] == 3 {
                    self.discard_history(top);
                    return;
                }
                let rows = match p[0] {
                    0 => self.y + 1..self.h,
                    1 => 0..self.y,
                    2 => 0..self.h,
                    _ => return,
                };
                self.erase(p[0]);
                for i in rows {
                    self.lines[top + i] = Row::new(self.w);
                }
            }
            b'P' | b'@' | b'X' => {
                let tail = &mut self.current().cells[x..];
                let count = n.min(tail.len());
                if end == b'P' {
                    tail.rotate_left(count);
                    let start = tail.len() - count;
                    tail[start..].fill(BLANK);
                } else {
                    if end == b'@' {
                        tail.rotate_right(count);
                    }
                    tail[..count].fill(BLANK);
                }
            }
            b's' => self.saved = (x, self.y),
            b'u' => self.restore(),
            b'n' if n == 6 => reply.extend(format!("\x1b[{};{}R", self.y + 1, x + 1).bytes()),
            _ => (),
        }
    }
    fn restore(&mut self) {
        self.x = self.saved.0.min(self.w - 1);
        self.y = self.saved.1.min(self.h - 1);
    }

    // Only decoded printable cells reach the outer terminal. Consume OSC,
    // DCS and similar payloads without buffering or executing them.
    pub fn feed(&mut self, bytes: &[u8], reply: &mut Vec<u8>) {
        use State::*;
        for &b in bytes {
            self.state = match self.state {
                String | StringEscape
                    if b == 7 || (b == b'\\' && matches!(self.state, StringEscape)) =>
                {
                    Text
                }
                String | StringEscape if b == 27 => StringEscape,
                String | StringEscape => String,
                Escape => match b {
                    b'[' => {
                        self.seq.clear();
                        Csi
                    }
                    b']' | b'P' | b'_' | b'^' | b'X' => String,
                    b'(' | b')' => Charset,
                    _ => {
                        match b {
                            b'7' => self.saved = (self.x, self.y),
                            b'8' => self.restore(),
                            b'D' => self.down(),
                            b'M' => self.y = self.y.saturating_sub(1),
                            b'c' => {
                                *self = Self {
                                    allow_wrap: self.allow_wrap,
                                    ..Self::new(self.w, self.h, self.limit)
                                }
                            }
                            _ => (),
                        }
                        Text
                    }
                },
                Charset => Text,
                Csi if (64..=126).contains(&b) => {
                    self.csi(b, reply);
                    Text
                }
                Csi => {
                    if self.seq.len() < 128 {
                        self.seq.push(b);
                    }
                    Csi
                }
                Text => {
                    if b >= 128 {
                        self.utf8.push(b);
                        match std::str::from_utf8(&self.utf8) {
                            Ok(s) => {
                                let c = s.chars().next().unwrap();
                                self.utf8.clear();
                                self.put(c);
                            }
                            Err(e) if e.error_len().is_some() => {
                                self.utf8.clear();
                                self.put('�');
                            }
                            _ => (),
                        }
                        continue;
                    }
                    if !self.utf8.is_empty() {
                        self.utf8.clear();
                        self.put('�');
                    }
                    match b {
                        27 => {
                            self.state = Escape;
                            continue;
                        }
                        b'\r' => self.x = 0,
                        b'\n' | 11 | 12 => {
                            self.x = self.x.min(self.w - 1);
                            self.down();
                        }
                        8 => self.x = self.x.min(self.w - 1).saturating_sub(1),
                        9 => self.x = ((self.x / 8 + 1) * 8).min(self.w - 1),
                        32..=126 => self.put(b as char),
                        _ => (),
                    }
                    Text
                }
            }
        }
    }
}
