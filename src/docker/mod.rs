mod api;

use crate::{App, Ask, Focus, Key, Log, Panel, resize::Divider};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashSet,
    io,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
struct Labels {
    #[serde(rename = "com.docker.compose.project", default)]
    project: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Container {
    id: String,
    names: Vec<String>,
    labels: Option<Labels>,
    pub state: String,
    pub status: String,
}
impl Container {
    pub fn name(&self) -> &str {
        self.names.first().map_or_else(
            || self.id.get(..12).unwrap_or(&self.id),
            |s| s.trim_start_matches('/'),
        )
    }
    fn project(&self) -> &str {
        self.labels.as_ref().map_or("", |l| l.project.as_str())
    }
    fn running(&self) -> bool {
        self.state == "running"
    }
}

#[derive(PartialEq)]
pub(crate) enum Row {
    Project(String, usize),
    Item(usize),
}

#[derive(Default)]
pub(crate) struct Docker {
    config: Value,
    endpoint: Option<api::Endpoint>,
    pending: Option<api::List>,
    refresh: Option<Instant>,
    stream: Option<api::Request<String>>,
    read_at: Option<Instant>,
    pub containers: Vec<Container>,
    pub rows: Vec<Row>,
    pub collapsed: HashSet<String>,
    pub index: usize,
    pub top: usize,
    pub logs_focused: bool,
    pub log: Log,
    pub notice: String,
    follow: bool,
    query: String,
}

impl Docker {
    pub fn selected(&self) -> Option<&Container> {
        match self.rows.get(self.index)? {
            Row::Item(i) => self.containers.get(*i),
            _ => None,
        }
    }

    pub fn context(&self) -> &str {
        self.endpoint.as_ref().map_or("Docker", |e| &e.name)
    }

    pub fn live(&self) -> bool {
        self.follow && self.stream.is_some() && self.selected().is_some_and(Container::running)
    }

    fn fetch(&mut self, manual: bool) {
        if manual {
            self.endpoint = None;
            self.clear_log();
            self.notice = "Подключение…".into();
        }
        let path = self.config["socket"].as_str().map(str::to_owned);
        self.pending = Some(api::list(self.endpoint.clone(), path));
        self.refresh = None;
    }

    fn poll(&mut self) -> bool {
        let now = Instant::now();
        if self.refresh.is_some_and(|at| now >= at) {
            self.fetch(false);
        }
        let mut changed = false;
        if let Some(task) = &self.pending {
            let response = match task.rx.try_recv() {
                Ok(data) => Some(data),
                Err(TryRecvError::Disconnected) => Some(Err(io::Error::other("Запрос прерван"))),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = response {
                changed = true;
                self.pending = None;
                match result {
                    Ok((endpoint, items)) => {
                        let reconnect = self.endpoint.is_none();
                        self.endpoint = Some(endpoint);
                        self.update(items, reconnect);
                        self.refresh = Some(
                            now + Duration::from_secs(
                                self.config["refresh_interval"].as_u64().unwrap_or(5),
                            ),
                        );
                    }
                    Err(e) => {
                        self.clear_log();
                        self.rows.clear();
                        self.containers.clear();
                        self.index = 0;
                        self.top = 0;
                        self.logs_focused = false;
                        self.notice = format!("r · Повторить · {e}");
                    }
                }
            }
        }
        if self.read_at.is_some_and(|at| now >= at) {
            self.read_at = None;
            if let (Some(endpoint), Some(container)) = (&self.endpoint, self.selected()) {
                let tail = self.config["log_tail"].as_u64().unwrap_or(200) as usize;
                self.stream = Some(api::logs(
                    endpoint.clone(),
                    container.id.clone(),
                    tail,
                    self.follow && container.running(),
                ));
                self.notice.clear();
                changed = true;
            }
        }
        // Keep both the queue and work per redraw bounded under a noisy service.
        for _ in 0..32 {
            let Some(task) = &self.stream else { break };
            match task.rx.try_recv() {
                Ok(Ok(text)) => {
                    if self.log.lines.back().is_some_and(|s| s.len() >= 64 * 1024) {
                        self.log.push("");
                    }
                    self.log.append(&text);
                    changed = true;
                }
                Err(TryRecvError::Empty) => break,
                other => {
                    self.notice = match other {
                        Ok(Err(e)) => format!("r · Повторить · {e}"),
                        _ if self.live() => "Поток завершён · r обновить".into(),
                        _ if self.log.lines.is_empty() => "Нет записей".into(),
                        _ => String::new(),
                    };
                    self.stream = None;
                    changed = true;
                    break;
                }
            }
        }
        changed
    }

    fn clear_log(&mut self) {
        self.stream = None;
        self.read_at = None;
        self.notice.clear();
        let limit = self.config["max_log_memory_mb"].as_u64().unwrap_or(2) as usize;
        self.log = Log::with_limit(limit * 1024 * 1024);
    }

    fn select_log(&mut self) {
        self.clear_log();
        if self.selected().is_some() && self.endpoint.is_some() {
            self.read_at = Some(Instant::now() + Duration::from_millis(120));
            self.notice = "Загрузка логов…".into();
        } else {
            self.logs_focused = false;
        }
    }

    fn rebuild(&mut self) {
        self.rows.clear();
        let groups = self.config["group_by_compose"] != false;
        let mut i = 0;
        while i < self.containers.len() {
            let project = self.containers[i].project();
            let start = i;
            while i < self.containers.len() && self.containers[i].project() == project {
                i += 1;
            }
            if groups {
                self.rows.push(Row::Project(project.to_owned(), i - start));
                if self.collapsed.contains(project) {
                    continue;
                }
            }
            self.rows.extend((start..i).map(Row::Item));
        }
    }

    fn update(&mut self, mut items: Vec<Container>, reconnect: bool) {
        let old = self.selected().map(|c| (c.id.clone(), c.running()));
        let group = match self.rows.get(self.index) {
            Some(Row::Project(project, _)) => Some(project.clone()),
            _ => None,
        };
        let grouped = self.config["group_by_compose"] != false;
        items.sort_unstable_by(|a, b| {
            let left = if grouped { a.project() } else { "" };
            let right = if grouped { b.project() } else { "" };
            (left.is_empty(), left, a.name()).cmp(&(right.is_empty(), right, b.name()))
        });
        self.containers = items;
        self.rebuild();
        self.index = self
            .rows
            .iter()
            .position(|row| match row {
                Row::Project(name, _) => Some(name) == group.as_ref(),
                Row::Item(i) => old
                    .as_ref()
                    .is_some_and(|(id, _)| *id == self.containers[*i].id),
            })
            .or_else(|| self.rows.iter().position(|r| matches!(r, Row::Item(_))))
            .unwrap_or(0);
        let same = match (self.selected(), old) {
            (Some(c), Some((id, running))) => c.id == id && c.running() == running,
            (None, None) => true,
            _ => false,
        };
        if !same || reconnect {
            self.select_log();
        }
        if self.rows.is_empty() {
            self.notice = "Нет контейнеров".into()
        }
    }

    pub fn select(&mut self, index: usize) {
        let next = index.min(self.rows.len().saturating_sub(1));
        if self.index != next {
            self.index = next;
            self.select_log();
        }
    }

    pub fn step(&mut self, delta: isize) {
        self.select(self.index.saturating_add_signed(delta));
    }

    pub fn activate(&mut self) {
        match self.rows.get(self.index) {
            Some(Row::Project(name, _)) => {
                if !self.collapsed.remove(name) {
                    self.collapsed.insert(name.clone());
                }
                self.rebuild();
            }
            Some(Row::Item(_)) => self.logs_focused = true,
            None => (),
        }
    }

    pub fn search(&mut self, text: &str, back: bool, first: bool) -> io::Result<()> {
        if !text.is_empty() {
            self.query = text.to_lowercase()
        }
        if self.query.is_empty() {
            return Err(io::Error::other("Введите имя через /"));
        }
        let n = self.containers.len();
        let start = match self.rows.get(self.index) {
            Some(Row::Item(i)) if !first => {
                if back {
                    i + n - 1
                } else {
                    i + 1
                }
            }
            _ => 0,
        };
        for offset in 0..n {
            let i = (start + if back { n - offset } else { offset }) % n;
            let c = &self.containers[i];
            if c.name().to_lowercase().contains(&self.query)
                || c.project().to_lowercase().contains(&self.query)
            {
                let expanded = self.collapsed.remove(c.project());
                if expanded {
                    self.rebuild();
                }
                if let Some(at) = self.rows.iter().position(|r| *r == Row::Item(i))
                    && (expanded || self.index != at)
                {
                    self.index = at;
                    self.select_log();
                }
                return Ok(());
            }
        }
        Err(io::Error::other("Контейнер не найден"))
    }
}

impl App {
    pub fn auto_docker(&mut self) {
        if self.settings.docker_enabled() && self.settings.0["docker"]["auto_start"] == true {
            self.panel(Panel::Docker, false);
        }
    }

    pub fn open_docker(&mut self) -> io::Result<()> {
        if !self.settings.docker_enabled() {
            return Err(io::Error::other(
                "Docker выключен · :settings · docker.enabled",
            ));
        }
        self.panel(Panel::Docker, true);
        Ok(())
    }

    pub fn poll_docker(&mut self) -> bool {
        if self.panel != Some(Panel::Docker) || !self.settings.docker_enabled() {
            if !self.docker.config.is_null() {
                self.docker = Default::default()
            }
            return false;
        }
        if self.docker.config.is_null() {
            self.docker.config = self.settings.section("docker");
            self.docker.follow = self.docker.config["follow_logs"] != false;
            self.docker.fetch(true);
            return true;
        }
        self.docker.poll()
    }

    pub fn docker_focused(&self) -> bool {
        self.panel == Some(Panel::Docker) && self.focus == Focus::Panel
    }

    pub fn docker_key(&mut self, key: &Key) -> io::Result<bool> {
        use Key::*;
        let n = self.dimension(Divider::Bottom(Panel::Docker)) as isize - 1;
        let d = &mut self.docker;
        match key {
            Tab => d.logs_focused = !d.logs_focused && d.selected().is_some(),
            Ch('r') => d.fetch(true),
            Ch('f') if d.selected().is_some() => {
                d.follow = !d.follow;
                if d.follow {
                    d.select_log()
                } else {
                    d.stream = None;
                    d.read_at = None;
                    d.notice = "Пауза · f продолжить".into()
                }
            }
            _ if d.logs_focused => return self.output_key(key),
            Ch('/') | Ctrl('f') => self.ask(Ask::DockerSearch, "Контейнер /", vec![]),
            Ch('n' | 'N') => d.search("", *key == Ch('N'), false)?,
            Ch('g') => self.prefix.push('g'),
            Ch('G') | End => d.select(usize::MAX),
            Home => d.select(0),
            Ch('j') | Down => d.step(1),
            Ch('k') | Up => d.step(-1),
            PgDn => d.step(n),
            PgUp => d.step(-n),
            Enter => d.activate(),
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn container(id: &str, name: &str, project: &str, state: &str) -> Container {
        serde_json::from_value(json!({
            "Id":id.repeat(64), "Names":[format!("/{name}")],
            "Labels":{"com.docker.compose.project":project},
            "Status":"Up 2 hours", "State":state
        }))
        .unwrap()
    }

    #[test]
    fn groups_selection_search_and_refresh_by_id() {
        let mut d = Docker::default();
        let data = || {
            vec![
                container("a", "web", "shop", "running"),
                container("b", "cache", "", "exited"),
            ]
        };
        d.update(data(), true);
        assert!(matches!(d.rows[0],Row::Project(ref name,1) if name=="shop"));
        assert_eq!(d.selected().unwrap().name(), "web");
        d.log.push("tail");
        let mut more = data();
        more.push(container("c", "db", "shop", "running"));
        d.update(more, false);
        assert_eq!(d.selected().unwrap().name(), "web");
        assert_eq!(d.log.lines[0], "tail");
        d.select(0);
        d.activate();
        assert_eq!(d.rows.len(), 3);
        assert!(d.log.lines.is_empty());
        d.search("DB", false, true).unwrap();
        assert_eq!(d.selected().unwrap().name(), "db");
        assert_eq!(d.rows.len(), 5);
        d.log.push("old");
        d.update(data(), false);
        assert!(d.log.lines.is_empty());
        assert_eq!(d.selected().unwrap().name(), "web");
        d.config = json!({"group_by_compose":false});
        d.update(data(), false);
        assert_eq!(d.rows.len(), 2);
        d.update(vec![], false);
        assert!(d.selected().is_none());
    }

    #[test]
    fn keyboard_and_mouse_logs_are_separate_from_output() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().into()).unwrap();
        app.open_docker().unwrap();
        app.docker
            .update(vec![container("a", "api", "app", "running")], true);
        app.log.push("OUTPUT");
        app.docker.log.push("hello\nerror");
        use Key::*;
        for key in [Enter, Ch('/'), Ch('h'), Enter, Ch('V'), Ch('y')] {
            app.handle(key).unwrap();
        }
        assert!(matches!(app.register,Some(crate::editor::Register::Lines(ref s)) if s=="hello"));
        assert_eq!(app.log.lines[0], "OUTPUT");
        assert!(app.log.output.cursor.is_none());
        let y = app.layout().1 + 3;
        let x = app.dimension(Divider::Containers) + 1;
        app.handle(Mouse(x, y, 0)).unwrap();
        app.handle(Release(x + 4, y)).unwrap();
        assert_eq!(app.docker.log.output_point(), (1, 4));
        app.handle(Tab).unwrap();
        app.handle(Ch('g')).unwrap();
        app.handle(Ch('g')).unwrap();
        assert_eq!(app.docker.index, 0);
        app.handle(Esc).unwrap();
        assert!(app.panel.is_none() && app.docker.log.lines.is_empty());
    }

    #[test]
    fn disabled_panel_reserves_no_space_even_on_narrow_screens() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = App::new(dir.path().into()).unwrap();
        for w in 48..=124 {
            app.size = (w, 24);
            for panel in [Panel::Git, Panel::Output, Panel::Terminal] {
                app.panel(panel, true);
                for enabled in [true, false] {
                    app.settings.0["docker"]["enabled"] = json!(enabled);
                    let tabs = app.panel_tabs();
                    assert_eq!(tabs.iter().any(|t| t.0 == Some(Panel::Docker)), enabled);
                    assert!(app.grip_start() < app.grip_end());
                    if !enabled && w >= 70 {
                        assert_eq!(app.grip_start(), if panel == Panel::Git { 62 } else { 50 });
                    }
                }
            }
        }
        app.settings.0["docker"]["auto_start"] = json!(true);
        app.auto_docker();
        assert!(app.open_docker().is_err());
        assert!(app.panel == Some(Panel::Terminal));
        assert!(!app.poll_docker() && app.docker.pending.is_none());
    }
}
