use super::*;
use git::blame::{Blame, Card};

pub(super) struct Column {
    pub width: usize,
    author: usize,
    date: bool,
    hash: bool,
    color: Color,
}

impl Column {
    pub fn new(settings: &settings::Settings, available: usize) -> Self {
        let config = &settings.0["git_blame"];
        let limit = if config["enabled"] == true {
            available / 2
        } else {
            0
        };
        let min_author = if config["show_author"] != false { 7 } else { 0 };
        let date = config["show_date"] != false && limit >= min_author + 12;
        let hash =
            config["show_hash"] != false && limit >= min_author + 10 + usize::from(date) * 11;
        let fixed = usize::from(date) * 11 + usize::from(hash) * 9;
        let author = if min_author > 0 {
            limit.saturating_sub(fixed + 1).min(19)
        } else {
            0
        };
        let width = if author + fixed > 0 {
            author + fixed + 1
        } else {
            0
        };
        Self {
            width,
            author,
            date,
            hash,
            color: settings.color("git_blame", "color"),
        }
    }

    pub fn draw(
        &self,
        s: &mut Screen,
        x: usize,
        y: usize,
        bg: u8,
        line: Option<&git::blame::Line>,
        placeholder: &str,
    ) {
        if self.width == 0 {
            return;
        }
        let color = if bg == BAR { TEXT.into() } else { self.color };
        let end = x + self.width - 1;
        s.text(end, y, 1, DIM, bg, "│");
        let Some(info) = line.filter(|l| l.committed()) else {
            let text = if line.is_some() {
                " Не закоммичено"
            } else {
                placeholder
            };
            s.text(x, y, end - x, color, bg, text);
            return;
        };
        let mut start = x;
        if self.author > 0 {
            s.text(
                start,
                y,
                self.author,
                color,
                bg,
                &format!(" {}", info.author),
            );
            start += self.author;
        }
        if self.date {
            s.text(start, y, 11, color, bg, &format!(" {}", info.date));
            start += 11;
        }
        if self.hash {
            s.text(start, y, 9, color, bg, &format!(" {}", &info.id[..8]));
        }
    }
}

impl App {
    // All pointer, wrapping, drag and centering math uses the same origin.
    pub(crate) fn code_start(&self, side: usize) -> usize {
        let gutter = gutter_width(self.tabs.get(self.tab).map_or(0, |b| b.lines.len()));
        let col = Column::new(&self.settings, self.size.0.saturating_sub(side + gutter));
        side + col.width + gutter
    }
}

pub(super) fn draw_status(
    s: &mut Screen,
    y: usize,
    blame: &Blame,
    settings: &settings::Settings,
    b: &Buffer,
) {
    if let Some(error) = blame.error() {
        s.line(y, DIM, BG, &format!(" Git · {error}"));
        return;
    }
    let Some(line) = blame.line(b, b.y) else {
        let empty_end = b.y + 1 == b.lines.len() && b.line().is_empty();
        s.line(
            y,
            DIM,
            BG,
            if empty_end {
                " Не закоммичено"
            } else {
                " Git …"
            },
        );
        return;
    };
    if !line.committed() {
        s.line(y, GOLD, BG, " Не закоммичено");
        return;
    }

    let config = &settings.0["git_blame"];
    let hint = if s.w >= 80 {
        " Space g B коммит "
    } else {
        ""
    };
    let end = s.w - columns(hint);
    let muted = settings.color("git_blame", "color");
    s.line(y, DIM, BG, "");
    let mut x = 1;
    for (enabled, value, color, limit) in [
        ("show_author", line.author.as_str(), CYAN.into(), end / 3),
        ("show_date", line.date.as_str(), muted, end),
        ("show_hash", &line.id[..8], GOLD.into(), end),
        ("show_message", line.summary.as_str(), TEXT.into(), end),
    ] {
        if config[enabled] == false || value.is_empty() {
            continue;
        }
        if x > 1 {
            if x + 4 >= end {
                break;
            }
            s.text(x, y, 3, DIM, BG, " · ");
            x += 3;
        }
        let width = limit.min(end - x);
        let len = columns(value);
        if len > width {
            s.text(x, y, width - 1, color, BG, value);
            s.text(x + width - 1, y, 1, color, BG, "…");
        } else {
            s.text(x, y, len, color, BG, value);
        }
        x += len.min(width);
    }
    s.text(end, y, s.w - end, BLUE, BAR, hint);
}

pub(super) fn draw_card(s: &mut Screen, card: &Card, bottom: usize) {
    let w = s.w;
    let top = card.list_top(bottom);
    s.line(2, CYAN, BAR, &format!(" ← Назад   Коммит  {}", card.id));
    if top > 3 {
        s.line(3, TEXT, BG, &format!("  {}   {}", card.author, card.date));
    }
    if top > 4 {
        let branches = if card.branches_pending() {
            "загрузка…".into()
        } else if card.branches.is_empty() {
            "нет".into()
        } else {
            card.branches
                .iter()
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        };
        s.line(
            4,
            PURPLE,
            BG,
            &format!(
                "  b  Ветки с коммитом ({})   {branches}",
                card.branches.len()
            ),
        );
    }
    for (n, line) in card.message.lines().take(top.saturating_sub(6)).enumerate() {
        s.line(
            5 + n,
            if n == 0 { TEXT } else { DIM },
            BG,
            &format!("  {line}"),
        );
    }
    if top > 5 {
        let heading = if !card.error.is_empty() {
            format!("  {}", card.error)
        } else if card.files.is_empty() && card.running() {
            "  Загрузка…".into()
        } else {
            format!("  Изменённые файлы ({})", card.files.len())
        };
        s.line(
            top - 1,
            if card.error.is_empty() { BLUE } else { RED },
            BAR,
            &heading,
        );
    }
    let first = card.first(bottom);
    for (i, file) in card.files.iter().enumerate().skip(first).take(bottom - top) {
        let y = top + i - first;
        let (mark, bg) = if i == card.selected {
            ("▸", SELECT)
        } else {
            (" ", BG)
        };
        let color = match file.status {
            'A' => GREEN,
            'D' => RED,
            _ => GOLD,
        };
        s.text(0, y, 6, color, bg, &format!(" {mark} {}  ", file.status));
        s.text(
            6,
            y,
            w - 24,
            TEXT,
            bg,
            &path_tail(&file.path.to_string_lossy(), w - 24),
        );
        s.text(w - 18, y, 18, color, bg, &format!(" {:>15}", file.stats));
    }
}
