use super::*;
use serde_json::{Value, json};
use settings::Settings;
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::PermissionsExt,
};

pub const AUTO: &str = "Авто · настройки IDE, .venv или python3";

fn expand(root: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    if let Ok(tail) = path.strip_prefix("~")
        && let Some(home) = env::var_os("HOME")
    {
        return PathBuf::from(home).join(tail);
    }
    root.join(path)
}

pub(crate) fn project_path<'a>(root: &Path, path: &'a Path) -> &'a Path {
    if path == root {
        Path::new(".")
    } else {
        path.strip_prefix(root).unwrap_or(path)
    }
}

fn interpreter(dir: &Path) -> PathBuf {
    let bin = dir.join("bin/python");
    if bin.is_file() {
        bin
    } else {
        dir.join("bin/python3")
    }
}

fn valid(dir: &Path) -> bool {
    interpreter(dir)
        .metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

impl Settings {
    pub(crate) fn project_value(&self, root: &Path, key: &str) -> &Value {
        self.1
            .as_ref()
            .filter(|(dir, _)| dir == root)
            .and_then(|(_, data)| data.get(key))
            .unwrap_or_else(|| &self.0["projects"][root.to_string_lossy().as_ref()][key])
    }

    pub fn venv(&self, root: &Path) -> Option<PathBuf> {
        self.project_value(root, "venv")
            .as_str()
            .map(|p| expand(root, p))
    }

    pub fn sources(&self, root: &Path) -> Vec<PathBuf> {
        self.project_value(root, "source_roots")
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|p| {
                if p == "." {
                    root.to_owned()
                } else {
                    expand(root, p)
                }
            })
            .collect()
    }

    pub fn python(&self, root: &Path) -> PathBuf {
        if let Some(dir) = self.venv(root) {
            // Keep the symlink inside bin/ so Python finds pyvenv.cfg.
            return interpreter(&dir);
        }
        self.tool("python")
            .map(PathBuf::from)
            .unwrap_or_else(|| runner::python(root))
    }

    pub fn python_env(&self, root: &Path) -> io::Result<BTreeMap<String, String>> {
        self.environment(root, true, true)
    }

    pub fn environment(
        &self,
        root: &Path,
        venv: bool,
        sources: bool,
    ) -> io::Result<BTreeMap<String, String>> {
        let mut vars = BTreeMap::new();
        let mut prepend = |name: &str, mut paths: Vec<PathBuf>| -> io::Result<()> {
            if !paths.is_empty() {
                if let Some(old) = env::var_os(name) {
                    paths.extend(env::split_paths(&old));
                }
                let joined = env::join_paths(paths).map_err(io::Error::other)?;
                vars.insert(name.to_string(), joined.to_string_lossy().into_owned());
            }
            Ok(())
        };
        if sources {
            prepend("PYTHONPATH", self.sources(root))?;
        }
        if !venv {
            return Ok(vars);
        }
        let dir = self.venv(root).or_else(|| {
            let v = root.join(".venv");
            (self.tool("python").is_none() && v.join("bin/python").is_file()).then_some(v)
        });
        if let Some(dir) = dir {
            if !valid(&dir) {
                return Err(io::Error::other(format!(
                    "Нет Python в {} · Space p v выбрать окружение",
                    dir.display()
                )));
            }
            prepend("PATH", vec![dir.join("bin")])?;
            vars.insert("VIRTUAL_ENV".into(), dir.to_string_lossy().into_owned());
        }
        Ok(vars)
    }
}

impl App {
    pub fn choose_venv(&mut self) {
        let root = &self.tree.root;
        let mut dirs = BTreeSet::new();
        let home = env::var_os("HOME").map(|h| PathBuf::from(h).join(".virtualenvs"));
        for base in [Some(root), home.as_ref()].into_iter().flatten() {
            if let Ok(entries) = fs::read_dir(base) {
                for entry in entries.flatten() {
                    let dir = entry.path();
                    if dir.join("pyvenv.cfg").is_file() && valid(&dir) {
                        dirs.insert(dir);
                    }
                }
            }
        }
        if let Some(v) = env::var_os("VIRTUAL_ENV")
            .map(PathBuf::from)
            .filter(|v| valid(v))
        {
            dirs.insert(v);
        }
        let current = self.settings.venv(root);
        if let Some(v) = &current {
            dirs.remove(v);
        }
        let mut items: Vec<_> = current
            .into_iter()
            .chain(dirs)
            .map(|p| p.display().to_string())
            .collect();
        items.push(AUTO.into());
        self.ask(Ask::Venv, "Venv · выберите или введите путь", items);
    }

    pub fn set_venv(&mut self, text: &str) -> io::Result<()> {
        let root = self.tree.root.clone();
        let selected = if text == AUTO || text == "auto" {
            None
        } else {
            let mut dir = expand(&root, text);
            if dir.is_file()
                && let Some(bin) = dir.parent()
                && bin.ends_with("bin")
            {
                dir = bin.parent().unwrap().to_owned();
            }
            if !valid(&dir) {
                return Err(io::Error::other(
                    "Укажите папку окружения с bin/python или bin/python3",
                ));
            }
            Some(dir.canonicalize()?)
        };
        let selected = selected.as_deref().map(|path| project_path(&root, path));
        self.change_project_config("venv", json!(selected))?;
        self.message = format!("Python · {}", self.settings.python(&root).display());
        Ok(())
    }

    pub fn toggle_source(&mut self, project: bool) -> io::Result<()> {
        let root = self.tree.root.clone();
        let dir = if project {
            root.clone()
        } else if self.focus == Focus::Tree
            && let Some((path, _, true)) = self.tree.rows.get(self.tree.index)
        {
            path.clone()
        } else {
            return Err(io::Error::other(
                "Выберите папку в дереве · Space p r для корня проекта",
            ));
        };
        let mut paths = self.settings.sources(&root);
        let add = !paths.contains(&dir);
        if add {
            paths.push(dir.clone());
        } else {
            paths.retain(|p| p != &dir);
        }
        let relative: Vec<_> = paths.iter().map(|p| project_path(&root, p)).collect();
        self.change_project_config("source_roots", json!(relative))?;
        self.message = format!(
            "{} · {}",
            if add {
                "Source Root добавлен"
            } else {
                "Source Root снят"
            },
            dir.display()
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_environment_keeps_venv_python_symlink_and_source_order() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let v = root.join("my-env");
        fs::create_dir_all(v.join("bin")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", v.join("bin/python")).unwrap();
        let mut settings = Settings::default();
        settings.0["tools"]["python"] = json!("fallback");
        settings.0["projects"][root.to_str().unwrap()] = json!({
            "venv": "my-env","source_roots":["src","."]
        });
        let vars = settings.python_env(root).unwrap();
        assert_eq!(settings.python(root), v.join("bin/python"));
        assert_eq!(Path::new(&vars["VIRTUAL_ENV"]), v);
        assert_eq!(
            env::split_paths(&vars["PATH"]).next().unwrap(),
            v.join("bin")
        );
        assert_eq!(
            env::split_paths(&vars["PYTHONPATH"])
                .take(2)
                .collect::<Vec<_>>(),
            [root.join("src"), root.to_owned()]
        );
        let other = root.join("another");
        assert!(settings.python_env(&other).unwrap().is_empty());
        assert_eq!(settings.python(&other), Path::new("fallback"));
        fs::remove_file(v.join("bin/python")).unwrap();
        assert!(settings.python_env(root).is_err());
    }
}
