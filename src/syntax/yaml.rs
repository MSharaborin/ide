use super::{BLUE, CYAN, DIM, GOLD, GREEN, PURPLE, TEXT};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Yaml {
    block: Option<usize>,
    flow: usize,
    quote: Option<char>,
}

// Save transitions only. Most YAML lines start and finish in the same state.
#[derive(Default)]
pub struct YamlCache {
    scanned: usize,
    changes: Vec<(usize, Yaml)>,
}

impl YamlCache {
    pub fn invalidate(&mut self, first: usize) {
        self.scanned = self.scanned.min(first);
        self.changes
            .truncate(self.changes.partition_point(|(row, _)| *row < first));
    }

    pub fn before(&mut self, lines: &[String], top: usize) -> Yaml {
        let end = self.changes.partition_point(|(row, _)| *row < top);
        let mut state = self.changes[..end]
            .last()
            .map_or_else(Yaml::default, |&(_, state)| state);
        for (row, line) in lines.iter().take(top).enumerate().skip(self.scanned) {
            let previous = state;
            state.spans(line, |_, _| {});
            if state != previous {
                self.changes.push((row, state));
            }
        }
        self.scanned = self.scanned.max(top.min(lines.len()));
        state
    }
}

fn separator(s: &str, flow: bool) -> bool {
    s.strip_prefix(':').is_some_and(|tail| {
        tail.is_empty()
            || tail.starts_with(char::is_whitespace)
            || (flow && tail.starts_with(['[', ']', '{', '}', ',']))
    })
}

fn scalar_color(s: &str) -> u8 {
    if matches!(
        s,
        "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
            | "null"
            | "Null"
            | "NULL"
            | "~"
            | ".inf"
            | "-.inf"
            | "+.inf"
            | ".nan"
    ) || s.parse::<f64>().is_ok()
        || s.strip_prefix("0x")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_hexdigit()))
        || s.strip_prefix("0o")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| matches!(b, b'0'..=b'7')))
    {
        GOLD
    } else {
        GREEN
    }
}

impl Yaml {
    fn quoted(&mut self, s: &str, quote: char) -> usize {
        let start = usize::from(self.quote.is_none());
        self.quote = Some(quote);
        let mut chars = s.char_indices().skip(start).peekable();
        while let Some((i, c)) = chars.next() {
            if quote == '"' && c == '\\' {
                chars.next();
            } else if c == quote {
                if quote == '\'' && chars.next_if(|&(_, next)| next == '\'').is_some() {
                    continue;
                }
                self.quote = None;
                return i + 1;
            }
        }
        s.len()
    }

    pub fn spans<'a>(&mut self, line: &'a str, mut emit: impl FnMut(&'a str, u8)) {
        let indent = line.len() - line.trim_start_matches(' ').len();
        if let Some(min) = self.block {
            if indent >= min || line.trim().is_empty() {
                emit(line, GREEN);
                return;
            }
            self.block = None;
        }
        let mut base = indent;
        let mut s = line;
        while let Some(c) = s.chars().next() {
            let flow = self.flow > 0;
            let (len, color) = if self.quote.is_some() || matches!(c, '\'' | '"') {
                let end = self.quoted(s, self.quote.unwrap_or(c));
                let key = self.quote.is_none() && s[end..].trim_start().starts_with(':');
                if key {
                    base = line.len() - s.len();
                }
                (end, if key { CYAN } else { GREEN })
            } else if c.is_whitespace() {
                (s.len() - s.trim_start().len(), TEXT)
            } else if c == '#' {
                (s.len(), DIM)
            } else if matches!(c, '[' | '{') {
                self.flow += 1;
                (1, PURPLE)
            } else if matches!(c, ']' | '}') {
                self.flow = self.flow.saturating_sub(1);
                (1, PURPLE)
            } else if c == ':' || (flow && c == ',') {
                (1, PURPLE)
            } else if matches!(c, '&' | '*' | '!') {
                let end = s
                    .find(|ch: char| ch.is_whitespace() || "[]{},".contains(ch))
                    .unwrap_or(s.len());
                (end, BLUE)
            } else if matches!(c, '|' | '>') && !flow {
                let end = 1 + s[1..]
                    .bytes()
                    .take_while(|b| matches!(b, b'+' | b'-' | b'1'..=b'9'))
                    .count();
                let tail = s[end..].trim_start();
                if tail.is_empty() || tail.starts_with('#') {
                    self.block = Some(base + 1);
                }
                (end, PURPLE)
            } else {
                // A plain scalar can contain spaces, URLs, apostrophes and embedded '#'.
                let end = s
                    .char_indices()
                    .skip(1)
                    .find_map(|(i, ch)| {
                        ((ch == '#' && s[..i].ends_with(char::is_whitespace))
                            || (ch == ':' && separator(&s[i..], flow))
                            || (flow && "[]{},".contains(ch))
                            || (ch.is_whitespace() && matches!(&s[..i], "-" | "?" | "---" | "...")))
                        .then_some(i)
                    })
                    .unwrap_or(s.len());
                let token = s[..end].trim_end();
                let color = if separator(&s[end..], flow) {
                    base = line.len() - s.len();
                    CYAN
                } else if matches!(token, "-" | "?" | "---" | "...") {
                    PURPLE
                } else {
                    scalar_color(token)
                };
                (token.len(), color)
            };
            emit(&s[..len], color);
            s = &s[len..];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens<'a>(yaml: &mut Yaml, line: &'a str) -> Vec<(&'a str, u8)> {
        let mut spans = Vec::new();
        yaml.spans(line, |s, color| spans.push((s, color)));
        assert_eq!(spans.iter().map(|(s, _)| *s).collect::<String>(), line);
        spans.retain(|(_, color)| *color != TEXT);
        spans
    }

    #[test]
    fn yaml_mapping_list_and_flow_scalars() {
        let mut yaml = Yaml::default();
        assert_eq!(
            tokens(
                &mut yaml,
                "  - run-name: &job {флаги: [true, -2.5, null], ref: *job} # ok"
            ),
            [
                ("-", PURPLE),
                ("run-name", CYAN),
                (":", PURPLE),
                ("&job", BLUE),
                ("{", PURPLE),
                ("флаги", CYAN),
                (":", PURPLE),
                ("[", PURPLE),
                ("true", GOLD),
                (",", PURPLE),
                ("-2.5", GOLD),
                (",", PURPLE),
                ("null", GOLD),
                ("]", PURPLE),
                (",", PURPLE),
                ("ref", CYAN),
                (":", PURPLE),
                ("*job", BLUE),
                ("}", PURPLE),
                ("# ok", DIM)
            ]
        );
        assert_eq!(
            tokens(&mut yaml, "url: https://example.org:8080/a#b # link"),
            [
                ("url", CYAN),
                (":", PURPLE),
                ("https://example.org:8080/a#b", GREEN),
                ("# link", DIM)
            ]
        );
        assert_eq!(
            tokens(&mut yaml, r#""a: key": 'it''s #1' # outside"#),
            [
                ("\"a: key\"", CYAN),
                (":", PURPLE),
                ("'it''s #1'", GREEN),
                ("# outside", DIM)
            ]
        );
    }

    #[test]
    fn yaml_strings_across_lines() {
        let mut yaml = Yaml::default();
        for marker in ["|", ">-", "|+"] {
            tokens(&mut yaml, &format!("  - run: {marker} # command"));
            assert_eq!(
                tokens(&mut yaml, "      # script"),
                [("      # script", GREEN)]
            );
            assert_eq!(
                tokens(&mut yaml, "      not: true"),
                [("      not: true", GREEN)]
            );
            assert_eq!(tokens(&mut yaml, "    name: next")[0], ("name", CYAN));
        }
        tokens(&mut yaml, "text: \"first");
        assert_eq!(
            tokens(&mut yaml, "  # second\" # comment"),
            [("  # second\"", GREEN), ("# comment", DIM)]
        );
    }
}
