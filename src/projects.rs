use super::*;
use tempfile::NamedTempFile;

pub const BUTTON_WIDTH: usize = 9;

fn history_path() -> io::Result<PathBuf> {
    Ok(settings::config_dir()?.join("projects.json"))
}

fn read_history(file: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read(file) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn remember(file: &Path, path: &Path) -> io::Result<()> {
    let mut list = read_history(file)?;
    list.retain(|p| p != path);
    list.insert(0, path.to_owned());
    let parent = file.parent().unwrap();
    fs::create_dir_all(parent)?;
    let tmp = NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(tmp.as_file(), &list)?;
    tmp.persist(file)?;
    Ok(())
}

pub struct ProjectList {
    paths: Vec<PathBuf>,
    matches: Vec<usize>,
    pub query: String,
}

impl ProjectList {
    fn new(paths: Vec<PathBuf>) -> Self {
        Self {
            matches: (0..paths.len()).collect(),
            paths,
            query: String::new(),
        }
    }

    fn filter(&mut self) {
        let query = self.query.to_lowercase();
        self.matches.clear();
        self.matches
            .extend(self.paths.iter().enumerate().filter_map(|(i, path)| {
                (query.is_empty() || path.to_string_lossy().to_lowercase().contains(&query))
                    .then_some(i)
            }));
    }

    pub fn total(&self) -> usize {
        self.paths.len()
    }

    pub fn get(&self, index: usize) -> Option<&Path> {
        self.matches.get(index).map(|&i| self.paths[i].as_path())
    }
}

pub enum Page {
    Open,
    Recent(ProjectList),
    Browse { dir: PathBuf, folders: ProjectList },
}

pub struct Menu {
    pub page: Page,
    pub index: usize,
}

impl Menu {
    fn new(page: Page) -> Self {
        Self { page, index: 0 }
    }

    fn browse(path: &Path) -> io::Result<Self> {
        let dir = path.canonicalize()?;
        let mut folders = vec![];
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().starts_with('.') && entry.path().is_dir() {
                folders.push(PathBuf::from(entry.file_name()));
            }
        }
        folders.sort();
        Ok(Self::new(Page::Browse {
            dir,
            folders: ProjectList::new(folders),
        }))
    }

    pub fn len(&self) -> usize {
        match &self.page {
            Page::Open => 2,
            Page::Recent(list) => list.matches.len(),
            Page::Browse { folders, .. } => folders.matches.len() + 2,
        }
    }

    pub fn layout(&self, (w, h): (usize, usize)) -> (usize, usize, usize, usize) {
        let width = if matches!(self.page, Page::Open) {
            24
        } else {
            w.min(100)
        };
        let top = if matches!(self.page, Page::Open) {
            1
        } else {
            2
        };
        let count = (h.saturating_sub(top + 2)).clamp(1, 14);
        (width, top, self.index / count * count, count)
    }
}

impl App {
    pub fn remember_project(&mut self) {
        if let Err(e) = history_path().and_then(|file| remember(&file, &self.tree.root)) {
            self.message = format!("Не удалось сохранить историю проектов: {e}");
        }
    }

    pub fn open_menu(&mut self) {
        self.prefix.clear();
        self.menu = Some(Menu::new(Page::Open));
    }

    pub fn switch_project(&mut self, path: &Path, save: bool) -> io::Result<()> {
        let dir = path
            .canonicalize()
            .map_err(|e| io::Error::other(format!("{} · {e}", path.display())))?;
        if !dir.is_dir() {
            return Err(io::Error::other("Выберите папку проекта"));
        }
        if dir == self.tree.root {
            return Ok(());
        }
        self.check_leave_project()?;
        if !save && self.tabs.iter().any(Buffer::dirty) {
            self.ask(
                Ask::Switch(dir),
                "Сохранить правки и открыть проект? [y/N]",
                vec![],
            );
            return Ok(());
        }
        // Keep the current workspace intact if loading the destination or saving fails.
        let mut next = Self::new(dir.clone())?;
        if save {
            self.save_all()?;
        }
        if self.confirm_shell(shell::Action::Switch(dir)) {
            return Ok(());
        }
        self.save_session()?;
        next.load_session();
        next.size = self.size;
        next.settings.0 = std::mem::take(&mut self.settings.0);
        if let Err(e) = next.reload_project_config() {
            next.message = e.to_string();
        }
        next.tree.clipboard = std::mem::take(&mut self.tree.clipboard);
        next.remember_project();
        *self = next;
        self.auto_shell();
        self.auto_docker();
        Ok(())
    }

    pub fn menu_key(&mut self, key: Key) -> io::Result<()> {
        use Key::*;
        let mut menu = self.menu.take().unwrap();
        if matches!(menu.page, Page::Open)
            && matches!(key, Ch(_) | Paste(_) | Ctrl('f') | Mouse(9.., 0, 0))
        {
            menu = Menu::new(Page::Recent(ProjectList::new(read_history(
                &history_path()?,
            )?)));
            if matches!(key, Mouse(..) | Ctrl('f')) {
                self.menu = Some(menu);
                return Ok(());
            }
        }
        let (width, top, first, count) = menu.layout(self.size);
        let last = menu.len().saturating_sub(1);
        match key {
            Esc | Ctrl('c') => return Ok(()),
            Left if !matches!(menu.page, Page::Open) => self.open_menu(),
            Up | Mouse(_, _, 64) => {
                menu.index = menu.index.saturating_sub(1);
                self.menu = Some(menu)
            }
            Down | Mouse(_, _, 65) => {
                menu.index = (menu.index + 1).min(last);
                self.menu = Some(menu)
            }
            Mouse(x, y, 0) if !matches!(menu.page, Page::Open) && y == 1 && x < width => {
                self.menu = Some(menu);
            }
            Mouse(x, y, 0)
                if x >= width || y < top || y >= top + count || first + y - top >= menu.len() =>
            {
                return Ok(());
            }
            Mouse(_, _, 0) | Enter | Tab => {
                if menu.len() == 0 {
                    self.menu = Some(menu);
                    return Ok(());
                }
                let click = matches!(key, Mouse(..));
                if let Mouse(_, y, _) = key {
                    menu.index = first + y - top
                }
                match menu.page {
                    Page::Open if menu.index == 0 => {
                        self.menu = Some(Menu::browse(&self.tree.root)?)
                    }
                    Page::Open => {
                        let paths = read_history(&history_path()?)?;
                        if paths.is_empty() {
                            return Err(io::Error::other("История проектов пуста"));
                        }
                        let index = usize::from(paths.len() > 1 && paths[0] == self.tree.root);
                        self.menu = Some(Menu {
                            page: Page::Recent(ProjectList::new(paths)),
                            index,
                        });
                    }
                    Page::Recent(list) => {
                        if let Some(path) = list.get(menu.index) {
                            self.switch_project(path, false)?;
                        }
                    }
                    Page::Browse { dir, folders } => {
                        if menu.index >= 2 {
                            let child = dir.join(folders.get(menu.index - 2).unwrap());
                            if key == Enter && !folders.query.is_empty() {
                                self.switch_project(&child, false)?
                            } else {
                                self.menu = Some(Menu::browse(&child)?);
                            }
                        } else if menu.index == 1 {
                            self.menu = Some(Menu::browse(dir.parent().unwrap_or(&dir))?);
                        } else if !click && !folders.query.is_empty() {
                            let path = Path::new(&folders.query);
                            let full = if let Ok(tail) = path.strip_prefix("~")
                                && let Some(home) = env::var_os("HOME")
                            {
                                PathBuf::from(home).join(tail)
                            } else {
                                dir.join(path)
                            };
                            self.switch_project(&full, false)?
                        } else {
                            self.switch_project(&dir, false)?
                        }
                    }
                }
            }
            _ => {
                let input = match &mut menu.page {
                    Page::Browse { folders, .. } => Some(&mut folders.query),
                    Page::Recent(list) => Some(&mut list.query),
                    Page::Open => None,
                };
                if let Some(input) = input {
                    match key {
                        Ch(c) if !c.is_control() => input.push(c),
                        Paste(s) => input.push_str(s.trim_end_matches(['\n', '\r'])),
                        Back => {
                            input.pop();
                        }
                        Ctrl('u') => input.clear(),
                        _ => {
                            self.menu = Some(menu);
                            return Ok(());
                        }
                    }
                    match &mut menu.page {
                        Page::Recent(list) => {
                            list.filter();
                            menu.index = 0;
                        }
                        Page::Browse { folders, .. } => {
                            folders.filter();
                            menu.index = if !folders.query.is_empty() && folders.get(0).is_some() {
                                2
                            } else {
                                0
                            };
                        }
                        Page::Open => (),
                    }
                }
                self.menu = Some(menu)
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn history_has_unique_paths_most_recent_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ide/projects.json");
        for i in 0..50 {
            remember(&file, &dir.path().join(format!("project {i}"))).unwrap();
        }
        let reused = dir.path().join("project 2");
        remember(&file, &reused).unwrap();
        let list = read_history(&file).unwrap();
        assert_eq!(list.len(), 50);
        assert_eq!(list[0], reused);
        assert_eq!(list[1], dir.path().join("project 49"));
        assert!(!list[1..].contains(&reused));
        assert!(list.contains(&dir.path().join("project 0")));
    }
}
