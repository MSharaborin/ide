use super::*;
use std::collections::BTreeSet;
use syntax::rust::{Attribute, DERIVES};

mod rust;
mod server;

pub fn rust_builtin(name: &str) -> bool {
    name == "derive" || DERIVES.contains(&name) || rust::PRELUDE.contains(&name)
}

#[derive(Default)]
pub struct Completion {
    pub items: Vec<String>,
    pub selected: usize,
    pub local_count: usize,
    pub paths: bool,
    pub derive_pair: bool,
    prefix: String,
    candidates: Vec<server::Item>,
    navigated: bool,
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

struct Context<'a> {
    head: &'a str,
    prefix: &'a str,
    rust_field: bool,
    attribute: Attribute,
}

fn context(b: &Buffer) -> Option<Context<'_>> {
    let at = editor::byte(b.line(), b.x);
    let before = &b.line()[..at];
    let prefix = before.rsplit(|c| !ident(c)).next()?;
    if prefix.starts_with(char::is_numeric) || b.line()[at..].starts_with(ident) {
        return None;
    }
    let head = &before[..before.len() - prefix.len()];
    let mut state = b.syntax_at(b.y);
    // In Rust the partial name must not count as an already selected trait.
    let fragment = if b.lang() == "Rust" { head } else { before };
    if !state.in_code(fragment) {
        return None;
    }
    let (rust_field, attribute) = match state {
        syntax::State::Rust(rust) => (rust.in_field(), rust.attribute),
        _ => (false, Attribute::None),
    };
    Some(Context {
        head,
        prefix,
        rust_field,
        attribute,
    })
}

pub fn wants_server(b: &Buffer, manual: bool) -> bool {
    context(b).is_some_and(|ctx| {
        if ctx.rust_field {
            return false;
        }
        manual
            || server::member(b.lang(), ctx.head)
            || (matches!(ctx.attribute, Attribute::Argument(_)) && !ctx.prefix.is_empty())
            || (b.lang() == "C"
                && ctx.prefix.chars().count() >= 3
                && !syntax::keywords("C").contains(&ctx.prefix))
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
            ..Self::default()
        })
    }

    pub fn new(b: &Buffer, manual: bool) -> Option<Self> {
        Self::local_items(b, manual, true)
    }

    fn local_items(b: &Buffer, manual: bool, auto_pairs: bool) -> Option<Self> {
        let keywords = syntax::keywords(b.lang());
        if keywords.is_empty() {
            return None;
        }
        let Context {
            head,
            prefix,
            rust_field,
            attribute,
        } = context(b)?;
        let at = head.len() + prefix.len();
        if attribute == Attribute::Name && "derive".starts_with(prefix) {
            let pair = auto_pairs && !b.line()[at..].trim_start().starts_with('(');
            if prefix == "derive" && !pair {
                return None;
            }
            let mut menu = Self::local(prefix, vec!["derive".into()])?;
            menu.derive_pair = pair;
            return Some(menu);
        }
        if let Attribute::Argument(seen) = attribute {
            let items = DERIVES
                .iter()
                .enumerate()
                .filter(|&(i, &name)| {
                    seen & (1 << i) == 0 && name.starts_with(prefix) && name != prefix
                })
                .map(|(_, &name)| name.to_owned())
                .collect();
            return Self::local(prefix, items);
        }
        let rust = b.lang() == "Rust";
        let receiver = if matches!(b.lang(), "Rust" | "C" | "Go") && server::member(b.lang(), head)
        {
            Some(server::receiver_key(head)?)
        } else {
            None
        };
        let keywords = if receiver.is_some() {
            &[][..]
        } else {
            keywords
        };
        let mut items: Vec<String> = keywords
            .iter()
            .filter(|&&k| !rust_field && k.starts_with(prefix) && k != prefix)
            .map(|&k| k.to_owned())
            .collect();
        let min_chars = if rust_field { 1 } else { 2 };
        if !manual && receiver.is_none() && prefix.chars().count() < min_chars {
            return if rust && !prefix.is_empty() {
                Self::local(prefix, items)
            } else {
                None
            };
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
            if !line.contains(receiver.unwrap_or(prefix)) {
                return;
            }
            // Scan the whole line so the text following an f-string field stays literal.
            let mut end = 0;
            b.syntax_at(row).spans(line, |token, color| {
                let start = end;
                end += token.len();
                if row == b.y && end == at {
                    return;
                }
                if names.len() < 96
                    && token.starts_with(prefix)
                    && token.starts_with(|c: char| c == '_' || c.is_alphabetic())
                    && !matches!(color, syntax::DIM | syntax::GREEN)
                    && !keywords.contains(&token)
                    && !(rust_field && color == syntax::BLUE)
                    && receiver.is_none_or(|key| {
                        line[..start]
                            .strip_suffix(key)
                            .is_some_and(|before| !before.ends_with(ident))
                    })
                {
                    if rust
                        && line[end..].starts_with('!')
                        && !line[end..].starts_with("!=")
                        && token.len() <= 256
                    {
                        names.insert(format!("{token}!"));
                    } else if token == prefix {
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
        if receiver.is_some() {
            return Self::local(prefix, names.into_iter().collect());
        }
        if exact && !manual && (!rust || items.is_empty()) {
            return None;
        }
        if rust && !rust_field {
            items.extend(names);
            if !prefix.is_empty() {
                for &word in rust::PRELUDE {
                    if word.starts_with(prefix)
                        && word != prefix
                        && !items.iter().any(|name| name == word)
                    {
                        items.push(word.into());
                    }
                }
            }
        } else {
            items.splice(..0, names);
        }
        Self::local(prefix, items)
    }

    fn local(prefix: &str, items: Vec<String>) -> Option<Self> {
        (!items.is_empty()).then(|| Self {
            local_count: items.len(),
            items,
            prefix: prefix.to_owned(),
            ..Self::default()
        })
    }

    // Refilter the previous reply while the server processes the new prefix.
    pub fn refresh(b: &Buffer, manual: bool, old: Option<Self>, auto_pairs: bool) -> Option<Self> {
        let local = Self::local_items(b, manual, auto_pairs);
        let Some(old) = old.filter(|m| !m.candidates.is_empty()) else {
            return local;
        };
        let Context { head, prefix, .. } = context(b)?;
        if !server::member(b.lang(), head) {
            return local;
        }
        let mut menu = local.unwrap_or_else(|| Self {
            prefix: prefix.into(),
            ..Self::default()
        });
        menu.add_server_items(old.candidates, b, auto_pairs);
        (!menu.items.is_empty()).then_some(menu)
    }

    fn add_server_items(
        &mut self,
        mut candidates: Vec<server::Item>,
        b: &Buffer,
        auto_pairs: bool,
    ) {
        let tail = b.line()[editor::byte(b.line(), b.x)..].trim_start();
        if !auto_pairs || tail.starts_with('(') || tail.starts_with("::") {
            for item in &mut candidates {
                item.call = None;
            }
        }
        self.items.truncate(self.local_count);
        let local = &self.items[..self.local_count];
        let extra: Vec<_> = candidates
            .iter()
            .filter(|item| {
                item.name.starts_with(&self.prefix)
                    && (item.name != self.prefix || item.call.is_some())
                    && !local.contains(&item.name)
            })
            .map(|item| item.name.clone())
            .collect();
        self.items.extend(extra);
        self.candidates = candidates;
    }

    fn call(&self, name: &str) -> Option<server::Call> {
        if self.derive_pair && name == "derive" {
            return Some(server::Call::Arguments);
        }
        self.candidates
            .iter()
            .find(|item| item.name == name)
            .and_then(|item| item.call)
    }

    pub fn suffix(&self, name: &str) -> &'static str {
        match self.call(name) {
            Some(server::Call::Empty) => "()",
            Some(server::Call::Arguments) => "(…)",
            None => "",
        }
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
        if !menu.candidates.is_empty() && (matches!(key, Ch(c) if ident(*c)) || *key == Back) {
            self.completion = Some(menu);
            return false;
        }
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
                let name = &menu.items[menu.selected];
                let rest = &name[menu.prefix.len()..];
                let b = &mut self.tabs[self.tab];
                if let Some(call) = menu.call(name) {
                    b.insert(&format!("{rest}()"));
                    if matches!(call, server::Call::Arguments) {
                        b.x -= 1;
                    }
                } else if !rest.is_empty() {
                    b.insert(rest);
                }
                if menu.derive_pair && name == "derive" {
                    self.completion = Completion::new(b, false);
                } else if menu.paths
                    && rest.ends_with('/')
                    && let Some(path) = path_context(b)
                {
                    self.completion = Completion::files(b, path);
                }
                return true;
            }
            _ => return false,
        }
        menu.navigated = true;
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
        let Some(Context {
            prefix,
            rust_field: false,
            attribute,
            ..
        }) = context(&self.tabs[self.tab])
        else {
            return false;
        };
        if matches!(self.tabs[self.tab].lang(), "Rust" | "C") {
            let mut candidates = server::server_items(items, prefix, &self.tabs[self.tab]);
            if matches!(attribute, Attribute::Argument(_)) {
                // The local list already accounts for traits used on previous lines.
                candidates.retain(|item| !DERIVES.contains(&item.name.as_str()));
            }
            let mut menu = self.completion.take().unwrap_or_else(|| Completion {
                prefix: prefix.into(),
                ..Completion::default()
            });
            let selected = menu.navigated.then(|| menu.items[menu.selected].clone());
            menu.add_server_items(
                candidates,
                &self.tabs[self.tab],
                self.settings.0["auto_pairs"] != false,
            );
            if menu.items.is_empty() {
                return true;
            }
            menu.selected = selected
                .and_then(|name| menu.items.iter().position(|v| *v == name))
                .unwrap_or(if backwards { menu.items.len() - 1 } else { 0 });
            self.completion = Some(menu);
            return true;
        }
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
                ..Completion::default()
            });
        }
        true
    }
}
