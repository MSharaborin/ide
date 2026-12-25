use super::{CYAN, DIM, GREEN, code_token};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Frame {
    Literal {
        quote: &'static str,
        formatted: bool,
    },
    // Brackets inside an expression protect dictionary, slice and call syntax.
    Expression(usize),
    Format,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Python {
    stack: Vec<Frame>,
    // Outside literals, open delimiters allow implicit line continuation.
    brackets: usize,
}

pub enum Cursor<'a> {
    Code,
    Comment,
    String(&'a str),
    Field,
    Other,
}

fn opening(s: &str) -> Option<(usize, &'static str, bool)> {
    let (prefix, formatted) = match s.as_bytes() {
        [b'f' | b'F', b'r' | b'R', ..] | [b'r' | b'R', b'f' | b'F', ..] => (2, true),
        [b'b' | b'B', b'r' | b'R', ..] | [b'r' | b'R', b'b' | b'B', ..] => (2, false),
        [b'f' | b'F', ..] => (1, true),
        [b'r' | b'R' | b'b' | b'B' | b'u' | b'U', ..] => (1, false),
        [b'"' | b'\'', ..] => (0, false),
        _ => return None,
    };
    let tail = &s[prefix..];
    let quote = match tail.as_bytes().first()? {
        b'"' if tail.starts_with("\"\"\"") => "\"\"\"",
        b'\'' if tail.starts_with("'''") => "'''",
        b'"' => "\"",
        b'\'' => "'",
        _ => return None,
    };
    Some((prefix + quote.len(), quote, formatted))
}

impl Python {
    // The return value also describes the cursor after a partially typed line.
    pub fn spans<'a>(&mut self, line: &'a str, emit: impl FnMut(&'a str, u8)) -> bool {
        let context = self.scan(line, emit);
        // An unfinished short string must not color the rest of the file.
        if !line.ends_with('\\')
            && let Some(i) = self
                .stack
                .iter()
                .position(|f| matches!(f, Frame::Literal { quote, .. } if quote.len() == 1))
        {
            self.stack.truncate(i);
        }
        matches!(context, Cursor::Code | Cursor::Field)
    }

    pub fn cursor<'a>(&mut self, before: &'a str) -> (Cursor<'a>, usize, usize) {
        let previous = self.brackets;
        (self.scan(before, |_, _| {}), previous, self.brackets)
    }

    fn bracket_depth(&mut self) -> &mut usize {
        match self.stack.last_mut() {
            Some(Frame::Expression(depth)) => depth,
            _ => &mut self.brackets,
        }
    }

    fn scan<'a>(&mut self, mut s: &'a str, mut emit: impl FnMut(&'a str, u8)) -> Cursor<'a> {
        use Frame::*;
        let mut opener = "";
        while !s.is_empty() {
            let (len, color) = match self.stack.last().copied() {
                Some(Literal { quote, formatted }) => self.literal(s, 0, quote, formatted),
                Some(Format) => match s.as_bytes()[0] {
                    b'{' => {
                        self.stack.push(Expression(0));
                        (1, CYAN)
                    }
                    b'}' => {
                        self.stack.pop();
                        (1, CYAN)
                    }
                    _ => (s.find(['{', '}']).unwrap_or(s.len()), GREEN),
                },
                _ if s.starts_with('#') => {
                    emit(s, DIM);
                    return Cursor::Comment;
                }
                Some(Expression(0)) if s.starts_with('}') => {
                    self.stack.pop();
                    (1, CYAN)
                }
                _ if matches!(s.as_bytes(), [b'=' | b'!' | b'<' | b'>', b'=', ..]) => (2, CYAN),
                Some(Expression(0)) if s.starts_with([':', '!', '=']) => {
                    // Conversion, format specifier or debug suffix (e.g. {value=}).
                    *self.stack.last_mut().unwrap() = Format;
                    (1, GREEN)
                }
                _ => {
                    if let Some((start, quote, formatted)) = opening(s) {
                        if self.stack.is_empty() {
                            opener = &s[..start];
                        }
                        self.stack.push(Literal { quote, formatted });
                        self.literal(s, start, quote, formatted)
                    } else {
                        let depth = self.bracket_depth();
                        match s.as_bytes()[0] {
                            b'(' | b'[' | b'{' => *depth += 1,
                            b')' | b']' | b'}' => *depth = depth.saturating_sub(1),
                            _ => (),
                        }
                        code_token("Python", s)
                    }
                }
            };
            emit(&s[..len], color);
            s = &s[len..];
        }
        match self.stack.as_slice() {
            [] => Cursor::Code,
            [Literal { quote, .. }] if quote.len() == 1 && !opener.is_empty() => {
                Cursor::String(opener)
            }
            [.., Expression(_)] => Cursor::Field,
            _ => Cursor::Other,
        }
    }

    fn literal(&mut self, s: &str, mut i: usize, quote: &str, formatted: bool) -> (usize, u8) {
        let bytes = s.as_bytes();
        while i < bytes.len() {
            match bytes[i] {
                b'\\' if matches!(bytes.get(i + 1), Some(b'\\' | b'\'' | b'"')) => i += 2,
                b'{' if formatted && bytes.get(i + 1) == Some(&b'{') => i += 2,
                b'{' if formatted => {
                    if i != 0 {
                        break;
                    }
                    self.stack.push(Frame::Expression(0));
                    return (1, CYAN);
                }
                b'\'' | b'"' if s[i..].starts_with(quote) => {
                    self.stack.pop();
                    i += quote.len();
                    // A top-level colon ends a statement header or starts an f-string format.
                    if !formatted
                        && *self.bracket_depth() > 0
                        && s[i..].trim_start().starts_with(':')
                    {
                        return (i, CYAN);
                    }
                    break;
                }
                _ => i += 1,
            }
        }
        (i, GREEN)
    }
}
