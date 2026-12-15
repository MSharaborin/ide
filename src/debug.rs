use crate::runner::{Job, Kind, Log};
use crate::settings::Settings;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Pause {
    pub location: Option<(PathBuf, usize)>,
    pub stack: Vec<String>,
    pub vars: Vec<String>,
    breakpoint: bool,
}

impl Pause {
    fn bytes(&self) -> usize {
        self.stack
            .iter()
            .chain(&self.vars)
            .map(String::capacity)
            .sum()
    }
}

#[derive(Default)]
pub struct Debugger {
    seq: u64,
    pub fallback: Option<PathBuf>,
    launch: Value,
    thread: i64,
    pub paused: bool,
    live: Pause,
    history: VecDeque<Pause>,
    selected: Option<usize>,
    reverse: bool,
    stepping: Option<u64>,
    pub stop_time: Option<Instant>,
    ready: bool,
    generation: u64,
    pending: BTreeMap<u64, u64>,
}
pub type Points = BTreeMap<PathBuf, Vec<usize>>;
impl Debugger {
    pub fn start(
        &mut self,
        root: &Path,
        path: &Path,
        py: bool,
        settings: &Settings,
    ) -> io::Result<Job> {
        self.launch_adapter(root, path, py, false, settings)
    }
    pub fn local_python(
        &mut self,
        root: &Path,
        path: &Path,
        settings: &Settings,
    ) -> io::Result<Job> {
        self.launch_adapter(root, path, true, true, settings)
    }
    fn launch_adapter(
        &mut self,
        root: &Path,
        path: &Path,
        py: bool,
        local: bool,
        settings: &Settings,
    ) -> io::Result<Job> {
        *self = Self::default();
        let mut cmd = if local {
            let mut cmd = Command::new(settings.python(root));
            cmd.args(["-u", "-c", include_str!("bdb_adapter.py")]);
            cmd
        } else if py {
            self.fallback = Some(path.to_owned());
            let adapter = PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".local/share/nvim/mason/bin/debugpy-adapter");
            if let Some(bin) = settings
                .tool("debugpy_adapter")
                .map(std::ffi::OsString::from)
                .or_else(|| std::env::var_os("DEBUGPY_ADAPTER"))
            {
                Command::new(bin)
            } else if adapter.is_file() {
                Command::new(adapter)
            } else {
                let mut cmd = Command::new(settings.python(root));
                cmd.args(["-m", "debugpy.adapter"]);
                cmd
            }
        } else if let Some(bin) = settings
            .tool("lldb_dap")
            .map(std::ffi::OsString::from)
            .or_else(|| std::env::var_os("LLDB_DAP"))
        {
            Command::new(bin)
        } else {
            let mut cmd = Command::new("xcrun");
            cmd.arg("lldb-dap");
            cmd
        };
        self.launch = if py {
            let env = settings.python_env(root)?;
            if local {
                cmd.envs(&env);
            }
            json!({"program":path,"cwd":root,"python":[settings.python(root)],"env":env,"console":"internalConsole","redirectOutput":true,"justMyCode":true,"subProcess":false})
        } else {
            json!({"program":path,"cwd":root,"stopOnEntry":false,"disableASLR":false})
        };
        let mut job = Job::spawn(&mut cmd, Kind::Dap, root)?;
        self.request(&mut job,"initialize",json!({"clientID":"ide","adapterID":if py{"debugpy"}else{"lldb"},"linesStartAt1":true,"columnsStartAt1":true,"pathFormat":"path","supportsRunInTerminalRequest":false}))?;
        Ok(job)
    }
    fn request(&mut self, job: &mut Job, name: &str, args: Value) -> io::Result<()> {
        self.seq += 1;
        if matches!(name, "threads" | "stackTrace" | "scopes" | "variables") {
            self.pending.insert(self.seq, self.generation);
        }
        job.send(json!({"seq":self.seq,"type":"request","command":name,"arguments":args}))
    }
    pub fn set(&mut self, job: &mut Job, path: &Path, rows: &[usize]) -> io::Result<()> {
        if !self.ready {
            return Ok(());
        }
        let b: Vec<_> = rows.iter().map(|n| json!({"line":n+1})).collect();
        self.request(
            job,
            "setBreakpoints",
            json!({"source":{"path":path},"breakpoints":b}),
        )
    }
    pub fn pause(&self) -> &Pause {
        self.selected.map_or(&self.live, |i| &self.history[i])
    }
    pub fn in_history(&self) -> bool {
        self.selected.is_some()
    }
    fn browse(&mut self, name: &str) -> io::Result<()> {
        let current = self.selected.unwrap_or(self.history.len());
        self.selected = match name {
            "stepBack" => Some(
                current
                    .checked_sub(1)
                    .ok_or_else(|| io::Error::other("Нет более ранних остановок"))?,
            ),
            "reverseContinue" => Some(
                (0..current)
                    .rev()
                    .find(|&i| self.history[i].breakpoint)
                    .ok_or_else(|| io::Error::other("В истории нет предыдущей точки останова"))?,
            ),
            "next" => (current + 1 < self.history.len()).then_some(current + 1),
            "continue" => (current + 1..self.history.len()).find(|&i| self.history[i].breakpoint),
            "live" => None,
            _ => {
                return Err(io::Error::other(
                    "Просмотр истории · Space d l к текущей остановке",
                ));
            }
        };
        Ok(())
    }
    pub fn step(&mut self, job: &mut Job, name: &str) -> io::Result<()> {
        if !self.paused || self.stop_time.is_some() {
            return Err(io::Error::other("Нет остановки на строке"));
        }
        if self.in_history()
            || name == "live"
            || (!self.reverse && matches!(name, "stepBack" | "reverseContinue"))
        {
            return self.browse(name);
        }
        if self.thread == 0 {
            return Err(io::Error::other("Отладчик ещё получает список потоков"));
        }
        self.request(job, name, json!({"threadId":self.thread}))?;
        self.stepping = Some(self.seq);
        self.paused = false;
        self.generation += 1;
        Ok(())
    }
    fn resume(&mut self) {
        self.stepping = None;
        self.paused = false;
        self.selected = None;
        let last = std::mem::take(&mut self.live);
        if !self.reverse && last.location.is_some() {
            self.history.push_back(last);
            while self.history.len() > 64
                || self.history.iter().map(Pause::bytes).sum::<usize>() > 2 * 1024 * 1024
            {
                self.history.pop_front();
            }
        }
        self.generation += 1;
    }
    pub fn stop(&mut self, job: &mut Job) -> io::Result<()> {
        if self.stop_time.is_none() {
            self.stop_time = Some(Instant::now());
            self.fallback = None;
            self.request(job, "disconnect", json!({"terminateDebuggee":true}))?;
        }
        Ok(())
    }
    pub fn timeout(&self) -> bool {
        self.stop_time
            .is_some_and(|t| t.elapsed() > Duration::from_secs(2))
    }
    fn trace(&mut self, job: &mut Job) -> io::Result<()> {
        self.request(
            job,
            "stackTrace",
            json!({"threadId":self.thread,"startFrame":0,"levels":20}),
        )
    }
    pub fn receive(
        &mut self,
        job: &mut Job,
        p: Value,
        points: &Points,
        log: &mut Log,
    ) -> io::Result<()> {
        let body = &p["body"];
        if p["type"] == "event" {
            match p["event"].as_str().unwrap_or_default() {
                "capabilities" => {
                    if let Some(reverse) = body["capabilities"]["supportsStepBack"].as_bool() {
                        self.reverse = reverse;
                    }
                }
                "initialized" => {
                    self.ready = true;
                    for (path, rows) in points {
                        self.set(job, path, rows)?
                    }
                    self.request(job, "configurationDone", json!({}))?;
                }
                "output" if body["category"] != "telemetry" => {
                    log.append(body["output"].as_str().unwrap_or(""))
                }
                "stopped" => {
                    self.resume();
                    self.paused = true;
                    self.live.breakpoint = body["reason"] == "breakpoint"
                        || items(&body["hitBreakpointIds"]).next().is_some();
                    self.thread = body["threadId"].as_i64().unwrap_or(0);
                    log.push(&format!(
                        "Пауза · {} {}",
                        body["reason"].as_str().unwrap_or(""),
                        body["description"].as_str().unwrap_or("")
                    ));
                    if self.thread == 0 {
                        self.request(job, "threads", json!({}))?
                    } else {
                        self.trace(job)?
                    }
                }
                "continued" => self.resume(),
                "terminated" => self.stop(job)?,
                "exited" => log.push(&format!("Exit {}", body["exitCode"])),
                _ => (),
            }
        } else if p["type"] == "response" {
            let cmd = p["command"].as_str().unwrap_or("");
            if self
                .pending
                .remove(&p["request_seq"].as_u64().unwrap_or(0))
                .is_some_and(|g| g != self.generation)
            {
                return Ok(());
            }
            if p["success"] == false {
                if self.stepping.is_some() && self.stepping == p["request_seq"].as_u64() {
                    self.stepping = None;
                    self.paused = true;
                    return Err(io::Error::other(format!(
                        "{cmd} · {}",
                        p["message"].as_str().unwrap_or("Шаг недоступен")
                    )));
                }
                log.push(&format!(
                    "{cmd}: {}",
                    p["message"]
                        .as_str()
                        .or_else(|| body["error"]["format"].as_str())
                        .unwrap_or("ошибка DAP")
                ));
                if matches!(cmd, "launch" | "initialize" | "configurationDone") {
                    self.stop(job)?
                }
                return Ok(());
            }
            match cmd {
                "initialize" => {
                    self.reverse = body["supportsStepBack"].as_bool().unwrap_or(false);
                    self.fallback = None;
                    self.request(job, "launch", self.launch.clone())?
                }
                "setBreakpoints" => {
                    for b in items(&body["breakpoints"]) {
                        if b["verified"] == false {
                            log.push(
                                b["message"]
                                    .as_str()
                                    .unwrap_or("Точка пока не подтверждена"),
                            )
                        }
                    }
                }
                "threads" => {
                    if let Some(id) = body["threads"][0]["id"].as_i64() {
                        self.thread = id;
                        self.trace(job)?
                    }
                }
                "stackTrace" => {
                    for frame in items(&body["stackFrames"]) {
                        let line = frame["line"].as_u64().unwrap_or(1) as usize;
                        self.live.stack.push(format!(
                            "{}  {}:{}",
                            frame["name"].as_str().unwrap_or("?"),
                            frame["source"]["name"].as_str().unwrap_or("?"),
                            line
                        ));
                    }
                    let f = &body["stackFrames"][0];
                    if let Some(path) = f["source"]["path"].as_str() {
                        self.live.location = Some((
                            path.into(),
                            f["line"].as_u64().unwrap_or(1).saturating_sub(1) as usize,
                        ))
                    }
                    if !f["id"].is_null() {
                        self.request(job, "scopes", json!({"frameId":f["id"]}))?
                    }
                }
                "scopes" => {
                    for scope in items(&body["scopes"]) {
                        if scope["presentationHint"] == "locals"
                            || matches!(
                                scope["name"].as_str(),
                                Some("Locals" | "Local" | "Arguments")
                            )
                        {
                            self.request(job,"variables",json!({"variablesReference":scope["variablesReference"],"count":100}))?
                        }
                    }
                }
                "variables" => {
                    for v in items(&body["variables"]).take(100) {
                        self.live.vars.push(format!(
                            "{} = {}",
                            v["name"].as_str().unwrap_or("?"),
                            v["value"]
                                .as_str()
                                .unwrap_or("")
                                .chars()
                                .take(240)
                                .collect::<String>()
                        ))
                    }
                }
                _ => (),
            }
        }
        Ok(())
    }
}
fn items(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_history_respects_count_and_size_limits() {
        let mut dbg = Debugger::default();
        for line in 0..70 {
            dbg.live.location = Some(("demo.py".into(), line));
            dbg.resume();
        }
        assert_eq!(dbg.history.len(), 64);
        assert_eq!(dbg.history[0].location.as_ref().unwrap().1, 6);
        for line in 70..73 {
            dbg.live.location = Some(("demo.py".into(), line));
            dbg.live.vars.push("a".repeat(1024 * 1024));
            dbg.resume();
        }
        assert_eq!(dbg.history.len(), 2);
        dbg.browse("stepBack").unwrap();
        assert_eq!(dbg.pause().location.as_ref().unwrap().1, 72);
        assert!(dbg.browse("reverseContinue").is_err());
        assert_eq!(dbg.pause().location.as_ref().unwrap().1, 72);
    }
}
