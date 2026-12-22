use super::Shell;
use crate::ui::Screen;
use unicode_width::UnicodeWidthChar;

impl Shell {
    pub fn draw(&self, s: &mut Screen, top: usize, focus: bool) {
        let g = &self.grid;
        for row in 0..g.h {
            let mut style = None;
            let mut next = 0;
            for (x, c) in g.visible(row).cells.iter().enumerate() {
                if x < next {
                    continue;
                }
                let bg = if g
                    .selection
                    .as_ref()
                    .is_some_and(|sel| sel.contains(g.first_visible() + row, x))
                {
                    24
                } else {
                    c.bg
                };
                if style != Some((c.fg, bg)) {
                    s.at(x, top + row, c.fg, bg);
                    style = Some((c.fg, bg));
                }
                let width = c.ch.width().unwrap_or(0);
                if width == 0 || x + width > g.w {
                    s.data.push(' ');
                } else {
                    s.data.push(c.ch);
                    next = x + width;
                }
            }
        }
        if focus {
            s.cursor = (g.cursor && g.offset == 0).then_some((g.x.min(g.w - 1), top + g.y));
        }
    }
}
