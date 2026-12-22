use crate::Key;
use std::ops::Range;
use std::time::{Duration, Instant};

const DELAY: Duration = Duration::from_millis(180);
const INTERVAL: Duration = Duration::from_millis(55);

pub struct DragScroll {
    x: usize,
    y: usize,
    next: Instant,
}

impl DragScroll {
    pub fn timeout(&self, normal: i32) -> i32 {
        normal.min(
            self.next
                .saturating_duration_since(Instant::now())
                .as_millis() as i32
                + 1,
        )
    }

    pub fn repeat(&self) -> Option<Key> {
        (Instant::now() >= self.next).then_some(Key::Mouse(self.x, self.y, 32))
    }
}

// Screen coordinates grow down and right. Only actual drags arm the timer,
// so a click or quick selection on the last row never moves the viewport.
pub fn motion(
    timer: &mut Option<DragScroll>,
    key: &Key,
    rows: Range<usize>,
    cols: Option<Range<usize>>,
) -> (isize, isize) {
    let (x, y) = match *key {
        Key::Mouse(x, y, 32) => (x, y),
        Key::Mouse(_, _, 64) => return (0, -3),
        Key::Mouse(_, _, 65) => return (0, 3),
        _ => return (0, 0),
    };
    let dx = match cols {
        Some(cols) if x <= cols.start => -3,
        Some(cols) if x >= cols.end - 1 => 3,
        _ => 0,
    };
    let dy = if y <= rows.start {
        -1 - (rows.start - y).min(3) as isize
    } else if y >= rows.end - 1 {
        1 + (y - (rows.end - 1)).min(3) as isize
    } else {
        0
    };
    if (dx, dy) == (0, 0) {
        *timer = None;
        return (0, 0);
    }
    let now = Instant::now();
    let drag = timer.get_or_insert(DragScroll {
        x,
        y,
        next: now + DELAY,
    });
    drag.x = x;
    drag.y = y;
    if now < drag.next {
        return (0, 0);
    }
    drag.next = now + INTERVAL;
    (dx, dy)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{App, Key::*, Panel, editor::Register, ui};
    use std::fs;

    fn advance(app: &mut App) {
        let timer = app.drag_scroll.as_mut().unwrap();
        timer.next = Instant::now();
        let event = timer.repeat().unwrap();
        app.handle(event).unwrap();
    }

    #[test]
    fn editor_scroll_stops_inside_and_on_release_and_copies_long_lines() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("long.txt");
        let text = "界".repeat(75);
        fs::write(&path, format!("one\n{text}\nthree")).unwrap();
        let mut app = App::new(root.path().into()).unwrap();
        app.open(&path).unwrap();
        app.size = (80, 20);
        let x = app.layout().0 + ui::gutter_width(3);
        app.handle(Mouse(x, 3, 0)).unwrap();
        app.handle(Mouse(79, 3, 32)).unwrap();
        assert_eq!(app.tabs[0].left, 0);
        advance(&mut app);
        assert!(app.tabs[0].left > 0);
        app.handle(Mouse(60, 3, 32)).unwrap();
        assert!(app.drag_scroll.is_none());
        app.handle(Mouse(79, 3, 32)).unwrap();
        for _ in 0..60 {
            if app.drag_scroll.is_none() {
                break;
            }
            advance(&mut app);
        }
        assert!(app.drag_scroll.is_none());
        app.handle(Release(79, 3)).unwrap();
        assert!(matches!(app.register, Some(Register::Text(s)) if s == text));
        assert!(app.editor_drag.is_none());
        assert!(!app.tabs[0].dirty());
    }

    #[test]
    fn output_drag_uses_panel_bounds_and_scrolls_both_ways() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::new(root.path().into()).unwrap();
        app.size = (80, 30);
        app.panel(Panel::Output, true);
        for n in 0..30 {
            app.log.push(&format!("row{n}"));
        }
        let top = app.layout().1 + 1;
        app.handle(Mouse(1, top, 0)).unwrap();
        app.handle(Mouse(1, top, 32)).unwrap();
        advance(&mut app);
        assert_eq!(app.log.scroll, 1);
        app.handle(Mouse(5, 0, 32)).unwrap();
        advance(&mut app);
        assert_eq!(app.log.scroll, 5);
        app.handle(Mouse(5, 27, 32)).unwrap();
        advance(&mut app);
        assert_eq!(app.log.scroll, 4);
        app.handle(Release(5, 27)).unwrap();
        assert!(app.drag_scroll.is_none() && !app.dragging_log());
        assert!(
            matches!(&app.register, Some(Register::Text(s)) if s == "row21\nrow22\nrow23\nrow24\nrow25")
        );
    }
}
