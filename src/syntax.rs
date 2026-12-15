mod yaml;
pub use yaml::{Yaml, YamlCache};

pub const TEXT: u8 = 189;
pub const BLUE: u8 = 111;
pub const GREEN: u8 = 150;
pub const PURPLE: u8 = 141;
pub const GOLD: u8 = 215;
pub const DIM: u8 = 103;
pub const CYAN: u8 = 117;

pub fn keywords(lang: &str) -> &'static [&'static str] {
    match lang {
        "Python" => &[
            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "case",
            "class", "continue", "def", "del", "elif", "else", "except", "finally", "for", "from",
            "global", "if", "import", "in", "is", "lambda", "match", "nonlocal", "not", "or",
            "pass", "raise", "return", "try", "type", "while", "with", "yield",
        ],
        "Rust" => &[
            "Self", "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
            "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match",
            "mod", "move", "mut", "pub", "ref", "return", "self", "static", "struct", "super",
            "trait", "true", "type", "unsafe", "use", "where", "while",
        ],
        _ => &[],
    }
}

pub fn spans<'a>(lang: &str, mut s: &'a str, mut emit: impl FnMut(&'a str, u8)) {
    if lang == "YAML" {
        return Yaml::default().spans(s, emit);
    }
    if lang == "Text" {
        emit(s, TEXT);
        return;
    }
    if lang == "Markdown" {
        let color = match s.trim_start().chars().next() {
            Some('#') => BLUE,
            Some('>') => DIM,
            Some('-' | '*') => GREEN,
            Some('\x60') => GOLD,
            _ => TEXT,
        };
        emit(s, color);
        return;
    }
    while !s.is_empty() {
        if lang == "Rust" && s.starts_with("//")
            || matches!(lang, "Python" | "TOML") && s.starts_with('#')
        {
            emit(s, DIM);
            break;
        }
        let c = s.chars().next().unwrap();
        let mut end = c.len_utf8();
        let color = if c == '"' || c == '\'' {
            let mut escaped = false;
            for ch in s[end..].chars() {
                end += ch.len_utf8();
                if ch == c && !escaped {
                    break;
                }
                escaped = ch == '\\' && !escaped
            }
            if s[end..].trim_start().starts_with(':') {
                CYAN
            } else {
                GREEN
            }
        } else if c.is_alphanumeric() || c == '_' {
            for ch in s[end..]
                .chars()
                .take_while(|v| v.is_alphanumeric() || *v == '_')
            {
                end += ch.len_utf8()
            }
            let word = &s[..end];
            if c.is_numeric()
                || matches!(
                    word,
                    "true" | "false" | "null" | "True" | "False" | "None" | "self" | "Self"
                )
            {
                GOLD
            } else if keywords(lang).contains(&word) {
                PURPLE
            } else if s[end..].starts_with(['(', '!']) {
                BLUE
            } else if c.is_uppercase() || lang == "TOML" {
                CYAN
            } else {
                TEXT
            }
        } else if "+-/*=<>!&|%".contains(c) {
            CYAN
        } else {
            TEXT
        };
        emit(&s[..end], color);
        s = &s[end..];
    }
}
