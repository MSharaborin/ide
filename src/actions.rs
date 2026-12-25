use super::*;
use Key::*;
use git::Action;
use git::operations::{Step, Target};

impl App {
    pub fn close(&mut self, all: bool, force: bool) {
        if !all && self.view != View::File {
            self.close_review();
            return;
        }
        if !force
            && ((all && self.tabs.iter().any(Buffer::dirty))
                || self.tabs.get(self.tab).is_some_and(Buffer::dirty))
        {
            self.ask(
                Ask::Quit(all),
                if all {
                    "Есть правки. s сохранить всё и выйти · y выйти без сохранения · Esc отмена"
                } else {
                    "Есть правки. Закрыть без сохранения? [y/N]"
                },
                vec![],
            );
            return;
        }
        if all || self.tabs.is_empty() {
            if let Err(e) = self.check_git_idle() {
                self.message = e.to_string();
                return;
            }
            if !self.confirm_shell(shell::Action::Quit) {
                self.exit = true;
            }
            return;
        }
        self.tabs.remove(self.tab);
        self.tab = self.tab.min(self.tabs.len().saturating_sub(1));
        self.editor_focus()
    }
    fn request_close_others(&mut self) -> io::Result<()> {
        if self.view == View::File && self.tabs.is_empty() {
            return Ok(());
        }
        let dirty = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, b)| (self.view != View::File || *i != self.tab) && b.dirty())
            .count();
        if dirty == 0 {
            return self.close_others(false);
        }
        self.ask(
            Ask::CloseOthers(self.view, self.tabs.get(self.tab).map(|b| b.path.clone())),
            &format!("Правки в {dirty} · s сохранить · y отбросить · Esc отмена"),
            vec![],
        );
        Ok(())
    }

    fn close_others(&mut self, save: bool) -> io::Result<()> {
        let keep = (self.view == View::File).then_some(self.tab);
        if save {
            for i in 0..self.tabs.len() {
                if Some(i) != keep {
                    self.save_buffer(i)?;
                }
            }
        }
        if let Some(i) = keep {
            self.tabs.swap(0, i);
        }
        self.tabs.truncate(usize::from(keep.is_some()));
        self.tab = 0;

        // A pending Git read must not reopen a tab we just closed.
        self.restoring = Default::default();
        let job = self.git.job.as_ref().map(|j| j.kind);
        if self.view != View::Commit {
            self.blame.card = None;
        }
        if self.view != View::Diff {
            self.git.diff = None;
            self.git.pending = None;
            self.git.refresh_diff = false;
            if matches!(job, Some(runner::Kind::Diff)) {
                self.git.job = None;
            }
        }
        if self.view != View::History {
            self.git.history = None;
            if matches!(
                job,
                Some(runner::Kind::History(_) | runner::Kind::Files(false))
            ) {
                self.git.job = None;
            }
        }
        if self.view != View::Compare {
            self.git.compare = None;
            if matches!(
                job,
                Some(runner::Kind::Compare(_) | runner::Kind::Files(true))
            ) {
                self.git.job = None;
                self.git.comparing = None;
            }
        }
        self.editor_focus();
        Ok(())
    }

    fn save(&mut self) -> io::Result<()> {
        if !self.tabs.is_empty() {
            self.save_buffer(self.tab)?;
            self.message = format!("Сохранено · {}", self.tabs[self.tab].path.display());
            self.git.status_pending = true;
        }
        Ok(())
    }
    fn command(&mut self, s: &str) -> io::Result<()> {
        if s == "fmt" {
            return self.format_c();
        }
        if s == "docker" {
            return self.open_docker();
        }
        if matches!(s, "lsp" | "lsp-restart") {
            if s == "lsp-restart" {
                self.reset_servers(true, true, true);
                self.message = "Перезапуск LSP".into();
            } else {
                self.message = self.language_status();
            }
            return Ok(());
        }
        if s == "term" {
            return self.open_shell(true);
        }
        if s == "term-close" {
            self.confirm_shell(shell::Action::Stop);
            return Ok(());
        }
        if s == "restart" {
            return self.request_restart(false);
        }
        if s == "project" {
            return self.open_project_config();
        }
        if s == "project-share" {
            return self.share_project_config();
        }
        if s == "venv" {
            self.choose_venv();
            return Ok(());
        }
        if let Some(path) = s.strip_prefix("venv ") {
            return self.set_venv(path.trim());
        }
        if self.view != View::File
            && !matches!(
                s,
                "qa" | "qall" | "qa!" | "wa" | "help" | "settings" | "reload" | "layout-reset"
            )
        {
            if matches!(s, "q" | "q!") {
                self.close_review()
            }
            return Ok(());
        }
        match s {
            _ if s.starts_with("s/") => self.substitution(&s[2..])?,
            "%d" => {
                let b = self
                    .tabs
                    .get_mut(self.tab)
                    .ok_or_else(|| io::Error::other("Откройте файл"))?;
                if b.lines.len() > 1 || !b.line().is_empty() {
                    let register = editor::Register::Lines(b.lines.join("\n"));
                    b.replace(0, b.lines.len(), vec![String::new()], (0, 0));
                    self.remember_register(register);
                }
            }
            "w" => self.save()?,
            "wq" => {
                self.save()?;
                self.close(self.tabs.len() <= 1, false);
            }
            "qa" | "qall" => self.close(true, false),
            "qa!" => self.close(true, true),
            "q" | "q!" => {
                if self.tabs.len() <= 1 {
                    self.close(true, s.ends_with('!'))
                } else {
                    self.close(false, s.ends_with('!'))
                }
            }
            "wa" => self.save_all()?,
            "settings" => self.open_settings()?,
            "reload" => self.reload_settings()?,
            "layout-reset" => self.save_layout(None)?,
            "e!" => {
                if let Some(b) = self.tabs.get_mut(self.tab) {
                    *b = Buffer::load(&b.path)?
                }
            }
            "help" => self.open_help(),
            _ => {
                if let Ok(n) = s.parse::<usize>()
                    && let Some(b) = self.tabs.get_mut(self.tab)
                {
                    b.go(n.saturating_sub(1), 0)
                } else {
                    self.message = "Неизвестная команда".into()
                }
            }
        }
        Ok(())
    }
    pub fn find_in_explorer(&mut self) {
        self.focus = Focus::Tree;
        self.tree_visible = true;
        self.ask(Ask::Explorer, "Поиск файла", self.tree.files());
    }

    fn commit_key(&mut self, mut p: Prompt, key: Key) -> io::Result<()> {
        // In the commit editor the cursor is a UTF-8 byte boundary.
        let prev = || {
            p.text[..p.index]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i)
        };
        let next = || p.index + p.text[p.index..].chars().next().map_or(0, char::len_utf8);
        match key {
            Esc | Ctrl('c') => {
                self.git.commit_draft = p.text;
                return Ok(());
            }
            Enter if p.text.trim().is_empty() => {
                self.message = "Введите сообщение коммита".into();
            }
            Enter => {
                if let Err(e) = self.git_action(Action::Commit(p.text.trim().into())) {
                    self.prompt = Some(p);
                    return Err(e);
                }
                self.git.commit_draft = p.text;
                return Ok(());
            }
            Left => p.index = prev(),
            Right => p.index = next(),
            Home => p.index = 0,
            End => p.index = p.text.len(),
            Back => {
                let i = prev();
                p.text.replace_range(i..p.index, "");
                p.index = i;
            }
            Delete => p.text.replace_range(p.index..next(), ""),
            Ctrl('u') => {
                p.text.clear();
                p.index = 0;
            }
            Ch(c) if !c.is_control() => {
                p.text.insert(p.index, c);
                p.index += c.len_utf8();
            }
            Paste(s) => {
                let text = s.replace("\r\n", "\n").replace('\r', "\n");
                p.text.insert_str(p.index, &text);
                p.index += text.len();
            }
            _ => (),
        }
        self.prompt = Some(p);
        Ok(())
    }

    fn prompt_key(&mut self, key: Key) -> io::Result<()> {
        let mut p = self.prompt.take().unwrap();
        if let Ask::GitConfirm(req) = p.ask {
            if matches!(key, Ch('y' | 'Y' | 'д' | 'Д'))
                || matches!(key, Mouse(x,y,0) if y+1==self.size.1 && x>=self.size.0.saturating_sub(14) && x<self.size.0.saturating_sub(7))
            {
                self.confirm_git(*req)?;
            }
            return Ok(());
        }
        if let Ask::Shell(action) = p.ask {
            if matches!(key, Ch('y' | 'Y' | 'д' | 'Д'))
                || matches!(key,Mouse(x,y,0) if y+1==self.size.1 && x>=self.size.0.saturating_sub(14) && x<self.size.0.saturating_sub(7))
            {
                self.finish_shell_action(action)?;
            }
            return Ok(());
        }
        if matches!(p.ask, Ask::Commit) {
            return self.commit_key(p, key);
        }
        if matches!(
            p.ask,
            Ask::Tabs { .. }
                | Ask::Explorer
                | Ask::Repositories(_)
                | Ask::GitTarget(..)
                | Ask::Branches(_)
                | Ask::CommitBranches
        ) {
            let (left, width, first, rows) = p.picker_layout(self);
            let explorer = matches!(p.ask, Ask::Explorer);
            let choice = match key {
                Esc | Ctrl('c') | DoubleShift => {
                    if let Ask::Tabs { was_insert } = p.ask {
                        self.insert = was_insert;
                    }
                    return Ok(());
                }
                Right if explorer => Some(p.index),
                Enter => Some(p.index),
                Mouse(x, y, 0)
                    if (left..left + width).contains(&x) && (3..3 + rows).contains(&y) =>
                {
                    Some(first + y - 3)
                }
                _ => None,
            };
            if let Some(choice) = choice {
                let Some((index, name)) = p.filtered().nth(choice) else {
                    self.prompt = Some(p);
                    return Ok(());
                };
                if matches!(p.ask, Ask::CommitBranches) {
                    // This is a read-only list, never a request to switch branches.
                    self.message = name.clone();
                } else if let Ask::Branches(branches) = &p.ask {
                    self.git_action(branches[index].switch_action(branches)?)?;
                } else if let Ask::GitTarget(target, names) = &p.ask {
                    self.select_git_target(*target, &names[index])?;
                } else if let Ask::Repositories(picker) = &p.ask {
                    self.switch_repository(&picker.repos[index])?;
                } else if explorer {
                    let path = self.tree.root.join(name);
                    self.tree.reveal(&path)?;
                    if key == Right {
                        self.view = View::File;
                        self.focus = Focus::Tree;
                    } else {
                        self.open(&path)?;
                    }
                } else {
                    self.select_view(index);
                }
                return Ok(());
            }
            let last = || p.matches().count().saturating_sub(1);
            match key {
                Ctrl('u') => {
                    p.text.clear();
                    p.index = 0;
                }
                Home => p.index = 0,
                End => p.index = last(),
                PgUp => p.index = p.index.saturating_sub(rows),
                PgDn => p.index = (p.index + rows).min(last()),
                Mouse(_, _, 64) | BackTab => p.index = p.index.saturating_sub(1),
                Mouse(_, _, 65) => p.index = (p.index + 1).min(last()),
                _ => (),
            }
        }
        if matches!(p.ask, Ask::Origin)
            && (matches!(key, Esc | Ctrl('c')) || (key == Enter && p.text.trim().is_empty()))
        {
            self.message = "Добавление origin пропущено · i повторить".into();
            return Ok(());
        }
        if key == Esc || key == Ctrl('c') {
            return Ok(());
        }
        if matches!(
            p.ask,
            Ask::OutputSearch | Ask::DockerSearch | Ask::DockerLogSearch
        ) && key == Ctrl('u')
        {
            p.text.clear();
        }
        if matches!(p.ask, Ask::Origin) {
            match key {
                Enter if !git::valid_origin(p.text.trim()) => {
                    p.label = "Нужна ссылка HTTPS/SSH".into();
                    self.prompt = Some(p);
                    return Ok(());
                }
                Ctrl('u') => p.text.clear(),
                _ => (),
            }
            p.label = "Ссылка Git (origin)".into();
        }
        if matches!(p.ask, Ask::Venv)
            && let Mouse(_, y, 0) = key
        {
            let skip = (p.index / 7) * 7;
            let count = p.matches().skip(skip).take(7).count();
            let top = self.size.1.saturating_sub(2 + count);
            if (top..top + count).contains(&y) {
                let choice = p.matches().nth(skip + y - top).unwrap();
                return self.set_venv(choice);
            }
            self.prompt = Some(p);
            return Ok(());
        }
        if matches!(p.ask, Ask::Discard)
            && let Mouse(x, y, button) = key
        {
            let (w, h) = self.size;
            if button != 0 || w < 48 || h < 12 || y + 1 != h || x < w - 14 || x >= w {
                self.prompt = Some(p);
                return Ok(());
            }
            if x < w - 7 {
                self.apply_hunk(true)?;
            }
            return Ok(());
        }
        if let Ask::Replace(plan) = p.ask {
            match key {
                Ch('y' | 'Y' | 'д' | 'Д') => self.apply_substitution(plan)?,
                Ch('n' | 'N' | 'н' | 'Н') => (),
                _ => {
                    p.index = match key {
                        Up | Ctrl('p') => p.index.saturating_sub(1),
                        Down | Ctrl('n') => p.index + 1,
                        PgUp => p.index.saturating_sub(7),
                        PgDn => p.index + 7,
                        _ => p.index,
                    }
                    .min(p.items.len().saturating_sub(1));
                    p.ask = Ask::Replace(plan);
                    self.prompt = Some(p);
                }
            }
            return Ok(());
        }
        if let Ask::CloseOthers(view, path) = p.ask {
            if view != self.view || path.as_ref() != self.tabs.get(self.tab).map(|b| &b.path) {
                self.message = "Активная вкладка изменилась. Закрытие отменено".into();
                return Ok(());
            }
            return match key {
                Ch('s' | 'S') => self.close_others(true),
                Ch('y' | 'Y' | 'д' | 'Д') => self.close_others(false),
                _ => Ok(()),
            };
        }
        if matches!(p.ask, Ask::Quit(true)) && matches!(key, Ch('s' | 'S')) {
            self.save_all()?;
            self.close(true, false);
            return Ok(());
        }
        if matches!(
            p.ask,
            Ask::Delete(_) | Ask::Quit(_) | Ask::Switch(_) | Ask::Discard | Ask::Restart
        ) {
            if matches!(key, Ch('y' | 'Y' | 'д' | 'Д')) {
                match p.ask {
                    Ask::Quit(all) => self.close(all, true),
                    Ask::Restart => self.request_restart(true)?,
                    Ask::Discard => self.apply_hunk(true)?,
                    Ask::Switch(path) => self.switch_project(&path, true)?,
                    Ask::Delete(path) => {
                        if self
                            .tabs
                            .iter()
                            .any(|b| b.path.starts_with(&path) && b.dirty())
                        {
                            return Err(io::Error::other("Сохраните изменения перед удалением"));
                        }
                        if path.is_dir() {
                            fs::remove_dir_all(&path)?
                        } else {
                            fs::remove_file(&path)?
                        }
                        self.reload()?
                    }
                    _ => (),
                }
            }
            return Ok(());
        }
        match key {
            Enter => {
                let selected = p.matches().nth(p.index).cloned();
                let text = p.text.trim();
                match p.ask {
                    Ask::Command => self.command(text)?,
                    Ask::Squash(squash) => self.squash_message(squash, text)?,
                    Ask::OutputSearch => self.log.search_output(&p.text)?,
                    Ask::DockerSearch => self.docker.search(&p.text, false, true)?,
                    Ask::DockerLogSearch => self.docker.log.search_output(&p.text)?,
                    Ask::Origin => self.git_action(Action::AddOrigin(text.into()))?,
                    Ask::Venv => {
                        let choice =
                            if text == "auto" || text.starts_with('~') || text.starts_with("../") {
                                text
                            } else {
                                selected.as_deref().unwrap_or(text)
                            };
                        self.set_venv(choice)?;
                    }
                    Ask::Find => {
                        if let Some(name) = selected {
                            self.open(&self.tree.root.join(name))?
                        }
                    }
                    Ask::Binary(debug) => {
                        if let Some(name) = selected {
                            self.cargo(p.items.iter().position(|v| *v == name).unwrap(), debug)?
                        }
                    }
                    Ask::New(dir, is_dir) => {
                        let path = explorer::child(&dir, text)?;
                        if is_dir {
                            fs::create_dir(&path)?
                        } else {
                            fs::File::create_new(&path)?;
                            self.git.status_pending = true;
                        }
                        self.tree.open.insert(dir);
                        self.tree.refresh()?;
                        self.tree.select(&path);
                        if !is_dir {
                            self.open(&path)?
                        }
                    }
                    Ask::Rename(path) => {
                        let new = explorer::child(path.parent().unwrap(), text)?;
                        fs::rename(&path, &new)?;
                        self.git.status_pending = true;
                        for b in &mut self.tabs {
                            if let Ok(tail) = b.path.strip_prefix(&path) {
                                b.rename(if tail.as_os_str().is_empty() {
                                    new.clone()
                                } else {
                                    new.join(tail)
                                })
                            }
                        }
                        self.tree.refresh()?;
                        self.tree.select(&new)
                    }
                    Ask::Branch if !text.is_empty() => {
                        self.git_action(Action::Create(text.into()))?
                    }
                    _ => (),
                }
                return Ok(());
            }
            Back => {
                p.text.pop();
                p.index = 0
            }
            Ch(c) if !c.is_control() => {
                p.text.push(c);
                p.index = 0
            }
            Paste(s) => {
                p.text.push_str(&s.replace(['\r', '\n'], " "));
                p.index = 0
            }
            Up | Ctrl('p') => p.index = p.index.saturating_sub(1),
            Down | Tab | Ctrl('n') => {
                p.index = (p.index + 1).min(p.matches().count().saturating_sub(1))
            }
            _ => (),
        }
        self.prompt = Some(p);
        Ok(())
    }
    fn prefix_key(&mut self, key: Key) -> io::Result<()> {
        let Ch(c) = key else {
            self.prefix.clear();
            return Ok(());
        };
        if self.docker_focused() && self.prefix == "g" {
            self.prefix.clear();
            if c == 'g' {
                if self.docker.logs_focused {
                    if !self.docker.log.lines.is_empty() {
                        self.docker.log.output.move_to((0, 0));
                    }
                } else {
                    self.docker.select(0);
                }
            }
            return Ok(());
        }
        if self.output_focused() && self.prefix == "g" {
            self.prefix.clear();
            if c == 'g' {
                self.log.output.move_to((0, 0));
            }
            return Ok(());
        }
        if self.focus == Focus::Panel && self.panel == Some(Panel::Git) && self.prefix == "g" {
            self.prefix.clear();
            if c == 'g' {
                self.git.changes.index = 0;
            }
            return Ok(());
        }
        self.prefix.push(c);
        match self.prefix.as_str() {
            " f" | " r" | " d" | " g" | " p" => return Ok(()),
            "gc" if self.tabs.get(self.tab).is_some_and(|b| b.anchor.is_none()) => return Ok(()),
            _ => (),
        }
        let seq = std::mem::take(&mut self.prefix);
        if self.view != View::File && matches!(seq.as_str(), " w" | " db" | " rr" | " dd" | " fs") {
            return Ok(());
        }
        match seq.as_str() {
            " o" => self.open_menu(),
            " pv" => self.choose_venv(),
            " ps" => self.toggle_source(false)?,
            " pt" => self.toggle_test_root()?,
            " pr" => self.toggle_source(true)?,
            "gd" if self.view == View::File => self.go_definition()?,
            "[d" | "]d" if self.view == View::File => self.next_diagnostic(seq.starts_with(']')),
            "[b" | "]b" if self.view == View::File => self.jump_breakpoint(seq.starts_with(']'))?,
            "[f" | "]f" | "[c" | "]c" if self.view == View::File => {
                if let Some(b) = self.tabs.get_mut(self.tab) {
                    if let Some((y, x)) = b.analysis().jump(b.y, c == 'f', seq.starts_with(']')) {
                        b.go(y, x);
                        if c == 'c' {
                            self.center_editor_cursor();
                        }
                    } else {
                        self.message = "Нет подходящего объявления в этом направлении".into();
                    }
                }
            }
            "iw" if self.view == View::File => self.tabs[self.tab].select_word(),
            "gcc" | "gc" if self.view == View::File => self.tabs[self.tab].toggle_comment()?,
            "<<" | ">>" if self.view == View::File => {
                self.tabs[self.tab].indent(self.settings.tab_size(), c == '<')
            }
            " z" => self.begin_resize(None),
            " ," => self.open_settings()?,
            " e" => {
                self.view = View::File;
                if self.focus == Focus::Tree && !self.tabs.is_empty() {
                    self.tree_visible = false;
                    self.editor_focus()
                } else {
                    self.tree_visible = true;
                    self.focus = Focus::Tree
                }
            }
            " ff" => self.ask(Ask::Find, "Файл", self.tree.files()),
            " ft" => self.find_tab(),
            " fg" => self.begin_search(true),
            " fs" => self.begin_search(false),
            " w" => self.save()?,
            " q" => self.close(false, false),
            " Q" => self.request_close_others()?,
            " rr" => self.launch(false)?,
            " ro" => {
                if self.output_focused() {
                    self.editor_focus();
                } else {
                    self.panel(Panel::Output, true);
                }
            }
            " ra" => self.run_tests(test_run::Scope::All)?,
            " rf" => self.run_tests(test_run::Scope::File)?,
            " rt" => self.run_tests(test_run::Scope::Cursor)?,
            " rl" => self.run_tests(test_run::Scope::Last)?,
            " rs" | " ds" => self.stop()?,
            " dd" => self.launch(true)?,
            " db" => self.breakpoint()?,
            " dc" => self.debug_step("continue")?,
            " dC" => self.debug_step("reverseContinue")?,
            " dn" => self.debug_step("next")?,
            " dp" => self.debug_step("stepBack")?,
            " di" => self.debug_step("stepIn")?,
            " do" => self.debug_step("stepOut")?,
            " dl" => self.debug_step("live")?,
            " gg" => self.git_action(Action::Status)?,
            " gb" if self.view == View::File => self.toggle_blame()?,
            " gB" if self.view == View::File && self.focus == Focus::Editor => {
                self.line_commit()?
            }
            " gd" => self.git_targets(Target::Compare)?,
            " gx" => self.compare(None, false)?,
            " gm" => self.git_targets(Target::Merge)?,
            " gM" => self.git_targets(Target::Rebase)?,
            " g1" | " g2" | " g3" => self.conflict_key(c)?,
            "[x" | "]x" => self.conflict_key(if seq.starts_with('[') { '[' } else { ']' })?,
            " gr" => self.pick_repository()?,
            " gt" => self.toggle_git_highlight()?,
            " gi" => self.git_action(Action::Init)?,
            " gh" => self.git_action(Action::History(0))?,
            "gt" | "gT" => self.cycle_view(c == 'T'),
            " gc" => self.begin_commit()?,
            " gf" => self.git_action(Action::Fetch)?,
            " gp" => self.git_action(Action::Pull)?,
            " gP" => self.git_action(Action::Push)?,
            " h" => self.open_help(),
            " D" => {
                if self.docker_focused() {
                    self.editor_focus();
                } else {
                    self.open_docker()?;
                }
            }
            " t" => self.open_shell(true)?,
            " T" => {
                self.confirm_shell(shell::Action::Stop);
            }
            "dd" | "de" | "dh" | "dj" | "dk" | "dl" | "yy" | "gg" => {
                if self.view != View::File || self.focus != Focus::Editor || self.tabs.is_empty() {
                    return Ok(());
                }
                let b = &mut self.tabs[self.tab];
                match seq.as_str() {
                    "gg" => b.go(0, 0),
                    "dd" => {
                        let cut = b.take_selection(true);
                        self.remember_register(cut);
                    }
                    "dh" | "dl" => {
                        if let Some(ch) = b.erase_char(c == 'h') {
                            self.remember_register(editor::Register::Text(ch.to_string()));
                        }
                    }
                    "dj" | "dk" => {
                        if let Some(line) = b.cut_neighbor(c == 'j') {
                            self.remember_register(line);
                        }
                    }
                    "de" => {
                        let (y, x) = b.word_end_position();
                        if y > b.y || b.x < b.len() {
                            b.anchor = Some(Selection::Text(y, x));
                            let cut = b.take_selection(true);
                            self.remember_register(cut);
                        }
                    }
                    _ => {
                        let register = b.take_selection(false);
                        self.copy_register(register);
                    }
                }
            }
            _ => self.message = "Space h · список команд".into(),
        }
        Ok(())
    }

    fn copy_mouse_selection(&mut self) {
        // Auto-copy still updates both clipboards. Visual P uses the source
        // from before the mouse selected the replacement target.
        self.refresh_register();
        self.before_mouse_copy = self.register.take();
        self.copy_register(self.tabs[self.tab].selected_register());
    }

    fn paste_editor(&mut self, below: bool) {
        self.refresh_register();
        if below
            && self.editor_selection()
            && let Some(source) = self.before_mouse_copy.take()
        {
            self.register = Some(source);
        }
        if let Some(source) = &self.register {
            self.tabs[self.tab].paste(source, below);
        } else {
            self.message = "Буфер IDE пуст · ⌘V для вставки из macOS".into();
        }
    }

    pub fn handle(&mut self, key: Key) -> io::Result<()> {
        self.blame.cancel_request();
        if !matches!(key, Mouse(_, _, 32)) {
            self.drag_scroll = None;
        }
        // A late Git response must not steal focus after the user starts working.
        self.restoring.active = None;
        if self.before_mouse_copy.is_some() && !self.editor_selection() {
            self.before_mouse_copy = None;
        }
        let last_click = self.last_editor_click.take();
        if std::mem::take(&mut self.scrollbar_drag)
            && let Mouse(_, y, 32) | Release(_, y) = key
        {
            self.scrollbar_drag = matches!(key, Mouse(..));
            self.seek_scrollbar(y);
            return Ok(());
        }
        if self.dragging_log() && self.log_mouse(&key)? {
            return Ok(());
        }
        if let Some(start) = self.editor_drag.take()
            && let Mouse(x, y, 32 | 64 | 65) | Release(x, y) = key
        {
            let (side, bottom) = self.layout();
            let (w, h) = self.size;
            let code = self.code_start(side);
            if w >= 48
                && h >= 12
                && self.view == View::File
                && let Some(b) = self.tabs.get_mut(self.tab)
            {
                let columns = (b.wrap.width == 0).then_some(code..w);
                let (dx, dy) = drag_scroll::motion(&mut self.drag_scroll, &key, 2..bottom, columns);
                let top = b.screen_top();
                let old = (b.left, top);
                let last = b.screen_len().saturating_sub(bottom - 2);
                b.set_screen_top(top.saturating_add_signed(dy).min(last.max(top)));
                let visual = (b.screen_top() + y.clamp(2, bottom - 1) - 2).min(b.screen_len() - 1);
                let part = b.wrap.part(visual);
                let row = part.row;
                if dx != 0 {
                    let limit = terminal::columns(&b.lines[row]).saturating_sub(w - code - 1);
                    b.left = b.left.saturating_add_signed(dx).min(limit);
                }
                if (dx, dy) != (0, 0) && old == (b.left, b.screen_top()) {
                    self.drag_scroll = None;
                }
                b.click(row, b.left + part.column(x.min(w - 1).saturating_sub(code)));
                b.anchor = ((b.y, b.x) != start).then_some(Selection::Text(start.0, start.1));
                if matches!(key, Mouse(..)) {
                    self.editor_drag = Some(start);
                } else if b.anchor.is_some() {
                    self.copy_mouse_selection();
                } else if b.x < b.len() {
                    self.last_editor_click = Some((start, std::time::Instant::now()));
                }
            }
            return Ok(());
        }
        if !(self.completion.is_some() && matches!(key, Up | Down | Ctrl('p' | 'n')))
            && self.lsp.cancel()
            && key == Esc
        {
            self.message = "Поиск определения отменён".into();
            return Ok(());
        }
        if self.resize.is_some() {
            return self.resize_key(key);
        }
        if self.prompt.is_some() {
            return self.prompt_key(key);
        }
        if self.menu.is_some() {
            return self.menu_key(key);
        }
        if self.search.is_none() {
            if self.panel == Some(Panel::Help)
                && self.focus == Focus::Panel
                && self.prefix.is_empty()
                && self.help.search_key(&key, &mut self.panel_scroll)
            {
                return Ok(());
            }
            if self.shell_mouse(&key)? {
                return Ok(());
            }
            if self.shell_focused() {
                return self.shell_key(key);
            }
        }
        if matches!(key, Function(_) | ShiftFunction(_)) && self.search.is_none() {
            self.prefix.clear();
            self.completion = None;
            return match key {
                Function(5) if self.debug.paused => self.debug_step("continue"),
                Function(5) => self.launch(true),
                ShiftFunction(5) => self.stop(),
                Function(8) => self.debug_step("continue"),
                ShiftFunction(8) => self.debug_step("reverseContinue"),
                Function(9) if self.view == View::File => self.breakpoint(),
                Function(10) => self.debug_step("next"),
                ShiftFunction(10) => self.debug_step("stepBack"),
                Function(11) => self.debug_step("stepIn"),
                ShiftFunction(11) => self.debug_step("stepOut"),
                _ => Ok(()),
            };
        }
        if self.search.is_some() {
            return self.search_key(key);
        }
        if self.prefix == "r" {
            self.prefix.clear();
            if let Ch(c) = key
                && self.focus == Focus::Editor
                && self.view == View::File
                && let Some(b) = self.tabs.get_mut(self.tab)
            {
                b.replace_char(c);
                return Ok(());
            }
            if matches!(key, Esc | Ctrl('c')) {
                return Ok(());
            }
        }
        if key == DoubleShift {
            self.find_tab();
            return Ok(());
        }
        if self.completion_key(&key) {
            return Ok(());
        }
        if self.docker_focused() && self.prefix.is_empty() && self.docker_key(&key)? {
            return Ok(());
        }
        if self.output_focused() && self.prefix.is_empty() && self.output_key(&key)? {
            return Ok(());
        }
        if self.focus == Focus::Editor
            && self.view == View::File
            && self.prefix.is_empty()
            && let Some(b) = self.tabs.get_mut(self.tab)
        {
            match key {
                ShiftEnter => {
                    b.split_line(self.insert);
                    return Ok(());
                }
                Ch('r') if !self.insert => {
                    self.prefix.push('r');
                    return Ok(());
                }
                Ch('~') if !self.insert => {
                    b.toggle_case();
                    return Ok(());
                }
                Ch(c)
                    if !self.insert
                        && self.settings.0["surround_selection"] != false
                        && b.surround_selection(c) =>
                {
                    return Ok(());
                }
                Ctrl('/') => return b.toggle_comment(),
                Ch('J' | 'K') if !self.insert => {
                    b.move_rows(key == Ch('J'));
                    return Ok(());
                }
                BackTab if self.insert => {
                    b.back_tab(self.settings.tab_size());
                    return Ok(());
                }
                Tab | BackTab if !self.insert => {
                    b.indent(self.settings.tab_size(), key == BackTab);
                    return Ok(());
                }
                ShiftUp | ShiftDown => {
                    self.insert = false;
                    b.anchor.get_or_insert(Selection::Lines(b.y));
                    b.shift(if key == ShiftUp { -1 } else { 1 });
                    return Ok(());
                }
                Ch(c @ ('v' | 'V')) if !self.insert => {
                    b.anchor = match (c, b.anchor) {
                        ('v', Some(Selection::Text(..))) | ('V', Some(Selection::Lines(_))) => None,
                        ('v', Some(Selection::Lines(y))) => Some(Selection::Text(y, 0)),
                        ('V', Some(Selection::Text(y, _))) => Some(Selection::Lines(y)),
                        ('v', _) => Some(Selection::Text(b.y, b.x)),
                        _ => Some(Selection::Lines(b.y)),
                    };
                    return Ok(());
                }
                Ch('i') if b.anchor.is_some() => {
                    self.prefix.push('i');
                    return Ok(());
                }
                Ctrl('f') if b.anchor.is_some() && b.selected_rows().count() == 1 => {
                    let (editor::Register::Text(text) | editor::Register::Lines(text)) =
                        b.selected_register();
                    self.begin_search(false);
                    return self.search_key(Paste(text));
                }
                Ch('y') | Ctrl('c') if b.anchor.is_some() => {
                    let register = b.take_selection(false);
                    self.copy_register(register);
                    return Ok(());
                }
                Ch('d' | 'x') | Delete if b.anchor.is_some() => {
                    let cut = b.take_selection(true);
                    self.remember_register(cut);
                    return Ok(());
                }
                Paste(text) if !self.insert => {
                    if !text.is_empty() {
                        if b.anchor.is_some() {
                            b.replace_at_cursor(&text);
                        } else {
                            b.insert(&text);
                        }
                    }
                    return Ok(());
                }
                Ch('p' | 'P') if !self.insert => {
                    self.paste_editor(key == Ch('P'));
                    return Ok(());
                }
                Ch(c @ ('<' | '>')) if !self.insert && b.anchor.is_some() => {
                    b.indent(self.settings.tab_size(), c == '<');
                    return Ok(());
                }
                Esc if b.anchor.is_some() => {
                    b.anchor = None;
                    return Ok(());
                }
                PgUp | PgDn => {
                    let height = self.layout().1.saturating_sub(2).max(1);
                    self.tabs[self.tab].page(height, key == PgDn);
                    return Ok(());
                }
                Up
                | Down
                | Left
                | Right
                | Home
                | End
                | Ch('h' | 'j' | 'k' | 'l' | 'g' | 'G' | '0' | '$' | 'w' | 'e' | 'b' | '[' | ']')
                | Ctrl('s') => (),
                _ => b.anchor = None,
            }
        }
        if !self.insert && self.prefix.is_empty() {
            match key {
                Ch('E') => {
                    if self.focus == Focus::Tree {
                        self.editor_focus();
                    } else {
                        self.tree_visible = true;
                        self.focus = Focus::Tree;
                        if self.view == View::File
                            && let Some(b) = self.tabs.get(self.tab)
                        {
                            self.tree.reveal(&b.path)?;
                        }
                    }
                    return Ok(());
                }
                Ch('H' | 'L') => {
                    self.cycle_view(key == Ch('H'));
                    return Ok(());
                }
                _ => (),
            }
        }
        if self.view != View::File
            && self.focus == Focus::Editor
            && self.prefix.is_empty()
            && !matches!(key, Mouse(..) | Ctrl('q') | Ch(' ' | ':' | 'g') | Tab)
            && self.panel.is_none()
        {
            return self.review_key(key);
        }
        if self.focus == Focus::Tree && self.prefix.is_empty() && matches!(key, Ch('/') | Ctrl('f'))
        {
            self.find_in_explorer();
            return Ok(());
        }
        if self.view != View::File && matches!(key, Ctrl('s' | 'f')) {
            return Ok(());
        }
        if key == Ctrl('f') {
            self.begin_search(false);
            return Ok(());
        }
        if let Mouse(x, y, button) = key {
            if button == 0 {
                self.log_mouse(&key)?;
            }
            self.mouse(x, y, button)?;
            if let Some((pos, time)) = last_click
                && self.editor_drag == Some(pos)
                && time.elapsed() <= std::time::Duration::from_millis(400)
            {
                self.editor_drag = None;
                self.tabs[self.tab].select_word();
                self.copy_mouse_selection();
            }
            return Ok(());
        }
        if key == Ctrl('q') {
            self.close(true, false);
            return Ok(());
        }
        if key == Ctrl('s') {
            return self.save();
        }
        if self.focus == Focus::Tree && self.prefix.is_empty() {
            if key == Ctrl('c') {
                return self.tree_key(key);
            }
            if key == Esc && !self.tree.marked.is_empty() {
                self.tree.marked.clear();
                return Ok(());
            }
        }
        if key == Esc || key == Ctrl('c') {
            if self.insert {
                self.insert = false
            } else if !self.prefix.is_empty() {
                self.prefix.clear()
            } else if self.focus == Focus::Panel || self.panel.is_some() {
                self.close_panel()
            } else {
                if self.focus == Focus::Editor
                    && let Some(b) = self.tabs.get_mut(self.tab)
                {
                    b.query = None;
                }
                self.editor_focus()
            }
            return Ok(());
        }
        if !self.insert {
            if !self.prefix.is_empty() {
                return self.prefix_key(key);
            }
            match key {
                Ch(' ') => {
                    self.prefix.push(' ');
                    return Ok(());
                }
                Ch(':') => {
                    self.ask(Ask::Command, ":", vec![]);
                    return Ok(());
                }
                Ch('g') if self.view != View::File && self.focus == Focus::Editor => {
                    self.prefix.push('g');
                    return Ok(());
                }
                Tab if self.view == View::Compare && self.panel.is_none() => {
                    return self.review_key(key);
                }
                Tab if self.view != View::File && self.panel.is_none() => {
                    self.cycle_view(false);
                    return Ok(());
                }
                Tab | Ctrl('w') => {
                    self.focus = match self.focus {
                        Focus::Panel if self.view != View::File => Focus::Editor,
                        Focus::Tree if !self.tabs.is_empty() || self.view != View::File => {
                            Focus::Editor
                        }
                        Focus::Editor | Focus::Tree if self.panel.is_some() => Focus::Panel,
                        _ => {
                            self.tree_visible = true;
                            Focus::Tree
                        }
                    };
                    return Ok(());
                }
                PgUp | PgDn
                    if self.panel.is_some()
                        && !(self.panel == Some(Panel::Git) && self.focus == Focus::Panel) =>
                {
                    let step = if self.panel == Some(Panel::Help) {
                        self.size.1.saturating_sub(self.layout().1 + 5).max(1) as isize
                    } else {
                        6
                    };
                    self.scroll(if key == PgUp { step } else { -step });
                    return Ok(());
                }
                _ => (),
            }
        }
        match self.focus {
            Focus::Tree => self.tree_key(key)?,
            Focus::Editor if self.view != View::File => self.review_key(key)?,
            Focus::Editor if !self.insert && matches!(key, Ctrl('o' | 'i' | 'l')) => {
                self.jump_history(key != Ctrl('o'))?
            }
            Focus::Editor => self.edit(key),
            Focus::Panel => self.panel_key(key)?,
        }
        Ok(())
    }
    fn tree_key(&mut self, key: Key) -> io::Result<()> {
        let row = self.tree.rows.get(self.tree.index).map(|r| r.0.clone());
        match key {
            Ch('S') => self.toggle_source(false)?,
            Ch('T') => self.toggle_test_root()?,
            Ch('v') => self.tree.mark()?,
            Ch('y') | Ctrl('c') => {
                self.tree.copy()?;
                self.message = format!(
                    "Файлов в буфере: {} · p вставить · P в корень",
                    self.tree.clipboard.len()
                )
            }
            Ch('p' | 'P') | Ctrl('v') => {
                let count = self.tree.paste(key == Ch('P'))?;
                self.message = format!("Скопировано файлов: {count}");
                self.git.status_pending = true;
            }
            Ch('j') | Down => {
                self.tree.index = (self.tree.index + 1).min(self.tree.rows.len().saturating_sub(1))
            }
            Ch('k') | Up => self.tree.index = self.tree.index.saturating_sub(1),
            Ch('l') | Right | Enter => {
                if let Some(path) = self.tree.toggle()? {
                    self.open(&path)?
                }
            }
            Ch('h') | Left => {
                if let Some(p) = row {
                    if self.tree.open.remove(&p) {
                        self.tree.refresh()?
                    } else if let Some(parent) = p.parent() {
                        self.tree.select(parent)
                    }
                }
            }
            Ch(c @ ('a' | 'A')) => {
                let dir = match row {
                    Some(p) if p.is_dir() => p,
                    Some(p) => p.parent().unwrap().into(),
                    _ => self.tree.root.clone(),
                };
                self.ask(
                    Ask::New(dir, c == 'A'),
                    if c == 'A' { "Папка" } else { "Файл" },
                    vec![],
                )
            }
            Ch('r') => {
                if let Some(p) = row {
                    let name = p.file_name().unwrap().to_string_lossy().to_string();
                    self.ask(Ask::Rename(p), "Новое имя", vec![]);
                    self.prompt.as_mut().unwrap().text = name
                }
            }
            Ch('D') => {
                if let Some(p) = row {
                    let label = format!(
                        "Удалить {}{}? [y/N]",
                        p.display(),
                        if p.is_dir() {
                            " со всем содержимым"
                        } else {
                            ""
                        }
                    );
                    self.ask(Ask::Delete(p), &label, vec![])
                }
            }
            Ch('R') => self.reload()?,
            _ => (),
        }
        Ok(())
    }
    fn edit(&mut self, key: Key) {
        let Some(b) = self.tabs.get_mut(self.tab) else {
            return;
        };
        let manual = matches!(key, Ctrl('n' | 'p'));
        let auto_pairs = self.settings.0["auto_pairs"] != false;
        let backwards = key == Ctrl('p');
        let check_path = self.insert && (manual || matches!(key, Ch(_) | Back | Paste(_)));
        let suggest = self.insert
            && (manual || key == Back || matches!(key, Ch(c) if c.is_alphanumeric() || c == '_'));
        let member =
            self.insert && (matches!(key, Ch('.' | ':')) || (b.lang() == "C" && key == Ch('>')));
        let attribute = self.insert
            && b.lang() == "Rust"
            && match key {
                Ch('[' | '(' | ',') => true,
                Ch(' ') => b.line()[..editor::byte(b.line(), b.x)]
                    .trim_end()
                    .ends_with(['(', ',', '[']),
                _ => false,
            };
        match key {
            Left => b.x = b.x.saturating_sub(1),
            Right => b.x = (b.x + 1).min(b.len()),
            Up => b.move_screen(-1),
            Down => b.move_screen(1),
            Home => b.x = 0,
            End => b.x = b.len(),
            Enter if self.insert || matches!(b.lang(), "Python" | "Rust") => {
                b.enter(self.insert, self.settings.tab_size(), auto_pairs);
            }
            _ if self.insert => match key {
                Ch(c) => b.type_char(c, auto_pairs),
                Paste(s) => b.insert(&s),
                Tab => b.insert(&" ".repeat(self.settings.tab_size())),
                Back => b.backspace(auto_pairs),
                Delete => b.erase(false),
                _ => (),
            },
            Ch('i') => self.insert = true,
            Ch('a') => {
                b.x = (b.x + 1).min(b.len());
                self.insert = true
            }
            Ch('A') => {
                b.x = b.len();
                self.insert = true
            }
            Ch('O') => {
                b.open_above();
                self.insert = true
            }
            Ch('o') => {
                b.x = b.len();
                b.newline(self.settings.tab_size(), auto_pairs);
                self.insert = true
            }
            Ch('h') => b.x = b.x.saturating_sub(1),
            Ch('l') => b.x = (b.x + 1).min(b.len()),
            Ch('j') => b.move_screen(1),
            Ch('k') => b.move_screen(-1),
            Ch('w') => b.word(false),
            Ch('e') => b.word_end(),
            Ch('b') => b.word(true),
            Ch('0') => b.x = 0,
            Ch('$') => b.x = b.len(),
            Ch('G') => b.go(b.lines.len() - 1, 0),
            Ch(c @ ('d' | 'y' | 'g' | '<' | '>' | '[' | ']')) => self.prefix.push(c),
            Ch('x') | Delete if b.x < b.len() => b.erase(false),
            Ch('u') => b.undo(),
            Ctrl('r') => b.redo(),
            Ch('/') => return self.begin_search(false),
            Ch(c @ ('n' | 'N')) => {
                if b.find(c == 'N') {
                    return self.center_editor_cursor();
                }
                self.message = "Не найдено".into();
            }
            _ => (),
        }
        if check_path && let Some(path) = completion::path_context(b) {
            self.completion = completion::Completion::files(b, path);
        } else if suggest || member || attribute {
            if suggest || member {
                self.lsp.complete(b, &self.settings, manual, backwards);
            }
            if suggest || matches!(b.lang(), "Rust" | "C" | "Go") {
                self.completion =
                    completion::Completion::refresh(b, manual, self.completion.take(), auto_pairs);
            }
        }
        if backwards && let Some(menu) = &mut self.completion {
            menu.selected = menu.items.len() - 1;
        }
    }
    pub fn scroll(&mut self, n: isize) {
        if self.panel == Some(Panel::Terminal) {
            if let Some(sh) = &mut self.shell {
                sh.scroll(n);
            }
            return;
        }
        if self.panel == Some(Panel::Output) {
            self.log.output.resume();
        }
        let log = match self.panel {
            Some(Panel::Git) => &mut self.git.log,
            Some(Panel::Docker) => {
                self.docker.log.output.resume();
                &mut self.docker.log
            }
            Some(Panel::Debug) if !self.debug.paused => &mut self.log,
            Some(Panel::Help | Panel::Debug) => {
                self.panel_scroll = self.panel_scroll.saturating_add_signed(-n);
                return;
            }
            _ => &mut self.log,
        };
        log.scroll = log
            .scroll
            .saturating_add_signed(n)
            .min(log.screen_len().saturating_sub(1));
    }
    fn panel_key(&mut self, key: Key) -> io::Result<()> {
        if self.panel != Some(Panel::Git) {
            match key {
                Left if self.panel == Some(Panel::Help) => self.help_topic(false),
                Right if self.panel == Some(Panel::Help) => self.help_topic(true),
                Home if self.panel == Some(Panel::Help) => self.panel_scroll = 0,
                End if self.panel == Some(Panel::Help) => self.panel_scroll = usize::MAX,
                Up | Ch('k') => self.scroll(1),
                Down | Ch('j') => self.scroll(-1),
                _ => (),
            }
            return Ok(());
        }
        use git::Group;
        match key {
            Up | Ch('k') => self.git.changes.step(-1),
            Down | Ch('j') => self.git.changes.step(1),
            Ch('g') => self.prefix.push('g'),
            Home => self.git.changes.index = 0,
            Ch('G') | End => self.git.changes.index = self.git.changes.rows.len().saturating_sub(1),
            PgUp | PgDn => {
                let page = self.dimension(resize::Divider::Bottom(Panel::Git)) - 1;
                self.git.changes.page(page, key == PgDn);
            }
            Left | Right => self.git.tree_arrow(key == Right),
            Ch('0') => self.git.filter_changes(None),
            Ch('1') => self.git.filter_changes(Some(Group::Staged)),
            Ch('2') => self.git.filter_changes(Some(Group::Unstaged)),
            Ch('3') => self.git.filter_changes(Some(Group::Untracked)),
            Ch('4') => self.git.filter_changes(Some(Group::Conflicts)),
            Ch('x') => self.compare(None, false)?,
            Ch('m') => self.git_targets(Target::Merge)?,
            Ch('M') => self.git_targets(Target::Rebase)?,
            Ch('C') => self.git_step(Step::Continue)?,
            Ch('A') => self.git_step(Step::Abort)?,
            Ch('S') => self.git_step(Step::Skip)?,
            Ch('O' | 'T') => self.choose_conflict_file(key == Ch('O'))?,
            Ch('i') => self.git_action(Action::Init)?,
            Ch('s') => self.git_action(Action::Toggle)?,
            Ch('a') => self.git_action(Action::Stage)?,
            Ch('u') => self.git_action(Action::Unstage)?,
            Ch('h') => self.git_action(Action::History(0))?,
            Enter if self.git.selected().is_none() => self.git.toggle_folder(),
            Enter | Ch('o' | 'd' | 'D')
                if matches!(self.git.selected(), Some((Group::Conflicts, _))) =>
            {
                if matches!(key, Ch('d' | 'D')) {
                    self.inspect_conflict()?;
                } else {
                    self.open_conflict()?
                }
            }
            Ch('d') | Enter => self.git_action(Action::Diff(
                self.git
                    .selected()
                    .is_some_and(|(group, _)| group == Group::Staged),
            ))?,
            Ch('D') => self.git_action(Action::Diff(true))?,
            Ch('c') => self.begin_commit()?,
            Ch('f') => self.git_action(Action::Fetch)?,
            Ch('p') => self.git_action(Action::Pull)?,
            Ch('P') => self.git_action(Action::Push)?,
            Ch('b') => self.git_action(Action::Branches)?,
            Ch('B') => self.ask(Ask::Branch, "Новая ветка", vec![]),
            Ch('R') => self.pick_repository()?,
            Ch('r') => self.git_action(Action::Status)?,
            Ch('o') => {
                if let Some((_, f)) = self.git.selected() {
                    self.edit_git_file(f.path.clone())?
                }
            }
            _ => (),
        }
        Ok(())
    }
}
