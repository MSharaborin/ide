use super::{App, Focus, Panel, View};
use crate::terminal::width;

const IDE: &str = include_str!("help/ide.txt");
const GIT: &str = include_str!("help/git.txt");
pub const DESCRIPTION: usize = 19;

#[derive(Default)]
pub struct Help {
    pub git: bool,
    previous: Option<(Option<Panel>, Focus, usize)>,
}

pub enum Line {
    Heading(&'static str),
    Entry(&'static str, &'static str),
}

impl Help {
    pub fn lines(&self, columns: usize) -> Vec<Line> {
        let limit = columns - DESCRIPTION - 1;
        let mut lines = Vec::new();
        for row in if self.git { GIT } else { IDE }.lines() {
            if let Some(title) = row.strip_prefix("# ") {
                lines.push(Line::Heading(title));
                continue;
            }
            let Some((mut key, mut text)) = row.split_once("  ") else {
                continue;
            };
            while !text.is_empty() {
                let mut used = 0;
                let mut end = text.len();
                for (i, c) in text.char_indices() {
                    used += width(c);
                    if used > limit {
                        end = text[..i + c.len_utf8()].rfind(' ').unwrap_or(i);
                        break;
                    }
                }
                lines.push(Line::Entry(key, &text[..end]));
                key = "";
                text = text[end..].trim_start();
            }
        }
        lines
    }
}

impl App {
    pub fn open_help(&mut self) {
        if self.panel != Some(Panel::Help) {
            self.help.previous = Some((self.panel, self.focus, self.panel_scroll));
            self.help.git = self.panel == Some(Panel::Git) || self.view != View::File;
        }
        self.panel(Panel::Help, true);
    }

    pub fn help_topic(&mut self, git: bool) {
        self.help.git = git;
        self.panel_scroll = 0;
        self.focus = Focus::Panel;
    }

    pub fn close_panel(&mut self) {
        if self.panel == Some(Panel::Help)
            && let Some((panel, focus, scroll)) = self.help.previous.take()
        {
            if (panel == Some(Panel::Terminal) && self.shell.is_none())
                || (panel == Some(Panel::Docker) && !self.settings.docker_enabled())
            {
                self.panel = None;
                self.editor_focus();
                return;
            }
            self.panel = panel;
            self.panel_scroll = scroll;
            self.focus = focus;
            return;
        }
        if self.panel == Some(Panel::Docker) {
            self.docker = Default::default();
        }
        self.panel = None;
        self.editor_focus();
    }
}
