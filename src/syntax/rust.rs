use super::{CYAN, DIM, GREEN, TEXT, code_token};

// Keep the pending macro across whitespace, comments and line breaks.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Format {
    #[default]
    None,
    Name(u8),
    Bang(u8),
    Skip {
        args: u8,
        depth: usize,
    },
    Argument,
    Literal,
    Field,
    Spec,
}

impl Format {
    fn token(self, token: &str) -> Self {
        // write! takes a destination first, assertions take one or two expressions.
        if let Self::Skip { args, mut depth } = self {
            match token {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" if depth == 0 => return Self::None,
                ")" | "]" | "}" => depth -= 1,
                "," if depth == 0 && args == 1 => return Self::Argument,
                "," if depth == 0 => {
                    return Self::Skip {
                        args: args - 1,
                        depth,
                    };
                }
                _ => (),
            }
            return Self::Skip { args, depth };
        }
        match (self, token) {
            (
                _,
                "println" | "print" | "eprintln" | "eprint" | "format" | "format_args" | "panic"
                | "todo" | "unreachable" | "unimplemented",
            ) => Self::Name(0),
            (_, "write" | "writeln" | "assert" | "debug_assert") => Self::Name(1),
            (_, "assert_eq" | "assert_ne" | "debug_assert_eq" | "debug_assert_ne") => Self::Name(2),
            (Self::Name(args), "!") => Self::Bang(args),
            // Also support println("...") while the macro call is being edited.
            (Self::Name(0), "(") | (Self::Bang(0), "(" | "[" | "{") => Self::Argument,
            (Self::Bang(args), "(" | "[" | "{") => Self::Skip { args, depth: 0 },
            _ => Self::None,
        }
    }
}

pub const DERIVES: &[&str] = &[
    "Debug",
    "Clone",
    "Copy",
    "Default",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "Hash",
];

// Keep only the built-in traits already present in the current derive list.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Attribute {
    #[default]
    None,
    Hash,
    Name,
    Derive,
    Argument(u16),
    Path(u16),
}

impl Attribute {
    fn token(self, token: &str) -> Self {
        match (self, token) {
            (_, "#") => Self::Hash,
            (Self::Hash, "[") => Self::Name,
            (Self::Name, "derive") => Self::Derive,
            (Self::Derive, "(") => Self::Argument(0),
            (Self::Path(seen), ",") => Self::Argument(seen),
            (Self::Argument(seen) | Self::Path(seen), name)
                if name == "::" || name.starts_with(|c: char| c == '_' || c.is_alphabetic()) =>
            {
                let bit = DERIVES
                    .iter()
                    .position(|&s| s == name)
                    .map_or(0, |i| 1 << i);
                Self::Path(seen | bit)
            }
            _ => Self::None,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Rust {
    string: bool,
    raw_hashes: Option<usize>,
    block: usize,
    format: Format,
    pub attribute: Attribute,
}

pub enum Cursor {
    Code,
    String,
    Comment(&'static str),
    Other,
}

impl Rust {
    pub fn in_field(&self) -> bool {
        self.format == Format::Field
    }

    // Use the same state for Enter, highlighting and completion on the next line.
    pub fn spans<'a>(&mut self, mut s: &'a str, mut emit: impl FnMut(&'a str, u8)) -> Cursor {
        while !s.is_empty() {
            if self.block > 0 || (!self.string && s.starts_with("/*")) {
                let mut end = 0;
                while end < s.len() {
                    let tail = &s.as_bytes()[end..];
                    if tail.starts_with(b"/*") {
                        self.block += 1;
                        end += 2;
                    } else if tail.starts_with(b"*/") {
                        self.block -= 1;
                        end += 2;
                        if self.block == 0 {
                            break;
                        }
                    } else {
                        end += 1;
                    }
                }
                emit(&s[..end], DIM);
                s = &s[end..];
                continue;
            }
            if !self.string && s.starts_with("//") {
                emit(s, DIM);
                return Cursor::Comment(if s.starts_with("///") {
                    "///"
                } else if s.starts_with("//!") {
                    "//!"
                } else {
                    "//"
                });
            }
            let mut end = 0;
            if !self.string {
                let plain = s.strip_prefix(['b', 'c']).unwrap_or(s);
                let quote = if let Some(raw) = plain.strip_prefix('r') {
                    raw.trim_start_matches('#')
                } else {
                    plain
                };
                if quote.starts_with('"') {
                    self.string = true;
                    self.attribute = Attribute::None;
                    self.format = match self.format {
                        Format::Argument if plain.len() == s.len() => Format::Literal,
                        Format::Skip { .. } => self.format,
                        _ => Format::None,
                    };
                    self.raw_hashes = plain.strip_prefix('r').map(|raw| raw.len() - quote.len());
                    end = s.len() - quote.len() + 1;
                }
            }
            if self.string {
                let end = self.literal(s, end, &mut emit);
                s = &s[end..];
                continue;
            }
            let (len, color) = if s.starts_with("::") {
                (2, TEXT)
            } else if let Some(rest) = s.strip_prefix('\'')
                && rest.starts_with(|c: char| c == '_' || c.is_alphabetic())
                && rest.chars().nth(1) != Some('\'')
            {
                (1, TEXT) // lifetime
            } else {
                code_token("Rust", s)
            };
            if !s[..len].starts_with(char::is_whitespace) {
                self.format = self.format.token(&s[..len]);
                self.attribute = self.attribute.token(&s[..len]);
            }
            emit(&s[..len], color);
            s = &s[len..];
        }
        if self.block > 0 || self.raw_hashes.is_some() {
            Cursor::Other
        } else if self.string {
            Cursor::String
        } else {
            Cursor::Code
        }
    }

    fn literal<'a>(
        &mut self,
        s: &'a str,
        mut end: usize,
        emit: &mut impl FnMut(&'a str, u8),
    ) -> usize {
        let bytes = s.as_bytes();
        let mut start = 0;
        while end < bytes.len() {
            let c = bytes[end];
            if self.format == Format::Literal && c == b'{' {
                if bytes.get(end + 1) == Some(&b'{') {
                    end += 2;
                    continue;
                }
                if start < end {
                    emit(&s[start..end], GREEN);
                }
                emit(&s[end..end + 1], CYAN);
                end += 1;
                self.format = Format::Field;
                // Rust captures a single identifier or positional index, not an expression.
                if s[end..].starts_with(|ch: char| ch == '_' || ch.is_alphanumeric()) {
                    let (len, color) = code_token("Rust", &s[end..]);
                    emit(&s[end..end + len], color);
                    end += len;
                }
                start = end;
                continue;
            }
            if self.format == Format::Field {
                self.format = Format::Spec;
            }
            // Width and precision can also refer to names, e.g. {n:>width$.prec$}.
            if self.format == Format::Spec && c == b'$' {
                let spec = &s[start..end];
                let name = spec
                    .rsplit(|c: char| c != '_' && !c.is_alphanumeric())
                    .next()
                    .unwrap();
                if !name.is_empty() {
                    let split = end - name.len();
                    if start < split {
                        emit(&s[start..split], GREEN);
                    }
                    emit(name, code_token("Rust", name).1);
                    start = end;
                }
            }
            if self.format == Format::Spec && c == b'}' {
                if start < end {
                    emit(&s[start..end], GREEN);
                }
                emit(&s[end..end + 1], CYAN);
                self.format = Format::Literal;
                end += 1;
                start = end;
                continue;
            }
            end += 1;
            if c == b'\\' && self.raw_hashes.is_none() {
                // The braces in a Unicode escape belong to the literal.
                if bytes[end..].starts_with(b"u{") {
                    end += 2;
                } else {
                    end = (end + 1).min(bytes.len());
                }
            } else if c == b'"' {
                let hashes = self.raw_hashes.unwrap_or(0);
                if bytes
                    .get(end..end + hashes)
                    .is_some_and(|tail| tail.iter().all(|&b| b == b'#'))
                {
                    end += hashes;
                    self.string = false;
                    self.raw_hashes = None;
                    if !matches!(self.format, Format::Skip { .. }) {
                        self.format = Format::None;
                    }
                    break;
                }
            }
        }
        if start < end {
            emit(&s[start..end], GREEN);
        }
        end
    }
}
