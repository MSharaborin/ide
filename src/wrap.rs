//! Index only continuation rows. Editing, searching and copying keep their
//! original coordinates, even when a single line fills several screens.
use crate::Buffer;

#[derive(Default)]
pub struct Layout {
    pub width: usize,
    scanned: usize,
    breaks: std::collections::VecDeque<Break>,
    // Keep absolute positions when the bounded log drops its oldest entry.
    first_row: usize,
    first_visual: usize,
}

struct Break {
    visual: usize,
    row: usize,
    byte: usize,
    col: usize,
    character: usize,
}

pub struct Part {
    pub row: usize,
    pub byte: usize,
    pub col: usize,
    pub character: usize,
    end_byte: usize,
    end_col: usize,
}

impl Part {
    pub fn text<'a>(&self, line: &'a str) -> &'a str {
        &line[self.byte..self.end_byte.min(line.len())]
    }

    pub fn column(&self, x: usize) -> usize {
        // A wide glyph may have left an unused cell at the right edge.
        (self.col + x).min(self.end_col - 1)
    }
}

impl Layout {
    pub fn invalidate(&mut self, row: usize) {
        if row < self.scanned {
            self.scanned = row;
            self.breaks.truncate(
                self.breaks
                    .partition_point(|b| b.row < self.first_row + row),
            );
        }
    }

    pub fn discard_first(&mut self) {
        if self.scanned == 0 {
            return;
        }
        while self.breaks.front().is_some_and(|b| b.row == self.first_row) {
            self.breaks.pop_front();
            self.first_visual += 1;
        }
        self.first_visual += 1;
        self.first_row += 1;
        self.scanned -= 1;
    }

    pub fn sync<T: AsRef<str>>(&mut self, width: usize, lines: impl Iterator<Item = T>) {
        if width != self.width {
            *self = Self {
                width,
                ..Self::default()
            };
        }
        if width == 0 {
            return;
        }
        for line in lines.skip(self.scanned) {
            self.push(line.as_ref());
        }
    }

    pub fn push(&mut self, line: &str) {
        let row = self.first_row + self.scanned;
        self.scanned += 1;
        if line.len() <= self.width && !line.contains('\t') {
            return;
        }
        let (mut start, mut col) = (0, 0);
        for (character, (byte, ch)) in line.char_indices().enumerate() {
            let size = crate::terminal::width(ch);
            if col > start && col - start + size > self.width {
                self.breaks.push_back(Break {
                    visual: self.first_visual + self.scanned + self.breaks.len(),
                    row,
                    byte,
                    col,
                    character,
                });
                start = col;
            }
            col += size;
        }
    }

    pub fn len(&self, rows: usize) -> usize {
        rows + self.breaks.len()
    }

    pub fn visual(&self, row: usize, col: usize) -> usize {
        row + self
            .breaks
            .partition_point(|b| (b.row, b.col) <= (self.first_row + row, col))
    }

    pub fn part(&self, visual: usize) -> Part {
        let n = self
            .breaks
            .partition_point(|b| b.visual <= self.first_visual + visual);
        let row = visual - n;
        let mut part = Part {
            row,
            byte: 0,
            col: 0,
            character: 0,
            end_byte: usize::MAX,
            end_col: usize::MAX,
        };
        if n > 0 && self.breaks[n - 1].row == self.first_row + row {
            let b = &self.breaks[n - 1];
            part.byte = b.byte;
            part.col = b.col;
            part.character = b.character;
        }
        if let Some(b) = self.breaks.get(n).filter(|b| b.row == self.first_row + row) {
            part.end_byte = b.byte;
            part.end_col = b.col;
        }
        part
    }
}

impl Buffer {
    pub fn sync_wrap(&mut self, settings: &crate::settings::Settings, width: usize) {
        let width = if settings.wrap_file(&self.path) {
            width
        } else {
            0
        };
        self.wrap.sync(width, self.lines.iter());
        if width > 0 {
            self.left = 0;
        }
    }

    pub fn screen_len(&self) -> usize {
        self.wrap.len(self.lines.len())
    }

    pub fn screen_top(&self) -> usize {
        let first = self.wrap.visual(self.top, 0);
        (first + self.wrap_skip).min(self.wrap.visual(self.top + 1, 0) - 1)
    }

    pub fn set_screen_top(&mut self, visual: usize) {
        self.top = self.wrap.part(visual).row;
        self.wrap_skip = visual - self.wrap.visual(self.top, 0);
    }

    pub fn screen_row(&self) -> usize {
        self.y
            + self
                .wrap
                .breaks
                .partition_point(|b| (b.row, b.character) <= (self.y, self.x))
    }

    pub fn screen_cursor(&self) -> (usize, usize) {
        let visual = self.screen_row();
        let part = self.wrap.part(visual);
        let col = part
            .text(self.line())
            .chars()
            .take(self.x - part.character)
            .map(crate::terminal::width)
            .sum();
        (visual, col)
    }

    pub fn move_screen(&mut self, delta: isize) {
        if self.wrap.width == 0 {
            return self.shift(delta);
        }
        let (visual, x) = self.screen_cursor();
        let to = visual
            .saturating_add_signed(delta)
            .min(self.screen_len() - 1);
        let part = self.wrap.part(to);
        self.click(part.row, part.column(x));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn multi_cell_glyphs_tabs_and_combining_marks_keep_original_offsets() {
        let lines = ["abcd", "", "ябв界e\u{301}z", "a\tb"];
        let mut wrap = Layout::default();
        wrap.sync(4, lines.iter());
        let shown: Vec<_> = (0..wrap.len(lines.len()))
            .map(|i| {
                let part = wrap.part(i);
                assert_eq!(wrap.visual(part.row, part.col), i);
                part.text(lines[part.row])
            })
            .collect();
        assert_eq!(shown, ["abcd", "", "ябв", "界e\u{301}z", "a", "\t", "b"]);
        assert_eq!(wrap.part(2).column(3), 2);
        let part = wrap.part(3);
        assert_eq!((part.character, part.byte, part.col), (3, 6, 3));
        wrap.sync(0, lines.iter());
        assert_eq!(wrap.len(lines.len()), lines.len());
        assert_eq!(wrap.part(2).text(lines[2]), lines[2]);
    }

    #[test]
    fn paging_a_single_line_and_reflow_after_edits_and_undo() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.md");
        let text = "абвг".repeat(12);
        fs::write(&file, &text).unwrap();
        let mut b = Buffer::load(&file).unwrap();
        b.wrap.sync(4, b.lines.iter());
        b.page(5, true);
        b.follow(5, 4);
        assert_eq!((b.y, b.x, b.screen_top()), (0, 20, 5));
        b.move_screen(-1);
        b.follow(5, 4);
        assert_eq!((b.x, b.screen_top()), (16, 4));
        b.insert("a\nb");
        b.wrap.sync(4, b.lines.iter());
        assert_eq!(b.screen_len(), 14);
        assert_eq!(b.screen_cursor(), (5, 1));
        b.undo();
        b.wrap.sync(4, b.lines.iter());
        assert_eq!(b.screen_len(), 12);
        b.wrap.sync(8, b.lines.iter());
        b.follow(5, 8);
        assert_eq!(b.screen_cursor(), (2, 0));
        b.page(5, false);
        assert_eq!((b.y, b.x, b.screen_top()), (0, 0, 0));
        assert_eq!(b.lines, [text]);
    }
}
