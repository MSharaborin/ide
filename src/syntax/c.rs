use super::{CYAN, DIM, GOLD, GREEN, PURPLE, code_token};

#[derive(Clone, Default, PartialEq, Eq)]
pub struct C {
    block: bool,
    quote: Option<char>,
    continued_comment: bool,
}

impl C {
    // Return the cursor context before clearing incomplete literals at a line break.
    pub fn spans<'a>(&mut self, mut s: &'a str, mut emit: impl FnMut(&'a str, u8)) -> bool {
        let continued = s.ends_with('\\');
        let mut first = self.quote.is_none();
        let mut include = false;
        if self.continued_comment {
            self.continued_comment = continued;
            emit(s, DIM);
            return false;
        }
        while !s.is_empty() {
            if self.block || self.quote.is_none() && s.starts_with("/*") {
                let offset = if self.block { 0 } else { 2 };
                let Some(i) = s[offset..].find("*/") else {
                    self.block = true;
                    emit(s, DIM);
                    return false;
                };
                self.block = false;
                let end = offset + i + 2;
                emit(&s[..end], DIM);
                s = &s[end..];
                continue;
            }
            if self.quote.is_none() && s.starts_with("//") {
                self.continued_comment = continued;
                emit(s, DIM);
                return false;
            }
            let ch = s.chars().next().unwrap();
            if self.quote.is_some() || matches!(ch, '"' | '\'') || include && ch == '<' {
                let mut end = usize::from(self.quote.is_none());
                let close = self.quote.unwrap_or(if ch == '<' { '>' } else { ch });
                self.quote = Some(close);
                let mut escaped = false;
                for c in s[end..].chars() {
                    end += c.len_utf8();
                    if c == close && !escaped {
                        self.quote = None;
                        break;
                    }
                    escaped = c == '\\' && !escaped;
                }
                emit(&s[..end], GREEN);
                s = &s[end..];
                first = false;
                include = false;
                continue;
            }
            if first && ch == '#' {
                let rest = s[1..].trim_start();
                let directive = rest
                    .split(|c: char| !c.is_ascii_alphabetic() && c != '_')
                    .next()
                    .unwrap();
                include = matches!(directive, "include" | "include_next");
                let end = s.len() - rest.len() + directive.len();
                emit(&s[..end], PURPLE);
                s = &s[end..];
                first = false;
                continue;
            }
            if !ch.is_whitespace() {
                first = false;
                include = false;
            }
            let (len, color) = code_token("C", s);
            let token = &s[..len];
            emit(
                token,
                match token {
                    "NULL" => GOLD,
                    "size_t" | "ptrdiff_t" | "FILE" => CYAN,
                    _ => color,
                },
            );
            s = &s[len..];
        }
        let code = !self.block && self.quote.is_none();
        if !continued {
            self.quote = None;
        }
        code
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        completion::Completion,
        editor::Buffer,
        syntax::{BLUE, TEXT},
    };

    #[test]
    fn c_lexer_preserves_source_and_handles_directives_comments_and_escapes() {
        let mut c = C::default();
        let mut spans = Vec::new();
        for line in [
            "  # include <stdio.h>",
            "/* before",
            "after */ int main(void) {",
            r#"    printf("Привет \"//\""); char mark = '/'; // end"#,
            "}",
        ] {
            let first = spans.len();
            c.spans(line, |s, fg| spans.push((s, fg)));
            assert_eq!(
                spans[first..].iter().map(|(s, _)| *s).collect::<String>(),
                line
            );
        }
        for pair in [
            ("# include", PURPLE),
            ("<stdio.h>", GREEN),
            ("/* before", DIM),
            ("after */", DIM),
            ("int", PURPLE),
            ("main", BLUE),
            ("printf", BLUE),
            (r#""Привет \"//\"""#, GREEN),
            ("mark", TEXT),
            ("'/'", GREEN),
            ("// end", DIM),
        ] {
            assert!(spans.contains(&pair), "{pair:?} in {spans:?}");
        }
    }

    #[test]
    fn c_and_header_offline_completion_use_cached_lexical_context() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["main.c", "types.h"] {
            let path = dir.path().join(file);
            std::fs::write(&path, "int number;\nuser->age = other.amount;\n").unwrap();
            let mut b = Buffer::load(&path).unwrap();
            assert_eq!(b.lang(), "C");
            b.go(2, 0);
            for (prefix, name) in [
                ("num", "number"),
                ("ret", "return"),
                ("user->a", "age"),
                ("other.a", "amount"),
            ] {
                b.insert(prefix);
                assert_eq!(Completion::new(&b, false).unwrap().items, [name]);
                b.undo();
            }
            for prefix in [
                "// nu",
                "/* test\nnu",
                "\"nu",
                "'nu",
                "#include <nu",
                "// x\\\nnu",
            ] {
                b.insert(prefix);
                assert!(Completion::new(&b, true).is_none());
                assert!(!crate::completion::wants_server(&b, true));
                b.undo();
            }
            b.go(0, 0);
            b.toggle_comment().unwrap();
            assert_eq!(b.line(), "// int number;");
            b.toggle_comment().unwrap();
            assert_eq!(b.line(), "int number;");
        }
    }
}
