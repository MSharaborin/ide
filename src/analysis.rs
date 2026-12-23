// A file-local index shared by declaration motions and unused-name hints.
// All spans are byte ranges into the original line. Cursor columns are characters.
use crate::syntax;
use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
};

type Position = (usize, usize);

pub struct Warning {
    pub span: Range<usize>,
    pub kind: &'static str,
}

#[derive(Default)]
pub struct Index {
    functions: Vec<Position>,
    types: Vec<Position>,
    pub unused: BTreeMap<usize, Vec<Warning>>,
}

impl Index {
    pub fn jump(&self, row: usize, function: bool, forward: bool) -> Option<Position> {
        let list = if function {
            &self.functions
        } else {
            &self.types
        };
        let idx = if forward {
            list.partition_point(|p| p.0 <= row)
        } else {
            list.partition_point(|p| p.0 < row).checked_sub(1)?
        };
        list.get(idx).copied()
    }
}

#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    start: usize,
}

impl Token<'_> {
    fn ident(self) -> bool {
        self.text
            .starts_with(|c: char| c == '_' || c.is_alphabetic())
    }
}

fn tokens<'a>(lexer: &mut syntax::State, line: &'a str) -> Vec<Token<'a>> {
    let mut tokens = Vec::new();
    let mut pos = 0;
    let rust = matches!(lexer, syntax::State::Rust(_));
    lexer.spans(line, |text, color| {
        // Format field delimiters do not open or close Rust scopes.
        let delimiter = rust && color == syntax::CYAN && matches!(text, "{" | "}");
        if !delimiter
            && !matches!(color, syntax::GREEN | syntax::DIM)
            && !text.starts_with(char::is_whitespace)
        {
            tokens.push(Token { text, start: pos });
        }
        pos += text.len();
    });
    tokens
}

struct Declaration<'a> {
    token: Token<'a>,
    row: usize,
    scope: usize,
    kind: &'static str,
}

struct Scope {
    level: usize,
    id: usize,
    class: bool,
}

fn python_constant(tokens: &[Token<'_>]) -> bool {
    let name = tokens[0].text;
    let annotation = || tokens.iter().skip(1).map(|t| t.text);
    (name.chars().any(char::is_uppercase) && !name.chars().any(char::is_lowercase))
        || annotation().take(2).eq([":", "Final"])
        || annotation().take(4).eq([":", "typing", ".", "Final"])
}

pub fn index(lang: &str, lines: &[String]) -> Index {
    let mut result = Index::default();
    let mut lexer = match lang {
        "Rust" => syntax::State::Rust(Default::default()),
        "Python" => syntax::State::Python(Default::default()),
        _ => return result,
    };
    let python = lang == "Python";
    let mut declarations = Vec::new();
    let mut uses = HashSet::new();
    let mut scopes: Vec<Scope> = Vec::new();
    let mut depth = 0usize;
    let mut import = false;
    let mut continued = false;
    let mut decorated_test = false;
    for (row, line) in lines.iter().enumerate() {
        let tokens = tokens(&mut lexer, line);
        let Some(first) = tokens.first() else {
            continue;
        };
        let indent = line[..first.start].chars().count();
        // A continuation line (including a closing bracket) cannot end a Python scope.
        if python && !continued {
            while scopes.last().is_some_and(|s| indent <= s.level) {
                scopes.pop();
            }
        }
        let at = |i| tokens.get(i).map_or("", |t: &Token| t.text);
        let py_import = python && matches!(first.text, "from" | "import");
        let mut alias = false;
        for (i, &token) in tokens.iter().enumerate() {
            let name = token.text;
            let prev = if i == 0 { "" } else { at(i - 1) };
            let next = at(i + 1);
            let scope = scopes.last().map_or(0, |s| s.id);
            let mut declare = |kind, scope| {
                if !name.starts_with('_') && token.ident() {
                    declarations.push(Declaration {
                        token,
                        row,
                        scope,
                        kind,
                    });
                }
            };
            if python {
                match name {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => depth = depth.saturating_sub(1),
                    _ => (),
                }
            }
            if (python && name == "import") || (!python && name == "use") {
                import = true;
                continue;
            }
            if import {
                match name {
                    ";" => import = false,
                    "," => alias = false,
                    _ if token.ident() && name != "as" => {
                        if python && prev != "." && !alias {
                            alias = tokens[i + 1..]
                                .iter()
                                .take_while(|t| t.text != ",")
                                .any(|t| t.text == "as");
                        }
                        if prev == "as"
                            || (python && !alias && prev != ".")
                            || (!python && !matches!(next, "::" | "as") && name != "self")
                        {
                            declare("импорт", scope);
                        }
                    }
                    _ => (),
                }
                continue;
            }
            if py_import {
                continue;
            }
            if !python {
                match name {
                    "{" | "[" | "(" => depth += 1,
                    "}" | "]" | ")" => {
                        depth = depth.saturating_sub(1);
                        if name == "}" && scopes.last().is_some_and(|s| s.level == depth) {
                            scopes.pop();
                        }
                    }
                    // A required trait method has a signature but no body.
                    ";" if scopes.last().is_some_and(|s| s.level == depth) => {
                        scopes.pop();
                    }
                    "test" if prev == "[" => decorated_test = true,
                    _ => (),
                }
            }
            if !token.ident() {
                continue;
            }
            let function = if python { prev == "def" } else { prev == "fn" };
            let ty = if python {
                prev == "class"
            } else {
                prev == "struct"
            };
            if function {
                result.functions.push((row, indent));
                if !python && !decorated_test && name != "main" {
                    declare("функция", 0);
                }
                decorated_test = false;
                scopes.push(Scope {
                    level: if python { indent } else { depth },
                    id: row + 1,
                    class: false,
                });
            } else if ty {
                result.types.push((row, indent));
                if python {
                    scopes.push(Scope {
                        level: indent,
                        id: row + 1,
                        class: true,
                    });
                } else {
                    declare("структура", 0);
                }
            } else if python
                && !continued
                && i == 0
                && (next == "=" || (next == ":" && tokens.iter().any(|t| t.text == "=")))
            {
                match scopes.last() {
                    Some(s) if !s.class => declare("переменная", scope),
                    None if python_constant(&tokens) => declare("константа", 0),
                    _ => (),
                }
            } else if python && (prev == "." || next == "=") {
                // Attribute names and keyword argument labels do not read local variables.
                continue;
            } else if !python
                && matches!(next, "=" | ":" | ";" | "")
                && (prev == "let"
                    || (matches!(prev, "mut" | "ref") && i >= 2 && at(i - 2) == "let"))
                && !matches!(name, "mut" | "ref")
            {
                declare("переменная", scope);
            } else {
                uses.insert((0, name));
                for s in &scopes {
                    uses.insert((s.id, name));
                }
            }
        }
        if python {
            continued = depth > 0 || tokens.last().is_some_and(|t| t.text == "\\");
            if !continued {
                import = false;
            }
        }
    }
    for Declaration {
        token,
        row,
        scope,
        kind,
    } in declarations
    {
        if !uses.contains(&(scope, token.text)) {
            result.unused.entry(row).or_default().push(Warning {
                span: token.start..token.start + token.text.len(),
                kind,
            });
        }
    }
    result
}
