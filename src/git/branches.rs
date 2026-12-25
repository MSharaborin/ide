use super::{Action, operations::short_ref};
use crate::{App, Ask};
use std::io;

pub struct Branch {
    reference: String,
    upstream: String,
}

impl Branch {
    fn parse(line: &str) -> Option<Self> {
        let (reference, rest) = line.split_once('\t')?;
        let (upstream, symbolic) = rest.split_once('\t')?;
        // origin/HEAD and other symbolic aliases are not switch targets.
        if !symbolic.is_empty() {
            return None;
        }
        Some(Self {
            reference: reference.into(),
            upstream: upstream.into(),
        })
    }

    pub fn remote(&self) -> bool {
        self.reference.starts_with("refs/remotes/")
    }

    pub fn switch_action(&self, branches: &[Self]) -> io::Result<Action> {
        let name = short_ref(&self.reference);
        if !self.remote() {
            return Ok(Action::Switch(name.into()));
        }
        let (_, local) = name
            .split_once('/')
            .ok_or_else(|| io::Error::other("Не удалось определить имя удалённой ветки"))?;
        // A tracking branch may have been renamed locally. Prefer the usual name
        // when there are several matches, but never guess between other matches.
        let mut tracked = branches
            .iter()
            .filter(|b| b.upstream == self.reference)
            .filter_map(|b| b.reference.strip_prefix("refs/heads/"));
        if let Some(first) = tracked.next() {
            if first == local || tracked.clone().any(|other| other == local) {
                return Ok(Action::Switch(local.into()));
            }
            if tracked.next().is_some() {
                return Err(io::Error::other(format!(
                    "Несколько веток отслеживают {name} · b выберите локальную"
                )));
            }
            return Ok(Action::Switch(first.into()));
        }
        if branches
            .iter()
            .any(|b| b.reference.strip_prefix("refs/heads/") == Some(local))
        {
            return Err(io::Error::other(format!(
                "Локальная {local} уже существует и не отслеживает {name} · b выберите локальную"
            )));
        }
        Ok(Action::Track(self.reference.clone()))
    }
}

impl App {
    pub fn show_branches(&mut self, success: bool) {
        let Some(prompt) = &mut self.prompt else {
            return;
        };
        let Ask::Branches(branches) = &mut prompt.ask else {
            return;
        };
        if !success {
            self.prompt = None;
            self.message = "Не удалось загрузить ветки · см. журнал Git".into();
            return;
        }
        *branches = String::from_utf8_lossy(&self.git.raw)
            .lines()
            .filter_map(Branch::parse)
            .collect();
        if branches.is_empty() {
            self.prompt = None;
            self.message = "Нет веток · f обновить origin".into();
            return;
        }
        prompt.items = branches
            .iter()
            .map(|b| short_ref(&b.reference).to_owned())
            .collect();
    }
}
