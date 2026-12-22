use super::{BLUE, CYAN, DIM, GOLD, GREEN, PURPLE, TEXT, code_token};
use std::{path::Path, sync::Arc};

pub fn is_dockerfile(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    let dockerfile =
        |s: &str| s.eq_ignore_ascii_case("Dockerfile") || s.eq_ignore_ascii_case("Containerfile");
    dockerfile(ext)
        || (!ext.eq_ignore_ascii_case("dockerignore")
            && name.split(['.', '-']).next().is_some_and(dockerfile))
}

pub fn is_compose(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    ["compose", "docker-compose"].iter().any(|base| {
        stem.split_at_checked(base.len())
            .is_some_and(|(prefix, suffix)| {
                prefix.eq_ignore_ascii_case(base)
                    && (suffix.is_empty() || suffix.starts_with(['.', '-']))
            })
    })
}

pub(super) fn compose_key(key: &str) -> bool {
    const KEYS: &[&str] = &[
        "name",
        "version",
        "services",
        "networks",
        "volumes",
        "configs",
        "secrets",
        "include",
        "image",
        "build",
        "context",
        "dockerfile",
        "dockerfile_inline",
        "args",
        "target",
        "platform",
        "platforms",
        "profiles",
        "extends",
        "develop",
        "container_name",
        "hostname",
        "user",
        "working_dir",
        "command",
        "entrypoint",
        "environment",
        "env_file",
        "ports",
        "expose",
        "depends_on",
        "condition",
        "healthcheck",
        "test",
        "interval",
        "timeout",
        "retries",
        "start_period",
        "restart",
        "deploy",
        "replicas",
        "resources",
        "limits",
        "labels",
        "logging",
        "driver",
        "options",
        "network_mode",
        "extra_hosts",
        "links",
        "dns",
        "privileged",
        "read_only",
        "tty",
        "stdin_open",
        "pull_policy",
        "init",
    ];
    KEYS.contains(&key.trim_matches(['\'', '"']))
}

// Split only at ASCII delimiters. Keep nested defaults such as ${TAG:-${VERSION}}
// together, and leave literal dollars in the surrounding string.
pub(super) fn interpolate<'a>(s: &'a str, color: u8, emit: &mut impl FnMut(&'a str, u8)) {
    let bytes = s.as_bytes();
    let (mut start, mut i) = (0, 0);
    while let Some(offset) = s[i..].find('$') {
        i += offset;
        let at = i;
        i += 1;
        if bytes.get(i) == Some(&b'$') {
            i += 1;
            continue;
        }
        if at > 0 && bytes[at - 1] == b'\\' {
            continue;
        }
        match bytes.get(i) {
            Some(b'{') => {
                let mut depth = 1;
                i += 1;
                while i < bytes.len() && depth > 0 {
                    match bytes[i] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => (),
                    }
                    i += 1;
                }
                if depth != 0 {
                    break;
                }
            }
            Some(b'a'..=b'z' | b'A'..=b'Z' | b'_') => {
                while bytes
                    .get(i)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
                {
                    i += 1;
                }
            }
            _ => continue,
        }
        if at > start {
            emit(&s[start..at], color);
        }
        emit(&s[at..i], GOLD);
        start = i;
    }
    if start < s.len() {
        emit(&s[start..], color);
    }
}

const INSTRUCTIONS: &[&str] = &[
    "ADD",
    "ARG",
    "CMD",
    "COPY",
    "ENTRYPOINT",
    "ENV",
    "EXPOSE",
    "FROM",
    "HEALTHCHECK",
    "LABEL",
    "MAINTAINER",
    "ONBUILD",
    "RUN",
    "SHELL",
    "STOPSIGNAL",
    "USER",
    "VOLUME",
    "WORKDIR",
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Next {
    #[default]
    Instruction,
    Image,
    Alias,
    Stage,
    Variable,
    Command,
    Healthcheck,
    Argument,
}

impl Next {
    fn word(self, word: &str) -> (u8, Self) {
        match self {
            Next::Instruction => match INSTRUCTIONS.iter().find(|k| k.eq_ignore_ascii_case(word)) {
                Some(&instruction) => (
                    PURPLE,
                    match instruction {
                        "FROM" => Next::Image,
                        "ARG" | "ENV" => Next::Variable,
                        "ONBUILD" => Next::Instruction,
                        "RUN" | "CMD" | "ENTRYPOINT" => Next::Command,
                        "HEALTHCHECK" => Next::Healthcheck,
                        _ => Next::Argument,
                    },
                ),
                None => (TEXT, Next::Argument),
            },
            Next::Image => (GREEN, Next::Alias),
            Next::Alias if word.eq_ignore_ascii_case("AS") => (PURPLE, Next::Stage),
            Next::Stage | Next::Command => (BLUE, Next::Argument),
            Next::Healthcheck if word.eq_ignore_ascii_case("CMD") => (PURPLE, Next::Command),
            Next::Healthcheck if word.eq_ignore_ascii_case("NONE") => (PURPLE, Next::Argument),
            _ if matches!(word, "&&" | "||" | "|" | ";") => (PURPLE, Next::Command),
            _ if word.parse::<u64>().is_ok() => (GOLD, Next::Argument),
            _ => (TEXT, Next::Argument),
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Dockerfile {
    next: Next,
    backtick: bool,
    heredoc: Option<Arc<str>>,
}

impl Dockerfile {
    pub fn spans<'a>(&mut self, line: &'a str, mut emit: impl FnMut(&'a str, u8)) {
        if let Some(tag) = &self.heredoc {
            if line.trim_start_matches('\t') == tag.as_ref() {
                emit(line, PURPLE);
                self.heredoc = None;
            } else {
                emit(line, GREEN);
            }
            return;
        }

        let mut s = line.trim_start();
        if s.len() != line.len() {
            emit(&line[..line.len() - s.len()], TEXT);
        }
        if s.is_empty() {
            return;
        }
        if let Some(comment) = s.strip_prefix('#') {
            if let Some((key, value)) = comment.split_once('=') {
                let key = key.trim();
                if key.eq_ignore_ascii_case("escape") && matches!(value.trim(), "\\" | "`") {
                    self.backtick = value.trim() == "`";
                }
                if ["syntax", "escape", "check"]
                    .iter()
                    .any(|k| key.eq_ignore_ascii_case(k))
                {
                    emit(s, BLUE);
                    return;
                }
            }
            emit(s, DIM);
            return;
        }

        let escape = if self.backtick { '`' } else { '\\' };
        let tail = s.trim_end();
        let continued = (tail.len() - tail.trim_end_matches(escape).len()) % 2 == 1;
        let mut next = std::mem::take(&mut self.next);
        while let Some(c) = s.chars().next() {
            if c.is_whitespace() {
                let rest = s.trim_start();
                emit(&s[..s.len() - rest.len()], TEXT);
                s = rest;
                continue;
            }
            if c == escape && s[1..].trim().is_empty() {
                emit(&s[..1], PURPLE);
                s = &s[1..];
                continue;
            }
            if matches!(c, '[' | ']' | ',') {
                emit(&s[..1], TEXT);
                s = &s[1..];
                continue;
            }
            if matches!(c, '"' | '\'') {
                let (end, _) = code_token("Dockerfile", s);
                if c == '"' {
                    interpolate(&s[..end], GREEN, &mut emit);
                } else {
                    emit(&s[..end], GREEN);
                }
                next = Next::Argument;
                s = &s[end..];
                continue;
            }
            if let Some(tag) = s.strip_prefix("<<") {
                let raw = tag.split(char::is_whitespace).next().unwrap_or("");
                let delimiter = raw.trim_start_matches('-').trim_matches(['\'', '"']);
                if !delimiter.is_empty()
                    && delimiter
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    self.heredoc = Some(Arc::from(delimiter));
                    emit(&s[..raw.len() + 2], PURPLE);
                    s = &s[raw.len() + 2..];
                    continue;
                }
            }
            let end = s
                .find(|ch: char| ch.is_whitespace() || matches!(ch, '\'' | '"'))
                .unwrap_or(s.len());
            let word = &s[..end];
            s = &s[end..];
            let (key, value) = word.split_once('=').unwrap_or((word, ""));
            let flag = key.starts_with("--");
            let assignment = !key.is_empty()
                && key.len() < word.len()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
            if flag || next == Next::Variable && !key.is_empty() || assignment {
                emit(key, CYAN);
                if key.len() < word.len() {
                    emit(&word[key.len()..key.len() + 1], TEXT);
                    interpolate(value, GREEN, &mut emit);
                }
                if !flag {
                    next = Next::Argument;
                }
                continue;
            }
            let (color, following) = next.word(word);
            interpolate(word, color, &mut emit);
            next = following;
        }
        if continued {
            self.next = next;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syntax::State;

    fn tokens<'a>(state: &mut State, line: &'a str) -> Vec<(&'a str, u8)> {
        let mut spans = Vec::new();
        state.spans(line, |part, color| spans.push((part, color)));
        assert_eq!(spans.iter().map(|(s, _)| *s).collect::<String>(), line);
        spans.retain(|(_, color)| *color != TEXT);
        spans
    }

    #[test]
    fn instructions_stages_flags_and_literals() {
        let d = &mut State::new("Dockerfile");
        assert_eq!(
            tokens(d, "# syntax=docker/dockerfile:1"),
            [("# syntax=docker/dockerfile:1", BLUE)]
        );
        assert_eq!(
            tokens(d, "  fRoM --platform=$BUILDPLATFORM rust:${TAG} AS builder"),
            [
                ("fRoM", PURPLE),
                ("--platform", CYAN),
                ("$BUILDPLATFORM", GOLD),
                ("rust:", GREEN),
                ("${TAG}", GOLD),
                ("AS", PURPLE),
                ("builder", BLUE)
            ]
        );
        assert_eq!(
            tokens(d, "ARG PORT=8000"),
            [("ARG", PURPLE), ("PORT", CYAN), ("8000", GREEN)]
        );
        assert_eq!(
            tokens(d, "ONBUILD COPY --from=builder /файл /app"),
            [
                ("ONBUILD", PURPLE),
                ("COPY", PURPLE),
                ("--from", CYAN),
                ("builder", GREEN)
            ]
        );
        assert_eq!(
            tokens(d, r##"CMD ["echo", "# текст"]"##),
            [("CMD", PURPLE), ("\"echo\"", GREEN), ("\"# текст\"", GREEN)]
        );
        assert_eq!(
            tokens(d, "RUN echo '$USER' FROM"),
            [("RUN", PURPLE), ("echo", BLUE), ("'$USER'", GREEN)]
        );
        assert_eq!(tokens(d, "  # comment"), [("# comment", DIM)]);
    }

    #[test]
    fn continuation_and_heredoc_preserve_instruction_boundaries() {
        let d = &mut State::new("Dockerfile");
        tokens(d, "RUN echo \\");
        tokens(d, "  # comment");
        assert!(tokens(d, "  FROM scratch").is_empty());
        assert_eq!(tokens(d, "FROM scratch")[0], ("FROM", PURPLE));
        tokens(d, "# escape=`");
        tokens(d, "FROM `");
        assert_eq!(tokens(d, "  image")[0], ("image", GREEN));
        tokens(d, "COPY <<'EOF' /file");
        assert_eq!(tokens(d, "FROM text"), [("FROM text", GREEN)]);
        assert_eq!(tokens(d, "EOF"), [("EOF", PURPLE)]);
        assert_eq!(tokens(d, "EXPOSE 80"), [("EXPOSE", PURPLE), ("80", GOLD)]);
    }

    #[test]
    fn compose_interpolation_preserves_yaml_values_and_comments() {
        let c = &mut State::new("Docker Compose");
        assert_eq!(tokens(c, "  api:"), [("api", CYAN), (":", PURPLE)]);
        assert_eq!(
            tokens(c, "    image: repo/api:${TAG:-${VERSION}} # $USER"),
            [
                ("image", PURPLE),
                (":", PURPLE),
                ("repo/api:", GREEN),
                ("${TAG:-${VERSION}}", GOLD),
                ("# $USER", DIM)
            ]
        );
        let ports = tokens(c, r#"ports: ["${PORT:-8080}:80", '$LITERAL', "$$USER"]"#);
        assert!(ports.contains(&("${PORT:-8080}", GOLD)));
        assert!(ports.contains(&("'$LITERAL'", GREEN)));
        assert!(ports.contains(&("\"$$USER\"", GREEN)));
        tokens(c, "command: |");
        assert_eq!(
            tokens(c, "    echo привет $NAME"),
            [("    echo привет ", GREEN), ("$NAME", GOLD)]
        );
        assert_eq!(tokens(c, "services:")[0], ("services", PURPLE));
        for line in [
            "environment: KEY=${",
            "image: $я $$ $$${TAG}",
            "name: $${пример}",
        ] {
            tokens(c, line);
        }
        let y = &mut State::new("YAML");
        assert_eq!(
            tokens(y, "image: repo:$TAG"),
            [("image", CYAN), (":", PURPLE), ("repo:$TAG", GREEN)]
        );
    }
}
