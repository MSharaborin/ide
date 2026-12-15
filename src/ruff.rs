use super::*;
use runner::{Kind, Msg};
use std::{collections::VecDeque, process::Command, sync::mpsc::TryRecvError, time::Instant};

#[derive(Default)]
pub struct Checker {
    queue: VecDeque<(PathBuf, Instant)>,
    running: Option<Check>,
}

struct Check {
    job: Job,
    path: PathBuf,
    stamp: Instant,
    output: Vec<u8>,
    error: String,
}

impl Checker {
    pub fn enqueue(&mut self, b: &Buffer) {
        self.queue.retain(|(path, _)| path != &b.path);
        self.queue.push_back((b.path.clone(), b.changed));
    }
}

impl App {
    pub fn poll_ruff(&mut self) -> io::Result<bool> {
        if let Some(check) = &mut self.ruff.running {
            let Some(b) = self
                .tabs
                .iter_mut()
                .find(|b| b.path == check.path && b.changed == check.stamp)
            else {
                self.ruff.running = None;
                return Ok(false);
            };
            loop {
                match check.job.rx.try_recv() {
                    Ok(Msg::Raw(data)) => check.output = data,
                    Ok(Msg::Line(line) | Msg::Error(line)) => check.error = line,
                    Err(TryRecvError::Empty) => return Ok(false),
                    Err(TryRecvError::Disconnected) => break,
                    _ => (),
                }
            }
            let Some(code) = check.job.finished()? else {
                return Ok(false);
            };
            let check = self.ruff.running.take().unwrap();
            if !matches!(code, 0 | 1) {
                return Err(io::Error::other(format!("Ruff · {}", check.error)));
            }
            let items: Vec<serde_json::Value> = serde_json::from_slice(&check.output)?;
            b.set_diagnostics("ruff", &items);
            return Ok(true);
        }
        // Serialize saves from :wa so a large session never spawns a process per tab at once.
        while let Some((path, stamp)) = self.ruff.queue.pop_front() {
            if !self
                .tabs
                .iter()
                .any(|b| b.path == path && b.changed == stamp)
            {
                continue;
            }
            let config = self.settings.section("ruff");
            let rules = config["select"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(",");
            let mut cmd = Command::new(self.settings.executable("ruff"));
            cmd.args([
                "check",
                "--isolated",
                "--no-cache",
                "--no-fix",
                "--output-format",
                "json",
                "--select",
                &rules,
                "--",
            ])
            .arg(&path);
            let job = Job::spawn(&mut cmd, Kind::Ruff, &self.tree.root)
                .map_err(|e| io::Error::other(format!("Ruff · укажите tools.ruff · {e}")))?;
            self.ruff.running = Some(Check {
                job,
                path,
                stamp,
                output: vec![],
                error: String::new(),
            });
            break;
        }
        Ok(false)
    }
}
