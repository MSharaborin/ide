use super::*;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use serde_json::Value;

pub(super) struct Request {
    pub dir: PathBuf,
    pub file: Option<PathBuf>,
    pub line: Option<usize>,
    pub roots: Vec<PathBuf>,
}

impl Request {
    pub fn resolve(self, metadata: &Value) -> io::Result<Run> {
        let packages = metadata["packages"]
            .as_array()
            .ok_or_else(|| io::Error::other("Cargo не вернул список пакетов"))?;
        let mut args = Vec::new();
        if let Some(file) = &self.file {
            let package = packages
                .iter()
                .find(|p| {
                    p["manifest_path"]
                        .as_str()
                        .is_some_and(|s| Path::new(s) == self.dir.join("Cargo.toml"))
                })
                .ok_or_else(|| io::Error::other("Файл вне пакета Cargo"))?;
            let targets = package["targets"].as_array().unwrap();
            let (target, module) = file_target(targets, file)?;
            let kind = target["kind"][0].as_str().unwrap();
            match kind {
                "test" | "bin" | "example" | "bench" => {
                    args.push(format!("--{kind}"));
                    args.push(target["name"].as_str().unwrap().to_owned());
                }
                _ => args.push("--lib".into()),
            }
            // An integration target can be run as a whole, including generated tests.
            if self.line.is_some() || kind != "test" || !module.is_empty() {
                let names = test_names(&fs::read_to_string(file)?, &module, self.line)?;
                args.extend(["--".into(), "--exact".into()]);
                args.extend(names);
            }
        } else {
            // Cargo recognises tests/*.rs, tests/*/main.rs and explicit [[test]] targets.
            let default = self.dir.join("tests");
            let roots = if self.roots.is_empty() {
                std::slice::from_ref(&default)
            } else {
                &self.roots
            };
            for package in packages {
                let mut selected = false;
                for target in package["targets"].as_array().into_iter().flatten() {
                    if target["kind"][0] == "test"
                        && target["src_path"].as_str().is_some_and(|s| {
                            roots.iter().any(|root| Path::new(s).starts_with(root))
                        })
                    {
                        if !selected {
                            args.extend([
                                "-p".into(),
                                package["name"].as_str().unwrap().to_owned(),
                            ]);
                            selected = true;
                        }
                        args.extend(["--test".into(), target["name"].as_str().unwrap().to_owned()]);
                    }
                }
            }
            if args.is_empty() && !self.roots.is_empty() {
                return Err(io::Error::other(
                    "В выбранных папках нет тестовых целей Cargo · проверьте [[test]] в Cargo.toml",
                ));
            }
            // No integration tests and no explicit selection: include the crate's unit tests.
        }
        Ok(Run::Cargo(self.dir, args))
    }
}

// For src/foo/mod.rs and src/foo.rs the module is foo. Inline modules are
// resolved separately, from tokens, so braces in comments and strings are safe.
fn file_target<'a>(targets: &'a [Value], file: &Path) -> io::Result<(&'a Value, String)> {
    let mut candidates = Vec::new();
    for target in targets {
        let Some(src) = target["src_path"].as_str().map(Path::new) else {
            continue;
        };
        if target["kind"][0] == "custom-build" {
            continue;
        }
        if file == src {
            return Ok((target, String::new()));
        }
        let Some(parent) = src.parent() else { continue };
        let Ok(relative) = file.strip_prefix(parent) else {
            continue;
        };
        let mut module = relative.with_extension("");
        if module.ends_with("mod") {
            module.pop();
        }
        let kind = &target["kind"][0];
        if kind == "test" && !src.ends_with("main.rs") {
            continue;
        }
        let score = (parent.components().count(), kind != "bin");
        candidates.push((score, target, module));
    }
    let (_, target, module) = candidates
        .into_iter()
        .max_by_key(|t| t.0)
        .ok_or_else(|| io::Error::other("Не удалось определить цель Cargo для файла"))?;
    Ok((
        target,
        module
            .iter()
            .map(|s| s.to_string_lossy())
            .collect::<Vec<_>>()
            .join("::"),
    ))
}

fn test_names(text: &str, module: &str, line: Option<usize>) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    let parsed = text
        .parse::<TokenStream>()
        .map(|stream| collect(stream, module, line, &mut names));
    // proc_macro2 otherwise retains the source text on this thread across runs.
    proc_macro2::extra::invalidate_current_thread_spans();
    parsed.map_err(|_| io::Error::other("Проверьте синтаксис файла Rust"))?;
    if names.is_empty() {
        return Err(if line.is_some() {
            no_test()
        } else {
            io::Error::other("В файле нет функций #[test]")
        });
    }
    Ok(names)
}

fn collect(stream: TokenStream, module: &str, line: Option<usize>, names: &mut Vec<String>) {
    use TokenTree::*;
    let mut tokens = stream.into_iter().peekable();
    let mut first = None;
    let mut test = false;
    while let Some(token) = tokens.next() {
        match token {
            Punct(p) if p.as_char() == '#' => {
                if let Some(Group(attr)) =
                    tokens.next_if(|t| matches!(t, Group(g) if g.delimiter() == Delimiter::Bracket))
                {
                    first.get_or_insert(p.span().start().line);
                    let attr_name = attr
                        .stream()
                        .into_iter()
                        .take_while(|t| !matches!(t, Group(_)))
                        .filter_map(|t| if let Ident(id) = t { Some(id) } else { None })
                        .last();
                    test |= attr_name.is_some_and(|id| id == "test");
                }
            }
            Ident(keyword) if keyword == "mod" || keyword == "fn" => {
                let Some(Ident(id)) = tokens.next() else {
                    continue;
                };
                let name = if module.is_empty() {
                    id.to_string()
                } else {
                    format!("{module}::{id}")
                };
                for item in tokens.by_ref() {
                    match item {
                        Punct(p) if p.as_char() == ';' => break,
                        Group(body) if body.delimiter() == Delimiter::Brace => {
                            let start = first.unwrap_or(keyword.span().start().line);
                            if line.is_none_or(|y| (start..=body.span().end().line).contains(&y)) {
                                if keyword == "mod" {
                                    collect(body.stream(), &name, line, names);
                                } else if test {
                                    names.push(name);
                                }
                            }
                            break;
                        }
                        _ => (),
                    }
                }
                first = None;
                test = false;
            }
            Punct(p) if p.as_char() == ';' => {
                first = None;
                test = false;
            }
            Group(body) if body.delimiter() == Delimiter::Brace => {
                first = None;
                test = false;
            }
            _ => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_matches_attributes_and_body_but_not_helpers() {
        let code = r#"mod cases {
    // #[test] fn not_a_test() {}
    fn helper() { let _ = "}"; }
    #[tokio::test(flavor = "current_thread")]
    async fn nested() {
        let _ = "{";
    }
    #[test] fn plain() {}
}"#;
        for row in [4, 5, 6, 7] {
            assert_eq!(
                test_names(code, "math", Some(row)).unwrap(),
                ["math::cases::nested"]
            );
        }
        assert!(test_names(code, "", Some(3)).is_err());
        assert_eq!(
            test_names(code, "", None).unwrap(),
            ["cases::nested", "cases::plain"]
        );
    }

    #[test]
    fn marked_directories_use_cargo_target_names_and_never_fall_back_to_all() {
        let data = json!({"packages": [{"name": "sample", "targets": [
            {"name":"smoke", "kind":["test"], "src_path":"/app/qa/checks.rs"},
            {"name":"other", "kind":["test"], "src_path":"/app/tests/other.rs"}
        ]}]});
        let request = |dir: &str| Request {
            dir: "/app".into(),
            file: None,
            line: None,
            roots: vec![dir.into()],
        };
        let Run::Cargo(_, args) = request("/app/qa").resolve(&data).unwrap() else {
            panic!()
        };
        assert_eq!(args, ["-p", "sample", "--test", "smoke"]);
        assert!(request("/app/not-registered").resolve(&data).is_err());
    }
}
