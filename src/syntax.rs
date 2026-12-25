mod c;
pub mod database;
mod docker;
mod go;
pub mod python;
pub mod rust;
mod yaml;

pub use docker::{is_compose, is_dockerfile};

pub const TEXT: u8 = 189;
pub const BLUE: u8 = 111;
pub const GREEN: u8 = 150;
pub const PURPLE: u8 = 141;
pub const GOLD: u8 = 215;
pub const DIM: u8 = 103;
pub const CYAN: u8 = 117;

pub fn keywords(lang: &str) -> &'static [&'static str] {
    match lang {
        "Go" => go::KEYWORDS,
        "C" => &[
            "auto",
            "break",
            "case",
            "char",
            "const",
            "continue",
            "default",
            "do",
            "double",
            "else",
            "enum",
            "extern",
            "float",
            "for",
            "goto",
            "if",
            "inline",
            "int",
            "long",
            "register",
            "restrict",
            "return",
            "short",
            "signed",
            "sizeof",
            "static",
            "struct",
            "switch",
            "typedef",
            "union",
            "unsigned",
            "void",
            "volatile",
            "while",
            "_Alignas",
            "_Alignof",
            "_Atomic",
            "_Bool",
            "_Complex",
            "_Generic",
            "_Imaginary",
            "_Noreturn",
            "_Static_assert",
            "_Thread_local",
            "alignas",
            "alignof",
            "bool",
            "constexpr",
            "false",
            "nullptr",
            "static_assert",
            "thread_local",
            "true",
            "typeof",
            "typeof_unqual",
            "_BitInt",
            "_Decimal32",
            "_Decimal64",
            "_Decimal128",
        ],
        "Python" => &[
            "False", "None", "True", "and", "as", "assert", "async", "await", "break", "case",
            "class", "continue", "def", "del", "elif", "else", "except", "finally", "for", "from",
            "global", "if", "import", "in", "is", "lambda", "match", "nonlocal", "not", "or",
            "pass", "raise", "return", "try", "type", "while", "with", "yield",
        ],
        "Rust" => &[
            "Self", "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
            "enum", "extern", "fn", "for", "false", "if", "in", "impl", "let", "loop", "match",
            "mut", "mod", "move", "pub", "return", "ref", "struct", "self", "static", "super",
            "trait", "true", "type", "use", "unsafe", "union", "where", "while",
        ],
        _ => &[],
    }
}

#[derive(Clone, PartialEq, Eq)]
pub enum State {
    C(c::C),
    Go(go::Go),
    Plain(&'static str),
    Python(python::Python),
    Rust(rust::Rust),
    Yaml(yaml::Yaml),
    Dockerfile(docker::Dockerfile),
    Database(database::Query),
}

impl State {
    fn new(lang: &'static str) -> Self {
        match lang {
            "C" => Self::C(c::C::default()),
            "Go" => Self::Go(go::Go::default()),
            "Python" => Self::Python(python::Python::default()),
            "Rust" => Self::Rust(rust::Rust::default()),
            "YAML" => Self::Yaml(yaml::Yaml::default()),
            "Docker Compose" => Self::Yaml(yaml::Yaml::compose()),
            "Dockerfile" => Self::Dockerfile(docker::Dockerfile::default()),
            "SQL" | "PostgreSQL" | "MongoDB" => {
                Self::Database(database::Query::new(lang == "MongoDB"))
            }
            _ => Self::Plain(lang),
        }
    }

    pub fn spans<'a>(&mut self, line: &'a str, emit: impl FnMut(&'a str, u8)) {
        match self {
            Self::C(c) => {
                c.spans(line, emit);
            }
            Self::Go(go) => {
                go.spans(line, emit);
            }
            Self::Plain(lang) => plain_spans(lang, line, emit),
            Self::Python(python) => {
                python.spans(line, emit);
            }
            Self::Rust(rust) => {
                rust.spans(line, emit);
            }
            Self::Yaml(yaml) => yaml.spans(line, emit),
            Self::Dockerfile(docker) => docker.spans(line, emit),
            Self::Database(query) => query.spans(line, emit),
        }
    }

    pub fn in_code(&mut self, before: &str) -> bool {
        if let Self::C(c) = self {
            return c.spans(before, |_, _| {});
        }
        if let Self::Go(go) = self {
            return go.spans(before, |_, _| {});
        }
        if let Self::Rust(rust) = self {
            return matches!(rust.spans(before, |_, _| {}), rust::Cursor::Code) || rust.in_field();
        }
        if let Self::Python(python) = self {
            return python.spans(before, |_, _| {});
        }
        let mut code = true;
        self.spans(before, |_, color| code = !matches!(color, DIM | GREEN));
        code
    }
}

// Cache only lines that change the highlighting state across a line break.
#[derive(Default)]
pub struct Cache {
    scanned: usize,
    changes: Vec<(usize, State)>,
}

impl Cache {
    pub fn invalidate(&mut self, first: usize) {
        self.scanned = self.scanned.min(first);
        self.changes
            .truncate(self.changes.partition_point(|(row, _)| *row < first));
    }

    pub fn before(&mut self, lang: &'static str, lines: &[String], top: usize) -> State {
        let initial = State::new(lang);
        if matches!(initial, State::Plain(_)) {
            return initial;
        }
        let end = self.changes.partition_point(|(row, _)| *row < top);
        let mut state = self.changes[..end]
            .last()
            .map_or(initial, |(_, state)| state.clone());
        for (row, line) in lines.iter().take(top).enumerate().skip(self.scanned) {
            let previous = state.clone();
            state.spans(line, |_, _| {});
            if state != previous {
                self.changes.push((row, state.clone()));
            }
        }
        self.scanned = self.scanned.max(top.min(lines.len()));
        state
    }
}

fn plain_spans<'a>(lang: &str, mut s: &'a str, mut emit: impl FnMut(&'a str, u8)) {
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
        if lang == "TOML" && s.starts_with('#') {
            emit(s, DIM);
            break;
        }
        let (end, color) = code_token(lang, s);
        emit(&s[..end], color);
        s = &s[end..];
    }
}

fn quoted_end(s: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (i, ch) in s.char_indices().skip(1) {
        if ch == quote && !escaped {
            return Some(i + ch.len_utf8());
        }
        escaped = ch == '\\' && !escaped;
    }
    None
}

fn code_token(lang: &str, s: &str) -> (usize, u8) {
    let c = s.chars().next().unwrap();
    let mut end = c.len_utf8();
    let color = if c == '"' || c == '\'' {
        end = quoted_end(s, c).unwrap_or(s.len());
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
        } else if s[end..].starts_with('(') || lang != "Python" && s[end..].starts_with('!') {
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
    (end, color)
}
