use super::*;
use definition::{column, file_path, uri};
use runner::{Kind, Msg};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    process::Command,
    sync::mpsc::{SyncSender, TryRecvError},
    time::{Duration, Instant},
};

pub struct Diagnostic {
    pub row: usize,
    pub col: usize,
    pub error: bool,
    pub source: &'static str,
    pub message: String,
}

impl Buffer {
    pub fn set_diagnostics(&mut self, source: &'static str, items: &[Value]) {
        let ruff = source == "ruff";
        self.diagnostics.retain(|d| d.source != source);
        for item in items {
            let start = &item["range"]["start"];
            let (row, col) = if ruff {
                (&item["location"]["row"], &item["location"]["column"])
            } else {
                (&start["line"], &start["character"])
            };
            let (Some(row), Some(col), Some(message)) =
                (row.as_u64(), col.as_u64(), item["message"].as_str())
            else {
                continue;
            };
            let row = (row as usize).saturating_sub(usize::from(ruff));
            let Some(line) = self.lines.get(row) else {
                continue;
            };
            let col = if ruff {
                (col as usize).saturating_sub(1)
            } else {
                column(line, col as usize)
            };
            let code = item["code"].as_str().unwrap_or("");
            self.diagnostics.push(Diagnostic {
                row,
                col,
                source,
                error: item["severity"].as_u64().unwrap_or(1) == 1,
                message: format!("{code} {}", message.lines().next().unwrap_or_default())
                    .trim()
                    .to_owned(),
            });
        }
        self.diagnostics.sort_by_key(|d| (d.row, d.col, !d.error));
    }

    pub fn row_diagnostics(&self, row: usize) -> &[Diagnostic] {
        let start = self.diagnostics.partition_point(|d| d.row < row);
        let rest = &self.diagnostics[start..];
        &rest[..rest.partition_point(|d| d.row == row)]
    }
}

struct Request {
    path: PathBuf,
    changed: Instant,
    cursor: (usize, usize),
    started: Instant,
    id: Option<u64>,
    completion: Option<bool>, // Some(backwards) for a completion, None for gd.
}

impl Request {
    fn new(b: &Buffer, completion: Option<bool>) -> Self {
        Self {
            path: b.path.clone(),
            changed: b.changed,
            cursor: (b.y, b.x),
            started: Instant::now(),
            id: None,
            completion,
        }
    }
    fn matches(&self, b: &Buffer) -> bool {
        self.path == b.path && self.changed == b.changed && self.cursor == (b.y, b.x)
    }
}

#[derive(Default)]
pub struct Manager {
    clangd: Slot,
    rust: Slot,
    python: Slot,
    pending: Option<Request>,
}

#[derive(Default)]
struct Slot {
    client: Option<Client>,
    error: Option<String>,
    idle: Option<Instant>,
}

struct Document {
    open: bool,
    version: u64,
    changed: Instant,
    saved: Option<Instant>,
}

struct Client {
    job: Job,
    tx: SyncSender<Value>,
    key: &'static str,
    name: &'static str,
    config: Value,
    started: Instant,
    ready: Option<Instant>,
    docs: HashMap<PathBuf, Document>,
    sequence: u64,
    error: String,
}

fn server(language: &str) -> Option<&'static str> {
    match language {
        "C" => Some("clangd"),
        "Python" => Some("ty"),
        "Rust" => Some("rust_analyzer"),
        _ => None,
    }
}

impl Client {
    fn start(app: &App, key: &'static str) -> io::Result<Self> {
        let root = &app.tree.root;
        let settings = &app.settings;
        let bin = if key == "clangd" {
            settings.tool(key).unwrap_or("clangd").into()
        } else {
            settings.executable(key)
        };
        let mut cmd = Command::new(&bin);
        let lsp = settings.section("lsp");
        let mut config = lsp[key]["settings"].clone();
        let name = if key == "clangd" {
            cmd.args(
                lsp[key]["args"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            );
            // Headers without a compilation database should also use the C driver.
            config = json!({"fallbackFlags": ["-xc"]});
            "clangd"
        } else if key == "ty" {
            cmd.arg("server").envs(settings.python_env(root)?);
            let python = settings.python(root);
            let sources = settings.sources(root);
            if python.is_absolute() || !sources.is_empty() {
                let env = &mut config["configuration"]["environment"];
                if python.is_absolute() {
                    env["python"] = json!(python);
                }
                if !sources.is_empty() {
                    env["extra-paths"] = json!(sources);
                }
            }
            if lsp["diagnostics"] == false {
                config["diagnosticMode"] = json!("off");
            }
            "ty"
        } else {
            if lsp["diagnostics"] == false {
                config["diagnostics"]["enable"] = json!(false);
                config["checkOnSave"] = json!(false);
            }
            "rust-analyzer"
        };
        let mut job = Job::spawn(&mut cmd, Kind::LanguageServer, root).map_err(|e| {
            let hint = match key {
                "ty" => "ide --install-ty",
                "clangd" => "установите Xcode Command Line Tools",
                _ => "rustup component add rust-analyzer",
            };
            io::Error::other(format!("{} · {hint} или tools.{key} · {e}", bin.display()))
        })?;
        let tx = job.packet_writer();
        let root_uri = uri(root);
        let client = Self {
            job,
            tx,
            key,
            name,
            config: json!({(name):config}),
            started: Instant::now(),
            ready: None,
            docs: HashMap::new(),
            sequence: 1,
            error: String::new(),
        };
        client.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "processId":std::process::id(),"rootUri":root_uri,
            "workspaceFolders":[{"uri":root_uri,"name":root.file_name().unwrap_or_default().to_string_lossy()}],
            "initializationOptions":client.config[name],
            "capabilities":{
                "workspace":{"configuration":true},
                "experimental":{"serverStatusNotification":true},
                "textDocument":{"definition":{"linkSupport":true},
                    "completion":{"completionItem":{"snippetSupport":false}},
                    "publishDiagnostics":{"versionSupport":true}}
            }
        }}))?;
        Ok(client)
    }

    fn send(&self, packet: Value) -> io::Result<()> {
        self.tx
            .try_send(packet)
            .map_err(|e| io::Error::other(format!("{} · {e}", self.name)))
    }

    fn notify(&self, method: &str, params: Value) -> io::Result<()> {
        self.send(json!({"jsonrpc":"2.0","method":method,"params":params}))
    }

    fn reply(&self, p: &Value) -> io::Result<()> {
        let result = if p["method"] == "workspace/configuration" {
            Value::Array(
                p["params"]["items"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|item| {
                        item["section"]
                            .as_str()
                            .unwrap_or_default()
                            .split('.')
                            .filter(|s| !s.is_empty())
                            .fold(&self.config, |v, k| &v[k])
                            .clone()
                    })
                    .collect(),
            )
        } else {
            Value::Null
        };
        self.send(json!({"jsonrpc":"2.0","id":p["id"],"result":result}))
    }

    fn sync(&mut self, tabs: &[Buffer], force: bool) -> io::Result<bool> {
        let mut complete = true;
        let mut budget = 8;
        let belongs = |b: &&Buffer| server(b.lang()) == Some(self.key);
        for b in tabs.iter().filter(belongs) {
            if let Some(doc) = self.docs.get_mut(&b.path) {
                doc.open = true;
            }
        }
        let closed: Vec<_> = self
            .docs
            .iter_mut()
            .filter_map(|(path, doc)| (!std::mem::take(&mut doc.open)).then_some(path))
            .cloned()
            .collect();
        for path in closed {
            if budget == 0 {
                return Ok(false);
            }
            self.notify(
                "textDocument/didClose",
                json!({"textDocument":{"uri":uri(&path)}}),
            )?;
            self.docs.remove(&path);
            budget -= 1;
        }
        for b in tabs.iter().filter(belongs) {
            let doc = self.docs.get(&b.path);
            let save = doc.is_some_and(|d| d.saved != b.last_save);
            let change = doc.is_none_or(|d| d.changed != b.changed);
            if !change && !save {
                continue;
            }
            if !force && !save && doc.is_some() && b.changed.elapsed() < Duration::from_millis(250)
            {
                complete = false;
                continue;
            }
            if budget < 2 {
                return Ok(false);
            }
            let url = uri(&b.path);
            let mut version = doc.map_or(0, |d| d.version);
            if change {
                self.sequence += 1;
                version = self.sequence;
                let text = b.lines.join("\n");
                if doc.is_none() {
                    self.notify(
                        "textDocument/didOpen",
                        json!({
                            "textDocument": {"uri":url, "version":version, "text":text,
                                             "languageId":b.lang().to_ascii_lowercase()}
                        }),
                    )?;
                } else {
                    self.notify(
                        "textDocument/didChange",
                        json!({
                            "textDocument":{"uri":url,"version":version},
                            "contentChanges":[{"text":text}]
                        }),
                    )?;
                }
            }
            if save {
                self.notify("textDocument/didSave", json!({"textDocument":{"uri":url}}))?;
            }
            self.docs.insert(
                b.path.clone(),
                Document {
                    open: false,
                    changed: b.changed,
                    version,
                    saved: b.last_save,
                },
            );
            budget -= 2;
        }
        Ok(complete)
    }

    fn publish(&self, app: &mut App, p: &Value) -> bool {
        if app.settings.0["lsp"]["diagnostics"] == false
            || self.config[self.name]["diagnosticMode"] == "off"
        {
            return false;
        }
        let Some(path) = p["uri"].as_str().and_then(file_path) else {
            return false;
        };
        let Some(doc) = self.docs.get(&path) else {
            return false;
        };
        if !p["version"].is_null() && p["version"] != doc.version {
            return false;
        }
        let Some(b) = app.tabs.iter_mut().find(|b| {
            b.path == path && b.changed == doc.changed && server(b.lang()) == Some(self.key)
        }) else {
            return false;
        };
        if let Some(items) = p["diagnostics"].as_array() {
            b.set_diagnostics(self.name, items);
            return true;
        }
        false
    }

    fn poll(&mut self, app: &mut App, pending: &mut Option<Request>) -> io::Result<bool> {
        let mut redraw = false;
        if self.ready.is_none() && self.started.elapsed() > Duration::from_secs(25) {
            return Err(io::Error::other("Таймаут подключения LSP"));
        }
        for _ in 0..128 {
            let p = match self.job.rx.try_recv() {
                Ok(Msg::Packet(p)) => p,
                Ok(Msg::Line(line)) => {
                    self.error = line;
                    continue;
                }
                Ok(Msg::Error(e)) => return Err(io::Error::other(e)),
                Err(TryRecvError::Disconnected) => {
                    return Err(io::Error::other(format!(
                        "Сервер завершился · {}",
                        self.error
                    )));
                }
                Err(TryRecvError::Empty) => break,
                _ => continue,
            };
            if let Some(method) = p["method"].as_str() {
                if p.get("id").is_some() {
                    self.reply(&p)?;
                } else if method == "experimental/serverStatus"
                    && p["params"]["quiescent"] == true
                    && self.ready.is_some()
                {
                    self.ready = Some(Instant::now());
                } else if method == "textDocument/publishDiagnostics" {
                    redraw |= self.publish(app, &p["params"]);
                }
            } else if p["id"] == 1 {
                if let Some(msg) = p["error"]["message"].as_str() {
                    return Err(io::Error::other(msg.to_owned()));
                }
                self.notify("initialized", json!({}))?;
                self.ready = Some(
                    Instant::now()
                        + if self.key == "rust_analyzer" {
                            Duration::from_secs(5)
                        } else {
                            Duration::ZERO
                        },
                );
            } else if pending
                .as_ref()
                .and_then(|r| r.id)
                .is_some_and(|id| p["id"] == id)
            {
                let req = pending.take().unwrap();
                if let Some(backwards) = req.completion {
                    redraw |= app.merge_completion(&p["result"], backwards);
                } else {
                    if let Some(e) = p["error"]["message"].as_str() {
                        app.message = e.into();
                    } else if let Err(e) = app.follow_definition(&p["result"]) {
                        app.message = e.to_string();
                    }
                    redraw = true;
                }
            }
        }
        if let Some(ready) = self.ready {
            let immediate = pending.as_ref().is_some_and(|req| {
                req.completion.is_none() || req.started.elapsed() >= Duration::from_millis(100)
            });
            let synced = self.sync(&app.tabs, immediate)?;
            if synced
                && let Some(req) = pending
                && req.id.is_none()
                && ready <= Instant::now()
            {
                let b = &app.tabs[app.tab];
                let character = b.line()[..editor::byte(b.line(), b.x)]
                    .encode_utf16()
                    .count();
                self.sequence += 1;
                let method = if req.completion.is_some() {
                    "textDocument/completion"
                } else {
                    "textDocument/definition"
                };
                self.send(json!({"jsonrpc":"2.0","id":self.sequence,"method":method,"params":{
                    "textDocument":{"uri":uri(&b.path)},"position":{"line":b.y,"character":character}
                }}))?;
                req.id = Some(self.sequence);
            }
        }
        Ok(redraw)
    }
}

impl Slot {
    fn status(&self, name: &str) -> String {
        if let Some(c) = &self.client {
            format!(
                "{name} PID {} · {} док.{}",
                c.job.pid(),
                c.docs.len(),
                if self.idle.is_some() {
                    " (ожидание)"
                } else {
                    ""
                }
            )
        } else if let Some(err) = &self.error {
            format!("{name} · {err}")
        } else {
            format!("{name} —")
        }
    }

    fn tick(&mut self, app: &mut App, key: &'static str, pending: &mut Option<Request>) -> bool {
        let config = &app.settings.0["lsp"];
        if config["enabled"] == false || config[key]["enabled"] == false {
            return false;
        }
        if app.tabs.iter().any(|b| server(b.lang()) == Some(key)) {
            self.idle = None;
        } else {
            self.error = None;
            if self.client.is_none() {
                return false;
            }
            let idle = self.idle.get_or_insert_with(Instant::now);
            if idle.elapsed().as_secs() >= config["idle_timeout"].as_u64().unwrap_or(60) {
                self.client = None;
                return false;
            }
        }
        if self.error.is_some() {
            return false;
        }
        let result = match &mut self.client {
            Some(client) => client.poll(app, pending),
            None => Client::start(app, key).map(|c| {
                self.client = Some(c);
                false
            }),
        };
        match result {
            Ok(redraw) => redraw,
            Err(e) => {
                pending.take();
                self.client = None;
                self.error = Some(e.to_string());
                for b in &mut app.tabs {
                    if server(b.lang()) == Some(key) {
                        b.diagnostics.retain(|d| d.source == "ruff");
                    }
                }
                if app.message.is_empty() || app.message.starts_with("Поиск определения")
                {
                    app.message = format!("LSP · {e}");
                }
                true
            }
        }
    }
}

impl Manager {
    pub fn retry(&mut self) {
        self.clangd.error = None;
        self.rust.error = None;
        self.python.error = None;
    }
    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }
    pub fn cancel(&mut self) -> bool {
        self.pending.take().is_some_and(|r| r.completion.is_none())
    }
    pub fn complete(
        &mut self,
        b: &Buffer,
        settings: &settings::Settings,
        manual: bool,
        backwards: bool,
    ) {
        let Some(key) = server(b.lang()) else { return };
        let config = &settings.0["lsp"];
        if config["enabled"] == false
            || config["completion"] == false
            || config[key]["enabled"] == false
            || !completion::wants_server(b, manual)
        {
            return;
        }
        self.pending = Some(Request::new(b, Some(backwards)));
    }
}

impl App {
    pub fn language_status(&self) -> String {
        if self.settings.0["lsp"]["enabled"] == false {
            return "LSP выключен".into();
        }
        format!(
            "{} · {} · {}",
            self.lsp.rust.status("rust-analyzer"),
            self.lsp.python.status("ty"),
            self.lsp.clangd.status("clangd")
        )
    }

    pub fn reset_servers(&mut self, rust: bool, python: bool, c: bool) {
        self.lsp.cancel();
        if c {
            self.lsp.clangd = Slot::default();
        }
        if rust {
            self.lsp.rust = Slot::default();
        }
        if python {
            self.lsp.python = Slot::default();
        }
        for b in &mut self.tabs {
            b.diagnostics.retain(|d| match d.source {
                "ty" => !python,
                "rust-analyzer" => !rust,
                "clangd" => !c,
                _ => true,
            });
        }
        self.completion = None;
    }

    pub fn go_definition(&mut self) -> io::Result<()> {
        let Some(b) = self.tabs.get(self.tab) else {
            return Ok(());
        };
        let key =
            server(b.lang()).ok_or_else(|| io::Error::other("gd доступен для C, Python и Rust"))?;
        let config = &self.settings.0["lsp"];
        if config["enabled"] == false || config[key]["enabled"] == false {
            return Err(io::Error::other("LSP выключен · :settings"));
        }
        let slot = match key {
            "ty" => &self.lsp.python,
            "clangd" => &self.lsp.clangd,
            _ => &self.lsp.rust,
        };
        if let Some(e) = &slot.error {
            return Err(io::Error::other(e.clone()));
        }
        self.lsp.pending = Some(Request::new(b, None));
        self.message = "Поиск определения… · Esc отмена".into();
        Ok(())
    }

    pub fn poll_languages(&mut self) -> bool {
        let mut manager = std::mem::take(&mut self.lsp);
        let mut changed = false;
        if let Some(req) = &manager.pending {
            let b = self.tabs.get(self.tab);
            if self.view != View::File
                || !b.is_some_and(|b| req.matches(b))
                || (req.completion.is_some() && (!self.insert || self.focus != Focus::Editor))
            {
                manager.cancel();
            } else if req.started.elapsed()
                > Duration::from_secs(if req.completion.is_some() {
                    // The initial rust-analyzer readiness fallback alone can take 5 seconds.
                    if b.is_some_and(|b| b.lang() == "Rust") {
                        12
                    } else {
                        5
                    }
                } else {
                    25
                })
                && manager.cancel()
            {
                self.message = "Сервер языка не ответил за 25 секунд".into();
                changed = true;
            }
        }
        for (key, slot) in [
            ("clangd", &mut manager.clangd),
            ("ty", &mut manager.python),
            ("rust_analyzer", &mut manager.rust),
        ] {
            if self.tabs.get(self.tab).and_then(|b| server(b.lang())) == Some(key) {
                changed |= slot.tick(self, key, &mut manager.pending);
                if slot.error.is_some() {
                    manager.pending = None;
                }
            } else {
                changed |= slot.tick(self, key, &mut None);
            }
        }
        self.lsp = manager;
        changed
    }

    pub fn next_diagnostic(&mut self, forward: bool) {
        let Some(b) = self.tabs.get_mut(self.tab) else {
            return;
        };
        let mut iter = b.diagnostics.iter();
        let here = (b.y, b.x);
        let target = if forward {
            iter.find(|d| (d.row, d.col) > here)
                .or_else(|| b.diagnostics.first())
        } else {
            iter.rfind(|d| (d.row, d.col) < here)
                .or_else(|| b.diagnostics.last())
        };
        if let Some(d) = target {
            self.message = format!("{} · {}", d.source, d.message);
            b.go(d.row, d.col);
        } else {
            self.message = "Нет диагностик в файле".into();
        }
    }
}
