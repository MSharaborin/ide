use super::emulator::Grid;
type Point = (usize, usize); // row in the scrollback buffer, column

pub struct Selection {
    pub start: Point,
    pub end: Point,
}
impl Selection {
    pub fn contains(&self, row: usize, col: usize) -> bool {
        (self.start.min(self.end)..=self.start.max(self.end)).contains(&(row, col))
    }
    pub fn text(&self, grid: &Grid) -> String {
        if self.start == self.end {
            return String::new();
        }
        let ((y1, x1), (y2, x2)) = (self.start.min(self.end), self.start.max(self.end));
        let mut text = String::new();
        for y in y1..=y2 {
            let row = &grid.lines[y];
            let mut left = if y == y1 { x1 } else { 0 };
            if left > 0 && row.cells[left].ch == '\0' {
                left -= 1;
            }
            let end = if y == y2 { x2 + 1 } else { grid.w };
            let start = text.len();
            text.extend(
                row.cells[left..end]
                    .iter()
                    .map(|c| c.ch)
                    .filter(|c| *c != '\0'),
            );
            if !row.wrapped {
                text.truncate(start + text[start..].trim_end_matches(' ').len());
                if y != y2 {
                    text.push('\n');
                }
            }
        }
        text
    }
}
