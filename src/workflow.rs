use super::*;
use crate::{
    git::Action,
    runner::{Kind, Msg},
};
use serde_json::Value;
use std::{process::Command, sync::mpsc::TryRecvError};

impl App {
    pub(crate) fn check_git(&self) -> io::Result<()> {
        if !self.git.root.join(".git").exists() {
            return Err(io::Error::other(
                "В этой папке нет репозитория Git · Space g i создать",
            ));
        }
        Ok(())
    }

    pub fn toggle_git_preview(&mut self) -> io::Result<()> {
        if self.panel == Some(Panel::Git) {
            self.panel = None;
            if self.focus == Focus::Panel {
                self.editor_focus();
            }
            return Ok(());
        }
        if let Err(e) = self.check_git() {
            self.message = e.to_string();
        } else if self.git.job.is_none() {
            self.git.start(Action::Status)?;
        }
        if self.focus == Focus::Panel {
            self.editor_focus();
        }
        self.panel = Some(Panel::Git);
        Ok(())
    }

    pub fn begin_commit(&mut self) -> io::Result<()> {
        self.check_git()?;
        if self.git.progress.is_some() {
            return Err(io::Error::other(
                "Операция Git приостановлена · C продолжить · A отменить",
            ));
        }
        if self
            .git
            .job
            .as_ref()
            .is_some_and(|job| !matches!(job.kind, Kind::Status(None) | Kind::Index { .. }))
        {
            return Err(io::Error::other("Git занят"));
        }
        if self.panel != Some(Panel::Git) && self.git.job.is_none() {
            self.git.start(Action::Status)?;
        }
        self.panel(Panel::Git, true);
        self.ask(Ask::Commit, "Сообщение коммита", vec![]);
        let prompt = self.prompt.as_mut().unwrap();
        prompt.text = std::mem::take(&mut self.git.commit_draft);
        prompt.index = prompt.text.len();
        Ok(())
    }

    pub fn git_action(&mut self, action: Action) -> io::Result<()> {
        if !matches!(action, Action::Init)
            && let Err(e) = self.check_git()
        {
            if matches!(action, Action::Status) {
                self.panel(Panel::Git, true);
                self.message =
                    "Нет репозитория Git · R выбрать сервис · i создать и подключить origin".into();
                return Ok(());
            }
            return Err(e);
        }
        if self.git.progress.is_some()
            && matches!(
                action,
                Action::Pull
                    | Action::Push
                    | Action::Switch(_)
                    | Action::Track(_)
                    | Action::Create(_)
                    | Action::Commit(_)
            )
        {
            return Err(io::Error::other(
                "Операция Git приостановлена · C продолжить · A отменить",
            ));
        }
        if matches!(action, Action::Stage | Action::Toggle)
            && self
                .tabs
                .iter()
                .any(|b| b.dirty() && self.git.selected_conflict(&b.path))
        {
            return Err(io::Error::other(
                "Сначала сохраните решение конфликта · Ctrl+S",
            ));
        }
        if matches!(
            action,
            Action::Pull | Action::Switch(_) | Action::Track(_) | Action::Create(_)
        ) && (self.tabs.iter().any(Buffer::dirty) || self.job.is_some())
        {
            return Err(io::Error::other("Сохраните файлы и завершите запуск"));
        }
        if matches!(action, Action::History(_))
            && self
                .git
                .job
                .as_ref()
                .is_none_or(|job| matches!(job.kind, Kind::Status(_)))
        {
            self.git.history_ref = None;
        }
        let branches = matches!(action, Action::Branches);
        if !matches!(action, Action::Status) || self.git.job.is_none() {
            self.git.start(action)?;
        }
        self.panel(Panel::Git, true);
        if branches {
            // Capture the search text even while status or for-each-ref is running.
            self.ask(Ask::Branches(Vec::new()), "Ветки", vec![]);
        }
        Ok(())
    }
    fn poll_git(&mut self) -> io::Result<bool> {
        // Coalesce bulk saves, and keep changes made while another Git job was running.
        if self.git.job.is_none()
            && std::mem::take(&mut self.git.status_pending)
            && self.git.root.join(".git").exists()
        {
            self.git.start(Action::Status)?;
        }
        let Some(job) = self.git.job.as_mut() else {
            return Ok(false);
        };
        let mut changed = false;
        for _ in 0..256 {
            match job.rx.try_recv() {
                Ok(Msg::Raw(data)) => self.git.raw = data,
                Ok(Msg::Error(s) | Msg::Line(s)) => {
                    self.git.log.push(&s);
                    changed = true
                }
                Ok(_) => (),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let Some(code) = job.finished()? else { break };
                    let kind = self.git.job.take().unwrap().kind;
                    let refresh_diff = std::mem::take(&mut self.git.refresh_diff);
                    match kind {
                        Kind::Compare(phase) => {
                            if let Err(e) = self.comparison_result(phase, code) {
                                self.restoring.compare = None;
                                self.message = e.to_string();
                            }
                        }
                        Kind::Targets(target) if code == 0 => self.show_targets(target),
                        Kind::CheckGit | Kind::SquashRange | Kind::SquashObject => {
                            let result = if code != 0 || self.git.raw.is_empty() {
                                Err(io::Error::other("Ошибка Git · см. журнал"))
                            } else if matches!(kind, Kind::CheckGit) {
                                self.git.status();
                                self.execute_checked_git()
                            } else {
                                self.git.squash_next(kind)
                            };
                            if let Err(e) = result {
                                self.git.plan = None;
                                self.git.sync = None;
                                self.git.log.push(&e.to_string());
                                self.message = e.to_string();
                            }
                        }
                        Kind::GitInit | Kind::Remotes if code == 0 => {
                            let connected = matches!(kind, Kind::Remotes)
                                && self
                                    .git
                                    .raw
                                    .split(|&b| b == b'\n')
                                    .any(|name| name == b"origin");
                            if connected {
                                self.message =
                                    "origin уже настроен · адрес оставлен без изменений".into();
                                self.git.log.push(&self.message);
                            } else if self.panel == Some(Panel::Git)
                                && self.focus == Focus::Panel
                                && self.prompt.is_none()
                                && self.menu.is_none()
                                && self.search.is_none()
                            {
                                self.git
                                    .log
                                    .push(&format!("Репозиторий · {}", self.git.root.display()));
                                self.ask(Ask::Origin, "Ссылка Git (origin)", vec![]);
                            }
                            self.git.start(Action::Status)?;
                        }
                        Kind::AddOrigin => {
                            self.message = if code == 0 {
                                "Удалённый репозиторий origin подключён".into()
                            } else {
                                "Не удалось добавить origin · см. журнал Git".into()
                            };
                            self.git.log.push(&self.message);
                            self.git.start(Action::Status)?;
                        }
                        Kind::Status(after) if code == 0 && !self.git.raw.is_empty() => {
                            self.git.status();
                            if let Some(next) = after {
                                self.git.start(match next {
                                    git::AfterStatus::Branches => Action::Branches,
                                    git::AfterStatus::Targets(target) => Action::Targets(target),
                                    git::AfterStatus::History => Action::History(0),
                                })?;
                            } else if refresh_diff && let Some(d) = &self.git.diff {
                                let mut source = d.source.clone();
                                source.update_untracked(&self.git.files);
                                self.git.start(Action::Inspect(source))?;
                                self.git.refresh_diff = true;
                            }
                        }
                        Kind::Status(Some(git::AfterStatus::Branches)) => self.show_branches(false),
                        Kind::Branches => self.show_branches(code == 0),
                        Kind::Index { stage, count } => {
                            if code == 0 {
                                let action = if stage {
                                    "Добавлено в индекс"
                                } else {
                                    "Снято с подготовки"
                                };
                                self.message = format!("{action} · файлов {count}");
                                self.git.log.push(&self.message);
                            } else {
                                self.git.log.push(&format!("git · exit {code}"));
                            }
                            self.git.start(Action::Status)?
                        }
                        Kind::Git | Kind::Commit | Kind::Fetch => {
                            self.blame.invalidate();
                            if let Some(sync) = &mut self.git.sync {
                                sync.exit = Some(code);
                            }
                            if matches!(kind, Kind::Commit) {
                                if code == 0 {
                                    self.git.commit_draft.clear();
                                    self.message = "Коммит создан".into();
                                } else {
                                    self.message =
                                        "Коммит не создан · c вернуться к черновику".into();
                                }
                            }
                            self.git.log.push(&format!("git · exit {code}"));
                            if !matches!(kind, Kind::Fetch) {
                                self.reload()?;
                            }
                            self.git.start(Action::Status)?
                        }
                        Kind::Diff => {
                            let restored = self.restoring.diff.take();
                            let source = self.git.pending.take().unwrap();
                            if refresh_diff && self.git.diff.is_none() {
                                return Ok(true);
                            }
                            if !source.success(code) {
                                return Err(io::Error::other(
                                    self.git
                                        .log
                                        .lines
                                        .back()
                                        .cloned()
                                        .unwrap_or_else(|| format!("git diff · exit {code}")),
                                ));
                            }
                            let mut diff =
                                diff::Diff::parse(source, std::mem::take(&mut self.git.raw))?;
                            if diff.source.version == diff::Version::Index
                                && self
                                    .git
                                    .files
                                    .iter()
                                    .any(|f| f.path == diff.source.path && f.old.is_some())
                            {
                                diff.writable = false;
                                diff.note = "Переименование · s в панели Git".into();
                            }
                            if let Some(old) = &self.git.diff
                                && old.source.path == diff.source.path
                                && old.source.version == diff.source.version
                            {
                                diff.select(old.current);
                            }
                            if let Some((_, hunk)) = &restored {
                                diff.select(*hunk);
                            }
                            if !refresh_diff && restored.is_none() {
                                self.git.diff_from_compare =
                                    self.view == View::Compare && self.panel.is_none();
                            }
                            self.git.diff = Some(diff);
                            if !refresh_diff
                                && (restored.is_none() || self.restoring.active == Some(View::Diff))
                            {
                                self.restoring.active = None;
                                self.show_review(View::Diff);
                            }
                        }
                        Kind::History(page) => {
                            let restored = self.restoring.history.take();
                            if code == 0 || (code == 128 && self.git.unborn) {
                                if code == 128 {
                                    self.git.log = Log::default();
                                }
                                let mut history = review::History::parse(&self.git.raw, page);
                                if let Some((_, selected)) = restored {
                                    history.set(selected);
                                }
                                self.git.history = Some(history);
                                if restored.is_none()
                                    || self.restoring.active == Some(View::History)
                                {
                                    self.restoring.active = None;
                                    self.show_review(View::History);
                                }
                            } else {
                                self.message = format!("Git · exit {code}");
                            }
                        }
                        Kind::Files(comparing) if code == 0 => {
                            let history = if comparing {
                                self.git.compare.as_mut().and_then(|c| c.log.as_mut())
                            } else {
                                self.git.history.as_mut()
                            };
                            if let Some(history) = history {
                                let files = self
                                    .git
                                    .raw
                                    .split(|&b| b == 0)
                                    .filter(|p| !p.is_empty())
                                    .map(git::path)
                                    .collect();
                                history.files = Some(files);
                                history.file = 0;
                            }
                        }
                        _ => self.message = format!("Git · exit {code}"),
                    }
                    self.resume_reviews()?;
                    return Ok(true);
                }
            }
        }
        Ok(changed)
    }
    pub fn reload(&mut self) -> io::Result<()> {
        self.tree.refresh()?;
        self.git.status_pending = true;
        self.tabs.retain_mut(|b| {
            if b.dirty() {
                return true;
            }
            if let Ok(next) = Buffer::load(&b.path) {
                if next.lines != b.lines || b.disk_warning().is_some() {
                    b.replace_from_disk(next);
                }
                true
            } else {
                false
            }
        });
        self.tab = self.tab.min(self.tabs.len().saturating_sub(1));
        if let Err(e) = self.reload_project_config() {
            self.message = e.to_string();
        }
        Ok(())
    }
    pub fn cargo_project_dir(&self, path: &Path) -> Option<PathBuf> {
        let root = &self.tree.root;
        path.ancestors()
            .skip(1)
            .take_while(|p| p.starts_with(root))
            .find(|p| p.join("Cargo.toml").is_file())
            .or_else(|| root.join("Cargo.toml").is_file().then_some(root.as_path()))
            .map(Path::to_owned)
    }

    pub fn launch(&mut self, debug: bool) -> io::Result<()> {
        if self.view != View::File {
            return Err(io::Error::other("Для запуска перейдите во вкладку файла"));
        }
        if self.job.is_some() {
            return Err(io::Error::other("Уже запущено · Space r s"));
        }
        if self.tabs.is_empty() && !self.tree.root.join("Cargo.toml").is_file() {
            return Err(io::Error::other("Откройте файл .c, .py или проект Cargo"));
        }
        if self
            .tabs
            .get(self.tab)
            .is_some_and(|b| b.path.extension().is_some_and(|ext| ext == "h"))
        {
            return Err(io::Error::other(
                "Для запуска откройте файл .c с функцией main",
            ));
        }
        self.save_all()?;
        let b = self.tabs.get(self.tab);
        let path = b
            .map(|b| b.path.clone())
            .unwrap_or_else(|| self.tree.root.join("Cargo.toml"));
        let py = b.is_some_and(|b| b.lang() == "Python");
        let c = b.is_some_and(|b| b.lang() == "C");
        self.log = Log::default();
        self.exe = None;
        self.raw.clear();
        self.panel(if debug { Panel::Debug } else { Panel::Output }, false);
        self.editor_focus();
        let root = &self.tree.root;
        if c {
            self.build_c(&path, debug)?;
        } else if py {
            let mut cmd = Command::new(self.settings.python(root));
            cmd.envs(self.settings.python_env(root)?)
                .arg("-u")
                .arg(&path);
            self.log.push(&format!(
                "{} {}",
                if debug { "Debug" } else { "Run" },
                path.display()
            ));
            self.job = Some(if debug {
                self.debug.start(root, &path, true, &self.settings)?
            } else {
                Job::spawn(&mut cmd, Kind::Run, root)?
            });
        } else {
            self.cargo_dir = self
                .cargo_project_dir(&path)
                .ok_or_else(|| io::Error::other("Нет Cargo.toml или активного .py, .c"))?;
            self.job = Some(Job::spawn(
                Command::new(self.settings.tool("cargo").unwrap_or("cargo")).args([
                    "metadata",
                    "--format-version=1",
                    "--no-deps",
                ]),
                Kind::Metadata(debug),
                &self.cargo_dir,
            )?)
        }
        Ok(())
    }
    pub fn cargo(&mut self, n: usize, debug: bool) -> io::Result<()> {
        let (pkg, bin) = &self.bins[n];
        let mut cmd = Command::new(self.settings.tool("cargo").unwrap_or("cargo"));
        let sub = if debug { "build" } else { "run" };
        self.log
            .push(&format!("$ cargo {sub} -p {pkg} --bin {bin}"));
        cmd.args([sub, "-p", pkg, "--bin", bin]);
        if debug {
            cmd.arg("--message-format=json-render-diagnostics");
        }
        self.job = Some(Job::spawn(
            &mut cmd,
            if debug { Kind::Build } else { Kind::Run },
            &self.cargo_dir,
        )?);
        Ok(())
    }
    pub fn stop(&mut self) -> io::Result<()> {
        if let Some(job) = self.job.as_mut() {
            if matches!(job.kind, Kind::Dap) && self.debug.stop_time.is_none() {
                self.debug.stop(job)?
            } else {
                job.stop()
            }
        }
        Ok(())
    }
    pub fn breakpoint(&mut self) -> io::Result<()> {
        if let Some(b) = self.tabs.get_mut(self.tab) {
            if !b.points.remove(&b.y) {
                b.points.insert(b.y);
            }
            if let Some(job) = self.job.as_mut().filter(|j| matches!(j.kind, Kind::Dap)) {
                self.debug
                    .set(job, &b.path, &b.points.iter().copied().collect::<Vec<_>>())?
            }
        }
        Ok(())
    }
    pub fn jump_breakpoint(&mut self, forward: bool) -> io::Result<()> {
        let Some(b) = self.tabs.get(self.tab) else {
            return Ok(());
        };
        let here = (self.tab, b.y);
        let mut points = self
            .tabs
            .iter()
            .enumerate()
            .flat_map(|(i, b)| b.points.iter().map(move |&row| (i, row)));
        let target = if forward {
            points.clone().find(|&p| p > here).or_else(|| points.next())
        } else {
            points
                .clone()
                .rfind(|&p| p < here)
                .or_else(|| points.next_back())
        };
        let Some((tab, row)) = target else {
            return Err(io::Error::other("Нет точек останова · F9 или Space d b"));
        };
        self.open(&self.tabs[tab].path.clone())?;
        self.tabs[self.tab].go(row, 0);
        Ok(())
    }
    pub fn debug_step(&mut self, command: &str) -> io::Result<()> {
        let Some(job) = self.job.as_mut().filter(|j| matches!(j.kind, Kind::Dap)) else {
            return Err(io::Error::other("Запустите отладку · F5 или Space d d"));
        };
        self.debug.step(job, command)?;
        if self.debug.paused {
            self.show_pause()?;
        }
        Ok(())
    }
    fn show_pause(&mut self) -> io::Result<()> {
        if let Some((path, line)) = self.debug.pause().location.clone()
            && path.is_file()
        {
            self.open(&path)?;
            self.tabs[self.tab].go(line, 0);
        }
        self.panel(Panel::Debug, false);
        Ok(())
    }
    fn poll_open_files(&mut self) -> bool {
        // The replacement preview must keep its original snapshot until confirmation.
        if self.last_disk_poll.elapsed() < std::time::Duration::from_millis(500)
            || self
                .prompt
                .as_ref()
                .is_some_and(|p| matches!(p.ask, Ask::Replace(_)))
        {
            return false;
        }
        self.last_disk_poll = std::time::Instant::now();
        let mut changed = false;
        for (i, b) in self.tabs.iter_mut().enumerate() {
            if b.poll_disk() {
                changed = true;
                if i == self.tab {
                    self.editor_drag = None;
                    self.last_editor_click = None;
                    self.completion = None;
                    if self.focus == Focus::Editor
                        && self.view == View::File
                        && b.disk_warning().is_some()
                    {
                        self.message.clear();
                    }
                }
            }
        }
        self.git.status_pending |= changed;
        changed
    }

    pub fn tick(&mut self) -> io::Result<bool> {
        let mut changed = self.poll_shell();
        changed |= self.poll_docker();
        changed |= self.poll_open_files();
        changed |= self.poll_git()?;
        changed |= self.poll_blame()?;
        changed |= self.poll_repositories();
        changed |= self.poll_search()?;
        changed |= self.poll_languages();
        changed |= self.poll_ruff()?;
        for _ in 0..256 {
            let Some(job) = self.job.as_mut() else { break };
            if matches!(job.kind, Kind::Dap) && self.debug.timeout() {
                job.stop()
            }
            match job.rx.try_recv() {
                Ok(Msg::Raw(buf)) => self.raw = buf,
                Ok(Msg::Stream(chunk)) => self.log.append(&chunk),
                Ok(Msg::Line(line)) => {
                    if matches!(job.kind, Kind::Build)
                        && let Ok(value) = serde_json::from_str::<Value>(&line)
                    {
                        if value["reason"] == "compiler-artifact"
                            && value["target"]["kind"][0] == "bin"
                            && let Some(p) = value["executable"].as_str()
                        {
                            self.exe = Some(p.into())
                        }
                    } else {
                        self.log.push(&line)
                    }
                }
                Ok(Msg::Error(s)) => {
                    self.log.push(&s);
                    job.stop()
                }
                Ok(Msg::Packet(p)) => {
                    let trace = p["command"] == "stackTrace" && !self.debug.in_history();
                    let points = if p["event"] == "initialized" {
                        self.tabs
                            .iter()
                            .filter(|b| !b.points.is_empty())
                            .map(|b| (b.path.clone(), b.points.iter().copied().collect()))
                            .collect()
                    } else {
                        Default::default()
                    };
                    self.debug.receive(job, p, &points, &mut self.log)?;
                    if trace && self.debug.paused {
                        self.show_pause()?;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    let Some(code) = job.finished()? else { break };
                    let mut job = self.job.take().unwrap();
                    match job.kind {
                        Kind::CBuild(debug) if code == 0 && !job.cancelled => {
                            let dir = job.build_dir.take().unwrap();
                            self.run_c(dir, debug)?;
                        }
                        Kind::Format => self.finish_format_c(code, job.cancelled)?,
                        Kind::TestSelection => {
                            if let Err(e) = self.finish_test_selection(code, job.cancelled) {
                                self.log.push(&e.to_string());
                                return Err(e);
                            }
                        }
                        Kind::Dap
                            if !job.cancelled && code != 0 && self.debug.fallback.is_some() =>
                        {
                            let path = self.debug.fallback.take().unwrap();
                            self.log
                                .push("debugpy недоступен · отладка через Python bdb");
                            self.job = Some(self.debug.local_python(
                                &self.tree.root,
                                &path,
                                &self.settings,
                            )?);
                        }
                        Kind::Metadata(debug) if code == 0 => {
                            self.bins = runner::binaries(&self.raw)?;
                            self.raw = vec![];
                            match self.bins.len() {
                                0 => self.log.push("Нет исполняемых целей Cargo"),
                                1 => self.cargo(0, debug)?,
                                _ => self.ask(
                                    Ask::Binary(debug),
                                    "Cargo",
                                    self.bins
                                        .iter()
                                        .map(|(p, b)| format!("{p} / {b}"))
                                        .collect(),
                                ),
                            }
                        }
                        Kind::Build if code == 0 => {
                            let path = self.exe.take().ok_or_else(|| {
                                io::Error::other("Cargo не вернул путь к программе")
                            })?;
                            self.log.push(&format!("Debug {}", path.display()));
                            self.job = Some(self.debug.start(
                                &self.cargo_dir,
                                &path,
                                false,
                                &self.settings,
                            )?);
                        }
                        _ => {
                            self.debug = Debugger::default();
                            if self.focus == Focus::Panel && self.panel == Some(Panel::Debug) {
                                self.editor_focus();
                            }
                            self.log
                                .push(&format!("Process finished with exit code {code}"));
                        }
                    }
                    return Ok(true);
                }
            }
            changed = true
        }
        Ok(changed)
    }
}
