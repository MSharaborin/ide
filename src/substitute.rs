use super::*;
use std::hash::{DefaultHasher, Hasher};
use std::io::{BufRead, BufReader, Write};

pub struct Plan {
    old: String,
    new: String,
    files: Vec<Target>,
    total: usize,
}

struct Target {
    path: PathBuf,
    hash: u64,
    tab: Option<usize>,
}

fn part(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Option<String> {
    let mut value = String::new();
    while let Some(c) = chars.next() {
        match c {
            '/' => return Some(value),
            '\\' if matches!(chars.peek(), Some('/' | '\\')) => value.push(chars.next()?),
            _ => value.push(c),
        }
    }
    None
}

// Keep only a fingerprint for each matching file until the user confirms.
fn inspect(path: &Path, old: &str) -> io::Result<(usize, u64)> {
    let mut reader = BufReader::new(fs::File::open(path)?);
    let mut hash = DefaultHasher::new();
    let mut count = 0;
    let mut line = String::new();
    if reader.fill_buf()?.contains(&0) {
        return Ok((0, 0));
    }
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok((0, 0)),
            Err(e) => return Err(e),
            Ok(_) if line.contains('\0') => return Ok((0, 0)),
            Ok(_) => {
                count += line.matches(old).count();
                hash.write(line.as_bytes());
            }
        }
    }
    Ok((count, hash.finish()))
}

impl App {
    pub fn substitution(&mut self, expr: &str) -> io::Result<()> {
        let mut chars = expr.chars().peekable();
        let usage = || io::Error::other("Формат :s/старое/новое/f или :s/старое/новое/p");
        let old = part(&mut chars)
            .filter(|s| !s.is_empty())
            .ok_or_else(usage)?;
        let new = part(&mut chars).ok_or_else(usage)?;
        let flag = chars.collect::<String>();
        if old == new {
            self.message = "Текст совпадает".into();
            return Ok(());
        }
        match flag.as_str() {
            "f" | "fall" => {
                let b = self
                    .tabs
                    .get_mut(self.tab)
                    .ok_or_else(|| io::Error::other("Откройте файл"))?;
                let count = b.substitute(&old, &new);
                self.message = format!("Замен в файле · {count}");
                return Ok(());
            }
            "p" => (),
            _ => return Err(usage()),
        }
        let mut plan = Plan {
            old,
            new,
            files: vec![],
            total: 0,
        };
        let mut items = vec![];
        let mut dirs = vec![self.tree.root.clone()];
        while let Some(dir) = dirs.pop() {
            for (path, directory) in explorer::children(&dir)? {
                if directory {
                    if !path.join("pyvenv.cfg").is_file() {
                        dirs.push(path);
                    }
                    continue;
                }
                let tab = self.tabs.iter().position(|b| b.path == path);
                let dirty = tab.is_some_and(|i| self.tabs[i].dirty());
                let (count, hash) = if let Some(i) = tab {
                    let b = &self.tabs[i];
                    let count = b
                        .lines
                        .iter()
                        .map(|line| line.matches(&plan.old).count())
                        .sum();
                    (count, 0)
                } else {
                    inspect(&path, &plan.old)?
                };
                if count > 0 {
                    let name = path.strip_prefix(&self.tree.root).unwrap().display();
                    let mark = if dirty {
                        "● только вкладка · "
                    } else {
                        ""
                    };
                    items.push(format!("{count} × {mark}{name}"));
                    plan.files.push(Target { path, hash, tab });
                    plan.total += count;
                }
            }
        }
        if items.is_empty() {
            self.message = "Не найдено".into();
        } else {
            let label = format!(
                "Записать? [y/N] · замен {} · файлов {} · {} → {}",
                plan.total,
                items.len(),
                plan.old,
                plan.new
            );
            self.ask(Ask::Replace(plan), &label, items);
        }
        Ok(())
    }

    pub fn apply_substitution(&mut self, plan: Plan) -> io::Result<()> {
        // Check the whole preview and prepare closed files before changing any originals.
        let mut staged = Vec::new();
        let mut unsaved = 0;
        let root = self.tree.root.canonicalize()?;
        for target in &plan.files {
            let path = &target.path;
            if path.canonicalize()? != root.join(path.strip_prefix(&self.tree.root).unwrap()) {
                return Err(io::Error::other(format!(
                    "Изменился путь {}",
                    path.display()
                )));
            }
            if let Some(i) = target.tab {
                let b = &self.tabs[i];
                if !b.dirty() {
                    b.check_disk()?;
                }
                continue;
            }
            let data = fs::read_to_string(path)?;
            let mut hash = DefaultHasher::new();
            for line in data.split_inclusive('\n') {
                hash.write(line.as_bytes());
            }
            if hash.finish() != target.hash {
                return Err(io::Error::other(format!(
                    "Файл изменён извне · {}",
                    path.display()
                )));
            }
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            tmp.write_all(data.replace(&plan.old, &plan.new).as_bytes())?;
            tmp.as_file()
                .set_permissions(path.metadata()?.permissions())?;
            staged.push((tmp.into_temp_path(), path));
        }
        let mut applied = 0;
        let result = (|| -> io::Result<()> {
            for (tmp, path) in staged {
                tmp.persist(path).map_err(|e| e.error)?;
                applied += 1;
            }
            for i in plan.files.iter().filter_map(|t| t.tab) {
                let dirty = self.tabs[i].dirty();
                self.tabs[i].substitute(&plan.old, &plan.new);
                if dirty {
                    unsaved += 1;
                } else {
                    self.save_buffer(i)?;
                }
                applied += 1;
            }
            Ok(())
        })();
        result.map_err(|e| {
            io::Error::other(format!(
                "Обработано файлов {applied} из {} · {e}",
                plan.files.len()
            ))
        })?;
        self.message = format!(
            "Замен {} · файлов {applied} · несохранённых вкладок {unsaved}",
            plan.total
        );
        if self.git.job.is_none() && !self.git.branch.is_empty() {
            self.git.start(git::Action::Status)?;
        }
        Ok(())
    }
}
