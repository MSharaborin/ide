mod emulator;
mod input;
mod panel;
mod pty;
mod selection;

use super::*;
use emulator::Grid;
use pty::Pty;
use selection::Selection;
use std::process::Command;

pub struct Shell {
    pty: Pty,
    grid: Grid,
    selection: Option<Selection>,
}

pub enum Action {
    Stop,
    Quit,
    Restart,
    Switch(PathBuf),
}

impl Shell {
    pub fn poll_fd(&self) -> libc::pollfd {
        self.pty.poll_fd()
    }
    pub fn dragging(&self) -> bool {
        self.selection.is_some()
    }

    fn update(&mut self, w: usize, h: usize) -> io::Result<bool> {
        if self.grid.w != w || self.grid.h != h {
            self.selection = None;
            self.pty.resize(w, h)?;
            self.grid.resize(w, h);
        }
        let mut reply = Vec::new();
        let mut changed = false;
        let mut buf = [0; 8192];
        // Bound the work per UI tick even if a command floods its stdout.
        for _ in 0..8 {
            let n = self.pty.read(&mut buf)?;
            if n == 0 {
                break;
            }
            changed = true;
            self.grid.feed(&buf[..n], &mut reply);
        }
        self.pty.send(&reply)?;
        Ok(changed)
    }
    pub fn scroll(&mut self, delta: isize) {
        self.selection = None;
        self.grid.scroll(delta);
    }
}

impl App {
    fn shell_size(&self) -> (usize, usize) {
        let rows = self.dimension(resize::Divider::Bottom(Panel::Terminal)) - 1;
        (self.size.0.clamp(48, 4096), rows.clamp(1, 1024))
    }
    pub fn auto_shell(&mut self) {
        let config = &self.settings.0["terminal"];
        if config["enabled"] != false
            && config["auto_start"] == true
            && let Err(e) = self.open_shell(false)
        {
            self.message = e.to_string();
        }
    }
    pub fn open_shell(&mut self, focus: bool) -> io::Result<()> {
        if self.shell.is_none() {
            let config = self.settings.section("terminal");
            if config["enabled"] == false {
                return Err(io::Error::other(
                    "Терминал выключен · :settings · terminal.enabled",
                ));
            }
            let root = &self.tree.root;
            let cwd = if config["start_directory"] == "file" {
                self.tabs
                    .get(self.tab)
                    .and_then(|b| b.path.parent())
                    .unwrap_or(root)
            } else {
                root
            };
            let program = config["shell"].as_str().unwrap_or("/bin/zsh");
            let mut cmd = Command::new(program);
            cmd.current_dir(cwd)
                .arg("-i")
                .env("TERM", "xterm-256color")
                .env("SHELL", program)
                .env("PWD", cwd)
                .envs(self.settings.environment(
                    root,
                    config["activate_venv"] != false,
                    config["use_source_roots"] != false,
                )?);
            let (w, h) = self.shell_size();
            let pty = Pty::spawn(&mut cmd, w, h)
                .map_err(|e| io::Error::other(format!("Терминал · {program} · {e}")))?;
            self.shell = Some(Shell {
                pty,
                grid: Grid::new(w, h, config["scrollback"].as_u64().unwrap_or(5000) as usize),
                selection: None,
            });
        }
        if focus {
            self.prefix.clear();
            self.completion = None;
            self.panel(Panel::Terminal, true);
        }
        Ok(())
    }

    pub fn shell_focused(&self) -> bool {
        self.panel == Some(Panel::Terminal) && self.focus == Focus::Panel
    }
    fn forget_shell(&mut self) {
        self.shell = None;
        if self.panel == Some(Panel::Terminal) {
            self.panel = None;
            if self.focus == Focus::Panel {
                self.editor_focus();
            }
        }
    }
    pub fn poll_shell(&mut self) -> bool {
        let Some(sh) = self.shell.as_mut() else {
            return false;
        };
        let visible = self.panel == Some(Panel::Terminal);
        let done = sh.pty.exited();
        if !matches!(done, Ok(false)) {
            self.forget_shell();
            self.message = "Сессия терминала завершена".into();
            return true;
        }
        let (w, h) = self.shell_size();
        let sh = self.shell.as_mut().unwrap();
        match sh.update(w, h) {
            Ok(changed) => changed && visible,
            Err(e) => {
                self.forget_shell();
                self.message = format!("Терминал · {e}");
                true
            }
        }
    }
    pub fn confirm_shell(&mut self, action: Action) -> bool {
        let stop = matches!(action, Action::Stop);
        if let Some(sh) = &self.shell {
            if stop || sh.pty.busy() {
                self.ask(
                    Ask::Shell(action),
                    "Завершить терминал и его процессы? [y/N]",
                    vec![],
                );
                return true;
            }
        } else if stop {
            self.message = "Терминал не запущен".into();
        }
        false
    }
    pub fn finish_shell_action(&mut self, action: Action) -> io::Result<()> {
        self.forget_shell();
        self.message = "Терминал остановлен".into();
        match action {
            Action::Stop => (),
            Action::Quit => self.exit = true,
            Action::Restart => self.request_restart(false)?,
            Action::Switch(path) => self.switch_project(&path, false)?,
        }
        Ok(())
    }

    pub fn shell_key(&mut self, key: Key) -> io::Result<()> {
        use Key::*;
        if key == Ctrl('t') {
            self.editor_focus();
            return Ok(());
        }
        if key == Ctrl('q') {
            self.confirm_shell(Action::Stop);
            return Ok(());
        }
        if let Mouse(x, y, b) = key {
            return self.mouse(x, y, b);
        }
        let Some(sh) = self.shell.as_mut() else {
            return Ok(());
        };
        if matches!(key, PgUp | PgDn) {
            let page = sh.grid.h.saturating_sub(1).max(1) as isize;
            sh.scroll(if key == PgUp { page } else { -page });
            return Ok(());
        }
        let bytes = input::encode(key, sh.grid.application, sh.grid.bracketed);
        if !bytes.is_empty() {
            sh.grid.offset = 0;
            sh.selection = None;
            sh.pty.send(&bytes)?;
        }
        Ok(())
    }

    pub fn shell_mouse(&mut self, key: &Key) -> io::Result<bool> {
        if self.panel != Some(Panel::Terminal) {
            return Ok(false);
        }
        let top = self.layout().1 + 1;
        let Some(sh) = self.shell.as_mut() else {
            return Ok(false);
        };
        let (x, y) = match *key {
            Key::Mouse(x, y, 0) if (top..top + sh.grid.h).contains(&y) => (x, y),
            Key::Mouse(x, y, 32) | Key::Release(x, y) if sh.dragging() => (x, y),
            _ => return Ok(false),
        };
        let point = (
            y.saturating_sub(top).min(sh.grid.h - 1),
            x.min(sh.grid.w - 1),
        );
        if matches!(key, Key::Mouse(_, _, 0)) {
            self.focus = Focus::Panel;
            self.prefix.clear();
            self.insert = false;
            self.completion = None;
            sh.selection = Some(Selection {
                start: point,
                end: point,
            });
        } else if let Some(mut selection) = sh.selection.take() {
            selection.end = point;
            if matches!(key, Key::Release(..)) {
                let text = selection.text(&sh.grid);
                if !text.is_empty() {
                    self.register = Some(editor::Register::Text(text.clone()));
                    if self.settings.0["terminal"]["copy_on_select"] != false {
                        clipboard::copy(&text)?;
                        self.message = "Скопировано в буфер обмена".into();
                    } else {
                        self.message = "Скопировано в IDE · p".into();
                    }
                }
            } else {
                sh.selection = Some(selection);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_utf8_colors_cursor_and_control_strings() {
        let mut g = Grid::new(12, 3, 10);
        let mut reply = Vec::new();
        let data = "old line\r\x1b[K\x1b[31mЯ界\x1b[0m\x1b]52;c;ignored\x07\x1bPalso ignored\x1b\\!\x1b[6n";
        for byte in data.as_bytes() {
            g.feed(&[*byte], &mut reply);
        }
        let line = &g.visible(0).cells;
        assert_eq!(line[0].fg, 1);
        assert_ne!(line[3].fg, line[0].fg);
        assert_eq!(reply, b"\x1b[1;5R");
        let sel = Selection {
            start: (0, 11),
            end: (0, 0),
        };
        assert_eq!(sel.text(&g), "Я界!");
        g.feed(b"\x1b[2J\x1b[H", &mut reply);
        assert_eq!(sel.text(&g), "");
        assert_eq!((g.x, g.y), (0, 0));
    }

    #[test]
    fn scrollback_and_selection_across_wrapped_lines() {
        let mut g = Grid::new(5, 3, 1);
        g.feed(b"old\r\n1234567\r\nend\r\n!", &mut Vec::new());
        g.scroll(100);
        assert_eq!(g.offset, 1);
        let sel = Selection {
            start: (0, 1),
            end: (2, 2),
        };
        assert_eq!(sel.text(&g), "234567\nend");
        g.resize(10, 4);
        assert_eq!(g.offset, 0);
        assert_eq!(g.visible(3).cells[0].ch, '!');
        g.resize(5, 1);
        g.scroll(10);
        assert_eq!(g.visible(0).cells[0].ch, 'e');
    }

    #[test]
    fn keys_respect_shell_modes() {
        let mut g = Grid::new(10, 2, 0);
        g.feed(b"\x1b[?1h\x1b[?2004h", &mut Vec::new());
        let encode = |key| input::encode(key, g.application, g.bracketed);
        assert_eq!(encode(Key::Up), b"\x1bOA");
        assert_eq!(encode(Key::Ctrl('c')), [3]);
        assert_eq!(encode(Key::Ch(' ')), b" ");
        assert_eq!(
            encode(Key::Paste("abc\ndef".into())),
            b"\x1b[200~abc\ndef\x1b[201~"
        );
        assert_eq!(input::encode(Key::Up, false, false), b"\x1b[A");
    }
}
