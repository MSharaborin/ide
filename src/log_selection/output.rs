use super::*;
use crate::{Ask, Focus, editor::Register, terminal::columns};
use regex::RegexBuilder;

// A missing cursor follows the last visible line until the user moves or selects.
#[derive(Default)]
pub struct Output {
    pub cursor: Option<Point>,
    pub left: usize,
    anchor: Option<Point>,
    whole_lines: bool,
    query: Option<Regex>,
    hit: Option<Range<usize>>,
}

impl Output {
    pub fn discard_first_row(&mut self) {
        if let Some((row, col)) = self.cursor {
            if row == 0 {
                self.hit = None;
            }
            self.cursor = Some((row.saturating_sub(1), col));
        }
        self.anchor = self
            .anchor
            .and_then(|(row, col)| row.checked_sub(1).map(|r| (r, col)));
    }

    pub fn resume(&mut self) {
        self.cursor = None;
        self.anchor = None;
        self.left = 0;
        self.hit = None;
    }

    pub fn click(&mut self, point: Point) {
        self.anchor = None;
        self.move_to(point);
    }

    pub fn move_to(&mut self, point: Point) {
        self.cursor = Some(point);
        self.hit = None;
    }

    fn selection(&self) -> Option<Drag> {
        let start = self.anchor?;
        let end = self.cursor?;
        let (anchor, end) = if self.whole_lines {
            ((start.0.min(end.0), 0), (start.0.max(end.0), usize::MAX))
        } else {
            (start, end)
        };
        Some(Drag {
            panel: Panel::Output,
            anchor,
            end,
        })
    }

    pub fn highlight(&self, row: usize, line: &str) -> Option<(Range<usize>, bool)> {
        if let Some(selection) = self.selection() {
            return selection.span(row, line).map(|range| (range, false));
        }
        let range = self.hit.as_ref()?;
        (self.cursor?.0 == row && line.get(range.clone()).is_some()).then(|| (range.clone(), true))
    }

    pub fn selecting(&self) -> bool {
        self.anchor.is_some()
    }
}

// Return the byte and cell offsets of the character occupying a terminal column.
pub fn character(line: &str, target: usize) -> (usize, usize) {
    if target == 0 {
        return (0, 0);
    }
    let mut col = 0;
    for (i, ch) in line.char_indices() {
        let end = col + width(ch);
        if end > target {
            return (i, col);
        }
        col = end;
    }
    (line.len(), col)
}

impl Log {
    pub fn output_point(&self) -> Point {
        self.output.cursor.unwrap_or_else(|| {
            let part = self.wrap.part(self.first_visible(1));
            (part.row, part.col)
        })
    }

    pub fn reveal_output(&mut self, height: usize, width: usize) {
        let Some((row, col)) = self.output.cursor else {
            return;
        };
        let Some(line) = self.lines.get(row) else {
            return;
        };
        let line = plain(line);
        let (byte, col) = character(&line, col);
        let visual = self.wrap.visual(row, col);
        let top = self
            .first_visible(height)
            .min(visual)
            .max((visual + 1).saturating_sub(height));
        self.scroll = self.screen_len().saturating_sub(top + height);
        self.output.cursor = Some((row, col));
        if self.wrap.width > 0 {
            return;
        }
        let size = line[byte..]
            .chars()
            .next()
            .map_or(1, crate::terminal::width);
        self.output.left = self
            .output
            .left
            .min(col)
            .max((col + size).saturating_sub(width));
    }

    fn output_register(&self) -> Register {
        let text = if let Some(selection) = self.output.selection() {
            selection.selected_text(self)
        } else {
            plain(&self.lines[self.output_point().0]).into_owned()
        };
        if self.output.selecting() && !self.output.whole_lines {
            Register::Text(text)
        } else {
            Register::Lines(text)
        }
    }

    pub fn search_output(&mut self, text: &str) -> io::Result<()> {
        if !text.is_empty() {
            self.output.query = Some(
                RegexBuilder::new(&regex::escape(text))
                    .case_insensitive(true)
                    .build()
                    .map_err(io::Error::other)?,
            );
        }
        self.find_output(false, true)
    }

    fn find_output(&mut self, back: bool, first: bool) -> io::Result<()> {
        let query = self
            .output
            .query
            .as_ref()
            .ok_or_else(|| io::Error::other("Введите запрос через /"))?;
        let (row, col) = self.output_point();
        let count = self.lines.len();
        if count == 0 {
            return Err(io::Error::other("Журнал пуст"));
        }
        // Scan only as far as the next hit, wrapping once for repeated searches.
        for step in 0..count + usize::from(!first) {
            let at = if first {
                step
            } else if back {
                (row + count - step) % count
            } else {
                (row + step) % count
            };
            let line = plain(&self.lines[at]);
            let current = if !first && step == 0 {
                Some(character(&line, col).0)
            } else {
                None
            };
            let hit = if back {
                query
                    .find_iter(&line)
                    .take_while(|m| current.is_none_or(|b| m.start() < b))
                    .last()
            } else {
                query
                    .find_iter(&line)
                    .find(|m| current.is_none_or(|b| m.start() > b))
            };
            if let Some(hit) = hit {
                self.output.move_to((at, columns(&line[..hit.start()])));
                self.output.hit = Some(hit.range());
                return Ok(());
            }
        }
        self.output.hit = None;
        Err(io::Error::other("В журнале ничего не найдено"))
    }
}

impl App {
    pub fn output_focused(&self) -> bool {
        self.panel == Some(Panel::Output) && self.focus == Focus::Panel
    }

    pub fn output_key(&mut self, key: &Key) -> io::Result<bool> {
        use Key::*;
        let docker = self.panel == Some(Panel::Docker);
        if matches!(key, Ch('/') | Ctrl('f')) {
            if docker {
                self.ask(Ask::DockerLogSearch, "Поиск логов /", vec![]);
            } else {
                self.ask(Ask::OutputSearch, "Поиск OUTPUT /", vec![]);
            }
            return Ok(true);
        }
        let (page, log) = if docker {
            (
                self.dimension(Divider::Bottom(Panel::Docker)) - 2,
                &mut self.docker.log,
            )
        } else {
            (
                self.dimension(Divider::Bottom(Panel::Output)) - 1,
                &mut self.log,
            )
        };
        let Some(last) = log.lines.len().checked_sub(1) else {
            return Ok(false);
        };
        let (row, col) = log.output_point();
        let nav = &mut log.output;
        match key {
            Ch('g') => self.prefix.push('g'),
            Ch('G') if nav.anchor.is_none() => {
                nav.resume();
                log.scroll = 0;
            }
            Ch('G') => nav.move_to((last, columns(&plain(&log.lines[last])))),
            Up | Down | Ch('k' | 'j') | PgUp | PgDn => {
                let step = match key {
                    PgUp => -(page as isize),
                    PgDn => page as isize,
                    Up | Ch('k') => -1,
                    _ => 1,
                };
                let visual = log.wrap.visual(row, col);
                let len = log.wrap.len(log.lines.len());
                let at = visual.saturating_add_signed(step).min(len - 1);
                let part = log.wrap.part(at);
                nav.move_to((part.row, part.column(col - log.wrap.part(visual).col)));
                if matches!(key, PgUp | PgDn) {
                    log.scroll = log
                        .scroll
                        .saturating_add_signed(-step)
                        .min(len.saturating_sub(page));
                }
            }
            Left | Right | Ch('h' | 'l' | '0' | '$') | Home | End => {
                let line = plain(&log.lines[row]);
                let next = match key {
                    Home | Ch('0') => 0,
                    End | Ch('$') => columns(&line).saturating_sub(1),
                    Left | Ch('h') => col.saturating_sub(1),
                    _ => {
                        let (i, start) = character(&line, col);
                        start + line[i..].chars().next().map_or(0, width)
                    }
                };
                nav.move_to((row, character(&line, next).1));
            }
            Ch('v' | 'V') => {
                let whole = *key == Ch('V');
                if nav.whole_lines == whole && nav.anchor.is_some() {
                    nav.anchor = None;
                } else {
                    nav.anchor.get_or_insert((row, col));
                    nav.whole_lines = whole;
                    nav.move_to((row, col));
                }
            }
            Ctrl('a') => {
                nav.anchor = Some((0, 0));
                nav.whole_lines = true;
                nav.move_to((last, 0));
            }
            Esc if nav.selecting() => nav.anchor = None,
            Ch('y') | Ctrl('c') => {
                let register = log.output_register();
                log.output.anchor = None;
                self.copy_register(register);
            }
            Ch('n' | 'N') => log.find_output(*key == Ch('N'), false)?,
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_stream_keeps_logical_search_and_copy_across_resize_and_trim() {
        let mut log = Log::with_limit(32);
        log.push("1234567890");
        log.sync_wrap(4);
        log.append("\x1b[31mаб");
        log.scroll = 1;
        log.append("вгде\x1b[0m\n");
        assert_eq!(log.screen_len(), 5);
        assert_eq!(log.scroll, 2);
        log.search_output("где").unwrap();
        log.reveal_output(1, 4);
        assert_eq!(log.first_visible(1), 3);
        log.output.anchor = Some((1, 3));
        log.output.move_to((1, 5));
        log.reveal_output(1, 4);
        assert_eq!(log.first_visible(1), 4);
        assert_eq!(log.output.left, 0);
        log.push("next123");
        assert_eq!(log.lines.len(), 2);
        assert_eq!(log.screen_len(), 4);
        assert_eq!(log.first_visible(1), 1);
        assert_eq!(log.wrap.part(2).row, 1);
        for width in [3, 0, 10, 4] {
            log.sync_wrap(width);
            log.reveal_output(1, width.max(3));
            assert_eq!(log.output.selection().unwrap().selected_text(&log), "где");
            assert_eq!(log.output_point(), (0, 5));
            assert_eq!(log.first_visible(1), usize::from(matches!(width, 3 | 4)));
        }
    }

    #[test]
    fn search_wraps_both_ways_and_reveals_matches_in_long_colored_lines() {
        let mut log = Log::default();
        log.push("skip\n\x1b[31m界\tА.Б а.б\x1b[0m\nаxб\nlast");
        log.search_output("а.б").unwrap();
        assert_eq!(log.output_point(), (1, 6));
        log.find_output(false, false).unwrap();
        assert_eq!(log.output_point(), (1, 10));
        log.reveal_output(2, 8);
        assert!(log.output.left > 0);
        assert_eq!(log.first_visible(2), 1);
        log.find_output(false, false).unwrap();
        assert_eq!(log.output_point(), (1, 6));
        log.find_output(true, false).unwrap();
        assert_eq!(log.output_point(), (1, 10));
        assert!(log.search_output("missing").is_err());
    }

    #[test]
    fn keyboard_selection_survives_streaming_and_trimming() {
        let mut log = Log::default();
        log.push("old\n界\nend");
        log.output.anchor = Some((1, 0));
        log.output.move_to((1, 0));
        assert_eq!(log.output.selection().unwrap().selected_text(&log), "界");
        log.output.move_to((2, 2));
        for _ in 0..4998 {
            log.push("next");
        }
        assert_eq!(log.output_point(), (1, 2));
        assert_eq!(
            log.output.selection().unwrap().selected_text(&log),
            "界\nend"
        );
        log.push("evict");
        assert!(!log.output.selecting());
    }
}
