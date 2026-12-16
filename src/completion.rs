use super::*;
use std::collections::BTreeSet;

pub struct Completion {
    pub items: Vec<String>,
    pub selected: usize,
    pub local_count: usize,
    pub paths: bool,
    prefix: String,
    pub area: Option<(usize, usize, usize, usize, usize)>,
}

fn ident(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

pub fn path_context(b: &Buffer) -> Option<&str> {
    let (before, after) = b.line().split_at(editor::byte(b.line(), b.x));
    // Each ../ also contains ./, so only start at a token boundary.
    let (start, prev) = before.rmatch_indices("./").find_map(|(i, _)| {
        let start = if before[..i].ends_with('.') { i - 1 } else { i };
        let prev = before[..start].chars().next_back();
        prev.is_none_or(|c| c.is_whitespace() || "\"'`([{=:,".contains(c))
            .then_some((start, prev))
    })?;
    let path = &before[start..];
    if after.starts_with(|c: char| !c.is_whitespace() && !"\"'`)]}>,;".contains(c)) {
        return None;
    }
    // Inside quotes a path can include spaces, but must end at the closing quote.
    match prev {
        Some(quote @ ('"' | '\'' | '`')) => (!path.contains(quote)).then_some(path),
        _ if path.contains(|c: char| c.is_whitespace() || "\"'`)]}>,;".contains(c)) => None,
        _ => Some(path),
    }
}

fn context(b: &Buffer) -> Option<(&str, &str)> {
    let at = editor::byte(b.line(), b.x);
    let before = &b.line()[..at];
    let prefix = before.rsplit(|c| !ident(c)).next()?;
    if prefix.starts_with(char::is_numeric) || b.line()[at..].starts_with(ident) {
        return None;
    }
    b.syntax_at(b.y).in_code(before).then_some((before, prefix))
}

pub fn wants_server(b: &Buffer, manual: bool) -> bool {
    context(b).is_some_and(|(before, prefix)| {
        let head = &before[..before.len() - prefix.len()];
        manual || head.ends_with('.') || (b.lang() == "Rust" && head.ends_with("::"))
    })
}

impl Completion {
    pub fn files(b: &Buffer, path: &str) -> Option<Self> {
        let (dir, prefix) = path.rsplit_once('/')?;
        let entries = fs::read_dir(b.path.parent()?.join(dir)).ok()?;
        let mut items = Vec::new();
        for entry in entries.flatten() {
            let Ok(mut name) = entry.file_name().into_string() else {
                continue;
            };
            if !name.starts_with(prefix)
                || (name.starts_with('.') && !prefix.starts_with('.'))
                || name.contains(char::is_control)
            {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() || (kind.is_symlink() && entry.path().is_dir()) {
                name.push('/');
            } else if name == prefix {
                continue;
            }
            items.push(name);
            if items.len() == 96 {
                break;
            }
        }
        if items.is_empty() {
            return None;
        }
        items.sort_unstable_by(|a, b| b.ends_with('/').cmp(&a.ends_with('/')).then(a.cmp(b)));
        Some(Self {
            local_count: items.len(),
            items,
            paths: true,
            selected: 0,
            prefix: prefix.to_owned(),
            area: None,
        })
    }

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
        let mut scan = |row: usize| {
            let line = &b.lines[row];
            if line.len() >= budget {
                budget = 0;
                return;
            }
            budget -= line.len() + 1;
            if !line.contains(prefix) {
                return;
            }
            // Scan the whole line so the text following an f-string field stays literal.
            let mut end = 0;
            b.syntax_at(row).spans(line, |token, color| {
                end += token.len();
                if row == b.y && end == at {
                    return;
                }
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
        scan(b.y);
        for distance in 1..=b.lines.len().min(2048) {
            if let Some(row) = b.y.checked_sub(distance) {
                scan(row);
            }
            if b.y + distance < b.lines.len() {
                scan(b.y + distance);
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
            paths: false,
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
            Tab if !menu.paths => return false,
            Tab | Enter | Ctrl('y') | Mouse(_, _, 0) => {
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
                let b = &mut self.tabs[self.tab];
                b.insert(rest);
                if menu.paths
                    && rest.ends_with('/')
                    && let Some(path) = path_context(b)
                {
                    self.completion = Completion::files(b, path);
                }
                return true;
            }
            _ => return false,
        }
        if matches!(key, Ctrl('p' | 'n'))
            && !menu.paths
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
        if self.completion.as_ref().is_some_and(|menu| menu.paths) {
            return false;
        }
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
                paths: false,
                selected: if backwards { extra.len() - 1 } else { 0 },
                items: extra,
                prefix: prefix.into(),
                area: None,
            });
        }
        true
    }
}
