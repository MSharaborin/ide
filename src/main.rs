mod actions;
mod analysis;
mod c;
mod clipboard;
mod color;
mod completion;
mod debug;
mod definition;
mod diff;
mod docker;
mod drag_scroll;
mod editor;
mod explorer;
#[cfg(target_os = "macos")]
mod fonts;
mod git;
mod help;
mod log_selection;
mod lsp;
mod project_config;
mod projects;
mod python;
mod resize;
mod review;
mod ruff;
mod runner;
mod scrollbar;
mod search;
mod session;
mod settings;
mod shell;
mod substitute;
mod syntax;
mod terminal;
mod test_run;
mod ui;
mod workflow;
mod wrap;

use color::Color;
use debug::Debugger;
use editor::{Buffer, Selection};
use explorer::Tree;
use git::Git;
use review::View;
use runner::{Job, Log};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};
use terminal::{Key, Terminal};

#[derive(PartialEq, Eq, Clone, Copy)]
enum Focus {
    Editor,
    Tree,
    Panel,
}
#[derive(PartialEq, Eq, Clone, Copy)]
enum Panel {
    Docker,
    Output,
    Debug,
    Git,
    Help,
    Terminal,
}
enum Ask {
    Shell(shell::Action),
    Command,
    OutputSearch,
    DockerSearch,
    DockerLogSearch,
    Replace(substitute::Plan),
    Venv,
    Find,
    Explorer,
    Repositories(git::repositories::Picker),
    Tabs { was_insert: bool },
    New(PathBuf, bool),
    Rename(PathBuf),
    Delete(PathBuf),
    Origin,
    Commit,
    Branches(Vec<git::Branch>),
    CommitBranches,
    GitTarget(git::operations::Target, Vec<String>),
    GitConfirm(Box<git::operations::Request>),
    Squash(git::operations::Squash),
    Branch,
    Binary(bool),
    Quit(bool),
    CloseOthers(View, Option<PathBuf>),
    Restart,
    Switch(PathBuf),
    Discard,
}
struct Prompt {
    ask: Ask,
    label: String,
    text: String,
    items: Vec<String>,
    index: usize,
}
impl Prompt {
    fn filtered(&self) -> impl Iterator<Item = (usize, &String)> {
        let q = self.text.to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(move |(_, name)| q.is_empty() || name.to_lowercase().contains(&q))
    }
    fn matches(&self) -> impl Iterator<Item = &String> {
        self.filtered().map(|(_, name)| name)
    }
    fn picker_layout(&self, app: &App) -> (usize, usize, usize, usize) {
        let (w, h) = app.size;
        let (left, width, rows) = if matches!(self.ask, Ask::Explorer) {
            (
                0,
                app.dimension(resize::Divider::Sidebar) - 1,
                app.layout().1.saturating_sub(3).max(1),
            )
        } else {
            let width = w.saturating_sub(4).min(88);
            ((w - width) / 2, width, h.saturating_sub(5).clamp(1, 16))
        };
        (left, width, self.index / rows * rows, rows)
    }
}
struct App {
    tree: Tree,
    tree_visible: bool,
    tabs: Vec<Buffer>,
    last_disk_poll: std::time::Instant,
    view: View,
    tab: usize,
    focus: Focus,
    panel: Option<Panel>,
    prompt: Option<Prompt>,
    menu: Option<projects::Menu>,
    search: Option<search::Search>,
    insert: bool,
    prefix: String,
    register: Option<editor::Register>,
    clipboard_seen: Option<String>,
    before_mouse_copy: Option<editor::Register>,
    message: String,
    exit: bool,
    restart: Option<PathBuf>,
    restoring: session::Reviews,
    git: Git,
    blame: git::blame::Blame,
    git_drafts: std::collections::HashMap<PathBuf, String>,
    docker: docker::Docker,
    log: Log,
    job: Option<Job>,
    shell: Option<shell::Shell>,
    test_runs: test_run::Runs,
    debug: Debugger,
    raw: Vec<u8>,
    exe: Option<PathBuf>,
    format_target: Option<(PathBuf, std::time::Instant)>,
    bins: Vec<(String, String)>,
    cargo_dir: PathBuf,
    size: (usize, usize),
    tab_areas: Vec<(usize, usize, usize)>,
    panel_scroll: usize,
    help: help::Help,
    settings: settings::Settings,
    #[cfg(target_os = "macos")]
    fonts: fonts::Renderer,
    resize: Option<resize::Resize>,
    lsp: lsp::Manager,
    ruff: ruff::Checker,
    jumps: definition::History,
    editor_drag: Option<(usize, usize)>,
    drag_scroll: Option<drag_scroll::DragScroll>,
    scrollbar_drag: bool,
    last_editor_click: Option<((usize, usize), std::time::Instant)>,
    completion: Option<completion::Completion>,
}
impl App {
    fn new(dir: PathBuf) -> io::Result<Self> {
        let mut git = Git::new(&dir);
        if git.root.join(".git").exists() {
            git.start(git::Action::Status)?;
        }
        Ok(Self {
            tree: Tree::new(dir.clone())?,
            tree_visible: true,
            tabs: vec![],
            last_disk_poll: std::time::Instant::now(),
            view: View::File,
            tab: 0,
            focus: Focus::Tree,
            panel: None,
            prompt: None,
            menu: None,
            search: None,
            insert: false,
            prefix: String::new(),
            register: None,
            clipboard_seen: None,
            before_mouse_copy: None,
            message: String::new(),
            exit: false,
            restart: None,
            restoring: Default::default(),
            git,
            blame: Default::default(),
            git_drafts: Default::default(),
            docker: Default::default(),
            log: Log::default(),
            job: None,
            shell: None,
            test_runs: Default::default(),
            debug: Debugger::default(),
            raw: vec![],
            exe: None,
            format_target: None,
            bins: vec![],
            cargo_dir: dir,
            size: (100, 30),
            tab_areas: vec![],
            panel_scroll: 0,
            help: help::Help::default(),
            settings: settings::Settings::default(),
            #[cfg(target_os = "macos")]
            fonts: fonts::Renderer::default(),
            resize: None,
            lsp: Default::default(),
            ruff: Default::default(),
            jumps: Default::default(),
            editor_drag: None,
            drag_scroll: None,
            scrollbar_drag: false,
            last_editor_click: None,
            completion: None,
        })
    }
    fn open(&mut self, path: &Path) -> io::Result<()> {
        self.completion = None;
        self.editor_drag = None;
        self.scrollbar_drag = false;
        self.last_editor_click = None;
        if let Some(b) = self.tabs.get_mut(self.tab) {
            b.anchor = None;
        }
        if let Some(i) = self.tabs.iter().position(|b| b.path == path) {
            self.tab = i
        } else {
            let b = Buffer::load(path)?;
            self.tabs.push(b);
            self.tab = self.tabs.len() - 1
        }
        self.view = View::File;
        self.focus = Focus::Editor;
        self.insert = false;
        self.tree.select(path);
        Ok(())
    }
    fn ask(&mut self, ask: Ask, label: &str, items: Vec<String>) {
        self.menu = None;
        self.search = None;
        self.insert = false;
        self.prompt = Some(Prompt {
            ask,
            label: label.into(),
            text: String::new(),
            items,
            index: 0,
        })
    }
    fn panel(&mut self, p: Panel, focus: bool) {
        if self.panel == Some(Panel::Docker) && p != Panel::Docker {
            self.docker = Default::default();
        }
        self.insert = false;
        self.panel = Some(p);
        self.panel_scroll = 0;
        if focus {
            self.focus = Focus::Panel
        }
    }
    fn editor_selection(&self) -> bool {
        self.focus == Focus::Editor
            && self.view == View::File
            && self.tabs.get(self.tab).is_some_and(|b| b.anchor.is_some())
    }
    fn center_editor_cursor(&mut self) {
        let (side, bottom) = self.layout();
        let height = bottom.saturating_sub(2);
        let width = self.size.0.saturating_sub(self.code_start(side));
        let b = &mut self.tabs[self.tab];
        b.sync_wrap(&self.settings, width);
        b.set_screen_top(b.screen_row().saturating_sub(height / 2));
    }
    fn editor_focus(&mut self) {
        self.insert = false;
        if self.tabs.is_empty() && self.view == View::File {
            self.tree_visible = true;
            self.focus = Focus::Tree
        } else {
            self.focus = Focus::Editor
        }
    }
    fn run(&mut self, term: &Terminal) -> io::Result<()> {
        let mut redraw = true;
        let mut input = terminal::Input::default();
        while !self.exit && !terminal::QUIT.load(Ordering::Relaxed) {
            let size = term.size();
            if size != self.size {
                redraw = true;
                self.drag_scroll = None;
                self.size = size
            }
            match self.tick() {
                Ok(changed) => redraw |= changed,
                Err(e) => {
                    self.message = e.to_string();
                    redraw = true
                }
            }
            if redraw {
                self.draw()?;
                redraw = false
            }
            let timeout = if self.job.is_some()
                || self.lsp.waiting()
                || self.git.job.is_some()
                || self.blame.running()
                || self.search.as_ref().is_some_and(search::Search::running)
            {
                12
            } else {
                120
            };
            let selecting = self.editor_drag.is_some()
                || self.dragging_log()
                || (self.shell_focused()
                    && self.shell.as_ref().is_some_and(shell::Shell::dragging));
            if !selecting {
                self.drag_scroll = None;
            }
            let timeout = self
                .drag_scroll
                .as_ref()
                .map_or(timeout, |s| s.timeout(timeout));
            let key = input.key(timeout, self.shell.as_ref().map(shell::Shell::poll_fd))?;
            if let Some(key) = key.or_else(|| self.drag_scroll.as_ref()?.repeat())
                && key != Key::Unknown
                && (self.resize.is_some()
                    || selecting
                    || self.scrollbar_drag
                    || !matches!(key, Key::Release(..) | Key::Mouse(_, _, 32..=63)))
            {
                self.message.clear();
                if let Err(e) = self.handle(key) {
                    self.message = e.to_string()
                }
                redraw = true
            }
        }
        Ok(())
    }
}
fn main() -> io::Result<()> {
    let path = env::args_os().nth(1).unwrap_or_else(|| ".".into());
    if path == "--install-ty" {
        return settings::install_ty();
    }
    if path == "--help" || path == "-h" {
        println!("ide [папка или файл]  ·  Space h — помощь  ·  :qa — выход");
        println!("ide --build — обновить сборку IDE из локальных исходников");
        println!(
            "./ide --install — установить IDE и ty  ·  ide --install-ty — проверить и установить ty"
        );
        return Ok(());
    }
    let path = fs::canonicalize(path)?;
    let dir = if path.is_file() {
        path.parent().unwrap()
    } else {
        &path
    };
    let mut app = App::new(dir.into())?;
    let term = Terminal::enter()?;
    if let Err(e) = app.reload_settings() {
        app.message = format!("Настройки по умолчанию · {e}");
    } else {
        app.message.clear();
    }
    app.load_session();
    if path.is_file() {
        app.restoring.active = None;
        app.open(&path)?;
    }
    app.remember_project();
    app.size = term.size();
    app.auto_shell();
    app.auto_docker();
    let result = app.run(&term);
    drop(term);
    if let Some(executable) = app.restart.take() {
        use std::os::unix::process::CommandExt;
        let mut command = std::process::Command::new(executable);
        command.arg(&app.tree.root);
        // Drop the old process groups and pipes before replacing this process.
        drop(app);
        return Err(command.exec());
    }
    if let Err(e) = app.save_session() {
        eprintln!("Не удалось сохранить вкладки · {e}");
    }
    result
}

#[cfg(test)]
mod tests;
