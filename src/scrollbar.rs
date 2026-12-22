use crate::{
    App, Buffer, Color, View,
    ui::{BG, Screen},
};

pub struct Style {
    pub track: Color,
    pub cursor: Color,
    pub changes: Option<Color>,
    pub errors: Option<Color>,
}

#[derive(Clone, Copy)]
struct Mark {
    row: usize,
    col: usize,
    color: Color,
}

// Map both endpoints exactly, rounding to the nearest terminal row.
fn scale(pos: usize, from: usize, to: usize) -> usize {
    if from <= 1 || to <= 1 {
        return 0;
    }
    (pos.min(from - 1) * (to - 1) + (from - 1) / 2) / (from - 1)
}

impl Style {
    fn marks(&self, b: &Buffer, height: usize) -> Vec<Option<Mark>> {
        let len = b.screen_len();
        // Compress long files, but never stretch short files into the space below EOF.
        let height = height.min(len);
        let mut slots = vec![None; height];
        // A click lands on the same error or edit that supplied the color.
        if let Some(color) = self.errors {
            for d in b.diagnostics.iter().filter(|d| d.error) {
                slots[scale(b.wrap.visual(d.row, 0), len, height)].get_or_insert(Mark {
                    row: d.row,
                    col: d.col,
                    color,
                });
            }
        }
        if let Some(color) = self.changes {
            for &row in &b.changed_rows {
                slots[scale(b.wrap.visual(row, 0), len, height)].get_or_insert(Mark {
                    row: row.min(b.lines.len() - 1),
                    col: 0,
                    color,
                });
            }
        }
        slots
    }

    pub fn draw(&self, s: &mut Screen, b: &Buffer, x: usize, height: usize) {
        let marks = self.marks(b, height);
        let cursor = scale(b.screen_row(), b.screen_len(), marks.len());
        for i in 0..height {
            let mark = marks.get(i).copied().flatten();
            let (glyph, fg, bg) = match (i == cursor, mark) {
                (true, Some(m)) => ('▌', m.color, self.cursor),
                (true, None) => ('█', self.cursor, BG.into()),
                (false, Some(m)) => ('┃', m.color, BG.into()),
                (false, None) => ('│', self.track, BG.into()),
            };
            s.at(x, 2 + i, fg, bg);
            s.data.push(glyph);
        }
    }
}

impl App {
    pub fn seek_scrollbar(&mut self, y: usize) {
        let height = self.layout().1.saturating_sub(2);
        let Some(style) = self.settings.scrollbar() else {
            return;
        };
        if height == 0 || self.view != View::File {
            return;
        }
        let Some(b) = self.tabs.get_mut(self.tab) else {
            return;
        };
        let marks = style.marks(b, height);
        let slot = y.saturating_sub(2).min(marks.len() - 1);
        let (row, col) = marks[slot].map_or_else(
            || {
                let part = b.wrap.part(scale(slot, marks.len(), b.screen_len()));
                (part.row, part.character)
            },
            |m| (m.row, m.col),
        );
        b.anchor = None;
        b.go(row, col);
        self.editor_focus();
        self.center_editor_cursor();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Panel, settings::Settings, terminal::Key};
    use serde_json::json;
    use std::fs;

    #[test]
    fn track_scales_to_the_first_and_last_line() {
        assert_eq!(scale(0, 1, 25), 0);
        assert_eq!(scale(99, 100, 1), 0);
        for n in [2, 20, 1001, 100_000] {
            assert_eq!(scale(0, n, 25), 0);
            assert_eq!(scale(n - 1, n, 25), 24);
        }
        for slot in 0..25 {
            assert_eq!(scale(scale(slot, 25, 1001), 1001, 25), slot);
        }
    }

    #[test]
    fn short_file_clicks_follow_the_code_and_stop_at_eof() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("short.rs");
        fs::write(&path, "code\n".repeat(8)).unwrap();
        let mut app = App::new(tmp.path().into()).unwrap();
        app.open(&path).unwrap();
        app.size = (100, 30);
        let b = &mut app.tabs[0];
        b.go(3, 0);
        b.insert("edit");
        b.set_diagnostics(
            "rust-analyzer",
            &[json!({"range":{"start":{"line":5,"character":2}}, "severity":1,"message":"error"})],
        );
        for (slot, expected) in [(2, (2, 0)), (3, (3, 0)), (5, (5, 2)), (25, (8, 0))] {
            app.seek_scrollbar(2 + slot);
            let b = &app.tabs[0];
            assert_eq!((b.y, b.x), expected);
        }
    }

    #[test]
    fn edit_marks_follow_lines_save_undo_redo_and_reload() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("demo.py");
        fs::write(&path, "x\nkeep\nkeep\nx\nend").unwrap();
        let mut b = Buffer::load(&path).unwrap();
        assert!(b.changed_rows.is_empty());
        b.substitute("x", "y");
        assert_eq!(b.changed_rows, [0, 3]);
        b.save().unwrap();
        assert_eq!(b.changed_rows, [0, 3]);
        b.go(1, 0);
        b.open_above();
        assert_eq!(b.changed_rows, [0, 1, 4]);
        b.go(3, 0);
        b.take_selection(true);
        assert_eq!(b.changed_rows, [0, 1, 3]);
        b.undo();
        assert_eq!(b.changed_rows, [0, 1, 4]);
        b.undo();
        assert_eq!(b.changed_rows, [0, 3]);
        b.undo();
        assert!(b.changed_rows.is_empty());
        b.redo();
        assert_eq!(b.changed_rows, [0, 3]);
        b.replace_from_disk(Buffer::load(&path).unwrap());
        assert!(b.changed_rows.is_empty());
        b.go(4, 0);
        b.take_selection(true);
        let style = Settings::default().scrollbar().unwrap();
        assert_eq!(style.marks(&b, 10)[3].unwrap().row, 3);
        b.undo();
        assert!(b.changed_rows.is_empty());
    }

    #[test]
    fn click_uses_the_visible_mark_and_never_toggles_a_breakpoint() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("main.rs");
        fs::write(&path, "code\n".repeat(150)).unwrap();
        let mut app = App::new(tmp.path().into()).unwrap();
        app.open(&path).unwrap();
        app.panel(Panel::Output, false);
        app.size = (100, 30);
        app.settings.0["layout"]["output_height"] = json!(10);
        let b = &mut app.tabs[0];
        b.go(51, 0);
        b.insert("edit");
        b.set_diagnostics("rust-analyzer", &[
            json!({"range":{"start":{"line":52,"character":2}}, "severity":1,"message":"error"}),
            json!({"range":{"start":{"line":110,"character":0}}, "severity":2,"message":"warning"}),
        ]);
        let x = app.layout().0 + 6;
        let style = app.settings.scrollbar().unwrap();
        let marks = style.marks(&app.tabs[0], 16);
        assert_eq!(marks[5].unwrap().color, Color::Rgb([255, 135, 135]));
        assert!(marks[11].is_none());
        app.handle(Key::Mouse(x, 7, 0)).unwrap();
        app.handle(Key::Release(x, 7)).unwrap();
        let b = &app.tabs[0];
        assert_eq!((b.y, b.x, b.top), (52, 2, 44));
        app.settings.0["scrollbar"]["show_errors"] = json!(false);
        app.handle(Key::Mouse(x, 7, 0)).unwrap();
        assert_eq!(app.tabs[0].y, 51);
        app.handle(Key::Mouse(x + 2, 200, 32)).unwrap();
        assert_eq!(app.tabs[0].y, 150);
        app.handle(Key::Release(x, 0)).unwrap();
        assert_eq!(app.tabs[0].y, 0);
        assert!(!app.scrollbar_drag && app.tabs[0].points.is_empty());
        app.settings.0["scrollbar"]["show_changes"] = json!(false);
        app.handle(Key::Mouse(x, 7, 0)).unwrap();
        assert_eq!(app.tabs[0].y, 50);
    }
}
