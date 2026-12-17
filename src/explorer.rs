use std::{
    collections::{BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

pub struct Tree {
    pub root: PathBuf,
    pub rows: Vec<(PathBuf, usize, bool)>,
    pub open: HashSet<PathBuf>,
    pub marked: BTreeSet<PathBuf>,
    pub clipboard: Vec<PathBuf>,
    pub index: usize,
    pub top: usize,
}
pub(crate) fn excluded(name: &std::ffi::OsStr) -> bool {
    matches!(
        name.to_str(),
        Some(".git" | ".ide" | "target" | ".venv" | "node_modules" | "__pycache__" | ".DS_Store")
    )
}
pub fn children(dir: &Path) -> io::Result<Vec<(PathBuf, bool)>> {
    let mut list = vec![];
    for ent in fs::read_dir(dir)? {
        let ent = ent?;
        if excluded(&ent.file_name()) {
            continue;
        }
        let kind = ent.file_type()?;
        if kind.is_file() || kind.is_dir() {
            list.push((ent.path(), kind.is_dir()))
        }
    }
    list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(list)
}
impl Tree {
    pub fn new(root: PathBuf) -> io::Result<Self> {
        let mut tree = Self {
            root,
            rows: vec![],
            open: HashSet::new(),
            marked: BTreeSet::new(),
            clipboard: vec![],
            index: 0,
            top: 0,
        };
        tree.refresh()?;
        Ok(tree)
    }
    fn visit(&mut self, dir: &Path, depth: usize) -> io::Result<()> {
        for (path, is_dir) in children(dir)? {
            self.rows.push((path.clone(), depth, is_dir));
            if is_dir && self.open.contains(&path) {
                self.visit(&path, depth + 1)?
            }
        }
        Ok(())
    }
    pub fn refresh(&mut self) -> io::Result<()> {
        self.marked.retain(|p| p.is_file());
        self.rows.clear();
        let res = self.visit(&self.root.clone(), 0);
        self.index = self.index.min(self.rows.len().saturating_sub(1));
        res
    }
    pub fn select(&mut self, path: &Path) {
        if let Some(i) = self.rows.iter().position(|(p, _, _)| p == path) {
            self.index = i
        }
    }
    pub fn reveal(&mut self, path: &Path) -> io::Result<()> {
        if !path.starts_with(&self.root) {
            return Ok(());
        }
        let mut changed = false;
        for dir in path.ancestors().skip(1).take_while(|p| *p != self.root) {
            changed |= self.open.insert(dir.to_owned());
        }
        if changed || !self.rows.iter().any(|(p, _, _)| p == path) {
            self.refresh()?
        }
        self.select(path);
        Ok(())
    }
    pub fn mark(&mut self) -> io::Result<()> {
        let Some((path, _, false)) = self.rows.get(self.index) else {
            return Err(io::Error::other("Выберите файл"));
        };
        if !self.marked.remove(path) {
            self.marked.insert(path.clone());
        }
        Ok(())
    }
    pub fn copy(&mut self) -> io::Result<()> {
        if self.marked.is_empty() {
            let Some((path, _, false)) = self.rows.get(self.index) else {
                return Err(io::Error::other("Выберите файл"));
            };
            self.clipboard = vec![path.clone()];
        } else {
            self.clipboard = std::mem::take(&mut self.marked).into_iter().collect();
        }
        Ok(())
    }
    pub fn paste(&mut self, root: bool) -> io::Result<usize> {
        if self.clipboard.is_empty() {
            return Err(io::Error::other("Сначала скопируйте файл клавишей y"));
        }
        let dir = match self.rows.get(self.index) {
            Some((path, _, true)) if !root => path.clone(),
            Some((path, _, false)) if !root => path.parent().unwrap().to_owned(),
            _ => self.root.clone(),
        };
        let mut copies = vec![];
        for path in &self.clipboard {
            match copy_file(path, &dir) {
                Ok(dest) => copies.push(dest),
                Err(e) => {
                    let error = io::Error::other(format!(
                        "Скопировано {} из {} · {} · {e}",
                        copies.len(),
                        self.clipboard.len(),
                        path.display()
                    ));
                    self.refresh()?;
                    return Err(error);
                }
            }
        }
        if dir != self.root {
            self.open.insert(dir);
        }
        self.refresh()?;
        self.select(&copies[0]);
        Ok(copies.len())
    }
    pub fn toggle(&mut self) -> io::Result<Option<PathBuf>> {
        if let Some((path, _, is_dir)) = self.rows.get(self.index) {
            if !is_dir {
                return Ok(Some(path.clone()));
            }
            if !self.open.remove(path) {
                self.open.insert(path.clone());
            }
            self.refresh()?;
        }
        Ok(None)
    }
    pub fn files(&self) -> Vec<String> {
        let mut out = vec![];
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            if let Ok(entries) = children(&dir) {
                for (p, d) in entries {
                    if d {
                        stack.push(p)
                    } else {
                        out.push(
                            p.strip_prefix(&self.root)
                                .unwrap()
                                .to_string_lossy()
                                .into_owned(),
                        )
                    }
                }
            }
        }
        out.sort();
        out
    }
}
fn copy_file(src: &Path, dir: &Path) -> io::Result<PathBuf> {
    if !src.symlink_metadata()?.is_file() {
        return Err(io::Error::other("Источник не является файлом"));
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    let mut input = fs::File::open(src)?;
    io::copy(&mut input, tmp.as_file_mut())?;
    tmp.as_file()
        .set_permissions(input.metadata()?.permissions())?;
    let mut name = src.file_name().unwrap().to_owned();
    let mut number = 1;
    loop {
        match tmp.persist_noclobber(dir.join(&name)) {
            Ok(_) => return Ok(dir.join(name)),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => tmp = e.file,
            Err(e) => return Err(e.error),
        }
        name = src.file_stem().unwrap().to_owned();
        name.push(" copy");
        if number > 1 {
            name.push(format!(" {number}"))
        }
        if let Some(ext) = src.extension() {
            name.push(".");
            name.push(ext);
        }
        number += 1;
    }
}
pub fn child(dir: &Path, name: &str) -> io::Result<PathBuf> {
    if name.is_empty() || name == "." || name == ".." || name == ".git" || name.contains('/') {
        return Err(io::Error::other("Укажите одно имя без /"));
    }
    let path = dir.join(name);
    if path.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Уже существует",
        ));
    }
    Ok(path)
}
