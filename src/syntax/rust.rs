use super::{DIM, GREEN, TEXT, code_token};

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Rust {
    string: bool,
    raw_hashes: Option<usize>,
    block: usize,
}

pub enum Cursor {
    Code,
    String,
    Comment(&'static str),
    Other,
}

impl Rust {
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
                    self.raw_hashes = plain.strip_prefix('r').map(|raw| raw.len() - quote.len());
                    end = s.len() - quote.len() + 1;
                }
            }
            if self.string {
                let bytes = s.as_bytes();
                while end < bytes.len() {
                    let c = bytes[end];
                    end += 1;
                    if c == b'\\' && self.raw_hashes.is_none() {
                        end = (end + 1).min(bytes.len());
                    } else if c == b'"' {
                        let hashes = self.raw_hashes.unwrap_or(0);
                        if bytes
                            .get(end..end + hashes)
                            .is_some_and(|tail| tail.iter().all(|&b| b == b'#'))
                        {
                            end += hashes;
                            self.string = false;
                            self.raw_hashes = None;
                            break;
                        }
                    }
                }
                emit(&s[..end], GREEN);
                s = &s[end..];
                continue;
            }
            let (len, color) = if let Some(rest) = s.strip_prefix('\'')
                && rest.starts_with(|c: char| c == '_' || c.is_alphabetic())
                && rest.chars().nth(1) != Some('\'')
            {
                (1, TEXT) // lifetime
            } else {
                code_token("Rust", s)
            };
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
}
