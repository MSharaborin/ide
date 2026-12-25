mod blame;
use super::*;
use diff::Version;
use projects::{BUTTON_WIDTH, Page};
use resize::Divider;
use std::fmt::Write as _;
use std::io::Write;
use syntax::*;
use terminal::{columns, width};
pub(crate) const BG: u8 = 234;
const BAR: u8 = 235;
const SELECT: u8 = 237;
const RULER: u8 = 240;
const RULER_BG: u8 = 238;
const RED: u8 = 210;

// Breakpoint, at least five digits, scrollbar, and a space before the code.
pub(crate) fn gutter_width(lines: usize) -> usize {
    3 + (lines.max(1).ilog10() as usize + 1).max(5)
}

fn file_search_button(side: usize) -> &'static str {
    if side >= 24 { " / Поиск " } else { " / " }
}

fn path_tail(path: &str, limit: usize) -> String {
    let mut remaining = columns(path);
    if remaining <= limit {
        return path.to_owned();
    }
    for (offset, ch) in path.char_indices() {
        remaining -= width(ch);
        if remaining < limit {
            return format!("…{}", &path[offset + ch.len_utf8()..]);
        }
    }
    String::new()
}

pub(crate) struct Screen {
    pub(crate) data: String,
    #[cfg(target_os = "macos")]
    fonts: Option<fonts::Frame>,
    w: usize,
    h: usize,
    pub(crate) cursor: Option<(usize, usize)>,
}
impl Screen {
    pub(crate) fn at(&mut self, x: usize, y: usize, fg: impl Into<Color>, bg: impl Into<Color>) {
        let (fg, bg) = (fg.into(), bg.into());
        #[cfg(target_os = "macos")]
        if let Some(frame) = &mut self.fonts {
            frame.finish(&self.data);
        }
        write!(
            self.data,
            "\x1b[{};{}H\x1b[38;{};48;{}m",
            y + 1,
            x + 1,
            fg,
            bg
        )
        .unwrap();
        #[cfg(target_os = "macos")]
        if let Some(frame) = &mut self.fonts {
            frame.start(self.data.len(), x, y, fg, bg);
        }
    }
    fn text(&mut self, x: usize, y: usize, n: usize, fg: impl Into<Color>, bg: u8, s: &str) {
        if x >= self.w || y >= self.h || n == 0 {
            return;
        }
        self.at(x, y, fg, bg);
        let mut left = n.min(self.w - x);
        for c in s.chars() {
            let size = width(c);
            if size > left {
                break;
            }
            left -= size;
            if c == '\t' {
                self.data.push_str("    ")
            } else {
                self.data.push(if c.is_control() { '�' } else { c })
            }
        }
        self.data.extend(std::iter::repeat_n(' ', left))
    }
    fn line(&mut self, y: usize, fg: u8, bg: u8, s: &str) {
        self.text(0, y, self.w, fg, bg, s)
    }
    fn file_status(&mut self, y: usize, branch: &str, path: &str, details: &str) {
        let mut x = 9; // eight cells for the mode and one space
        let gap = if branch.is_empty() { 0 } else { 2 };
        let path_width = columns(path);
        let branch_width = columns(branch);
        // Borrow unused space from the usual 29-cell language/position field first.
        let needed = x + branch_width + gap + path_width + 1;
        let right = (self.w - 29).max(needed.min(self.w.saturating_sub(columns(details))));
        let room = right - x - gap - 1;
        if !branch.is_empty() {
            // If both labels are long, preserve the ends of the branch and file names.
            let width = branch_width.min(room - path_width.min(room / 2));
            self.text(x, y, width + gap, PURPLE, BAR, &path_tail(branch, width));
            x += width + gap;
        }
        let width = right - x - 1;
        self.text(x, y, width, TEXT, BAR, &path_tail(path, width));
        self.text(right, y, self.w - right, CYAN, BAR, details);
    }
    fn commit_editor(&mut self, x: usize, y: usize, height: usize, p: &Prompt, staged: usize) {
        let width = self.w - x - 1;
        self.text(
            x,
            y,
            width,
            BLUE,
            BAR,
            &format!("{}  ·  Staged {staged}", p.label),
        );
        // Wrap for display only. Preserve pasted line breaks in the actual message.
        let mut lines = Vec::new();
        let (mut start, mut col) = (0, 0);
        let mut cursor = None;
        for (i, ch) in p.text.char_indices() {
            let size = terminal::width(ch);
            if ch != '\n' && col + size > width {
                lines.push(&p.text[start..i]);
                start = i;
                col = 0;
            }
            if i == p.index {
                cursor = Some((col.min(width - 1), lines.len()));
            }
            if ch == '\n' {
                lines.push(&p.text[start..i]);
                start = i + 1;
                col = 0;
            } else {
                col += size;
            }
        }
        lines.push(&p.text[start..]);
        if col == width {
            lines.push("");
            col = 0;
        }
        let (cx, cy) = cursor.unwrap_or((col, lines.len() - 1));
        let top = (cy + 1).saturating_sub(height - 1);
        for (i, line) in lines.iter().skip(top).take(height - 1).enumerate() {
            self.text(
                x,
                y + 1 + i,
                width,
                TEXT,
                if top + i == cy { SELECT } else { BG },
                line,
            );
        }
        self.cursor = Some((x + cx, y + 1 + cy - top));
    }
    fn flush(mut self) -> io::Result<()> {
        if let Some((x, y)) = self.cursor
            && x < self.w
            && y < self.h
        {
            write!(self.data, "\x1b[{};{}H\x1b[?25h", y + 1, x + 1).unwrap()
        }
        let mut out = io::stdout().lock();
        out.write_all(self.data.as_bytes())?;
        out.flush()
    }
}
impl App {
    pub fn draw(&mut self) -> io::Result<()> {
        let (w, h) = self.size;
        let mut s = Screen {
            #[cfg(target_os = "macos")]
            fonts: self.fonts.frame(w, h),
            data: "\x1b[?25l\x1b[0m\x1b[48;5;234m\x1b[2J".into(),
            w,
            h,
            cursor: None,
        };
        if w < 48 || h < 12 {
            s.line(0, GOLD, BG, "Минимум 48×12 · Ctrl+q");
            return s.flush();
        }
        let (side, bottom) = self.layout();
        let reading_help = self.panel == Some(Panel::Help) && self.focus == Focus::Panel;
        let mut unused_hint = String::new();
        let status = self.status_row();
        let name = self
            .tree
            .root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        s.line(0, TEXT, BAR, &format!("           {name}"));
        if w >= 80 {
            let venv = self.settings.venv(&self.tree.root);
            let label = venv
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|s| s.to_str())
                .unwrap_or("авто");
            s.text(
                w - 61,
                0,
                22,
                CYAN,
                BAR,
                &format!(" Py ▾ {}", path_tail(label, 15)),
            );
        }
        s.text(
            0,
            0,
            BUTTON_WIDTH,
            BG,
            BLUE,
            if self.menu.is_some() {
                "📂 Open ▴"
            } else {
                "📂 Open ▾"
            },
        );
        s.text(
            w - 39,
            0,
            9,
            GREEN,
            BAR,
            if self.job.is_some() {
                " ■ Stop"
            } else {
                " ▶ Run"
            },
        );
        s.text(w - 30, 0, 10, GOLD, BAR, " ◆ Debug");
        s.text(w - 20, 0, 20, PURPLE, BAR, " Git");
        let finding_file = self
            .prompt
            .as_ref()
            .is_some_and(|p| matches!(p.ask, Ask::Explorer));
        if side > 0 && !finding_file {
            let sources = self.settings.sources(&self.tree.root);
            let test_roots = self.test_roots();
            let git = self.settings.highlight_git().then_some(&self.git);
            let focused = self.focus == Focus::Tree;
            let mut header = if sources.contains(&self.tree.root) {
                if side >= 17 {
                    "◆ PROJECT [S]"
                } else {
                    "◆ PROJECT"
                }
            } else {
                "◇ PROJECT"
            }
            .to_owned();
            if !self.tree.marked.is_empty() {
                let _ = write!(header, "  ✓ {}", self.tree.marked.len());
            }
            s.text(0, 1, side, if focused { BLUE } else { DIM }, BAR, &header);
            let button = file_search_button(side);
            let size = columns(button);
            s.text(side - size - 1, 1, size, CYAN, SELECT, button);
            if !reading_help {
                self.tree.top = self
                    .tree
                    .top
                    .min(self.tree.index)
                    .max((self.tree.index + 1).saturating_sub(bottom - 2));
            }
            for y in 2..bottom {
                let i = self.tree.top + y - 2;
                if let Some((p, depth, d)) = self.tree.rows.get(i) {
                    let selected = i == self.tree.index;
                    let marked = self.tree.marked.contains(p);
                    let source = *d && sources.contains(p);
                    let tests = *d && test_roots.contains(p);
                    let group = git.and_then(|git| git.explorer_group(p, *d));
                    let mark = if *d {
                        if self.tree.open.contains(p) {
                            "▾"
                        } else {
                            "▸"
                        }
                    } else if self.tabs.iter().any(|b| b.path == *p && b.dirty()) {
                        "●"
                    } else {
                        " "
                    };
                    s.text(
                        0,
                        y,
                        side - 1,
                        if let Some(group) = group {
                            self.settings.git_color(group)
                        } else if tests || marked {
                            GREEN.into()
                        } else if source {
                            CYAN.into()
                        } else if *d {
                            BLUE.into()
                        } else {
                            TEXT.into()
                        },
                        if selected && focused { SELECT } else { BAR },
                        &format!(
                            "{}{}{} {}{}{}{}",
                            if source {
                                "◆"
                            } else if *d {
                                "◇"
                            } else if marked {
                                "☑"
                            } else {
                                "☐"
                            },
                            "  ".repeat(*depth),
                            mark,
                            if *d && group.is_some() { "[G] " } else { "" },
                            if source { "[S] " } else { "" },
                            if tests { "[T] " } else { "" },
                            p.file_name().unwrap().to_string_lossy()
                        ),
                    );
                } else {
                    s.text(0, y, side - 1, TEXT, BAR, "")
                }
            }
        }
        if side > 0 {
            self.draw_divider(&mut s, side, 1, bottom);
        }
        self.tab_areas.clear();
        let mut x = side;
        let tabs = self.tab_labels(false);
        let active = self.view_index();
        let mut start = active;
        let tab_width = |label: &str| columns(label) + 4;
        let mut total = tabs.get(start).map_or(0, |t| tab_width(t));
        while start > 0 && total + tab_width(&tabs[start - 1]) <= w - side {
            start -= 1;
            total += tab_width(&tabs[start]);
        }
        for (i, t) in tabs.iter().enumerate().skip(start) {
            if w - x < 5 {
                break;
            }
            let n = tab_width(t).min(w - x);
            self.tab_areas.push((x, x + n, i));
            let bg = if i == active { SELECT } else { BAR };
            s.text(
                x,
                1,
                n - 3,
                if i == active { BLUE } else { DIM },
                bg,
                &format!(" {t}"),
            );
            s.text(x + n - 3, 1, 3, TEXT, bg, " × ");
            x += n
        }
        if self.view != View::File {
            self.draw_review(&mut s, bottom);
        } else if let Some(b) = self.tabs.get_mut(self.tab) {
            let height = bottom - 2;
            let conflicts = self.git.conflicted(&b.path);
            let gutter = gutter_width(b.lines.len());
            let authors = blame::Column::new(&self.settings, w - side - gutter);
            let numbers = side + authors.width;
            let code = numbers + gutter;
            b.sync_wrap(&self.settings, w - code);
            let wrap = b.wrap.width > 0;
            if !reading_help {
                b.follow(height, w - code);
            }
            // After a resize or a centered jump, keep short files aligned with the track.
            if b.screen_len() <= height {
                b.set_screen_top(0);
            }
            let top = b.screen_top();
            // The first cell beyond the limit is measured from the start of the code.
            let limit = self.settings.max_line_length();
            let ruler = (!wrap && limit > 0 && (b.left..b.left + w - code).contains(&limit))
                .then_some(limit);
            let guides = self.settings.indent_guides(b);
            let mut protected = Vec::new();
            let mut syntax = b.syntax_at_top();
            let analysis = (!self.insert && self.settings.0["highlight_unused"] != false)
                .then(|| b.analysis());
            for visual in top..(top + height).min(b.screen_len()) {
                let part = b.wrap.part(visual);
                let row = part.row;
                let original = &b.lines[row];
                let line = part.text(original);
                let y = 2 + visual - top;
                let issues = b.row_diagnostics(row);
                let error = issues.iter().any(|d| d.error);
                if row == b.y && !issues.is_empty() {
                    let d = issues
                        .iter()
                        .min_by_key(|d| (d.col.abs_diff(b.x), !d.error))
                        .unwrap();
                    let _ = write!(unused_hint, " {} · {}", d.source, d.message);
                }
                let warnings = analysis.and_then(|index| index.unused.get(&row));
                if row == b.y
                    && let Some(warnings) = warnings
                {
                    unused_hint.push_str(" Нет обращений в файле");
                    for warning in warnings {
                        let _ = write!(
                            unused_hint,
                            " · {} {}",
                            warning.kind,
                            &line[warning.span.clone()]
                        );
                    }
                }
                let stopped = self.debug.paused
                    && self
                        .debug
                        .pause()
                        .location
                        .as_ref()
                        .is_some_and(|(path, n)| *path == b.path && *n == row);
                let selection = b.selected_columns(row);
                let bg = if matches!(b.anchor, Some(Selection::Lines(_)))
                    && b.selected_rows().contains(&row)
                {
                    24
                } else if conflicts
                    && let Some(marker) = git::conflicts::marker(original.as_bytes())
                {
                    match marker {
                        b'<' => 24,
                        b'>' => 22,
                        _ => 58,
                    }
                } else if stopped {
                    58
                } else if row == b.y {
                    BAR
                } else {
                    BG
                };
                let bp = b.points.contains(&row);
                if authors.width > 0 {
                    let show = part.byte == 0 || visual == top;
                    let info = if show { self.blame.line(b, row) } else { None };
                    let placeholder = if show && visual == top {
                        self.blame.error().unwrap_or(" …")
                    } else {
                        ""
                    };
                    authors.draw(&mut s, side, y, bg, info, placeholder);
                }
                if part.byte > 0 {
                    s.text(numbers, y, gutter, DIM, bg, "↪");
                } else {
                    s.text(
                        numbers,
                        y,
                        gutter,
                        if bp || error {
                            RED
                        } else if stopped || !issues.is_empty() || warnings.is_some() {
                            GOLD
                        } else if row == b.y {
                            TEXT
                        } else {
                            DIM
                        },
                        bg,
                        &format!(
                            "{}{:>digits$}  ",
                            if stopped && self.debug.in_history() {
                                "◀"
                            } else if stopped {
                                "▶"
                            } else if bp {
                                "●"
                            } else if !issues.is_empty() || warnings.is_some() {
                                "!"
                            } else {
                                " "
                            },
                            row + 1,
                            digits = gutter - 3
                        ),
                    );
                }
                if bg != BG {
                    s.text(code, y, w - code, TEXT, bg, "")
                }
                let mut col = 0;
                let mut pos = part.byte;
                let mut character = part.character;
                let mut guide = ruler;
                let indent = if let Some((step, _)) = guides
                    && part.byte == 0
                    && matches!(bg, BG | BAR)
                {
                    let depth = b.guide_indent(row);
                    (depth - depth % step).min(b.left + w - code)
                } else {
                    0
                };
                protected.clear();
                let mut matches = b.query.iter().flat_map(|query| query.find_iter(original));
                let mut selected = matches.next();
                s.at(code, y, TEXT, bg);
                let mut draw_token = |token: &str, color| {
                    let mut style = None;
                    for c in token.chars() {
                        if !wrap && col >= b.left + w - code {
                            break;
                        }
                        let size = width(c);
                        if col >= b.left && col + size <= b.left + w - code
                            || c == '\t' && col + size > b.left && col < b.left + w - code
                        {
                            while selected.is_some_and(|m| m.end() <= pos) {
                                selected = matches.next()
                            }
                            let active = selected.is_some_and(|m| m.start() <= pos);
                            let mut colors =
                                if selection.as_ref().is_some_and(|r| r.contains(&character)) {
                                    (TEXT, 24)
                                } else if active {
                                    (BG, GOLD)
                                } else if warnings.is_some_and(|list| {
                                    list.iter().any(|entry| entry.span.contains(&pos))
                                }) {
                                    (DIM, bg)
                                } else {
                                    (color, bg)
                                };
                            // Never draw a line over a glyph or a selection/search highlight.
                            if col < indent && !matches!(colors.1, BG | BAR) {
                                protected.push(col..col + size);
                            }
                            if guide.is_some_and(|n| (col..col + size).contains(&n)) {
                                if !matches!(colors.1, BG | BAR) {
                                    guide = None;
                                } else if !matches!(c, ' ' | '\t') {
                                    colors.1 = RULER_BG;
                                    guide = None;
                                }
                            }
                            if style != Some(colors) {
                                s.at(code + col.saturating_sub(b.left), y, colors.0, colors.1);
                                style = Some(colors)
                            }
                            if c == '\t' {
                                let visible = (col + size).min(b.left + w - code) - col.max(b.left);
                                s.data.extend(std::iter::repeat_n(' ', visible));
                            } else {
                                s.data.push(if c.is_control() { '�' } else { c })
                            }
                        }
                        col += size;
                        character += 1;
                        pos += c.len_utf8()
                    }
                };
                if wrap {
                    // Plain text and Markdown use one color for the entire logical line.
                    syntax.spans(original, |_, color| draw_token(line, color));
                } else {
                    syntax.spans(line, draw_token);
                }
                if let Some((step, color)) = guides
                    && indent > b.left
                {
                    if col < indent && selection.as_ref().is_some_and(|r| r.contains(&character)) {
                        protected.push(col..indent);
                    }
                    let mut blocked = protected.iter().peekable();
                    for n in (b.left.next_multiple_of(step)..indent).step_by(step) {
                        while blocked.next_if(|span| span.end <= n).is_some() {}
                        if Some(n) != ruler && blocked.peek().is_none_or(|span| span.start > n) {
                            s.text(code + n - b.left, y, 1, color, bg, "│");
                        }
                    }
                }
                if let Some(n) = guide {
                    s.text(code + n - b.left, y, 1, RULER, bg, "│");
                }
                if col >= b.left
                    && col < b.left + w - code
                    && pos == original.len()
                    && selection.is_some_and(|r| r.contains(&character))
                {
                    s.text(code + col - b.left, y, 1, TEXT, 24, " ");
                }
            }
            if let Some(n) = ruler {
                for y in 2 + b.screen_len().saturating_sub(top)..bottom {
                    s.text(code + n - b.left, y, 1, RULER, BG, "│");
                }
            }
            if let Some(style) = self.settings.scrollbar() {
                style.draw(&mut s, b, code - 2, height);
            }
            if self.focus == Focus::Editor {
                let (visual, col) = b.screen_cursor();
                let (x, y) = ((code + col - b.left).min(w - 1), 2 + visual - top);
                s.cursor = Some((x, y));
                if self.insert
                    && let Some(menu) = &mut self.completion
                {
                    let below = bottom.saturating_sub(y + 1);
                    let above = y.saturating_sub(2);
                    let count = menu.items.len().min(7).min(below.max(above));
                    if count > 0 {
                        let first = (menu.selected + 1).saturating_sub(count);
                        let top = if below >= count { y + 1 } else { y - count };
                        let width = (menu
                            .items
                            .iter()
                            .skip(first)
                            .take(count)
                            .map(|name| columns(name) + columns(menu.suffix(name)))
                            .max()
                            .unwrap_or_default()
                            + 7)
                        .clamp(16, 44)
                        .min(w - code);
                        let left = x.min(w - width);
                        menu.area = Some((left, top, width, count, first));
                        for (i, name) in menu.items.iter().enumerate().skip(first).take(count) {
                            let selected = i == menu.selected;
                            let bg = if selected { BLUE } else { SELECT };
                            let keyword =
                                !menu.paths && syntax::keywords(b.lang()).contains(&name.as_str());
                            let directory = menu.paths && name.ends_with('/');
                            let suffix = menu.suffix(name);
                            let fg = if selected {
                                BG
                            } else if keyword || directory {
                                PURPLE
                            } else {
                                CYAN
                            };
                            s.text(
                                left,
                                top + i - first,
                                width,
                                fg,
                                bg,
                                &format!(
                                    " {} {}{}",
                                    if directory {
                                        "dir"
                                    } else if menu.paths {
                                        "file"
                                    } else if i >= menu.local_count
                                        || (!suffix.is_empty() && !menu.derive_pair)
                                    {
                                        "lsp"
                                    } else if keyword {
                                        "key"
                                    } else if b.lang() == "Rust" && completion::rust_builtin(name) {
                                        "std"
                                    } else {
                                        "var"
                                    },
                                    name,
                                    suffix
                                ),
                            );
                        }
                    }
                }
            }
        } else {
            let y = bottom / 2;
            for (i, label) in [
                "  IDE  /  Rust + Python + C",
                "  Space f f   Открыть файл",
                "  Space f g   Поиск текста",
                "  Space g g   Git",
                "  Space h     Все команды",
                "  Space z     Размеры панелей",
                "  Space ,     Настройки",
            ]
            .iter()
            .enumerate()
            {
                if y + i < bottom {
                    s.text(
                        side + 3,
                        y + i,
                        w - side - 3,
                        if i == 0 { BLUE } else { DIM },
                        BG,
                        label,
                    )
                }
            }
        }
        if let Some(panel) = self.panel {
            self.draw_panel(&mut s, panel, bottom)
        }
        let visual = self.editor_selection();
        let composing = self
            .prompt
            .as_ref()
            .is_some_and(|p| matches!(p.ask, Ask::Commit));
        let mode = if composing {
            " COMMIT "
        } else if self.insert {
            " INSERT "
        } else if visual {
            " VISUAL "
        } else {
            match self.focus {
                Focus::Editor if self.active_diff().is_some() => " DIFF   ",
                Focus::Editor if self.view == View::Commit => " COMMIT ",
                Focus::Editor if self.view == View::History => " LOG    ",
                Focus::Editor if self.view == View::Compare => " COMPARE",
                Focus::Editor => " NORMAL ",
                Focus::Tree => " FILES  ",
                Focus::Panel => " PANEL  ",
            }
        };
        s.line(status, TEXT, BAR, "");
        s.text(
            0,
            status,
            8,
            BG,
            if self.insert { GREEN } else { BLUE },
            mode,
        );
        if self.shell_focused() {
            s.text(
                9,
                status,
                w - 9,
                CYAN,
                BAR,
                "TERMINAL   Ctrl+W к коду   Ctrl+C прервать",
            );
        } else if self.docker_focused() {
            let d = &self.docker;
            let label = if d.logs_focused {
                let count = d.log.lines.len();
                let (row, col) = d.log.output_point();
                format!(
                    "{} · Логи {}/{} · столбец {}",
                    d.context(),
                    (row + 1).min(count),
                    count,
                    col + 1
                )
            } else {
                format!(
                    "{} · Контейнеры {} · {}",
                    d.context(),
                    d.containers.len(),
                    d.selected().map_or("", |c| c.name())
                )
            };
            s.text(9, status, w - 9, CYAN, BAR, &label);
        } else if self.output_focused() {
            let (row, col) = self.log.output_point();
            let count = self.log.lines.len();
            let mode = if self.log.output.selecting() {
                " · выделение"
            } else {
                ""
            };
            s.text(
                9,
                status,
                w - 9,
                CYAN,
                BAR,
                &format!(
                    "OUTPUT  {}/{}  столбец {}{mode}",
                    (row + 1).min(count),
                    count,
                    col + 1
                ),
            );
        } else if self.panel == Some(Panel::Git) && self.focus == Focus::Panel {
            let tree = &self.git.changes;
            if let Some(row) = tree.rows.get(tree.index) {
                let path = match &row.entry {
                    git::Entry::Header(_) => None,
                    git::Entry::Folder(path) => Some(path),
                    git::Entry::File(i) => Some(&self.git.files[*i].path),
                };
                let mode = if tree.filter.is_some() {
                    "Фильтр"
                } else {
                    "Все"
                };
                let label = format!(
                    "{mode} · {}   {}/{}   ",
                    row.group.label(),
                    tree.index + 1,
                    tree.rows.len()
                );
                s.text(9, status, w - 9, CYAN, BAR, &label);
                let x = 9 + columns(&label);
                if let Some(path) = path
                    && x < w
                {
                    s.text(
                        x,
                        status,
                        w - x,
                        TEXT,
                        BAR,
                        &path_tail(&path.to_string_lossy(), w - x),
                    );
                }
            }
        } else if let Some(d) = self.active_diff() {
            let from = match &d.source.version {
                Version::Work => "Индекс → рабочая копия".to_string(),
                Version::Index => "HEAD → индекс".to_string(),
                Version::Commit(id) => format!("{} · только чтение", &id[..8]),
                Version::Conflict => "Конфликт · ours ↔ theirs".into(),
                Version::Branch { reference, work } => format!(
                    "{} ↔ {}",
                    git::operations::short_ref(reference),
                    if *work {
                        "На диске"
                    } else {
                        &self.git.branch
                    }
                ),
            };
            s.text(
                9,
                status,
                w - 9,
                TEXT,
                BAR,
                &format!("{from}   {}", d.source.path.display()),
            );
        } else if self.view == View::Commit
            && let Some(c) = &self.blame.card
        {
            let path = c
                .files
                .get(c.selected)
                .map_or_else(String::new, |f| f.path.display().to_string());
            s.text(
                9,
                status,
                w - 9,
                CYAN,
                BAR,
                &format!("{}   {path}", &c.id[..8]),
            );
        } else if self.view == View::Compare
            && let Some(c) = &self.git.compare
        {
            s.text(9, status, w - 9, CYAN, BAR, &c.title(&self.git.branch));
        } else if self.view == View::History {
            s.text(
                9,
                status,
                w - 9,
                TEXT,
                BAR,
                &format!(
                    "История · {}",
                    self.git
                        .history_ref
                        .as_deref()
                        .map(git::operations::short_ref)
                        .unwrap_or(&self.git.branch)
                ),
            );
        } else {
            let service = self.git.service.as_ref().map(|_| self.git.label());
            let branch = service.as_deref().unwrap_or(&self.git.branch);
            if let Some(b) = self.tabs.get(self.tab) {
                let path = b.path.strip_prefix(&self.tree.root).unwrap_or(&b.path);
                s.file_status(
                    status,
                    branch,
                    &path.to_string_lossy(),
                    &format!("{}  UTF-8   {}:{}", b.lang(), b.y + 1, b.x + 1),
                );
                if status < h - 2 {
                    blame::draw_status(&mut s, status + 1, &self.blame, &self.settings, b);
                }
            } else if !branch.is_empty() {
                s.text(9, status, w - 9, PURPLE, BAR, branch);
            }
        }
        let jump_hint;
        let hint = if self.shell_focused() {
            " Ctrl+Q / [■] завершить   × скрыть   PgUp/Dn прокрутка"
        } else if self.panel == Some(Panel::Terminal) && !self.insert {
            " Space t в терминал   Space T завершить   Esc скрыть   Space z размер"
        } else if self.insert && self.completion.as_ref().is_some_and(|m| m.paths) {
            " ↑ ↓ выбор   Tab/Enter вставить путь   Ctrl+E скрыть   Esc NORMAL"
        } else if self.completion.is_some() && self.insert {
            " ↑ ↓ выбор   Enter принять   Ctrl+E скрыть   Esc NORMAL"
        } else if self.focus == Focus::Editor
            && self.view == View::File
            && !self.insert
            && self
                .tabs
                .get(self.tab)
                .is_some_and(|b| self.git.conflicted(&b.path))
        {
            " Space g 1 верх   2 низ   3 обе   [x / ]x конфликты   Ctrl+S сохранить   Space g g → a в индекс"
        } else if self.panel == Some(Panel::Git) && self.focus != Focus::Panel {
            " Git · просмотр   Space g r репозитории   Space g g управление   Esc закрыть"
        } else if self.insert {
            " Shift+Enter перенос   Ctrl+N / Ctrl+P подсказки   Ctrl+/ комментарий   Shift+Tab отступ   Esc NORMAL"
        } else if visual && self.settings.0["surround_selection"] != false {
            " P заменить из буфера   r символ   ~ регистр   () [] {} '' \"\" обрамить   y копировать   iw слово   d вырезать   Esc снять"
        } else if visual {
            " P заменить из буфера   r символ   ~ регистр   y/Ctrl+C копировать   iw слово   d вырезать   < > отступ   Esc снять"
        } else if reading_help {
            if w < 72 {
                " / поиск  n/N  ← → раздел  ↑ ↓ текст  Esc назад"
            } else {
                " / или Ctrl+F поиск   n/N далее/назад   ← → раздел   ↑ ↓ прокрутка   PgUp/PgDn листать   Home/End   Esc назад"
            }
        } else if self.focus == Focus::Tree {
            " / поиск файла   S Source   T тесты   Space p v venv   v отметить   y копировать   p вставить   a файл   A папка   r имя   D удалить   Space h помощь"
        } else if self.panel == Some(Panel::Git) && self.focus == Focus::Panel {
            if self.git.progress == Some(git::operations::Operation::Merge) {
                " d сравнить  Enter решить  O ours  T theirs  a в индекс  C продолжить  A отменить  4 конфликты  r обновить"
            } else if self.git.progress.is_some() {
                " d сравнить  Enter решить  O ours  T theirs  a в индекс  C продолжить  A отменить  S пропустить  4 конфликты"
            } else if self.git.files.iter().any(git::File::conflicted) {
                " d сравнить  Enter решить  O ours  T theirs  a в индекс  4 конфликты  r обновить"
            } else {
                " R репозитории  b ветки  Space g d сравнить  x конфликты  m merge  M rebase  h история  f fetch  p pull  P push  c коммит  o открыть  s переключить  a stage  u unstage  i init/origin  0 все  1 Staged  2 Unstaged  3 Untracked"
            }
        } else if self.docker_focused() {
            if self.docker.logs_focused {
                " Tab контейнеры   / поиск   n/N далее   v/V выделить   y копировать   G вниз   f поток   r обновить   Space D к коду"
            } else {
                " Enter открыть   Tab логи   r обновить   / поиск   n/N далее   f поток   gg/G начало/конец   Space D к коду"
            }
        } else if self.panel == Some(Panel::Docker) {
            " Space D перейти в Docker   Esc закрыть   Space z размеры"
        } else if self.output_focused() {
            " / поиск  n/N совпадения  v/V выделить  y копировать  gg/G начало/конец  Space r o к коду  Esc закрыть"
        } else if self.focus == Focus::Panel
            && self.panel == Some(Panel::Debug)
            && !self.debug.paused
        {
            " Выделите мышью для копирования   PgUp/PgDn прокрутка   Esc закрыть"
        } else if self.view == View::Compare
            && let Some(c) = &self.git.compare
        {
            if c.log.is_some() {
                " Tab к сравнению   < выбранная ветка   > текущая ветка   Enter открыть   [ ] страницы   Esc назад"
            } else if c.reference.is_none() || c.files.get(c.selected).is_some_and(|f| f.conflict) {
                " Enter сравнить стороны   o решить в редакторе   O ours   T theirs   r обновить   Esc назад"
            } else {
                " Enter Diff   Tab коммиты   w правки на диске   b ветка   m merge   o открыть   r обновить   Esc назад"
            }
        } else if self.view == View::Commit {
            if self.active_diff().is_some() {
                " Esc к файлам   [ ] фрагменты   ↑ ↓ строки   ← → сдвиг   q в редактор"
            } else {
                " Enter Diff   b ветки   j/k файлы   Esc или q в редактор"
            }
        } else if self.view == View::Diff
            && self
                .git
                .diff
                .as_ref()
                .is_some_and(|d| d.source.version == Version::Conflict)
        {
            " Enter решить в редакторе   O весь файл ours   T весь файл theirs   [ ] фрагменты   Esc назад"
        } else if self.view == View::Diff {
            " o редактировать   [ ] фрагменты   ↑ ↓ строки   ← → сдвиг   r обновить   Esc назад"
        } else if self.view == View::History {
            if self.git.history.as_ref().is_some_and(|h| h.files.is_some()) {
                " Enter Diff   o редактировать файл   Esc назад"
            } else {
                " b история ветки   p cherry-pick   s squash до HEAD   v revert   Enter файлы   [ ] страницы   r обновить   Esc назад"
            }
        } else if self.debug.in_history() {
            " ИСТОРИЯ · Space d l к текущей паузе   Shift+F10 / F10 шаги   Shift+F8 / F8 точки"
        } else if self.panel == Some(Panel::Debug) && self.debug.paused {
            " F10 шаг   Shift+F10 назад   F8 / Shift+F8 точки   F9 точка   F11 внутрь   Shift+F5 стоп"
        } else if self.focus == Focus::Editor && !unused_hint.is_empty() {
            &unused_hint
        } else if self.panel == Some(Panel::Output) {
            " Space r o перейти в OUTPUT   Esc скрыть   Space r s стоп   Space h помощь"
        } else if self.focus == Focus::Editor && self.view == View::File && !self.jumps.is_empty() {
            jump_hint = format!(
                " {}   gd определение   / поиск   Space h помощь",
                self.jumps.hint()
            );
            &jump_hint
        } else {
            " w/b/e по словам   v выделить   V строки   P вставить ниже   Ctrl+/ комментарий   gd определение   / поиск   Space h помощь"
        };
        if self.resize.is_some() {
            s.cursor = None;
            s.line(h - 1, CYAN, SELECT, &self.resize_hint());
        } else if reading_help
            && let Some(find) = &self.help.search
            && find.typing
        {
            let hint = if w >= 84 {
                "  ↑ ↓ выбор   Enter читать   Esc отмена"
            } else {
                ""
            };
            let suffix = format!("  {}{hint} ", find.counter());
            let label = " Поиск HELP  ";
            let room = w.saturating_sub(columns(label) + columns(&suffix) + 1);
            let text = format!("{label}{}", path_tail(&find.query, room));
            s.line(h - 1, TEXT, SELECT, &text);
            s.text(
                w - columns(&suffix),
                h - 1,
                columns(&suffix),
                CYAN,
                SELECT,
                &suffix,
            );
            s.cursor = Some((columns(&text), h - 1));
        } else if let Some(search) = &self.search {
            self.draw_search(&mut s, search);
        } else if self.menu.is_some() {
            self.draw_menu(&mut s);
        } else if composing {
            if !self.message.is_empty() {
                s.line(h - 1, GOLD, BG, &self.message);
            } else if !self.git.files.iter().any(git::File::staged) {
                s.line(
                    h - 1,
                    GOLD,
                    BG,
                    " Нет файлов в Staged · Esc к файлам, a добавить, c вернуться к сообщению",
                );
            } else {
                s.line(
                    h - 1,
                    CYAN,
                    BG,
                    " Enter создать коммит   Esc к файлам   Ctrl+U очистить",
                );
            }
        } else if let Some(p) = &self.prompt
            && matches!(
                p.ask,
                Ask::Tabs { .. }
                    | Ask::Explorer
                    | Ask::Repositories(_)
                    | Ask::GitTarget(..)
                    | Ask::Branches(_)
                    | Ask::CommitBranches
            )
        {
            self.draw_picker(&mut s, p);
        } else if let Some(p) = &self.prompt {
            if matches!(p.ask, Ask::GitConfirm(_) | Ask::Squash(_)) {
                s.line(h - 2, CYAN, BAR, &format!(" Git · {}", self.git.label()));
            }
            if matches!(p.ask, Ask::Origin) {
                s.text(
                    9,
                    h - 2,
                    w - 9,
                    CYAN,
                    BAR,
                    "Enter добавить · Esc пропустить · HTTPS или SSH · Ctrl+U очистить",
                );
            }
            let label = if matches!(p.ask, Ask::Venv | Ask::Origin | Ask::Squash(_)) {
                format!(
                    " {} {}",
                    p.label,
                    path_tail(&p.text, w.saturating_sub(columns(&p.label) + 3))
                )
            } else {
                format!(" {} {}", p.label, p.text)
            };
            s.line(h - 1, TEXT, SELECT, &label);
            if matches!(p.ask, Ask::Discard | Ask::Shell(_) | Ask::GitConfirm(_)) {
                s.text(w - 14, h - 1, 7, BG, RED, " [Да] ");
                s.text(w - 7, h - 1, 7, TEXT, BAR, " [Нет] ");
                s.cursor = None;
            } else {
                s.cursor = Some((columns(&label).min(w - 1), h - 1));
            }
            let skip = (p.index / 7) * 7;
            let items: Vec<_> = p.matches().skip(skip).take(7).collect();
            for (i, item) in items.iter().enumerate() {
                s.line(
                    h - 2 - items.len() + i,
                    TEXT,
                    if i + skip == p.index { SELECT } else { BAR },
                    &format!(
                        "  {}",
                        if matches!(p.ask, Ask::Venv) {
                            path_tail(item, w - 2)
                        } else {
                            (*item).clone()
                        }
                    ),
                )
            }
        } else if self.prefix == "r" {
            s.line(
                h - 1,
                BLUE,
                BG,
                " r   Нажмите символ для замены   Esc отмена",
            );
        } else if self.prefix == " " {
            s.line(
                h - 1,
                BLUE,
                BG,
                if self.settings.docker_enabled() {
                    " Space   t терминал   T завершить терминал   D Docker   r запуск и OUTPUT   g Git   h помощь"
                } else {
                    " Space   t терминал   T завершить терминал   r запуск и OUTPUT   g Git   h помощь"
                },
            );
        } else if self.prefix == " r" {
            s.line(h - 1, BLUE, BG, " Space r   r запуск   s стоп   o OUTPUT   Тесты · a все   f файл   t под курсором   l повторить");
        } else if self.prefix == " g" {
            s.line(h - 1, BLUE, BG, " Space g   g Git   b авторы   B коммит строки   d сравнить   x конфликты   r репозитории   m merge   M rebase   h история   1/2/3 решение   c коммит   f fetch   p pull   P push");
        } else if !self.prefix.is_empty() {
            s.line(h - 1, BLUE, BG, &self.prefix.replace(' ', " Space "))
        } else if !self.message.is_empty() {
            s.line(h - 1, GOLD, BG, &self.message)
        } else if self.view == View::File
            && self.focus == Focus::Editor
            && let Some(warning) = self.tabs.get(self.tab).and_then(Buffer::disk_warning)
        {
            s.line(h - 1, GOLD, BG, warning)
        } else {
            s.line(h - 1, DIM, BG, hint)
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(warning) = &self.fonts.warning
                && self.message.is_empty()
                && self.prompt.is_none()
                && self.search.is_none()
                && self.prefix.is_empty()
            {
                s.line(h - 1, GOLD, BG, warning);
            }
            if let Some(frame) = s.fonts.take() {
                self.fonts.draw(
                    frame,
                    &mut s.data,
                    &mut s.cursor,
                    (side, bottom, status),
                    self.view,
                    self.panel,
                );
            }
        }
        s.flush()
    }
    fn draw_picker(&self, s: &mut Screen, p: &Prompt) {
        let (x, width, first, rows) = p.picker_layout(self);
        let explorer = matches!(p.ask, Ask::Explorer);
        let scanning = matches!(&p.ask, Ask::Repositories(picker) if picker.scanning);
        let loading_branches = matches!(&p.ask, Ask::Branches(branches) if branches.is_empty());
        let count = p.matches().count();
        let prefix = if explorer {
            s.text(
                x,
                1,
                width,
                BLUE,
                BAR,
                &format!(" {}  {count}/{}", p.label, p.items.len()),
            );
            " / ".to_string()
        } else {
            let progress = if scanning || loading_branches {
                "…"
            } else {
                ""
            };
            format!(
                "  {}{progress}  {count}/{}  │ Поиск  ",
                p.label,
                p.items.len()
            )
        };
        let query = path_tail(&p.text, width.saturating_sub(columns(&prefix) + 1));
        let label = format!("{prefix}{query}");
        s.text(
            x,
            2,
            width,
            CYAN,
            if explorer { SELECT } else { BAR },
            &label,
        );
        s.cursor = Some((x + columns(&label).min(width - 1), 2));
        let mut bottom = 3;
        if count == 0 {
            s.text(
                x,
                bottom,
                width,
                DIM,
                SELECT,
                if scanning {
                    " Поиск репозиториев…"
                } else if loading_branches {
                    " Загрузка веток…"
                } else if width < 20 {
                    " Нет файлов"
                } else {
                    "  Ничего не найдено"
                },
            );
            bottom += 1;
        }
        for (i, (index, label)) in p.filtered().enumerate().skip(first).take(rows) {
            let remote = matches!(&p.ask, Ask::Branches(branches) if branches[index].remote());
            let marker = if matches!(p.ask, Ask::Branches(_)) {
                if i == p.index {
                    let kind = if remote {
                        "Удалённая"
                    } else {
                        "Локальная"
                    };
                    s.line(
                        s.h - 2,
                        TEXT,
                        BAR,
                        &path_tail(&format!("{kind} · {label}"), s.w),
                    );
                }
                if remote {
                    "↗"
                } else if label == &self.git.branch {
                    "✓"
                } else {
                    " "
                }
            } else if let Ask::Repositories(picker) = &p.ask {
                let repo = &picker.repos[index];
                if i == p.index {
                    s.line(
                        s.h - 2,
                        TEXT,
                        BAR,
                        &path_tail(&repo.root.to_string_lossy(), s.w),
                    );
                }
                if repo.root == self.git.root {
                    "✓"
                } else {
                    " "
                }
            } else if let Ask::GitTarget(_, names) = &p.ask
                && i == p.index
            {
                s.line(s.h - 2, TEXT, BAR, &path_tail(&names[index], s.w));
                "▸"
            } else if explorer && i == p.index {
                s.line(s.h - 2, TEXT, BAR, &path_tail(label, s.w));
                "▸"
            } else if matches!(p.ask, Ask::Tabs { .. }) && index == self.view_index() {
                "✓"
            } else {
                " "
            };
            let group = if explorer && self.settings.highlight_git() {
                self.git.explorer_group(&self.tree.root.join(label), false)
            } else {
                None
            };
            let (fg, bg) = if let Some(group) = group {
                (
                    self.settings.git_color(group),
                    if i == p.index { SELECT } else { BAR },
                )
            } else if remote {
                if i == p.index {
                    (BG.into(), RED)
                } else {
                    (RED.into(), SELECT)
                }
            } else if i == p.index {
                (BG.into(), BLUE)
            } else {
                (TEXT.into(), SELECT)
            };
            s.text(
                x,
                bottom,
                width,
                fg,
                bg,
                &format!(" {marker} {}", path_tail(label, width - 4)),
            );
            bottom += 1;
        }
        if explorer {
            for y in bottom..3 + rows {
                s.text(x, y, width, TEXT, BAR, "");
            }
            s.line(
                s.h - 1,
                DIM,
                BG,
                " ↑ ↓ выбор   Enter открыть   → показать в дереве   Esc назад   Ctrl+U очистить",
            );
            return;
        }
        s.text(
            x,
            bottom,
            width,
            DIM,
            BAR,
            if matches!(p.ask, Ask::Repositories(_)) {
                "  ↑ ↓  Enter выбрать  Esc назад   + Staged   ~ Unstaged   ? Untracked"
            } else if matches!(p.ask, Ask::CommitBranches) {
                "  ↑ ↓ выбор   Enter показать имя   Esc назад   Ctrl+U очистить"
            } else if matches!(p.ask, Ask::Branches(_)) {
                "  ↑ ↓  Enter переключить  Esc назад   ✓ текущая   ↗ удалённая"
            } else {
                "  ↑ ↓ выбор   Enter открыть   Esc назад   Ctrl+U очистить   PgUp/Dn листать"
            },
        );
    }

    fn draw_search(&self, s: &mut Screen, search: &search::Search) {
        let (top, first, rows) = search.layout(self.size.1);
        let scope = if search.project {
            "Проект"
        } else {
            "Файл"
        };
        let count = search.hits.len();
        let suffix = if search.running() {
            "…"
        } else if count == search::LIMIT {
            "+"
        } else {
            ""
        };
        let prefix = format!(" {scope} [{count}{suffix}]  ");
        let label = format!(
            "{prefix}{}",
            path_tail(&search.text, s.w.saturating_sub(columns(&prefix) + 1))
        );
        s.line(top - 1, CYAN, SELECT, &label);
        s.cursor = Some((columns(&label), top - 1));
        for i in 0..rows {
            if let Some(hit) = search.hits.get(first + i) {
                let path = hit.path.strip_prefix(&self.tree.root).unwrap_or(&hit.path);
                let name = path_tail(&path.to_string_lossy(), s.w / 3);
                let location = format!(" {name}:{}:{}  ", hit.row + 1, hit.col + 1);
                let x = columns(&location).min(s.w);
                let bg = if search.index == first + i {
                    SELECT
                } else {
                    BAR
                };
                s.text(0, top + i, x, BLUE, bg, &location);
                s.text(x, top + i, s.w - x, TEXT, bg, &hit.preview);
            } else {
                let hint = if i != 0 {
                    ""
                } else if search.text.is_empty() {
                    " Введите текст для поиска"
                } else if search.running() {
                    " Поиск…"
                } else {
                    " Ничего не найдено"
                };
                s.line(top + i, DIM, BAR, hint);
            }
        }
        s.line(
            s.h - 1,
            DIM,
            BG,
            " ↑ ↓ выбор   Enter перейти   Tab файл/проект   Ctrl+U очистить   Esc закрыть",
        )
    }

    fn draw_menu(&self, s: &mut Screen) {
        let menu = self.menu.as_ref().unwrap();
        let (w, top, first, count) = menu.layout(self.size);
        s.cursor = None;
        let hint = match &menu.page {
            Page::Open => {
                if s.w >= 72 {
                    s.text(10, 0, s.w - 49, CYAN, SELECT, "  Поиск проектов…");
                    s.cursor = Some((12, 0));
                }
                " Введите название проекта   ↑ ↓ выбор   Tab/Enter открыть"
            }
            Page::Recent(list) => {
                let prefix = format!("  Projects  {}/{}  │ Поиск  ", menu.len(), list.total());
                let query = path_tail(&list.query, w.saturating_sub(columns(&prefix) + 1));
                let label = format!("{prefix}{query}");
                s.text(0, 1, w, CYAN, SELECT, &label);
                s.cursor = Some((columns(&label).min(w - 1), 1));
                if let Some(path) = list.get(menu.index) {
                    s.line(s.h - 2, TEXT, BAR, &path_tail(&path.to_string_lossy(), s.w));
                } else {
                    s.text(0, top, w, DIM, SELECT, "  Ничего не найдено");
                }
                " ↑ ↓ выбор   Tab/Enter открыть   Ctrl+U очистить   ← меню   Esc закрыть"
            }
            Page::Browse { dir, folders } => {
                let prefix = "  Open project  │ Поиск / путь  ";
                let label = format!(
                    "{prefix}{}",
                    path_tail(&folders.query, w - columns(prefix) - 1)
                );
                s.text(0, 1, w, CYAN, SELECT, &label);
                s.cursor = Some((columns(&label), 1));
                s.line(s.h - 2, TEXT, BAR, &path_tail(&dir.to_string_lossy(), s.w));
                " ↑ ↓ выбор   Tab в папку   Enter открыть   Ctrl+U очистить   Esc закрыть"
            }
        };
        for i in first..menu.len().min(first + count) {
            let label = match &menu.page {
                Page::Open => {
                    if i == 0 {
                        "Open project".to_string()
                    } else {
                        "Projects          ▸".to_string()
                    }
                }
                Page::Recent(list) => {
                    let Some(path) = list.get(i) else { continue };
                    let mark = if path == self.tree.root { "●" } else { " " };
                    format!("{mark} {}", path_tail(&path.to_string_lossy(), w - 4))
                }
                Page::Browse { dir, folders, .. } => match i {
                    0 => format!(
                        "✓ Открыть эту папку  ({})",
                        dir.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    1 => "↑ ..".into(),
                    _ => format!("▸ {}", folders.get(i - 2).unwrap().to_string_lossy()),
                },
            };
            let (fg, bg) = if i == menu.index {
                (BG, BLUE)
            } else {
                (TEXT, SELECT)
            };
            s.text(0, top + i - first, w, fg, bg, &format!("  {label}"));
        }
        s.line(s.h - 1, DIM, BG, hint);
    }

    fn draw_divider(&self, s: &mut Screen, split: usize, start: usize, end: usize) {
        for y in start..end {
            let fg = if self.resize.is_some() { CYAN } else { DIM };
            s.text(split - 1, y, 1, fg, BAR, if y == start { "↔" } else { "│" });
        }
    }

    fn draw_docker(&mut self, s: &mut Screen, left: usize, y: usize, n: usize) {
        use docker::Row;
        self.draw_divider(s, left, y, y + n);
        let d = &mut self.docker;
        d.top = d
            .top
            .min(d.index)
            .max((d.index + 1).saturating_sub(n))
            .min(d.rows.len().saturating_sub(n));
        if d.rows.is_empty() {
            s.text(0, y, left - 1, DIM, BAR, " Контейнеры");
        }
        for (i, row) in d.rows.iter().enumerate().skip(d.top).take(n) {
            let (fg, label) = match row {
                Row::Project(name, count) => {
                    let arrow = if d.collapsed.contains(name) {
                        "▸"
                    } else {
                        "▾"
                    };
                    let title = if name.is_empty() {
                        "Остальные"
                    } else {
                        name
                    };
                    (BLUE, format!(" {arrow} {title} ({count})"))
                }
                Row::Item(index) => {
                    let c = &d.containers[*index];
                    let fg = match c.state.as_str() {
                        _ if c.status.contains("unhealthy") => RED,
                        "running" if c.status.contains("starting") => GOLD,
                        "running" => GREEN,
                        "exited" | "dead" => RED,
                        "paused" | "restarting" => GOLD,
                        _ => DIM,
                    };
                    (fg, format!("  ● {}", c.name()))
                }
            };
            s.text(
                0,
                y + i - d.top,
                left - 1,
                fg,
                if i == d.index { SELECT } else { BAR },
                &label,
            );
        }
        let title = if !d.log.lines.is_empty() && !d.notice.is_empty() {
            d.notice.clone()
        } else if let Some(c) = d.selected() {
            let mode = if d.live() { "LIVE" } else { "Логи" };
            format!("{mode} · {} · {} · {}", c.name(), c.state, c.status)
        } else {
            format!("{} · Enter раскрыть или свернуть", d.context())
        };
        s.text(left + 1, y, s.w - left - 1, CYAN, BAR, &title);
        if !d.notice.is_empty() && d.log.lines.is_empty() {
            s.text(left + 1, y + 1, s.w - left - 1, GOLD, BG, &d.notice);
        }
    }

    fn repository_button_width(&self, start: usize) -> usize {
        let available = self.grip_end().saturating_sub(start + 5);
        if self.panel == Some(Panel::Git) && available >= 8 {
            available.min(44)
        } else {
            0
        }
    }

    fn draw_panel(&mut self, s: &mut Screen, p: Panel, head: usize) {
        let n = self.status_row() - 1 - head;
        let w = s.w;
        s.line(head, DIM, BAR, "");
        let mut start = 0;
        for (kind, label, width) in self.panel_tabs() {
            let active = kind.is_none() || kind == Some(p);
            let fg = if active {
                BLUE
            } else if kind == Some(Panel::Terminal) && self.shell.is_some() {
                GREEN
            } else {
                DIM
            };
            s.text(
                start,
                head,
                width,
                fg,
                if active { SELECT } else { BAR },
                label,
            );
            start += width;
        }
        let repos = self.repository_button_width(start);
        if repos > 0 {
            let label = format!(" R ▾ {} ", self.git.label());
            s.text(start, head, repos, CYAN, SELECT, &label);
            start += repos;
        }
        let grip = self.grip_end() - start;
        if p == Panel::Terminal {
            s.text(w - 9, head, 5, RED, BAR, " [■] ");
        }
        let fg = if self.resize.is_some() { CYAN } else { DIM };
        s.text(start, head, grip, fg, BAR, &"─".repeat(grip));
        s.text(start + (grip - 1) / 2, head, 1, fg, BAR, "↕");
        s.text(w - 4, head, 4, DIM, BAR, " ×");
        let y = head + 1;
        match p {
            Panel::Terminal => {
                if let Some(sh) = &self.shell {
                    sh.draw(s, y, self.shell_focused());
                }
            }
            Panel::Help => {
                let count = n - 1;
                let lines = self.help.lines(w, count, &mut self.panel_scroll);
                let first = self.panel_scroll.min(lines.len().saturating_sub(count));
                self.panel_scroll = first;
                s.line(y, DIM, BAR, "");
                for (x, label, active) in
                    [(0, " ← IDE", !self.help.git), (10, " Git →", self.help.git)]
                {
                    let (fg, bg) = if active { (BG, BLUE) } else { (TEXT, SELECT) };
                    s.text(x, y, 10, fg, bg, label);
                }
                s.text(
                    22,
                    y,
                    w - 22,
                    DIM,
                    BAR,
                    &format!(
                        "Строки {}–{} из {}",
                        first + 1,
                        (first + count).min(lines.len()),
                        lines.len()
                    ),
                );
                if w >= 64 {
                    s.text(w - 10, y, 10, CYAN, SELECT, " / Поиск");
                    if let Some(search) = &self.help.search
                        && !search.typing
                    {
                        let label = format!("{} · {}", search.counter(), search.query);
                        s.text(46, y, w - 56, GOLD, BAR, &label);
                    }
                }
                for (i, line) in lines.iter().skip(first).take(count).enumerate() {
                    let row = y + 1 + i;
                    if let Some(key) = line.key {
                        s.text(2, row, help::DESCRIPTION - 2, CYAN, BG, key);
                        s.text(
                            help::DESCRIPTION,
                            row,
                            w - help::DESCRIPTION,
                            TEXT,
                            BG,
                            line.text,
                        );
                    } else {
                        s.text(0, row, 2, BLUE, BAR, "▎");
                        s.text(2, row, w - 2, BLUE, BAR, line.text);
                    }
                    if let Some((x, text)) = line.mark {
                        s.text(x, row, columns(text), BG, GOLD, text);
                    }
                }
            }
            Panel::Debug if self.debug.paused => {
                let mid = self.dimension(Divider::Variables);
                self.draw_divider(s, mid, y, y + n);
                let pause = self.debug.pause();
                let label = if self.debug.in_history() {
                    "ИСТОРИЯ · LOCALS"
                } else {
                    "LOCALS"
                };
                s.text(1, y, mid - 2, GOLD, BG, label);
                s.text(mid, y, w - mid, CYAN, BG, "STACK");
                let wrap = self.settings.line_wrap("debug");
                let columns = [(1, mid - 2, &pause.vars), (mid, w - mid, &pause.stack)].map(
                    |(x, width, lines)| {
                        let mut layout = crate::wrap::Layout::default();
                        layout.sync(if wrap { width } else { 0 }, lines.iter());
                        (x, width, lines, layout)
                    },
                );
                let len = columns
                    .iter()
                    .map(|(_, _, lines, layout)| layout.len(lines.len()))
                    .max()
                    .unwrap_or(0);
                self.panel_scroll = self.panel_scroll.min(len.saturating_sub(n - 1));
                for (x, width, lines, layout) in columns {
                    for (i, row) in (self.panel_scroll..layout.len(lines.len()))
                        .take(n - 1)
                        .enumerate()
                    {
                        let part = layout.part(row);
                        s.text(x, y + 1 + i, width, TEXT, BG, part.text(&lines[part.row]))
                    }
                }
            }
            _ => {
                let mut left = 0;
                let (mut y, mut n) = (y, n);
                let focused = self.focus == Focus::Panel
                    && (p == Panel::Output || (p == Panel::Docker && self.docker.logs_focused));
                let log = if p == Panel::Docker {
                    left = self.dimension(Divider::Containers);
                    self.draw_docker(s, left, y, n);
                    y += 1;
                    n -= 1;
                    &mut self.docker.log
                } else if p == Panel::Git {
                    left = self.dimension(Divider::Files);
                    use git::{Entry, Group};
                    let tree = &mut self.git.changes;
                    tree.follow(n);
                    if tree.rows.is_empty() {
                        let label = if self.git.branch.is_empty() && self.git.job.is_none() {
                            " i · Создать Git"
                        } else {
                            " Нет изменений"
                        };
                        s.text(0, y, left - 1, DIM, BAR, label)
                    }
                    for (i, row) in tree.rows.iter().enumerate().skip(tree.top).take(n) {
                        let color = match row.group {
                            Group::Conflicts => RED,
                            Group::Staged => GREEN,
                            Group::Unstaged => GOLD,
                            Group::Untracked => CYAN,
                        };
                        let arrow = if tree.open(row) { "▾" } else { "▸" };
                        let indent = " ".repeat((row.depth * 2).min(left.saturating_sub(12)));
                        let label = match &row.entry {
                            Entry::Header(count) => {
                                format!(" {arrow} {} ({count})", row.group.label())
                            }
                            Entry::Folder(path) => format!(
                                "{indent}{arrow} {}/",
                                path.file_name().unwrap_or_default().to_string_lossy()
                            ),
                            Entry::File(index) => {
                                let f = &self.git.files[*index];
                                format!("{indent}{} {}", f.status, f.name())
                            }
                        };
                        s.text(
                            0,
                            y + i - tree.top,
                            left - 1,
                            color,
                            if i == tree.index { SELECT } else { BAR },
                            &label,
                        )
                    }
                    self.draw_divider(s, left, y, y + n);
                    if let Some(prompt) = &self.prompt
                        && matches!(prompt.ask, Ask::Commit)
                    {
                        let staged = self.git.files.iter().filter(|file| file.staged()).count();
                        s.commit_editor(left + 1, y, n, prompt, staged);
                        return;
                    }
                    if !self.git.branch.is_empty() {
                        let label = if let Some(op) = self.git.progress {
                            let skip = if op == git::operations::Operation::Merge {
                                ""
                            } else {
                                "  S пропустить"
                            };
                            format!("{} · C продолжить  A отменить{skip}", op.name())
                        } else if let Some(sync) = &self.git.sync {
                            let status = match sync.exit {
                                None => "выполняется…".into(),
                                Some(0) => "готово".into(),
                                Some(code) => format!("ошибка ({code})"),
                            };
                            let commit = if self.git.commit_draft.is_empty() {
                                "Коммит"
                            } else {
                                "Черновик"
                            };
                            format!("{} · {status}    c  {commit}", sync.label)
                        } else if self.git.commit_draft.is_empty() {
                            "c  Сообщение коммита".into()
                        } else {
                            format!(
                                "c  Черновик · {}",
                                self.git.commit_draft.lines().next().unwrap_or_default()
                            )
                        };
                        s.text(left + 1, y, w - left - 2, CYAN, BAR, &label);
                        y += 1;
                        n -= 1;
                    }
                    &mut self.git.log
                } else {
                    &mut self.log
                };
                let wrap = match p {
                    Panel::Output => self.settings.line_wrap("output"),
                    Panel::Debug => self.settings.line_wrap("debug"),
                    Panel::Docker => self.settings.line_wrap("docker"),
                    _ => false,
                };
                let width = w - left - 1;
                log.sync_wrap(if wrap { width } else { 0 });
                log.scroll = log.scroll.min(log.screen_len().saturating_sub(n));
                if focused && log.drag.is_none() {
                    log.reveal_output(n, width);
                }
                let (row, col) = log.output_point();
                let offset = if log.drag.is_some() || matches!(p, Panel::Output | Panel::Docker) {
                    log.output.left
                } else {
                    0
                };
                let start = log.first_visible(n);
                let cursor = log.wrap.visual(row, col);
                let mut previous = None;
                let mut line = std::borrow::Cow::Borrowed("");
                let mut highlight = None;
                for (i, visual) in (start..log.screen_len()).take(n).enumerate() {
                    let part = log.wrap.part(visual);
                    // Strip ANSI and compute the selection once per log entry.
                    if previous != Some(part.row) {
                        previous = Some(part.row);
                        line = log_selection::plain(&log.lines[part.row]);
                        highlight = if let Some(drag) = &log.drag {
                            drag.range(part.row, &line).map(|range| (range, false))
                        } else if focused {
                            log.output.highlight(part.row, &line)
                        } else {
                            None
                        };
                    }
                    let active = focused && visual == cursor;
                    let color = match line.chars().next() {
                        Some('+') => GREEN,
                        Some('-') => RED,
                        Some('@' | '$') => CYAN,
                        _ => TEXT,
                    };
                    let (byte, shift) = if wrap {
                        (part.byte, part.col)
                    } else {
                        log_selection::character(&line, offset)
                    };
                    let end = if wrap {
                        byte + part.text(&line).len()
                    } else {
                        line.len()
                    };
                    let bg = if active { SELECT } else { BG };
                    s.text(left + 1, y + i, width, color, bg, &line[byte..end]);
                    if active {
                        s.text(left, y + i, 1, CYAN, bg, "▸");
                        s.cursor = Some(((left + 1 + col.saturating_sub(shift)).min(w - 1), y + i));
                    }
                    if let Some((mut range, hit)) = highlight.clone()
                        && range.end > byte
                        && range.start < end
                    {
                        range.start = range.start.max(byte);
                        range.end = range.end.min(end);
                        let x = left + 1 + columns(&line[byte..range.start]);
                        let selected = &line[range];
                        let (fg, bg) = if hit { (BG, GOLD) } else { (TEXT, 24) };
                        s.text(x, y + i, columns(selected), fg, bg, selected);
                    }
                }
            }
        }
    }
    pub fn mouse(&mut self, x: usize, y: usize, button: u16) -> io::Result<()> {
        let (w, h) = self.size;
        if w < 48 || h < 12 || x >= w || y >= h {
            return Ok(());
        }
        let (side, bottom) = self.layout();
        let status = self.status_row();
        if button == 0 && y == bottom && self.panel == Some(Panel::Git) {
            let start = self.grip_start();
            if (start..start + self.repository_button_width(start)).contains(&x) {
                return self.pick_repository();
            }
        }
        if button == 0
            && let Some(d) = self.divider_at(x, y)
        {
            self.prefix.clear();
            self.begin_resize(Some(d));
            return Ok(());
        }
        if self.view != View::File && y >= 2 && y < bottom && matches!(button, 0 | 64 | 65) {
            self.focus = Focus::Editor;
            self.prefix.clear();
            return self.review_key(Key::Mouse(x, y, button));
        }
        if button == 64 || button == 65 {
            let delta = if button == 64 { -3 } else { 3 };
            if self.panel == Some(Panel::Docker)
                && y > bottom
                && y < status
                && x < self.dimension(Divider::Containers)
            {
                self.docker.logs_focused = false;
                self.docker.step(delta);
            } else if self.panel == Some(Panel::Git)
                && y > bottom
                && y < status
                && x < self.dimension(Divider::Files)
            {
                self.git.changes.step(delta);
            } else if y >= bottom {
                self.scroll(-delta)
            } else if x < side {
                self.tree.index = self
                    .tree
                    .index
                    .saturating_add_signed(delta)
                    .min(self.tree.rows.len().saturating_sub(1))
            } else if let Some(b) = self.tabs.get_mut(self.tab) {
                b.move_screen(delta)
            }
            return Ok(());
        }
        let code = self.code_start(side);
        let definition =
            button == 16 && self.view == View::File && (2..bottom).contains(&y) && x >= code;
        if button != 0 && !definition {
            return Ok(());
        }
        self.prefix.clear();
        if y == 0 && x < BUTTON_WIDTH {
            self.open_menu();
            return Ok(());
        }
        if y == 0 && w >= 80 && (w - 61..w - 39).contains(&x) {
            self.choose_venv();
            return Ok(());
        }
        if y == 0 && x >= w - 20 {
            return self.toggle_git_preview();
        }
        self.insert = false;
        if y == 0 {
            if x >= w - 30 {
                self.launch(true)?
            } else if x >= w - 39 {
                if self.job.is_some() {
                    self.stop()?
                } else {
                    self.launch(false)?
                }
            }
        } else if y >= status {
            if status < h - 2 && y == status + 1 {
                self.line_commit()?;
            }
            return Ok(());
        } else if y == bottom {
            if x >= w - 4 {
                self.close_panel()
            } else if x >= self.grip_end() {
                self.confirm_shell(shell::Action::Stop);
            } else {
                let mut end = 0;
                for (p, _, width) in self.panel_tabs() {
                    end += width;
                    if x < end {
                        match p {
                            None => self.git_action(git::Action::History(0))?,
                            Some(Panel::Git) => self.git_action(git::Action::Status)?,
                            Some(Panel::Help) => self.open_help(),
                            Some(Panel::Terminal) => self.open_shell(true)?,
                            Some(Panel::Docker) => self.open_docker()?,
                            Some(other) => self.panel(other, true),
                        }
                        break;
                    }
                }
            }
        } else if y > bottom {
            self.focus = Focus::Panel;
            if self.panel == Some(Panel::Docker) {
                let split = self.dimension(Divider::Containers);
                let d = &mut self.docker;
                if x < split {
                    d.logs_focused = false;
                    let i = d.top + y - bottom - 1;
                    if i < d.rows.len() {
                        d.select(i);
                        if matches!(d.rows[i], docker::Row::Project(..)) {
                            d.activate()
                        }
                    }
                } else {
                    d.logs_focused = d.selected().is_some();
                }
            } else if self.panel == Some(Panel::Help) && y == bottom + 1 {
                if x < 20 {
                    self.help_topic(x >= 10);
                } else if w >= 64 && x >= w - 10 {
                    self.help.begin_search(self.panel_scroll);
                }
            } else if self.panel == Some(Panel::Git)
                && !self.git.branch.is_empty()
                && self.git.progress.is_none()
                && x >= self.dimension(Divider::Files)
                && (y == bottom + 1 || y >= bottom + 2 + self.git.log.lines.len())
            {
                self.begin_commit()?;
            } else if self.panel == Some(Panel::Git) && x < self.dimension(Divider::Files) {
                let i = self.git.changes.top + y - bottom - 1;
                if i < self.git.changes.rows.len() {
                    self.git.changes.index = i;
                    self.handle(Key::Enter)?
                }
            }
        } else if x < side {
            self.focus = Focus::Tree;
            if y == 1 && x == 0 {
                self.toggle_source(true)?;
            } else if y == 1 && x >= side - 1 - columns(file_search_button(side)) {
                self.find_in_explorer();
            } else if y >= 2 && self.tree.top + y - 2 < self.tree.rows.len() {
                self.tree.index = self.tree.top + y - 2;
                if x == 0 && self.tree.rows[self.tree.index].2 {
                    self.toggle_source(false)?
                } else if x < 2 && !self.tree.rows[self.tree.index].2 {
                    self.tree.mark()?
                } else {
                    self.handle(Key::Enter)?
                }
            }
        } else if y == 1 {
            if let Some(&(_, end, i)) = self.tab_areas.iter().find(|&&(a, b, _)| a <= x && x < b) {
                self.select_view(i);
                if x + 2 == end {
                    self.close(false, false)
                }
            }
        } else if x == code - 2
            && self.settings.scrollbar().is_some()
            && self.view == View::File
            && !self.tabs.is_empty()
        {
            self.scrollbar_drag = true;
            self.seek_scrollbar(y);
        } else if let Some(b) = self.tabs.get_mut(self.tab) {
            self.focus = Focus::Editor;
            let part = b.wrap.part(b.screen_top() + y - 2);
            let row = part.row;
            if row < b.lines.len() {
                b.click(row, b.left + part.column(x.saturating_sub(code)));
                if definition {
                    self.go_definition()?
                } else if x < code - gutter_width(b.lines.len()) {
                    self.line_commit()?
                } else if x < code {
                    self.breakpoint()?
                } else {
                    self.editor_drag = Some((row, b.x))
                }
            }
        }
        Ok(())
    }
}

impl App {
    fn draw_comparison(&self, s: &mut Screen, c: &git::compare::Comparison, height: usize) {
        let w = s.w;
        s.line(2, DIM, BAR, "");
        s.text(0, 2, 9, BLUE, SELECT, " ← Назад");
        let live = c.files.iter().filter(|f| f.conflict).count();
        if c.reference.is_some() {
            s.text(9, 2, 15, CYAN, BAR, " Tab Коммиты");
            s.text(
                24,
                2,
                13,
                BLUE,
                SELECT,
                if c.work {
                    " w На диске"
                } else {
                    " w HEAD"
                },
            );
            let note = if live > 0 {
                format!("Конфликты · {live}")
            } else if let Some(n) = c.preview {
                format!("Прогноз Merge · конфликтов {n}")
            } else {
                "Прогноз Merge недоступен".into()
            };
            s.text(
                37,
                2,
                w - 37,
                if live > 0 || c.preview.is_some_and(|n| n > 0) {
                    RED
                } else {
                    TEXT
                },
                BAR,
                &format!("  {note}    Файлов · {}", c.files.len()),
            );
        } else {
            s.text(
                9,
                2,
                w - 9,
                RED,
                BAR,
                &format!("  Конфликты · {live}  {}", self.git.label()),
            );
        }
        if c.files.is_empty() {
            s.line(
                3,
                DIM,
                BG,
                if c.reference.is_none() {
                    "  Нет конфликтов в индексе · Space g d проверить слияние веток"
                } else if c.work {
                    "  Нет отличий на диске"
                } else {
                    "  Ветки совпадают по содержимому · w учесть правки на диске"
                },
            );
        }
        let first = c.first(height);
        for (i, file) in c.files.iter().enumerate().skip(first).take(height) {
            let (label, color) = if file.conflict {
                ("! Конфликт", RED)
            } else if file.predicted {
                ("! Прогноз", GOLD)
            } else {
                match file.status {
                    'D' => ("D Удалён", RED),
                    'A' => ("A Добавлен", GREEN),
                    '?' => ("? Новый", CYAN),
                    _ => ("M Изменён", TEXT),
                }
            };
            let bg = if i == c.selected { SELECT } else { BG };
            let y = 3 + i - first;
            s.text(
                0,
                y,
                15,
                color,
                bg,
                &format!(" {} {label}", if i == c.selected { "▸" } else { " " }),
            );
            s.text(
                15,
                y,
                w - 15,
                TEXT,
                bg,
                &path_tail(&file.path.to_string_lossy(), w - 15),
            );
        }
    }

    fn draw_review(&self, s: &mut Screen, bottom: usize) {
        let w = s.w;
        let height = bottom.saturating_sub(3);
        let history = if self.view == View::Compare {
            let Some(c) = &self.git.compare else { return };
            if c.log.is_none() {
                self.draw_comparison(s, c, height);
                return;
            }
            c.log.as_ref()
        } else if self.view == View::History {
            self.git.history.as_ref()
        } else {
            None
        };
        if let Some(h) = history {
            s.line(2, DIM, BAR, "");
            s.text(0, 2, 9, BLUE, SELECT, " ← Назад");
            if let Some(files) = &h.files {
                let c = &h.commits[h.selected];
                s.text(
                    10,
                    2,
                    w - 10,
                    CYAN,
                    BAR,
                    &format!("{}  {}  {}  {}", &c.id[..8], c.date, c.author, c.subject),
                );
                if files.is_empty() {
                    s.line(3, DIM, BG, "  Файлы не изменялись")
                }
                for (i, p) in files.iter().enumerate().skip(h.first(height)).take(height) {
                    s.line(
                        3 + i - h.first(height),
                        TEXT,
                        if i == h.file { SELECT } else { BG },
                        &format!("  {} {}", if i == h.file { "▸" } else { " " }, p.display()),
                    )
                }
            } else {
                s.text(
                    9,
                    2,
                    8,
                    if h.page > 0 { BLUE } else { DIM },
                    BAR,
                    " [ Новее",
                );
                s.text(17, 2, 8, if h.more { BLUE } else { DIM }, BAR, " ] Стар.");
                s.text(
                    26,
                    2,
                    w - 26,
                    CYAN,
                    BAR,
                    &format!("Страница {}  ·  коммиты", h.page + 1),
                );
                if h.commits.is_empty() {
                    s.line(3, DIM, BG, "  Нет коммитов")
                }
                for (i, c) in h
                    .commits
                    .iter()
                    .enumerate()
                    .skip(h.first(height))
                    .take(height)
                {
                    let bg = if i == h.selected { SELECT } else { BG };
                    let y = 3 + i - h.first(height);
                    let author = (w / 5).min(24);
                    s.text(0, y, 11, GOLD, bg, &format!("  {}", &c.id[..8]));
                    s.text(11, y, 12, DIM, bg, &c.date);
                    s.text(23, y, author, CYAN, bg, &c.author);
                    s.text(
                        23 + author,
                        y,
                        w - 23 - author,
                        TEXT,
                        bg,
                        &format!(" {}", c.subject),
                    )
                }
            }
        } else if let Some(d) = self.active_diff() {
            s.line(2, TEXT, BAR, "");
            if self.view == View::Commit {
                s.text(0, 2, 24, CYAN, BAR, " ← Назад   Только чтение");
            } else if d.source.version == Version::Conflict {
                s.text(0, 2, 12, BG, CYAN, " ↵ Решить");
                s.text(12, 2, 6, TEXT, SELECT, " O всё");
                s.text(18, 2, 6, TEXT, SELECT, " T всё");
            } else if matches!(d.source.version, Version::Branch { .. }) {
                s.text(0, 2, 12, CYAN, SELECT, " m Merge");
                s.text(12, 2, 12, DIM, BAR, " Просмотр");
            } else if d.writable {
                s.text(
                    0,
                    2,
                    12,
                    BG,
                    GREEN,
                    if d.source.version == Version::Index {
                        " u Убрать "
                    } else {
                        " a Принять "
                    },
                );
                s.text(12, 2, 12, BG, RED, " x Откатить");
            } else {
                s.text(0, 2, 24, DIM, BAR, "  Только просмотр")
            }
            s.text(24, 2, 6, BLUE, SELECT, " [ ↑ ");
            s.text(30, 2, 6, BLUE, SELECT, " ] ↓ ");
            s.text(
                36,
                2,
                w - 36,
                TEXT,
                BAR,
                &format!(
                    " {}/{}   {}",
                    usize::from(!d.hunks.is_empty()) + d.current,
                    d.hunks.len(),
                    d.note
                ),
            );
            let mid = self.dimension(Divider::Diff);
            self.draw_divider(s, mid, 3, bottom);
            if d.rows.is_empty() {
                s.text(0, 3, mid - 1, DIM, BG, &format!("  {}", d.note));
                return;
            }
            let (left, right) = match &d.source.version {
                Version::Work => ("Индекс", "Рабочая копия"),
                Version::Index => ("HEAD", "Индекс"),
                Version::Commit(_) => ("До коммита", "После коммита"),
                Version::Conflict => ("O · ours / верх", "T · theirs / низ"),
                Version::Branch { reference, work } => (
                    git::operations::short_ref(reference),
                    if *work {
                        "На диске"
                    } else {
                        self.git.branch.as_str()
                    },
                ),
            };
            for (i, row) in d.rows.iter().enumerate().skip(d.top).take(height) {
                let y = 3 + i - d.top;
                let active = d.at(i) == d.current;
                if row.left.is_none() && row.right.is_none() {
                    let bg = if active { SELECT } else { BAR };
                    s.text(
                        0,
                        y,
                        mid - 1,
                        BLUE,
                        bg,
                        &format!(
                            " {} {}  ·  {}",
                            if active { "▸" } else { " " },
                            d.at(i) + 1,
                            left
                        ),
                    );
                    s.text(mid, y, w - mid, BLUE, bg, &format!("  {right}"));
                    continue;
                }
                for (x, n, cell, fg, tint) in [
                    (0, mid - 1, &row.left, RED, 52),
                    (mid, w - mid, &row.right, GREEN, 22),
                ] {
                    let bg = if !row.changed {
                        BG
                    } else if cell.is_none() {
                        BAR
                    } else {
                        tint
                    };
                    if let Some((line, text)) = cell {
                        s.text(
                            x,
                            y,
                            7,
                            if active && row.changed { fg } else { DIM },
                            bg,
                            &format!("{line:>6} "),
                        );
                        let start = editor::byte(text, d.horizontal);
                        s.text(
                            x + 7,
                            y,
                            n - 7,
                            if row.changed { fg } else { TEXT },
                            bg,
                            &text[start..],
                        );
                    } else {
                        s.text(x, y, n, DIM, bg, "")
                    }
                }
                s.text(mid - 1, y, 1, if active { BLUE } else { DIM }, BAR, "│");
            }
        } else if self.view == View::Commit
            && let Some(card) = &self.blame.card
        {
            blame::draw_card(s, card, bottom);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_wrap_respects_debug_output_and_docker_widths_and_switches() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().into()).unwrap();
        app.size = (100, 30);
        let mut screen = Screen {
            data: String::new(),
            #[cfg(target_os = "macos")]
            fonts: None,
            w: app.size.0,
            h: app.size.1,
            cursor: None,
        };
        app.log.push(&format!("{}TAIL", "X".repeat(99)));
        for (panel, key) in [
            (Panel::Output, "output"),
            (Panel::Debug, "debug"),
            (Panel::Docker, "docker"),
        ] {
            app.panel(panel, false);
            let left = if panel == Panel::Docker {
                let left = app.dimension(Divider::Containers) + 1;
                app.docker
                    .log
                    .push(&format!("{}TAIL", "X".repeat(screen.w - left)));
                left
            } else {
                1
            };
            for enabled in [false, true] {
                app.settings.0["line_wrap"][key] = enabled.into();
                screen.data.clear();
                let top = app.layout().1;
                app.draw_panel(&mut screen, panel, top);
                assert_eq!(screen.data.contains("TAIL"), enabled, "{key}");
                if enabled {
                    let y = top + 1 + usize::from(panel == Panel::Docker);
                    app.handle(Key::Mouse(screen.w - 2, y, 0)).unwrap();
                    app.handle(Key::Release(left + 3, y + 1)).unwrap();
                    assert!(
                        matches!(&app.register, Some(editor::Register::Text(t)) if t == "XXTAIL"),
                        "{key}"
                    );
                }
            }
        }
    }
}
