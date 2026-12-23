use super::{Buffer, byte, escaped};
use crate::syntax::{State, python, rust};

impl Buffer {
    pub fn enter(&mut self, insert: bool, tab_size: usize, auto_pairs: bool) {
        let x = self.x + usize::from(!insert);
        let (before, after) = self.line().split_at(byte(self.line(), x));
        if !before.trim().is_empty()
            && matches!(self.lang(), "Python" | "Rust")
            && let Some((first, mut next, tail)) = self.continuation(before, after, tab_size)
        {
            let col = next.chars().count();
            next.push_str(tail);
            self.replace(self.y, 1, vec![first, next], (self.y + 1, col));
        } else {
            self.newline_at(x, tab_size, auto_pairs);
        }
    }

    // Return the two sides of one edit, with the insertion point before the tail.
    fn continuation<'a>(
        &'a self,
        before: &str,
        after: &'a str,
        tab_size: usize,
    ) -> Option<(String, String, &'a str)> {
        let indent = &before[..before.len() - before.trim_start().len()];
        let extra = " ".repeat(tab_size);
        let continued = self.y > 0 && self.lines[self.y - 1].ends_with('\\');
        let left = before.trim_end();
        let right = after.trim_start();
        // Keep the backslash with the character it escapes on the new line.
        let literal = || {
            self.line()
                .split_at(before.len() - usize::from(escaped(before)))
        };
        let comment = |marker: &str| {
            (!right.is_empty()).then(|| (left.to_owned(), format!("{indent}{marker} "), right))
        };

        match self.syntax_at(self.y) {
            State::Python(mut python) => {
                let (cursor, previous, depth) = python.cursor(before);
                let pad = if depth > previous || (depth == 0 && !continued) {
                    &extra
                } else {
                    ""
                };
                let slash = if depth == 0 { " \\" } else { "" };
                match cursor {
                    python::Cursor::Comment => comment("#"),
                    python::Cursor::String(opener) => {
                        let (before, after) = literal();
                        let quote = opener.chars().next_back()?;
                        Some((
                            format!("{before}{quote}{slash}"),
                            format!("{indent}{pad}{opener}"),
                            after,
                        ))
                    }
                    python::Cursor::Code if !right.starts_with('#') => {
                        if right.is_empty() && !expects_operand(left) {
                            return None;
                        }
                        if left.ends_with(['(', '[', '{']) && right.starts_with([')', ']', '}']) {
                            return None;
                        }
                        if depth == 0 && !left.ends_with(',') && !operator_boundary(left, right) {
                            return None;
                        }
                        let pad = if right.starts_with([')', ']', '}']) {
                            ""
                        } else {
                            pad
                        };
                        Some((format!("{left}{slash}"), format!("{indent}{pad}"), right))
                    }
                    _ => None,
                }
            }
            State::Rust(mut rust) => match rust.spans(before, |_, _| {}) {
                rust::Cursor::Comment(marker) => comment(marker),
                rust::Cursor::String => {
                    // Rust skips indentation after an escaped newline. Preserve any
                    // whitespace already in the value on the first line.
                    let (before, after) = literal();
                    let right = after.trim_start();
                    let spaces = &after[..after.len() - right.len()];
                    let pad = if continued { "" } else { &extra };
                    Some((
                        format!("{before}{spaces}\\"),
                        format!("{indent}{pad}"),
                        right,
                    ))
                }
                rust::Cursor::Code
                    if (!right.is_empty() || left.ends_with(['=', '+', '-', '*', '/', '%']))
                        && !right.starts_with([')', ']', '}'])
                        && !(before.ends_with('<') && after.starts_with('>'))
                        && (operator_boundary(left, right) || left.ends_with(',')) =>
                {
                    Some((left.to_owned(), format!("{indent}{extra}"), right))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

fn operator_boundary(left: &str, right: &str) -> bool {
    expects_operand(left)
        || left.ends_with('.')
        || right.starts_with(['+', '-', '*', '/', '%', '=', '<', '>', '|', '&', '^', '.'])
        || matches!(
            left.split_whitespace().next_back(),
            Some("return" | "yield")
        )
        || matches!(
            right.split_whitespace().next(),
            Some("and" | "or" | "in" | "is" | "if" | "else")
        )
}

fn expects_operand(left: &str) -> bool {
    left.ends_with(['+', '-', '*', '/', '%', '=', '<', '>', '|', '&', '^'])
        || matches!(
            left.split_whitespace().next_back(),
            Some("and" | "or" | "not" | "in" | "is" | "if" | "else")
        )
}

#[cfg(test)]
mod tests {
    use crate::{App, Key, syntax};
    use std::fs;

    #[test]
    fn enter_breaks_code_at_the_cursor_and_undo_restores_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().into()).unwrap();
        app.settings.0["tab_size"] = 4.into();
        app.settings.0["max_line_length"] = 12.into();
        for (i, (ext, source, expected)) in [
            (
                "py",
                r#"msg = "привет |мир""#,
                "msg = \"привет \" \\\n    \"|мир\"",
            ),
            (
                "py",
                "    label = f'итог {v}:| {v!r}'",
                "    label = f'итог {v}:' \\\n        f'| {v!r}'",
            ),
            ("py", "print(r'one| two')", "print(r'one'\n    r'| two')"),
            ("py", "data = b'ab|cd'", "data = b'ab' \\\n    b'|cd'"),
            (
                "py",
                r#"msg = "abc\|ndef""#,
                "msg = \"abc\" \\\n    \"|\\ndef\"",
            ),
            (
                "rs",
                r#"let s = "abc\|ndef";"#,
                "let s = \"abc\\\n    |\\ndef\";",
            ),
            (
                "py",
                "from demo import a, |b",
                "from demo import a, \\\n    |b",
            ),
            (
                "py",
                "result = compute(arg1, |arg2)",
                "result = compute(arg1,\n    |arg2)",
            ),
            ("py", "f(\n    arg1, |arg2)", "f(\n    arg1,\n    |arg2)"),
            (
                "py",
                "    result = a |+ b",
                "    result = a \\\n        |+ b",
            ),
            ("py", "x = a + |", "x = a + \\\n    |"),
            ("py", "if ok and |ready:", "if ok and \\\n    |ready:"),
            (
                "py",
                "    # сообщение |продолжение",
                "    # сообщение\n    # |продолжение",
            ),
            ("py", "if ok:|", "if ok:\n    |"),
            ("py", "f(|)", "f(\n    |\n)"),
            ("py", "s = '''abc|def'''", "s = '''abc\n|def'''"),
            ("py", "finished = 1|", "finished = 1\n|"),
            (
                "rs",
                "    let s = \"foo|  bar\";",
                "    let s = \"foo  \\\n        |bar\";",
            ),
            (
                "rs",
                "let s = \"one \\\n    two |three\";",
                "let s = \"one \\\n    two \\\n    |three\";",
            ),
            (
                "rs",
                "/// Длинный |комментарий",
                "/// Длинный\n/// |комментарий",
            ),
            (
                "rs",
                "let value = data|.map(f);",
                "let value = data\n    |.map(f);",
            ),
            ("rs", "fn foo() {|}", "fn foo() {\n    |\n}"),
        ]
        .into_iter()
        .enumerate()
        {
            let path = dir.path().join(format!("case{i}.{ext}"));
            let position = |s: &str| {
                let left = s.split_once('|').unwrap().0;
                (
                    left.matches('\n').count(),
                    left.rsplit('\n').next().unwrap().chars().count(),
                )
            };
            let original = source.replace('|', "");
            fs::write(&path, &original).unwrap();
            app.open(&path).unwrap();
            let start = position(source);
            app.tabs[app.tab].go(start.0, start.1);
            app.handle(Key::Ch('i')).unwrap();
            app.handle(Key::Enter).unwrap();
            let b = &mut app.tabs[app.tab];
            assert_eq!(b.lines.join("\n"), expected.replace('|', ""), "{source}");
            assert_eq!((b.y, b.x), position(expected), "{source}");
            b.undo();
            assert_eq!(b.lines.join("\n"), original);
            assert_eq!((b.y, b.x), start);
            assert!(!b.dirty());
        }
    }

    #[test]
    fn normal_enter_splits_after_cursor_and_rust_continuation_keeps_string_context() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.rs");
        fs::write(&path, "let s = \"abc // text\";").unwrap();
        let mut app = App::new(dir.path().into()).unwrap();
        app.open(&path).unwrap();
        app.tabs[0].go(0, 11);
        app.handle(Key::Enter).unwrap();
        assert!(!app.insert);
        let b = &mut app.tabs[0];
        assert_eq!(b.lines[0], "let s = \"abc \\");
        let mut tokens = Vec::new();
        b.syntax_at(1)
            .spans(&b.lines[1], |text, color| tokens.push((text, color)));
        assert_eq!(tokens[0], ("    // text\"", syntax::GREEN));
        assert!(!b.syntax_at(1).in_code("    // te"));
        b.undo();
        assert_eq!((b.y, b.x), (0, 11));
    }
}
