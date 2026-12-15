mod output;
pub use output::{Output, character};

use crate::{App, Key, Log, Panel, resize::Divider, terminal::width};
use regex::Regex;
use std::{
    borrow::Cow,
    io::{self, Write},
    ops::Range,
    process::{Command, Stdio},
    sync::LazyLock,
};

// Draw and copy the same plain text. Strip CSI formatting and OSC links,
// including when a control sequence arrived over several output chunks.
pub fn plain(line: &str) -> Cow<'_, str> {
    static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\|$)|(?:\x1b\[|\x9b)[0-?]*[ -/]*[@-~]?|[\x00-\x08\x0a-\x1f\x7f-\x9f]").unwrap()
    });
    if line.chars().any(|c| c.is_control() && c != '\t') {
        ESCAPES.replace_all(line, "")
    } else {
        Cow::Borrowed(line)
    }
}

// Points are (log row, terminal column), not byte offsets or screen coordinates.
type Point = (usize, usize);

pub struct Drag {
    panel: Panel,
    anchor: Point,
    end: Point,
}

impl Drag {
    pub fn discard_first_row(&mut self) -> bool {
        if self.anchor.0 == 0 || self.end.0 == 0 {
            return false;
        }
        self.anchor.0 -= 1;
        self.end.0 -= 1;
        true
    }

    pub fn range(&self, row: usize, line: &str) -> Option<Range<usize>> {
        if self.anchor == self.end {
            return None;
        }
        self.span(row, line)
    }

    fn span(&self, row: usize, line: &str) -> Option<Range<usize>> {
        let (start, end) = (self.anchor.min(self.end), self.anchor.max(self.end));
        if !(start.0..=end.0).contains(&row) {
            return None;
        }
        let mut left = if row == start.0 { line.len() } else { 0 };
        let mut right = line.len();
        if row == start.0 || row == end.0 {
            let mut col = 0;
            for (byte, ch) in line.char_indices() {
                let w = width(ch);
                if w == 0 {
                    continue;
                }
                if row == end.0 && col > end.1 {
                    right = byte;
                    break;
                }
                col += w;
                if row == start.0 && col > start.1 {
                    left = left.min(byte);
                    if row != end.0 {
                        break;
                    }
                }
            }
        }
        Some(left..right)
    }

    fn text(&self, log: &Log) -> String {
        if self.anchor == self.end {
            return String::new();
        }
        self.selected_text(log)
    }

    fn selected_text(&self, log: &Log) -> String {
        let mut result = String::new();
        let first = self.anchor.0.min(self.end.0);
        let last = self.anchor.0.max(self.end.0);
        for (i, line) in log.lines.range(first..=last).enumerate() {
            let line = plain(line);
            if let Some(range) = self.span(first + i, &line) {
                if i != 0 {
                    result.push('\n');
                }
                result.push_str(&line[range]);
            }
        }
        result
    }
}

fn copy(text: &str) -> io::Result<()> {
    let mut child = Command::new("pbcopy")
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child.stdin.take().unwrap().write_all(text.as_bytes());
    let status = child.wait()?;
    written?;
    if !status.success() {
        return Err(io::Error::other(format!("pbcopy · {status}")));
    }
    Ok(())
}

impl App {
    pub fn dragging_log(&self) -> bool {
        self.log.drag.is_some() || self.git.log.drag.is_some()
    }

    pub fn log_mouse(&mut self, key: &Key) -> io::Result<bool> {
        let drag = self.log.drag.take().or_else(|| self.git.log.drag.take());
        let Some(panel) = self.panel else {
            return Ok(false);
        };
        let (x, y) = match *key {
            Key::Mouse(x, y, 0) => (x, y),
            Key::Mouse(x, y, 32 | 64 | 65) | Key::Release(x, y)
                if drag.as_ref().is_some_and(|d| d.panel == panel) =>
            {
                (x, y)
            }
            _ => return Ok(false),
        };
        let (w, h) = self.size;
        if w < 48 || h < 12 {
            return Ok(false);
        }
        let commit_row = panel == Panel::Git && !self.git.branch.is_empty();
        let first_y = self.layout().1 + 1 + usize::from(commit_row);
        let height = h - 2 - first_y;
        let left = match panel {
            Panel::Output => 1,
            Panel::Debug if !self.debug.paused => 1,
            Panel::Git => self.dimension(Divider::Files) + 1,
            _ => return Ok(false),
        };
        let log = if panel == Panel::Git {
            &mut self.git.log
        } else {
            &mut self.log
        };
        // While selecting, wheel events belong to the log, even over the Git tree.
        if let Key::Mouse(_, _, button @ (64 | 65)) = *key {
            log.scroll = log
                .scroll
                .saturating_add_signed(if button == 64 { 3 } else { -3 })
                .min(log.lines.len().saturating_sub(height));
        }
        let row = log.first_visible(height) + y.saturating_sub(first_y).min(height - 1);
        let point_row = row.min(log.lines.len().saturating_sub(1));
        let offset = if panel == Panel::Output
            && log.output.left > 0
            && let Some(line) = log.lines.get(point_row)
        {
            character(&plain(line), log.output.left).1
        } else {
            0
        };
        let point = (point_row, x.min(w - 1).saturating_sub(left) + offset);
        if let Some(mut selection) = drag
            && !matches!(key, Key::Mouse(_, _, 0))
        {
            selection.end = point;
            if matches!(key, Key::Release(..)) {
                if panel == Panel::Output {
                    log.output.click(point);
                }
                let text = selection.text(log);
                if !text.is_empty() {
                    copy(&text)
                        .map_err(|e| io::Error::other(format!("Не удалось скопировать · {e}")))?;
                    self.message = "Скопировано в буфер обмена".into();
                }
            } else {
                log.drag = Some(selection);
            }
            return Ok(true);
        }
        if (first_y..h - 2).contains(&y) && x >= left && row < log.lines.len() {
            if panel == Panel::Output {
                log.output.click(point);
            }
            log.drag = Some(Drag {
                panel,
                anchor: point,
                end: point,
            });
        }
        // Keep the normal panel focus and click handling on mouse-down.
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backwards_drag_copies_text_and_preserves_line_breaks() {
        let mut log = Log::default();
        log.push("skip \x1b[31mОшибка\x1b[0m\n\n\t\x1b]8;;https://example.org\x07тест\x1b]8;;\x1b\\\n界е\u{301}нд");
        let mut drag = Drag {
            panel: Panel::Output,
            anchor: (3, 2),
            end: (0, 5),
        };
        assert_eq!(drag.text(&log), "Ошибка\n\n\tтест\n界е\u{301}");
        std::mem::swap(&mut drag.anchor, &mut drag.end);
        assert_eq!(drag.text(&log), "Ошибка\n\n\tтест\n界е\u{301}");
        drag.anchor = (2, 4);
        drag.end = (2, 6);
        assert_eq!(drag.text(&log), "тес");
        drag.end = drag.anchor;
        assert!(drag.text(&log).is_empty());
    }

    #[test]
    fn stream_retains_selection_until_selected_rows_are_evicted() {
        let mut log = Log::default();
        for n in 0..5000 {
            log.push(&format!("row {n}"));
        }
        log.drag = Some(Drag {
            panel: Panel::Output,
            anchor: (1, 0),
            end: (1, 4),
        });
        log.append("new");
        log.append(" row\n");
        assert_eq!(log.scroll, 1);
        assert_eq!(log.drag.as_ref().unwrap().text(&log), "row 1");
        log.push("next");
        assert!(log.drag.is_none());
    }
}
