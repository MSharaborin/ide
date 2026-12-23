use super::Buffer;
use crate::syntax::{self, State, rust::Cursor};

#[derive(Default)]
pub(super) struct Angles {
    pub open: bool,
    pub inside: bool,
}

// A bare expression needs :: before type arguments. For incomplete lines,
// accept an adjacent type-style name, but leave comparisons and shifts alone.
fn generic_head(tokens: &[&str], spaced: bool, nested: bool) -> bool {
    let Some((&name, mut head)) = tokens.split_last() else {
        return false;
    };
    if matches!(name, "::" | "impl" | "for") {
        return true;
    }
    if !name.starts_with(|c: char| c == '_' || c.is_alphabetic()) {
        return false;
    }
    if matches!(
        head,
        [.., "fn" | "struct" | "enum" | "trait" | "type" | "union"]
    ) {
        return true;
    }
    while let [rest @ .., _, "::"] = head {
        head = rest;
    }
    if matches!(
        head,
        [.., ":" | "as" | "impl" | "dyn"] | [.., "-", ">"] | [.., "type", _, "="]
    ) || nested && matches!(head, [.., "<" | "," | "=" | "+"])
        || matches!(head, [.., ">", "="]) && head.contains(&"type")
    {
        return true;
    }
    !spaced
        && name.starts_with(char::is_uppercase)
        && name.contains(char::is_lowercase)
        && !matches!(
            head,
            [
                ..,
                "if" | "while" | "return" | "match" | "=" | "." | "!" | "|"
            ]
        )
}

impl Buffer {
    // Reuse the cached Rust lexer for comments and strings. Only inspect nearby
    // lines, and only on angle-bracket edits. Delimiter depth isolates const
    // expressions such as Array<{N >> 1}> from their enclosing type.
    pub(super) fn rust_angles(&self, before: &str) -> Angles {
        let start = self.y.saturating_sub(32);
        let State::Rust(mut rust) = self.syntax_at(start) else {
            return Angles::default();
        };
        let mut tokens = Vec::new();
        let mut angles = Vec::new();
        let mut depth = 0usize;
        let mut spaced = false;
        for row in start..=self.y {
            let line = if row == self.y {
                before
            } else {
                &self.lines[row]
            };
            let cursor = rust.spans(line, |token, color| {
                if color == syntax::DIM || token.starts_with(char::is_whitespace) {
                    spaced = true;
                    return;
                }
                let nested = angles.last() == Some(&depth);
                match token {
                    "<" if generic_head(&tokens, spaced, nested) => angles.push(depth),
                    ">" if nested && !matches!(tokens.last(), Some(&"-" | &"=")) => {
                        angles.pop();
                    }
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => {
                        depth = depth.saturating_sub(1);
                        angles.truncate(angles.partition_point(|&d| d <= depth));
                    }
                    ";" => {
                        angles.truncate(angles.partition_point(|&d| d < depth));
                        tokens.clear();
                    }
                    _ => (),
                }
                tokens.push(token);
                spaced = false;
            });
            if row == self.y {
                if !matches!(cursor, Cursor::Code) {
                    return Angles::default();
                }
                let inside = angles.last() == Some(&depth);
                return Angles {
                    open: generic_head(&tokens, spaced, inside),
                    inside,
                };
            }
            spaced = true;
        }
        Angles::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> Buffer {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.rs");
        std::fs::write(&path, text).unwrap();
        let mut b = Buffer::load(&path).unwrap();
        b.go(usize::MAX, usize::MAX);
        b
    }

    #[test]
    fn pairs_type_arguments_and_parameters_in_one_edit() {
        for prefix in [
            "Vec",
            "fn convert",
            "struct Table",
            "enum Result",
            "type Pair",
            "trait Read",
            "impl",
            "for",
            "fn parse() -> Result",
            "let ключ: std::collections::HashMap",
            "let list = values.collect::",
            "type Items<T> = Vec",
            "fn f<T: Iterator<Item = Vec",
            "let name: lower_case",
            "Vec::<Vec",
            "let x: Option<\n    Box",
        ] {
            let mut b = editor(prefix);
            let original = b.line().to_owned();
            let pos = b.x;
            b.type_char('<', true);
            assert_eq!(b.line(), format!("{original}<>"), "{prefix}");
            assert_eq!(b.x, pos + 1);
            b.undo();
            assert_eq!(b.line(), original);
            b.redo();
            b.backspace(true);
            assert_eq!(b.line(), original);
            assert_eq!(b.x, pos);
        }
    }

    #[test]
    fn enter_between_angles_leaves_the_closer_on_its_own_line() {
        let mut b = editor("  struct Map");
        b.type_char('<', true);
        b.enter(true, 4, true);
        assert_eq!(b.lines, ["  struct Map<", "      ", "  >"]);
        assert_eq!((b.y, b.x), (1, 6));
        b.go(2, 2);
        b.type_char('>', true);
        assert_eq!(b.line(), "  >");
        assert_eq!(b.x, 3);
    }

    #[test]
    fn nested_closers_lifetimes_and_return_arrows_are_not_duplicated() {
        for code in [
            "type Nested = Vec<Option<Result<u8, E>>>;",
            "let ids = items.collect::<Vec<_>>();",
            "fn get<'a, 'b>(s: &'a str) -> Option<&'b str> {}",
            "struct Callback<T: Fn() -> Vec<u8>>(T);",
            "let x: Array<{N >> 1}>;",
        ] {
            let mut b = editor("");
            for c in code.chars() {
                b.type_char(c, true);
            }
            assert_eq!(b.line(), code);
            assert_eq!(b.x, code.chars().count());
        }
    }

    #[test]
    fn operators_comments_and_literals_do_not_create_or_skip_brackets() {
        for prefix in [
            "if x ",
            "if x",
            "if Foo",
            "if LIMIT",
            "left",
            "let n = 1",
            "mask <",
            "let op = '",
            "let t = \"Vec",
            "println!(\"{Vec",
            "let t = r#\"\nVec",
            "// Vec",
            "/* outer /* nested */\nVec",
            "let n = a.",
            "let n = Foo",
        ] {
            let mut b = editor(prefix);
            let line = b.line().to_owned();
            b.type_char('<', true);
            assert_eq!(b.line(), format!("{line}<"), "{prefix}");
        }
        for code in [
            "if a<b && x<=y",
            "value<<2",
            "mask <<= 1",
            "a >> b",
            "x >= y",
        ] {
            let mut b = editor("");
            for c in code.chars() {
                b.type_char(c, true);
            }
            assert_eq!(b.line(), code);
        }
        let mut b = editor("a > b");
        b.x = 2;
        b.type_char('>', true);
        assert_eq!(b.line(), "a >> b");
        let mut b = editor("Vec");
        b.type_char('<', false);
        assert_eq!(b.line(), "Vec<");
        b.path.set_extension("py");
        b.backspace(false);
        b.type_char('<', true);
        assert_eq!(b.line(), "Vec<");
    }
}
