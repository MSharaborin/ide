use super::*;
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Divider {
    Sidebar,
    Diff,
    Files,
    Containers,
    Variables,
    Bottom(Panel),
}
use Divider::*;

impl Divider {
    fn key(self) -> &'static str {
        match self {
            Sidebar => "sidebar_width",
            Diff => "diff_left_width",
            Files => "git_files_width",
            Containers => "docker_containers_width",
            Variables => "debug_variables_width",
            Bottom(Panel::Output) => "output_height",
            Bottom(Panel::Git) => "git_height",
            Bottom(Panel::Docker) => "docker_height",
            Bottom(Panel::Debug) => "debug_height",
            Bottom(Panel::Terminal) => "terminal_height",
            Bottom(Panel::Help) => "help_height",
        }
    }

    fn bounds(self, (w, h): (usize, usize)) -> (usize, usize, usize) {
        let (w, h) = (w.max(48), h.max(12));
        match self {
            Sidebar => (14, (w / 4).clamp(16, 35), w - 26),
            Diff => (20, w / 2, w - 20),
            Files => (14, w / 3, w - 14),
            Containers => (14, 32, w - 20),
            Variables => (12, w / 2, w - 12),
            Bottom(Panel::Terminal) => (4, 15, h - 6),
            Bottom(Panel::Docker) => (4, 16, h - 6),
            Bottom(Panel::Help) => (4, h - 5, h - 5),
            Bottom(Panel::Output) => (4, h / 3, h - 6),
            Bottom(_) => (4, h - h / 2 - 2, h - 6),
        }
    }
}

pub struct Resize {
    original: Value,
    drag: Option<Divider>,
    inner: bool,
}

impl App {
    pub fn dimension(&self, divider: Divider) -> usize {
        let (min, auto, max) = divider.bounds(self.size);
        let value = self.settings.0["layout"][divider.key()]
            .as_u64()
            .map_or(auto, |n| n as usize);
        value.clamp(min, max)
    }

    /// First row below the editor and optional bottom panel.
    pub fn status_row(&self) -> usize {
        self.size
            .1
            .saturating_sub(2 + usize::from(self.shows_blame_status()))
    }

    pub fn layout(&self) -> (usize, usize) {
        let side = if self.tree_visible && self.view == View::File {
            self.dimension(Sidebar)
        } else {
            0
        };
        let height = self.panel.map_or(0, |p| self.dimension(Bottom(p)));
        (side, self.status_row().saturating_sub(height))
    }

    fn inner_divider(&self) -> Option<Divider> {
        match self.panel {
            Some(Panel::Git) => Some(Files),
            Some(Panel::Docker) => Some(Containers),
            Some(Panel::Debug) if self.debug.paused => Some(Variables),
            _ => None,
        }
    }

    fn main_divider(&self) -> Option<Divider> {
        match self.view {
            View::File if self.tree_visible => Some(Sidebar),
            View::Diff => Some(Diff),
            View::Commit if self.active_diff().is_some() => Some(Diff),
            _ => None,
        }
    }

    // Geometry is shared by drawing, hit-testing and dragging the divider.
    pub fn panel_tabs(&self) -> Vec<(Option<Panel>, &'static str, usize)> {
        use Panel::*;
        let git = self.panel == Some(Git);
        let docker = self.settings.docker_enabled();
        let narrow = self.size.0 < (if git { 70 } else { 60 }) + if docker { 10 } else { 0 };
        let mut tabs = if narrow {
            vec![
                (Some(Output), " OUT", 6),
                (Some(Debug), " DBG", 6),
                (Some(Git), " GIT", 6),
            ]
        } else {
            vec![
                (Some(Output), " OUTPUT", 10),
                (Some(Debug), " DEBUG", 10),
                (Some(Git), " GIT", 10),
            ]
        };
        if git {
            tabs.push(if narrow {
                (None, " h", 4)
            } else {
                (None, " История h ", 12)
            });
        }
        if narrow {
            tabs.extend([(Some(Help), " HELP", 6), (Some(Terminal), " TERM", 7)]);
        } else {
            tabs.extend([(Some(Help), " HELP", 10), (Some(Terminal), " TERMINAL", 10)]);
        }
        if docker {
            tabs.push(if narrow {
                (Some(Docker), " DOCK", 7)
            } else {
                (Some(Docker), " DOCKER", 9)
            });
        }
        tabs
    }

    pub fn grip_start(&self) -> usize {
        self.panel_tabs().iter().map(|t| t.2).sum()
    }
    pub fn grip_end(&self) -> usize {
        self.size
            .0
            .saturating_sub(if self.panel == Some(Panel::Terminal) {
                9
            } else {
                4
            })
    }

    pub fn divider_at(&self, x: usize, y: usize) -> Option<Divider> {
        let (_, bottom) = self.layout();
        let d = if y == bottom && x >= self.grip_start() && x < self.grip_end() {
            return self.panel.map(Bottom);
        } else if y > bottom && y < self.status_row() {
            self.inner_divider()?
        } else if y < bottom && (y >= 3 || (self.view == View::File && y >= 1)) {
            self.main_divider()?
        } else {
            return None;
        };
        (x + 1 == self.dimension(d)).then_some(d)
    }

    pub fn begin_resize(&mut self, drag: Option<Divider>) {
        if self.main_divider().is_none() && self.panel.is_none() {
            self.message = "Откройте дерево (Space e) или нижнюю панель".into();
            return;
        }
        self.resize = Some(Resize {
            original: self.settings.0["layout"].clone(),
            drag,
            inner: self.main_divider().is_none(),
        });
    }

    fn width_target(&self, state: &Resize) -> Option<Divider> {
        if state.inner {
            self.inner_divider()
        } else {
            self.main_divider()
        }
    }

    pub fn resize_hint(&self) -> String {
        let state = self.resize.as_ref().unwrap();
        let mut hint = String::new();
        if let Some(d) = state.drag.or_else(|| self.width_target(state))
            && !matches!(d, Bottom(_))
        {
            let name = match d {
                Sidebar => "Дерево",
                Diff => "Diff",
                Files => "Git",
                Containers => "Docker",
                Variables => "Locals",
                _ => unreachable!(),
            };
            hint.push_str(&format!(" ←→ {name} {} ", self.dimension(d)));
        }
        if let Some(p) = self.panel {
            hint.push_str(&format!(" ↑↓ Высота {} ", self.dimension(Bottom(p))));
        }
        if state.drag.is_some() {
            hint.push_str(" Отпустите для сохранения · Esc отмена");
        } else {
            if self.inner_divider().is_some() && self.main_divider().is_some() {
                hint.push_str(" Tab сменить ");
            }
            hint.push_str(" Enter сохранить · Esc отмена");
        }
        hint
    }

    fn move_divider(&mut self, d: Divider, value: usize) {
        let (min, _, max) = d.bounds(self.size);
        let value = value.clamp(min, max);
        if self.dimension(d) != value {
            self.settings.0["layout"][d.key()] = value.into();
        }
    }

    pub fn resize_key(&mut self, key: Key) -> io::Result<()> {
        use Key::*;
        let mut state = self.resize.take().unwrap();
        match key {
            Esc | Ctrl('c') => {
                self.settings.0["layout"] = state.original;
                return Ok(());
            }
            Mouse(x, y, 32) | Release(x, y) if state.drag.is_some() => {
                let d = state.drag.unwrap();
                let value = if matches!(d, Bottom(_)) {
                    self.status_row().saturating_sub(y)
                } else {
                    x + 1
                };
                self.move_divider(d, value);
            }
            Tab if self.main_divider().is_some() && self.inner_divider().is_some() => {
                state.inner = !state.inner
            }
            Left | Right | Up | Down => {
                let target = if matches!(key, Left | Right) {
                    self.width_target(&state)
                } else {
                    self.panel.map(Bottom)
                };
                if let Some(d) = target {
                    let delta = if matches!(key, Left | Down) { -1 } else { 1 };
                    self.move_divider(d, self.dimension(d).saturating_add_signed(delta));
                }
            }
            _ => (),
        }
        if key == Enter || (matches!(key, Release(..)) && state.drag.is_some()) {
            if state.original != self.settings.0["layout"]
                && let Err(e) = self.save_layout(Some(&state.original))
            {
                self.settings.0["layout"] = state.original;
                return Err(e);
            }
        } else {
            self.resize = Some(state);
        }
        Ok(())
    }
}
