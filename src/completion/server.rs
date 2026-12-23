use super::{Buffer, ident};
use crate::editor;
use serde_json::Value;
use std::collections::HashSet;

pub(super) fn member(lang: &str, head: &str) -> bool {
    match lang {
        "C" => head.ends_with("->") || head.ends_with('.'),
        "Rust" => head.ends_with("::") || (head.ends_with('.') && !head.ends_with("..")),
        _ => head.ends_with('.'),
    }
}

// In a member position an unrelated name from the file is rarely useful.
// Restrict offline suggestions to uses of this receiver and the same separator.
pub(super) fn receiver_key(head: &str) -> Option<&str> {
    let receiver = head
        .strip_suffix('.')
        .or_else(|| head.strip_suffix("::"))
        .or_else(|| head.strip_suffix("->"))?;
    let word = receiver.rsplit(|c| !ident(c)).next()?;
    if word.is_empty() || word.starts_with(char::is_numeric) {
        return None;
    }
    Some(&head[receiver.len() - word.len()..])
}

#[derive(Clone, Copy)]
pub(super) enum Call {
    Empty,
    Arguments,
}

pub(super) struct Item {
    pub name: String,
    pub call: Option<Call>,
}

fn call_kind(item: &Value, suffix: &str) -> Option<Call> {
    if !matches!(item["kind"].as_u64(), Some(2 | 3)) {
        return None;
    }
    let args = item["detail"]
        .as_str()
        .and_then(|detail| detail.split_once('('))
        .or_else(|| item["label"].as_str()?.split_once('('))
        .and_then(|(_, tail)| tail.split_once(')'))
        .map(|(args, _)| args.trim());
    match args {
        Some("" | "void") => Some(Call::Empty),
        Some("self" | "mut self" | "&self" | "&mut self") if item["kind"] == 2 => Some(Call::Empty),
        None if suffix == "()" => Some(Call::Empty),
        _ => Some(Call::Arguments),
    }
}

// Read only an identifier, never execute a snippet or apply workspace edits.
fn candidate(item: &Value, row: usize, start: usize, end: usize) -> Option<(&str, Option<Call>)> {
    if item["additionalTextEdits"]
        .as_array()
        .is_some_and(|edits| !edits.is_empty())
    {
        return None;
    }
    let edit = &item["textEdit"];
    let range = edit.get("range").or_else(|| edit.get("insert"));
    if let Some(range) = range
        && (range["start"]["line"] != row
            || range["end"]["line"] != row
            || range["start"]["character"] != start
            || range["end"]["character"] != end)
    {
        return None;
    }
    let text = edit["newText"]
        .as_str()
        .or_else(|| item["insertText"].as_str())
        .or_else(|| item["label"].as_str())?;
    let (name, suffix) = text.split_at(text.find('(').unwrap_or(text.len()));
    let identifier = name.strip_suffix('!').unwrap_or(name);
    if name.len() > 256
        || !identifier.starts_with(|c: char| c == '_' || c.is_alphabetic())
        || !identifier.chars().all(ident)
    {
        return None;
    }
    let call = if name.ends_with('!') {
        None
    } else {
        call_kind(item, suffix)
    };
    if !suffix.is_empty()
        && (call.is_none()
            || !(matches!(suffix, "()" | "(…)")
                || (item["insertTextFormat"] == 2 && suffix.ends_with(')'))))
    {
        return None;
    }
    Some((name, call))
}

pub(super) fn server_items(items: &[Value], prefix: &str, b: &Buffer) -> Vec<Item> {
    let before = &b.line()[..editor::byte(b.line(), b.x)];
    let end = before.encode_utf16().count();
    let start = end - prefix.encode_utf16().count();
    let mut ranked = Vec::new();
    for item in items {
        if let Some((name, call)) = candidate(item, b.y, start, end) {
            let score = (
                !name.starts_with(prefix),
                item["preselect"] != true,
                item["sortText"].as_str().unwrap_or("~"),
                name.len(),
                name,
            );
            ranked.push((score, name, call));
        }
    }
    ranked.sort_by_key(|(score, ..)| *score);
    let mut seen = HashSet::new();
    ranked
        .into_iter()
        .filter(|&(_, name, _)| seen.insert(name))
        .take(512)
        .map(|(_, name, call)| Item {
            name: name.to_owned(),
            call,
        })
        .collect()
}
