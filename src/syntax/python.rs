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
}

fn opening(s: &str) -> Option<(usize, &'static str, bool)> {
    let (prefix, formatted) = match s.as_bytes() {
        [b'f' | b'F', b'r' | b'R', ..] | [b'r' | b'R', b'f' | b'F', ..] => (2, true),
        [b'f' | b'F', ..] => (1, true),
        [b'r' | b'R', ..] => (1, false),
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
    pub fn spans<'a>(&mut self, mut s: &'a str, mut emit: impl FnMut(&'a str, u8)) -> bool {
        use Frame::*;
        let line = s;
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
                    return false;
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
                        self.stack.push(Literal { quote, formatted });
                        self.literal(s, start, quote, formatted)
                    } else {
                        if let Some(Expression(depth)) = self.stack.last_mut() {
                            match s.as_bytes()[0] {
                                b'(' | b'[' | b'{' => *depth += 1,
                                b')' | b']' | b'}' => *depth = depth.saturating_sub(1),
                                _ => (),
                            }
                        }
                        code_token("Python", s)
                    }
                }
            };
            emit(&s[..len], color);
            s = &s[len..];
        }
        let code = matches!(self.stack.last(), None | Some(Expression(_)));
        // An unfinished short string must not color the rest of the file.
        if !line.ends_with('\\')
            && let Some(i) = self
                .stack
                .iter()
                .position(|f| matches!(f, Literal { quote, .. } if quote.len() == 1))
        {
            self.stack.truncate(i);
        }
        code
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
                    if !formatted && s[i..].trim_start().starts_with(':') {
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
