use super::{BLUE, CYAN, DIM, GOLD, GREEN, PURPLE, TEXT};
use std::{path::Path, sync::Arc};

pub fn language(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    let previous = path
        .file_stem()?
        .to_str()
        .unwrap_or("")
        .rsplit('.')
        .next()?;
    let mongo = |s: &str| {
        ["mongo", "mongodb", "mongosh", "mql"]
            .iter()
            .any(|e| s.eq_ignore_ascii_case(e))
    };
    let postgres = |s: &str| {
        ["pgsql", "psql", "plpgsql", "postgres", "postgresql"]
            .iter()
            .any(|e| s.eq_ignore_ascii_case(e))
    };
    if ext.eq_ignore_ascii_case("sql") {
        return Some(
            if postgres(previous) || previous.eq_ignore_ascii_case("pg") {
                "PostgreSQL"
            } else {
                "SQL"
            },
        );
    }
    if postgres(ext) {
        return Some("PostgreSQL");
    }
    let json = ext.eq_ignore_ascii_case("json");
    if mongo(ext) || ((json || ext.eq_ignore_ascii_case("js")) && mongo(previous)) {
        return Some("MongoDB");
    }
    json.then_some("JSON")
}

#[derive(Clone, PartialEq, Eq)]
enum Mode {
    Code,
    Comment(usize),
    Quoted { quote: char, escape: bool },
    Dollar(Arc<str>),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Query {
    mongo: bool,
    mode: Mode,
}

impl Query {
    pub fn new(mongo: bool) -> Self {
        Self {
            mongo,
            mode: Mode::Code,
        }
    }

    pub fn spans<'a>(&mut self, line: &'a str, mut emit: impl FnMut(&'a str, u8)) {
        let mut s = line;
        while !s.is_empty() {
            let (len, color) = match &self.mode {
                Mode::Comment(depth) => self.comment(s, 0, *depth),
                Mode::Quoted { quote, escape } => self.quoted(s, 0, *quote, *escape),
                Mode::Dollar(tag) => {
                    let Some(end) = s.find(tag.as_ref()) else {
                        emit(s, GREEN);
                        break;
                    };
                    let end = end + tag.len();
                    self.mode = Mode::Code;
                    (end, GREEN)
                }
                Mode::Code => self.token(s, &line[..line.len() - s.len()]),
            };
            emit(&s[..len], color);
            s = &s[len..];
        }
    }

    fn comment(&mut self, s: &str, mut pos: usize, mut depth: usize) -> (usize, u8) {
        while let Some(i) = s[pos..].find(['*', '/']) {
            pos += i;
            if s[pos..].starts_with("*/") {
                depth -= 1;
                pos += 2;
                if depth == 0 {
                    self.mode = Mode::Code;
                    return (pos, DIM);
                }
            } else if !self.mongo && s[pos..].starts_with("/*") {
                depth += 1;
                pos += 2;
            } else {
                pos += 1;
            }
        }
        self.mode = Mode::Comment(depth);
        (s.len(), DIM)
    }

    fn quoted(&mut self, s: &str, start: usize, quote: char, escape: bool) -> (usize, u8) {
        let color = if !self.mongo && quote != '\'' {
            CYAN
        } else {
            GREEN
        };
        let mut chars = s.char_indices().skip(start).peekable();
        while let Some((i, c)) = chars.next() {
            if escape && c == '\\' {
                chars.next();
            } else if c == quote {
                if !self.mongo && chars.next_if(|&(_, next)| next == quote).is_some() {
                    continue;
                }
                self.mode = Mode::Code;
                let end = i + 1;
                if self.mongo {
                    let reference = s[start..i].starts_with('$');
                    if s[end..].trim_start().starts_with(':') {
                        return (end, if reference { PURPLE } else { CYAN });
                    }
                    if reference {
                        return (end, CYAN);
                    }
                }
                return (end, color);
            }
        }
        // A missing quote in a JS string should not color the rest of the file.
        if !self.mongo || quote == '`' {
            self.mode = Mode::Quoted { quote, escape };
        }
        (s.len(), color)
    }

    fn token(&mut self, s: &str, before: &str) -> (usize, u8) {
        let c = s.chars().next().unwrap();
        if c.is_whitespace() {
            return (s.len() - s.trim_start().len(), TEXT);
        }
        if s.starts_with(if self.mongo { "//" } else { "--" }) {
            return (s.len(), DIM);
        }
        if s.starts_with("/*") {
            return self.comment(s, 2, 1);
        }
        if self.mongo
            && c == '/'
            && before
                .trim_end()
                .chars()
                .next_back()
                .is_none_or(|p| "([,:=".contains(p))
            && let Some(end) = regex_end(s)
        {
            return (end, GREEN);
        }
        if matches!(c, '\'' | '"' | '`') {
            return self.quoted(s, 1, c, self.mongo);
        }
        if !self.mongo {
            if s.starts_with("E'") || s.starts_with("e'") {
                return self.quoted(s, 2, '\'', true);
            }
            if c == '$' {
                if s.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
                    return (
                        1 + s[1..].bytes().take_while(u8::is_ascii_digit).count(),
                        GOLD,
                    );
                }
                let len = 1 + ident_len(&s[1..]);
                if s[len..].starts_with('$') {
                    let tag = &s[..=len];
                    if let Some(end) = s[tag.len()..].find(tag) {
                        return (2 * tag.len() + end, GREEN);
                    }
                    self.mode = Mode::Dollar(Arc::from(tag));
                    return (s.len(), GREEN);
                }
            }
            if c.is_ascii_punctuation() {
                for op in [
                    "->>", "#>>", "::", "->", "#>", "@>", "<@", "||", ":=", "=>", "<>", "!=", ">=",
                    "<=",
                ] {
                    if s.starts_with(op) {
                        return (op.len(), CYAN);
                    }
                }
            }
        }
        if c.is_ascii_digit() || (c == '.' && s.as_bytes().get(1).is_some_and(u8::is_ascii_digit)) {
            return (number_len(s), GOLD);
        }
        if c == '_' || c.is_alphabetic() || (self.mongo && c == '$') {
            let end = c.len_utf8() + ident_len(&s[c.len_utf8()..]);
            let (word, rest) = s.split_at(end);
            let tail = rest.trim_start();
            let color = if self.mongo {
                mongo_color(word, tail)
            } else {
                sql_color(word, tail.starts_with('('))
            };
            return (end, color);
        }
        (
            c.len_utf8(),
            if "+-/*=<>!&|%~^@#?:".contains(c) {
                CYAN
            } else {
                TEXT
            },
        )
    }
}

fn regex_end(s: &str) -> Option<usize> {
    let mut chars = s.char_indices().skip(1);
    let mut class = false;
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            '[' => class = true,
            ']' => class = false,
            '/' if !class => {
                return Some(i + 1 + chars.take_while(|(_, c)| c.is_ascii_alphabetic()).count());
            }
            _ => (),
        }
    }
    None
}

fn ident_len(s: &str) -> usize {
    s.find(|c: char| c != '_' && !c.is_alphanumeric())
        .unwrap_or(s.len())
}

fn number_len(s: &str) -> usize {
    let digits = |s: &str| s.bytes().take_while(u8::is_ascii_digit).count();
    let mut n = digits(s);
    if s[n..].starts_with('.') {
        n += 1;
        n += digits(&s[n..]);
    }
    if s[n..].starts_with(['e', 'E']) {
        let start = n + 1 + usize::from(s[n + 1..].starts_with(['+', '-']));
        let size = digits(&s[start..]);
        if size > 0 {
            n = start + size;
        }
    }
    n
}

fn mongo_color(word: &str, tail: &str) -> u8 {
    if word.starts_with('$') {
        return PURPLE;
    }
    if tail.starts_with(':') {
        return CYAN;
    }
    match word {
        "true" | "false" | "null" | "undefined" | "NaN" | "Infinity" => GOLD,
        "db" | "use" | "show" | "const" | "let" | "var" | "new" | "function" | "return"
        | "async" | "await" | "if" | "else" | "for" | "of" | "in" | "while" | "throw" | "try"
        | "catch" => PURPLE,
        "ObjectId" | "ISODate" | "Date" | "NumberLong" | "NumberInt" | "NumberDecimal"
        | "Decimal128" | "Timestamp" | "UUID" | "BinData" | "MinKey" | "MaxKey" | "RegExp" => CYAN,
        _ if tail.starts_with('(') => BLUE,
        _ => TEXT,
    }
}

fn sql_color(word: &str, call: bool) -> u8 {
    match word.to_ascii_uppercase().as_str() {
        "TRUE" | "FALSE" | "NULL" | "UNKNOWN" | "CURRENT_DATE" | "CURRENT_TIME"
        | "CURRENT_TIMESTAMP" => GOLD,
        "BIGINT" | "BIGSERIAL" | "BIT" | "BOOL" | "BOOLEAN" | "BYTEA" | "CHAR" | "CHARACTER"
        | "DATE" | "DECIMAL" | "DOUBLE" | "FLOAT" | "INT" | "INTEGER" | "INTERVAL" | "JSON"
        | "JSONB" | "MONEY" | "NUMERIC" | "PRECISION" | "REAL" | "SERIAL" | "SMALLINT" | "TEXT"
        | "TIME" | "TIMESTAMP" | "TIMESTAMPTZ" | "UUID" | "VARCHAR" | "VARYING" | "XML"
        | "INET" | "TSVECTOR" | "TSQUERY" | "INT2" | "INT4" | "INT8" | "RECORD" | "VOID" => CYAN,
        "ALL" | "ALTER" | "ANALYZE" | "AND" | "ANY" | "ARRAY" | "AS" | "ASC" | "BEGIN"
        | "BETWEEN" | "BY" | "CALL" | "CASCADE" | "CASE" | "CAST" | "CHECK" | "COLUMN"
        | "COMMIT" | "CONFLICT" | "CONSTRAINT" | "COPY" | "CREATE" | "CROSS" | "DATABASE"
        | "DECLARE" | "DEFAULT" | "DELETE" | "DESC" | "DISTINCT" | "DO" | "DROP" | "ELSE"
        | "ELSIF" | "END" | "EXCEPT" | "EXCEPTION" | "EXCLUDE" | "EXISTS" | "EXPLAIN"
        | "EXTENSION" | "FETCH" | "FILTER" | "FIRST" | "FOR" | "FOREIGN" | "FROM" | "FULL"
        | "FUNCTION" | "GRANT" | "GROUP" | "HAVING" | "IF" | "ILIKE" | "IN" | "INDEX" | "INNER"
        | "INSERT" | "INTERSECT" | "INTO" | "IS" | "JOIN" | "KEY" | "LANGUAGE" | "LAST"
        | "LATERAL" | "LEFT" | "LIKE" | "LIMIT" | "LOOP" | "MATERIALIZED" | "MERGE" | "NATURAL"
        | "NEXT" | "NOT" | "NOTHING" | "NULLS" | "OFFSET" | "ON" | "ONLY" | "OR" | "ORDER"
        | "OUTER" | "OVER" | "PARTITION" | "PLACING" | "PRIMARY" | "PROCEDURE" | "RAISE"
        | "RANGE" | "RECURSIVE" | "REFERENCES" | "REFRESH" | "RENAME" | "REPLACE" | "RESTRICT"
        | "RETURN" | "RETURNING" | "RETURNS" | "REVOKE" | "RIGHT" | "ROLLBACK" | "ROW" | "ROWS"
        | "SCHEMA" | "SELECT" | "SEQUENCE" | "SET" | "SIMILAR" | "SOME" | "TABLE" | "TEMP"
        | "TEMPORARY" | "THEN" | "TO" | "TRANSACTION" | "TRIGGER" | "TRUNCATE" | "UNION"
        | "UNIQUE" | "UPDATE" | "USING" | "VACUUM" | "VALUES" | "VIEW" | "WHEN" | "WHERE"
        | "WHILE" | "WINDOW" | "WITH" | "WITHOUT" | "ZONE" => PURPLE,
        _ if call => BLUE,
        _ => TEXT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens<'a>(q: &mut Query, line: &'a str) -> Vec<(&'a str, u8)> {
        let mut result = Vec::new();
        q.spans(line, |token, color| result.push((token, color)));
        assert_eq!(result.iter().map(|(s, _)| *s).collect::<String>(), line);
        result.retain(|(s, _)| !s.trim().is_empty());
        result
    }

    #[test]
    fn sql_literals_casts_and_parameters_keep_byte_boundaries() {
        let mut sql = Query::new(false);
        let line = r#"SeLeCt "имя", count(*), 'it''s -- ok', $12::JSONB ->> 'a', 1.5e-2 -- note"#;
        let spans = tokens(&mut sql, line);
        for expected in [
            ("SeLeCt", PURPLE),
            ("\"имя\"", CYAN),
            ("count", BLUE),
            ("'it''s -- ok'", GREEN),
            ("$12", GOLD),
            ("::", CYAN),
            ("JSONB", CYAN),
            ("->>", CYAN),
            ("1.5e-2", GOLD),
            ("-- note", DIM),
        ] {
            assert!(spans.contains(&expected), "{spans:?}");
        }
        assert_eq!(
            tokens(&mut sql, "DO $$a$$"),
            [("DO", PURPLE), ("$$a$$", GREEN)]
        );
        assert_eq!(tokens(&mut sql, "$fn$begin"), [("$fn$begin", GREEN)]);
        assert_eq!(
            tokens(&mut sql, "$other$ -- text"),
            [("$other$ -- text", GREEN)]
        );
        assert_eq!(
            tokens(&mut sql, "end$fn$ RETURNING"),
            [("end$fn$", GREEN), ("RETURNING", PURPLE)]
        );
    }

    #[test]
    fn mongo_shell_and_json_operators() {
        let mut mongo = Query::new(true);
        let spans = tokens(
            &mut mongo,
            r#"db.тест.aggregate([{ $match: { age: {"$gt": 18}, name: /a\/b/i } }]) // stage"#,
        );
        for expected in [
            ("db", PURPLE),
            ("aggregate", BLUE),
            ("$match", PURPLE),
            ("age", CYAN),
            ("\"$gt\"", PURPLE),
            ("18", GOLD),
            (r"/a\/b/i", GREEN),
            ("// stage", DIM),
        ] {
            assert!(spans.contains(&expected), "{spans:?}");
        }
        assert_eq!(tokens(&mut mongo, "/* start"), [("/* start", DIM)]);
        assert_eq!(
            tokens(&mut mongo, "end */ ObjectId"),
            [("end */", DIM), ("ObjectId", CYAN)]
        );
        assert_eq!(
            tokens(&mut mongo, r#""$price" "a\"//b""#),
            [("\"$price\"", CYAN), (r#""a\"//b""#, GREEN)]
        );
    }
}
