use super::{BLUE, CYAN, DIM, GOLD, GREEN, PURPLE, TEXT, quoted_end};

pub(super) const KEYWORDS: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Go {
    #[default]
    Code,
    Comment,
    Raw,
}

impl Go {
    // Only raw strings and block comments can continue across a newline.
    pub fn spans<'a>(&mut self, mut s: &'a str, mut emit: impl FnMut(&'a str, u8)) -> bool {
        let mut previous = "";
        while let Some(ch) = s.chars().next() {
            let skip = match *self {
                Self::Code if s.starts_with("/*") => {
                    *self = Self::Comment;
                    2
                }
                Self::Code if ch == '`' => {
                    *self = Self::Raw;
                    1
                }
                _ => 0,
            };
            if *self != Self::Code {
                let (close, color) = if *self == Self::Raw {
                    ("`", GREEN)
                } else {
                    ("*/", DIM)
                };
                let Some(i) = s[skip..].find(close) else {
                    emit(s, color);
                    return false;
                };
                *self = Self::Code;
                let end = skip + i + close.len();
                emit(&s[..end], color);
                s = &s[end..];
                continue;
            }
            if s.starts_with("//") {
                emit(s, DIM);
                return false;
            }
            let (end, color) = if matches!(ch, '"' | '\'') {
                let Some(end) = quoted_end(s, ch) else {
                    emit(s, GREEN);
                    return false;
                };
                (end, GREEN)
            } else if ch == '_' || ch.is_alphabetic() {
                let end = s
                    .find(|c: char| c != '_' && !c.is_alphanumeric())
                    .unwrap_or(s.len());
                let color = match &s[..end] {
                    word if KEYWORDS.contains(&word) => PURPLE,
                    "true" | "false" | "nil" | "iota" => GOLD,
                    "any" | "bool" | "byte" | "comparable" | "complex64" | "complex128"
                    | "error" | "float32" | "float64" | "int" | "int8" | "int16" | "int32"
                    | "int64" | "rune" | "string" | "uint" | "uint8" | "uint16" | "uint32"
                    | "uint64" | "uintptr" => CYAN,
                    _ if previous == "type" => CYAN,
                    _ if previous == "func" || s[end..].trim_start().starts_with('(') => BLUE,
                    _ if ch.is_uppercase() => CYAN,
                    _ => TEXT,
                };
                (end, color)
            } else if ch.is_ascii_digit()
                || ch == '.' && s[1..].starts_with(|c: char| c.is_ascii_digit())
            {
                (number_len(s), GOLD)
            } else if ch.is_whitespace() {
                (s.len() - s.trim_start().len(), TEXT)
            } else if s.starts_with(":=") || s.starts_with("<-") || s.starts_with("&^") {
                (2, CYAN)
            } else if s.starts_with("...") {
                (3, CYAN)
            } else if "+-*/%&|^<>=!~".contains(ch) {
                (1, CYAN)
            } else {
                (ch.len_utf8(), TEXT)
            };
            let token = &s[..end];
            emit(token, color);
            if !ch.is_whitespace() {
                previous = token;
            }
            s = &s[end..];
        }
        *self == Self::Code
    }
}

fn number_len(s: &str) -> usize {
    let (mut rest, hex) = match s.as_bytes() {
        [b'0', b'x' | b'X', ..] => (&s[2..], true),
        [b'0', b'b' | b'B' | b'o' | b'O', ..] => (&s[2..], false),
        _ => (s, false),
    };
    let exponent = if hex { 'p' } else { 'e' };
    let digit = |c: char| c == '_' || c.is_ascii_digit() || hex && c.is_ascii_hexdigit();
    rest = rest.trim_start_matches(digit);
    if let Some(fraction) = rest.strip_prefix('.') {
        rest = fraction.trim_start_matches(digit);
    }
    if let Some(power) = rest.strip_prefix([exponent, exponent.to_ascii_uppercase()]) {
        rest = power
            .strip_prefix(['+', '-'])
            .unwrap_or(power)
            .trim_start_matches(|c: char| c == '_' || c.is_ascii_digit());
    }
    s.len() - rest.len() + usize::from(rest.starts_with('i'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{completion::Completion, editor::Buffer};

    #[test]
    fn go_tokens_preserve_source_and_distinguish_code_from_literals() {
        let mut go = Go::default();
        let mut spans = Vec::new();
        for line in [
            "package main",
            "type entry struct { Name string `json:\"name\"` }",
            "func send[T any](ch chan<- T, значение T) {",
            r#"    fmt.Println("Привет \"//\"", '\'', `/* raw */`) // комментарий"#,
            "    ch <- значение",
            "}",
            "n := 0xFE-2 + 0b110_1 + 0o77 + 0x1.fp+2 + .5e-2i",
            "if err != nil { return false }",
        ] {
            let start = spans.len();
            go.spans(line, |token, color| spans.push((token, color)));
            assert_eq!(
                spans[start..].iter().map(|(s, _)| *s).collect::<String>(),
                line
            );
        }
        for pair in [
            ("package", PURPLE),
            ("entry", CYAN),
            ("string", CYAN),
            ("`json:\"name\"`", GREEN),
            ("func", PURPLE),
            ("send", BLUE),
            ("any", CYAN),
            ("chan", PURPLE),
            ("<-", CYAN),
            ("значение", TEXT),
            ("Println", BLUE),
            (r#""Привет \"//\"""#, GREEN),
            (r"'\''", GREEN),
            ("`/* raw */`", GREEN),
            ("// комментарий", DIM),
            (":=", CYAN),
            ("0xFE", GOLD),
            ("2", GOLD),
            ("0b110_1", GOLD),
            ("0o77", GOLD),
            ("0x1.fp+2", GOLD),
            (".5e-2i", GOLD),
            ("nil", GOLD),
            ("false", GOLD),
        ] {
            assert!(spans.contains(&pair), "{pair:?} in {spans:?}");
        }
    }

    #[test]
    fn go_multiline_cache_tracks_edits_and_undo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main_test.go");
        std::fs::write(
            &path,
            "s := `\nfunc hidden()\n` /*\nfunc hidden()\n*/ func visible() {}\n",
        )
        .unwrap();
        let mut b = Buffer::load(&path).unwrap();
        assert_eq!(b.lang(), "Go");
        let tokens = |b: &Buffer, row| {
            let mut out = vec![];
            b.syntax_at(row)
                .spans(&b.lines[row], |text, fg| out.push((text.to_owned(), fg)));
            out
        };
        assert!(tokens(&b, 4).contains(&("visible".into(), BLUE)));
        assert_eq!(tokens(&b, 3), [("func hidden()".into(), DIM)]);
        assert_eq!(tokens(&b, 1), [("func hidden()".into(), GREEN)]);
        b.go(0, 0);
        b.toggle_comment().unwrap();
        assert!(tokens(&b, 1).contains(&("func".into(), PURPLE)));
        b.undo();
        assert_eq!(tokens(&b, 1), [("func hidden()".into(), GREEN)]);
    }

    #[test]
    fn go_local_completion_is_only_for_code() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("main.go");
        std::fs::write(&path, "var number int\nfmt.Println(number)\n").unwrap();
        let mut b = Buffer::load(&path).unwrap();
        b.go(2, 0);
        for (prefix, item) in [
            ("fu", "func"),
            ("nu", "number"),
            ("fmt.", "Println"),
            ("/* abc */ nu", "number"),
            ("\"unfinished\nnu", "number"),
        ] {
            b.insert(prefix);
            assert_eq!(Completion::new(&b, false).unwrap().items, [item]);
            b.undo();
        }
        for prefix in ["// nu", "/*\nnu", "`\nnu", "\"nu", "'nu"] {
            b.insert(prefix);
            assert!(Completion::new(&b, true).is_none());
            b.undo();
        }
    }
}
