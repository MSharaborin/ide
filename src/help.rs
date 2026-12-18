use super::{App, Focus, Key, Panel, View};
use crate::terminal::{columns, width};
use regex::RegexBuilder;
use std::ops::Range;

const IDE: &str = include_str!("help/ide.txt");
const GIT: &str = include_str!("help/git.txt");
pub const DESCRIPTION: usize = 19;

#[derive(Default)]
pub struct Help {
    pub git: bool,
    previous: Option<(Option<Panel>, Focus, usize)>,
    pub search: Option<Search>,
}

// Match the original text so a phrase can span multiple screen lines.
struct Hit {
    git: bool,
    row: usize,
    key: bool,
    span: Range<usize>,
    rank: u8,
}

pub struct Search {
    pub query: String,
    pub typing: bool,
    origin: (bool, usize),
    hits: Vec<Hit>,
    index: usize,
    layout: Option<(usize, usize)>,
}

pub struct Line {
    pub key: Option<&'static str>,
    pub text: &'static str,
    pub mark: Option<(usize, &'static str)>,
}

fn entries(git: bool) -> impl Iterator<Item = (Option<&'static str>, &'static str)> {
    let source = if git { GIT } else { IDE };
    source.lines().filter_map(|row| {
        if let Some(title) = row.strip_prefix("# ") {
            Some((None, title))
        } else {
            row.split_once("  ").map(|(key, text)| (Some(key), text))
        }
    })
}

impl Search {
    fn step(&mut self, back: bool) {
        let n = self.hits.len();
        if n > 0 {
            self.index = (self.index + if back { n - 1 } else { 1 }) % n;
        }
    }

    pub fn counter(&self) -> String {
        if self.query.trim().is_empty() {
            "IDE + Git".into()
        } else if self.hits.is_empty() {
            "Нет совпадений".into()
        } else {
            format!("{}/{}", self.index + 1, self.hits.len())
        }
    }

    fn update(&mut self) {
        self.index = 0;
        self.hits.clear();
        let query = self.query.trim();
        if query.is_empty() {
            return;
        }
        let Ok(pattern) = RegexBuilder::new(&regex::escape(query))
            .case_insensitive(true)
            .build()
        else {
            return;
        };
        for git in [self.origin.0, !self.origin.0] {
            for (row, (key, text)) in entries(git).enumerate() {
                for (is_key, field) in [(true, key.unwrap_or_default()), (false, text)] {
                    for m in pattern.find_iter(field) {
                        let rank = if key.is_none() {
                            u8::from(m.start() != 0)
                        } else if is_key {
                            2
                        } else {
                            3
                        };
                        self.hits.push(Hit {
                            git,
                            row,
                            key: is_key,
                            span: m.range(),
                            rank,
                        });
                    }
                }
            }
        }
        self.hits.sort_by_key(|hit| hit.rank);
    }
}

impl Hit {
    fn mark(&self, x: usize, offset: usize, text: &'static str) -> Option<(usize, &'static str)> {
        let start = self.span.start.saturating_sub(offset);
        let end = self.span.end.saturating_sub(offset).min(text.len());
        (start < end).then(|| (x + columns(&text[..start]), &text[start..end]))
    }
}

impl Help {
    pub fn begin_search(&mut self, scroll: usize) {
        self.search = Some(Search {
            query: String::new(),
            typing: true,
            origin: (self.git, scroll),
            hits: vec![],
            index: 0,
            layout: None,
        });
    }

    pub fn search_key(&mut self, key: &Key, scroll: &mut usize) -> bool {
        use Key::*;
        let typing = self.search.as_ref().is_some_and(|s| s.typing);
        if !typing && matches!(key, Ch('/') | Ctrl('f')) {
            self.begin_search(*scroll);
            return true;
        }
        let Some(s) = &mut self.search else {
            return false;
        };
        if !typing && !matches!(key, Ch('n' | 'N')) {
            return false;
        }
        match key {
            Esc | Ctrl('c') => {
                (self.git, *scroll) = s.origin;
                self.search = None;
                return true;
            }
            Enter => {
                if !s.hits.is_empty() {
                    s.typing = false;
                } else if s.query.trim().is_empty() {
                    self.search = None;
                }
                return true;
            }
            Mouse(_, _, 0) | Ctrl('q') => {
                s.typing = false;
                return false;
            }
            Up | Ctrl('p') | Mouse(_, _, 64) => s.step(true),
            Down | Ctrl('n') | Mouse(_, _, 65) => s.step(false),
            Ch('n' | 'N') if !typing => s.step(matches!(key, Ch('N'))),
            _ => {
                match key {
                    Ch(c) if !c.is_control() => s.query.push(*c),
                    Paste(text) => s.query.push_str(text.lines().next().unwrap_or("")),
                    Back => {
                        s.query.pop();
                    }
                    Ctrl('u') => s.query.clear(),
                    _ => return true,
                }
                s.update();
            }
        }
        s.layout = None;
        if let Some(hit) = s.hits.get(s.index) {
            self.git = hit.git;
        } else {
            (self.git, *scroll) = s.origin;
        }
        true
    }

    pub fn lines(&mut self, w: usize, height: usize, scroll: &mut usize) -> Vec<Line> {
        let current = self.search.as_ref().and_then(|s| s.hits.get(s.index));
        let mut lines = Vec::new();
        for (row, (mut key, original)) in entries(self.git).enumerate() {
            let hit = current.filter(|h| h.row == row && h.git == self.git);
            let x = if key.is_some() { DESCRIPTION } else { 2 };
            let limit = w - x - 1;
            let mut text = original;
            while !text.is_empty() {
                let mut used = 0;
                let mut end = text.len();
                for (i, c) in text.char_indices() {
                    used += width(c);
                    if used > limit {
                        end = text[..i + c.len_utf8()].rfind(' ').unwrap_or(i);
                        break;
                    }
                }
                let part = &text[..end];
                let mark = hit.and_then(|h| {
                    if h.key {
                        h.mark(2, 0, key?)
                    } else {
                        h.mark(x, original.len() - text.len(), part)
                    }
                });
                lines.push(Line {
                    key,
                    text: part,
                    mark,
                });
                if key.is_some() {
                    key = Some("");
                }
                text = text[end..].trim_start();
            }
        }
        if let Some(s) = &mut self.search
            && s.layout != Some((w, height))
        {
            s.layout = Some((w, height));
            if let Some(i) = lines.iter().position(|line| line.mark.is_some()) {
                *scroll = i.saturating_sub(if lines[i].key.is_none() {
                    0
                } else {
                    height / 3
                });
            }
        }
        lines
    }
}

impl App {
    pub fn open_help(&mut self) {
        self.help.search = None;
        if self.panel != Some(Panel::Help) {
            self.help.previous = Some((self.panel, self.focus, self.panel_scroll));
            self.help.git = self.panel == Some(Panel::Git) || self.view != View::File;
        }
        self.panel(Panel::Help, true);
    }

    pub fn help_topic(&mut self, git: bool) {
        self.help.search = None;
        self.help.git = git;
        self.panel_scroll = 0;
        self.focus = Focus::Panel;
    }

    pub fn close_panel(&mut self) {
        if self.panel == Some(Panel::Help)
            && let Some((panel, focus, scroll)) = self.help.previous.take()
        {
            self.help.search = None;
            if (panel == Some(Panel::Terminal) && self.shell.is_none())
                || (panel == Some(Panel::Docker) && !self.settings.docker_enabled())
            {
                self.panel = None;
                self.editor_focus();
                return;
            }
            self.panel = panel;
            self.panel_scroll = scroll;
            self.focus = focus;
            return;
        }
        if self.panel == Some(Panel::Docker) {
            self.docker = Default::default();
        }
        self.panel = None;
        self.editor_focus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Key::*;

    #[test]
    fn search_prefers_instructions_and_wraps_between_topics() {
        let mut help = Help::default();
        let mut scroll = 8;
        assert!(help.search_key(&Ctrl('f'), &mut scroll));
        for (query, title) in [
            ("MERGE", "Merge ·"),
            ("ребейз", "Rebase ·"),
            ("КОНФЛИКТЫ", "Конфликты ·"),
            ("чери пик", "Cherry-pick ·"),
            ("Revert", "Revert ·"),
        ] {
            help.search_key(&Ctrl('u'), &mut scroll);
            help.search_key(&Paste(query.into()), &mut scroll);
            let rows = help.lines(124, 20, &mut scroll);
            assert!(help.git && rows[scroll].text.starts_with(title));
            assert!(rows[scroll].mark.is_some());
        }
        help.search_key(&Enter, &mut scroll);
        assert!(help.search_key(&Ch('N'), &mut scroll));
        let s = help.search.as_ref().unwrap();
        assert_eq!(s.index + 1, s.hits.len());
        assert!(s.hits.iter().any(|hit| !hit.git));
        assert!(help.search_key(&Ch('n'), &mut scroll));
        assert_eq!(help.search.as_ref().unwrap().index, 0);
        assert!(!help.search_key(&Esc, &mut scroll));
    }

    #[test]
    fn search_highlights_wrapped_phrase_and_restores_position_on_cancel() {
        let mut help = Help::default();
        let mut scroll = 17;
        let phrase = "выберите нужный сервис. В панели Space g g";
        help.search_key(&Ch('/'), &mut scroll);
        help.search_key(&Paste(phrase.into()), &mut scroll);
        let narrow = help.lines(48, 5, &mut scroll);
        let parts: Vec<_> = narrow
            .iter()
            .skip(scroll)
            .take(5)
            .filter_map(|line| line.mark.map(|(_, part)| part))
            .collect();
        assert!(parts.len() > 1);
        assert_eq!(parts.join(" "), phrase);
        let wide = help.lines(160, 10, &mut scroll);
        assert!(
            wide.iter()
                .skip(scroll)
                .take(10)
                .any(|line| line.mark.is_some_and(|(_, text)| text == phrase))
        );
        help.search_key(&Ch('ы'), &mut scroll);
        assert_eq!(help.search.as_ref().unwrap().counter(), "Нет совпадений");
        help.search_key(&Back, &mut scroll);
        assert!(help.git);
        help.search_key(&Esc, &mut scroll);
        assert!(help.search.is_none() && !help.git);
        assert_eq!(scroll, 17);
    }

    #[test]
    fn search_hotkeys_are_literal_and_local_to_help() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::new(root.path().into()).unwrap();
        app.panel(Panel::Git, true);
        app.panel_scroll = 5;
        app.open_help();
        app.handle(Ctrl('f')).unwrap();
        app.handle(Paste("Ctrl+S".into())).unwrap();
        assert!(app.search.is_none());
        let search = app.help.search.as_ref().unwrap();
        assert!(search.hits[0].key);
        let rows = app.help.lines(80, 8, &mut app.panel_scroll);
        assert!(rows.iter().any(|r| r.mark == Some((2, "Ctrl+S"))));
        app.handle(Esc).unwrap();
        assert!(app.panel == Some(Panel::Help));
        app.handle(Esc).unwrap();
        assert!(app.panel == Some(Panel::Git) && app.focus == Focus::Panel);
        assert_eq!(app.panel_scroll, 5);
    }
}
