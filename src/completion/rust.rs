use super::{Buffer, ident};
use crate::editor;
use serde_json::Value;
use std::collections::HashSet;

// Available without a running language server or an extra import.
pub(super) const PRELUDE: &[&str] = &[
    "String",
    "Vec",
    "Option",
    "Result",
    "Some",
    "None",
    "Ok",
    "Err",
    "Box",
    "Default",
    "Iterator",
    "IntoIterator",
    "From",
    "Into",
    "Clone",
    "Copy",
    "Send",
    "Sync",
    "str",
    "bool",
    "char",
    "usize",
    "isize",
    "i8",
    "i16",
    "i32",
    "i64",
    "i128",
    "u8",
    "u16",
    "u32",
    "u64",
    "u128",
    "f32",
    "f64",
    "println!",
    "print!",
    "eprintln!",
    "eprint!",
    "format!",
    "vec!",
    "dbg!",
    "panic!",
    "todo!",
    "unreachable!",
    "assert!",
    "assert_eq!",
    "assert_ne!",
];

pub(super) fn member(head: &str) -> bool {
    head.ends_with("::") || (head.ends_with('.') && !head.ends_with(".."))
}

// In a member position an unrelated name from the file is rarely useful.
// Restrict offline suggestions to uses of this receiver and the same separator.
pub(super) fn receiver_key(head: &str) -> Option<&str> {
    let receiver = head.strip_suffix('.').or_else(|| head.strip_suffix("::"))?;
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
        .and_then(|(_, tail)| tail.split_once(')'))
        .map(|(args, _)| args.trim());
    match args {
        Some("") => Some(Call::Empty),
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

#[cfg(test)]
mod tests {
    use crate::{App, Key, completion::Completion};
    use serde_json::json;

    fn editor(text: &str) -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.rs");
        std::fs::write(&path, text).unwrap();
        let mut app = App::new(dir.path().into()).unwrap();
        app.settings.0["lsp"]["enabled"] = json!(false);
        app.open(&path).unwrap();
        app.tabs[0].go(usize::MAX, usize::MAX);
        app.insert = true;
        (dir, app)
    }

    #[test]
    fn rust_local_keywords_and_members_use_different_contexts() {
        let (_dir, mut app) = editor(
            "fn main() { list.push(1); other.pull(); Vec::new(); if price!=0 {} }\n\
             // list.publish()\nlet s = \"list.put\";\n",
        );
        let b = &mut app.tabs[0];
        for (prefix, first) in [
            ("f", "fn"),
            ("i", "if"),
            ("ma", "match"),
            ("st", "struct"),
            ("Ve", "Vec"),
            ("pric", "price"),
            ("pri", "price"),
        ] {
            b.insert(prefix);
            let menu = Completion::new(b, false).unwrap();
            assert_eq!(menu.items[0], first);
            if prefix == "pri" {
                assert!(menu.items.contains(&"println!".to_owned()));
            }
            b.undo();
        }
        for (prefix, only) in [("list.pu", "push"), ("Vec::ne", "new")] {
            b.insert(prefix);
            assert_eq!(Completion::new(b, false).unwrap().items, [only]);
            b.undo();
        }
        for prefix in ["// ma", "\"ma", "other.le", "String::ne"] {
            b.insert(prefix);
            assert!(Completion::new(b, false).is_none());
            b.undo();
        }
    }

    #[test]
    fn format_capture_completes_local_names_without_keywords_or_macros() {
        let (_dir, mut app) = editor("let result = 5;\nlet результат = 6;\nfn report() {}\n");
        let b = &mut app.tabs[0];
        for (before, after, expected) in [
            (r#"println!("Итог {r"#, r#"}");"#, "result"),
            (r#"println("{re"#, r#"}")"#, "result"),
            (r#"std::eprintln!("{{re}} {re"#, r#":?}");"#, "result"),
            (r#"writeln!(buf, "{re"#, r#"}")"#, "result"),
            (r#"assert_eq!(f(1, 2), "ok", "{re"#, r#"}")"#, "result"),
            ("format!(\n  r#\"Итог\n{ре", ":>8}\"#)", "результат"),
            (r#"print!("{} {re"#, "", "result"),
        ] {
            b.insert(&format!("{before}{after}"));
            b.go(b.y, before.lines().last().unwrap().chars().count());
            assert!(!crate::completion::wants_server(b, true));
            let menu = Completion::new(b, false).unwrap();
            assert_eq!(menu.items, [expected], "{before}");
            b.undo();
        }
        for before in [
            r#"let s = "{re"#,
            r#"println!("{{re"#,
            r#"println!("text {result} re"#,
            r#"println!("{result:re"#,
            r#"println!("{}","{re"#,
            r#"println!("\u{ab"#,
            r#"// println!("{re"#,
        ] {
            b.insert(before);
            assert!(Completion::new(b, true).is_none(), "{before}");
            b.undo();
        }
        b.insert(r#"println!("{"#);
        assert_eq!(
            Completion::new(b, true).unwrap().items,
            ["result", "результат"]
        );
    }

    #[test]
    fn rust_refilters_ranked_methods_while_typing_and_backspacing() {
        let (_dir, mut app) = editor("list.");
        let mut items: Vec<_> = (0..100)
            .map(|i| json!({"label":format!("item_{i}")}))
            .collect();
        items.extend([
            json!({"kind":2, "label":"iter", "sortText":"1", "detail":"fn(&self) -> Iter"}),
            json!({"kind":2, "label":"push", "sortText":"2", "detail":"fn(&mut self, T)"}),
            json!({"kind":2, "label":"push"}),
        ]);
        app.merge_completion(&json!({"items":items}), false);
        assert_eq!(app.completion.as_ref().unwrap().items[0], "iter");
        app.handle(Key::Ch('i')).unwrap();
        app.handle(Key::Back).unwrap();
        app.handle(Key::Ch('p')).unwrap();
        app.handle(Key::Ch('u')).unwrap();
        let menu = app.completion.as_ref().unwrap();
        assert_eq!(menu.items, ["push"]);
        assert_eq!(menu.suffix("push"), "(…)");
        app.handle(Key::Enter).unwrap();
        let b = &mut app.tabs[0];
        assert_eq!(b.line(), "list.push()");
        assert_eq!(b.x, b.len() - 1);
        b.undo();
        assert_eq!(b.line(), "list.pu");
    }

    #[test]
    fn rust_method_selection_survives_late_response_and_respects_pairs() {
        let methods = json!([{"label":"leak","kind":2},{"label":"len","kind":2,"detail":"const fn(&self) -> usize"}]);
        let (_dir, mut app) = editor("list.le");
        app.merge_completion(&methods, false);
        app.handle(Key::Down).unwrap();
        app.merge_completion(
            &json!([{"label":"leak","kind":2,"preselect":true},methods[1]]),
            false,
        );
        app.handle(Key::Enter).unwrap();
        assert_eq!(app.tabs[0].line(), "list.leak()");
        for (text, pairs, expected) in [
            ("list.le", true, "list.len()"),
            ("list.le", false, "list.len"),
            ("list.le()", true, "list.len()"),
        ] {
            let (_dir, mut app) = editor(text);
            app.settings.0["auto_pairs"] = json!(pairs);
            app.tabs[0].x = 7;
            app.merge_completion(&methods, false);
            app.handle(Key::Enter).unwrap();
            assert_eq!(app.tabs[0].line(), expected);
            assert_eq!(
                app.tabs[0].x,
                if text == "list.le" && pairs { 10 } else { 8 }
            );
            if app.tabs[0].x == 8 {
                app.merge_completion(&methods, false);
                assert!(app.completion.is_none());
            }
        }
    }

    #[test]
    fn rust_only_uses_safe_identifiers_with_matching_utf16_edits() {
        let (_dir, mut app) = editor("/*🦀*/ v.p");
        app.merge_completion(
            &json!([
                {"kind":2, "insertTextFormat":2, "textEdit":{"newText":"push(${1:value})",
                  "range":{"start":{"line":0,"character":9},"end":{"line":0,"character":10}}}},
                {"kind":5, "label":"price"},
                {"label":"private", "additionalTextEdits":[{}]},
                {"label":"print", "textEdit":{"newText":"print", "range":{
                  "start":{"line":0,"character":0},"end":{"line":0,"character":10}}}},
                {"insertText":"payload\nmore"},
            ]),
            false,
        );
        let menu = app.completion.as_ref().unwrap();
        assert_eq!(menu.items, ["push", "price"]);
        assert_eq!(menu.suffix("price"), "");
        app.handle(Key::Enter).unwrap();
        assert_eq!(app.tabs[0].line(), "/*🦀*/ v.push()");
    }
}
