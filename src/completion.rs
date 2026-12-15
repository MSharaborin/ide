use super::*;
use std::collections::BTreeSet;

pub struct Completion {
    pub items: Vec<String>,
    pub selected: usize,
    pub local_count: usize,
    prefix: String,
    pub area: Option<(usize, usize, usize, usize, usize)>,
}

fn ident(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

fn context(b: &Buffer) -> Option<(&str, &str)> {
    let at = editor::byte(b.line(), b.x);
    let before = &b.line()[..at];
    let prefix = before.rsplit(|c| !ident(c)).next()?;
    if prefix.starts_with(char::is_numeric) || b.line()[at..].starts_with(ident) {
        return None;
    }
    let mut in_code = true;
    syntax::spans(b.lang(), before, |_, color| {
        in_code = !matches!(color, syntax::DIM | syntax::GREEN)
    });
    in_code.then_some((before, prefix))
}

pub fn wants_server(b: &Buffer, manual: bool) -> bool {
    context(b).is_some_and(|(before, prefix)| {
        let head = &before[..before.len() - prefix.len()];
        manual || head.ends_with('.') || (b.lang() == "Rust" && head.ends_with("::"))
    })
}

impl Completion {
    pub fn new(b: &Buffer, manual: bool) -> Option<Self> {
        let keywords = syntax::keywords(b.lang());
        if keywords.is_empty() {
            return None;
        }
        let (before, prefix) = context(b)?;
        let at = before.len();
        if !manual && prefix.chars().count() < 2 {
            return None;
        }

        let mut names = BTreeSet::new();
        let mut exact = keywords.contains(&prefix);
        // Prefer nearby identifiers and bound the work done on each keystroke.
        let mut budget = 256 * 1024usize;
        let mut scan = |line: &str| {
            if line.len() >= budget {
                budget = 0;
                return;
            }
            budget -= line.len() + 1;
            if !line.contains(prefix) {
                return;
            }
            syntax::spans(b.lang(), line, |token, color| {
                if names.len() < 96
                    && token.starts_with(prefix)
                    && token.starts_with(|c: char| c == '_' || c.is_alphabetic())
                    && !matches!(color, syntax::DIM | syntax::GREEN)
                    && !keywords.contains(&token)
                {
                    if token == prefix {
                        exact = true;
                    } else if token.len() <= 256 {
                        names.insert(token.to_owned());
                    }
                }
            });
        };
        scan(&before[..before.len() - prefix.len()]);
        scan(&b.line()[at..]);
        for distance in 1..=b.lines.len().min(2048) {
            if let Some(row) = b.y.checked_sub(distance) {
                scan(&b.lines[row]);
            }
            if let Some(line) = b.lines.get(b.y + distance) {
                scan(line);
            }
        }
        if exact && !manual {
            return None;
        }
        let mut items: Vec<_> = names.into_iter().collect();
        items.extend(
            keywords
                .iter()
                .filter(|&&k| k.starts_with(prefix) && k != prefix)
                .map(|&k| k.to_owned()),
        );
        if items.is_empty() {
            return None;
        }
        Some(Self {
            local_count: items.len(),
            items,
            selected: 0,
            prefix: prefix.to_owned(),
            area: None,
        })
    }
}

impl App {
    pub fn completion_key(&mut self, key: &Key) -> bool {
        use Key::*;
        let Some(mut menu) = self.completion.take() else {
            return false;
        };
        if !self.insert || self.view != View::File || self.focus != Focus::Editor {
            return false;
        }
        let count = menu.items.len();
        match *key {
            Up | Ctrl('p') => menu.selected = (menu.selected + count - 1) % count,
            Down | Ctrl('n') => menu.selected = (menu.selected + 1) % count,
            Ctrl('e') => return true,
            Enter | Ctrl('y') | Mouse(_, _, 0) => {
                if let Mouse(x, y, _) = *key {
                    let Some((left, top, width, height, first)) = menu.area else {
                        return false;
                    };
                    if !(left..left + width).contains(&x) || !(top..top + height).contains(&y) {
                        return false;
                    }
                    menu.selected = first + y - top;
                }
                let rest = &menu.items[menu.selected][menu.prefix.len()..];
                self.tabs[self.tab].insert(rest);
                return true;
            }
            _ => return false,
        }
        if matches!(key, Ctrl('p' | 'n'))
            && !self.lsp.waiting()
            && menu.local_count == menu.items.len()
        {
            self.lsp
                .complete(&self.tabs[self.tab], &self.settings, true, false);
        }
        self.completion = Some(menu);
        true
    }

    pub fn merge_completion(&mut self, result: &serde_json::Value, backwards: bool) -> bool {
        let Some(items) = result.as_array().or_else(|| result["items"].as_array()) else {
            return false;
        };
        let Some((_, prefix)) = context(&self.tabs[self.tab]) else {
            return false;
        };
        let mut extra = vec![];
        // Only accept plain identifiers. Never apply snippets or edits to other lines.
        for item in items {
            if item["additionalTextEdits"]
                .as_array()
                .is_some_and(|a| !a.is_empty())
                || item["insertTextFormat"] == 2
            {
                continue;
            }
            let Some(name) = item["textEdit"]["newText"]
                .as_str()
                .or_else(|| item["insertText"].as_str())
                .or_else(|| item["label"].as_str())
            else {
                continue;
            };
            if name.len() > 256
                || name == prefix
                || !name.starts_with(prefix)
                || !name.chars().all(ident)
                || self
                    .completion
                    .as_ref()
                    .is_some_and(|m| m.items.iter().any(|s| s == name))
                || extra.iter().any(|s| s == name)
            {
                continue;
            }
            extra.push(name.to_string());
            if extra.len() == 64 {
                break;
            }
        }
        if extra.is_empty() {
            return false;
        }
        if let Some(menu) = &mut self.completion {
            menu.items.extend(extra);
        } else {
            self.completion = Some(Completion {
                local_count: 0,
                selected: if backwards { extra.len() - 1 } else { 0 },
                items: extra,
                prefix: prefix.into(),
                area: None,
            });
        }
        true
    }
}
