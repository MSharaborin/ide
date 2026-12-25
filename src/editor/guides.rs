use super::{Buffer, width};
use std::cell::Cell;

#[derive(Default)]
pub(super) struct Cache {
    sample_end: usize,
    step: Option<usize>,
    // The last run of blank rows, including gaps that extend past the viewport.
    gap: Cell<(usize, usize, usize)>,
}

impl Cache {
    pub(super) fn invalidate(&mut self, row: usize) {
        if row < self.sample_end {
            self.sample_end = 0;
        }
        self.gap.take();
    }
}

fn indent(line: &str) -> Option<usize> {
    let mut col = 0;
    for ch in line.chars() {
        if !matches!(ch, ' ' | '\t') {
            return Some(col);
        }
        col += width(ch);
    }
    None
}

impl Buffer {
    // Cache the detected step, not the fallback, so changing tab_size works immediately.
    pub fn detected_indent(&mut self) -> Option<usize> {
        if self.guides.sample_end != 0 {
            return self.guides.step;
        }
        let mut counts = [0u16; 9];
        let mut previous = 0;
        let mut sampled = 0;
        self.guides.sample_end = usize::MAX;
        for (row, line) in self.lines.iter().enumerate() {
            let Some(col) = indent(line) else { continue };
            if sampled > 0
                && let delta @ 1..=8 = col.saturating_sub(previous)
            {
                counts[delta] += 1;
            }
            previous = col;
            sampled += 1;
            if sampled == 256 {
                self.guides.sample_end = row + 1;
                break;
            }
        }
        let peak = *counts.iter().max().unwrap();
        let mut best = (1..=8).filter(|&step| counts[step] == peak);
        self.guides.step = best.next().filter(|_| peak > 0 && best.next().is_none());
        self.guides.step
    }

    pub fn guide_indent(&self, row: usize) -> usize {
        let (start, end, depth) = self.guides.gap.get();
        if (start..end).contains(&row) {
            return depth;
        }
        if let Some(col) = indent(&self.lines[row]) {
            return col;
        }
        // A blank line connects only levels shared by both surrounding lines.
        let (start, above) = (0..row)
            .rev()
            .find_map(|i| indent(&self.lines[i]).map(|cols| (i + 1, cols)))
            .unwrap_or((0, 0));
        let (end, below) = (row + 1..self.lines.len())
            .find_map(|i| indent(&self.lines[i]).map(|cols| (i, cols)))
            .unwrap_or((self.lines.len(), 0));
        let depth = above.min(below);
        self.guides.gap.set((start, end, depth));
        depth
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(text: &str) -> Buffer {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.py");
        std::fs::write(&path, text).unwrap();
        Buffer::load(&path).unwrap()
    }

    #[test]
    fn detects_increases_in_screen_columns_and_falls_back_on_ties() {
        for (text, expected) in [
            ("flat\nflat\n", None),
            ("top\n  first\n      second", None),
            ("top\n  first\n\n    second\n        other", Some(2)),
            ("top\n\tone\n\t\ttwo\n\t  mixed", Some(4)),
            ("top\n         alignment\n", None),
        ] {
            assert_eq!(buffer(text).detected_indent(), expected, "{text:?}");
        }
        assert_eq!(buffer(" \t  界").guide_indent(0), 7);
    }

    #[test]
    fn only_first_256_nonblank_lines_decide_the_step() {
        let mut b = buffer(&("root\n\n  item\n".repeat(128) + &"root\n    item\n".repeat(300)));
        assert_eq!(b.detected_indent(), Some(2));
        b.go(390, 0);
        b.insert("  ");
        assert_eq!(b.guides.sample_end, 384);
        assert_eq!(b.detected_indent(), Some(2));
    }

    #[test]
    fn common_indent_spans_gaps_and_tracks_edits_undo_and_reload() {
        let mut b = buffer("\nroot\n    left\n\n \t\n    right\n\nend\n");
        assert_eq!(b.detected_indent(), Some(4));
        for row in [0, 6, 8] {
            assert_eq!(b.guide_indent(row), 0);
        }
        assert_eq!(b.guide_indent(4), 4);
        assert_eq!(b.guide_indent(3), 4);
        b.go(2, 0);
        b.indent(2, true);
        assert_eq!(b.guide_indent(4), 2);
        assert_eq!(b.detected_indent(), Some(2));
        b.undo();
        assert_eq!(b.guide_indent(4), 4);
        assert_eq!(b.detected_indent(), Some(4));
        b.replace_from_disk(buffer("root\n  item\n\n\n  next"));
        assert_eq!(b.detected_indent(), Some(2));
        assert_eq!(b.guide_indent(3), 2);
    }
}
