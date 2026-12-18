use super::{Action, File, Git, Group, SyncStatus, command};
use crate::{
    App, Ask, View,
    runner::{Job, Kind},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}
use Operation::*;

// Submodules and linked worktrees have a per-worktree gitdir.
fn git_dir(root: &Path) -> Option<PathBuf> {
    let dir = root.join(".git");
    if dir.is_file() {
        let text = fs::read_to_string(dir).ok()?;
        Some(root.join(text.trim_end().strip_prefix("gitdir: ")?))
    } else {
        Some(dir)
    }
}

pub(super) fn common_dir(root: &Path) -> io::Result<PathBuf> {
    let dir = git_dir(root).ok_or_else(|| io::Error::other("Нет каталога Git"))?;
    Ok(fs::read_to_string(dir.join("commondir"))
        .map(|s| dir.join(s.trim_end()))
        .unwrap_or(dir))
}

impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Merge => "merge",
            Rebase => "rebase",
            CherryPick => "cherry-pick",
            Revert => "revert",
        }
    }

    pub fn detect(root: &Path) -> Option<Self> {
        let dir = git_dir(root)?;
        if dir.join("rebase-merge").is_dir() || dir.join("rebase-apply/rebasing").exists() {
            Some(Rebase)
        } else if dir.join("MERGE_HEAD").exists() {
            Some(Merge)
        } else if dir.join("CHERRY_PICK_HEAD").exists() {
            Some(CherryPick)
        } else if dir.join("REVERT_HEAD").exists() {
            Some(Revert)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Merge,
    Rebase,
    History,
    Compare,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Continue,
    Abort,
    Skip,
}

impl Step {
    fn flag(self) -> &'static str {
        match self {
            Self::Continue => "--continue",
            Self::Abort => "--abort",
            Self::Skip => "--skip",
        }
    }
}

pub struct Squash {
    count: usize,
    oldest: String,
    message: String,
    tip: String,
}

enum Plan {
    Start(Operation, String, bool),
    Resume(Operation, Step),
    File {
        path: PathBuf,
        status: String,
        ours: bool,
    },
    Squash(Squash),
}

pub struct Request {
    root: PathBuf,
    branch: String,
    plan: Plan,
}

pub fn short_ref(name: &str) -> &str {
    name.strip_prefix("refs/heads/")
        .or_else(|| name.strip_prefix("refs/remotes/"))
        .unwrap_or(name)
}

fn absent(status: &str, ours: bool) -> bool {
    if ours {
        matches!(status, "DD" | "DU" | "UA")
    } else {
        matches!(status, "DD" | "UD" | "AU")
    }
}

impl App {
    pub fn git_targets(&mut self, target: Target) -> io::Result<()> {
        self.check_git()?;
        self.git.start(Action::Targets(target))
    }

    pub fn show_targets(&mut self, target: Target) {
        let names: Vec<_> = String::from_utf8_lossy(&self.git.raw)
            .lines()
            .filter(|s| !s.ends_with("/HEAD"))
            .filter(|s| {
                target == Target::History || s.strip_prefix("refs/heads/") != Some(&self.git.branch)
            })
            .map(str::to_owned)
            .collect();
        if names.is_empty() {
            self.message = "Нет других веток · f обновить origin".into();
            return;
        }
        let items = names
            .iter()
            .map(|name| short_ref(name).to_owned())
            .collect();
        let label = match target {
            Target::Merge => "Merge · влить ветку",
            Target::Rebase => "Rebase · новая база",
            Target::History => "История ветки",
            Target::Compare => "Сравнить с веткой",
        };
        self.ask(Ask::GitTarget(target, names), label, items);
    }

    pub fn select_git_target(&mut self, target: Target, name: &str) -> io::Result<()> {
        match target {
            Target::Compare => self.compare(Some(name.into()), false),
            Target::History => {
                let other = name.strip_prefix("refs/heads/") != Some(&self.git.branch);
                self.git.history_ref = other.then(|| name.to_owned());
                self.git.start(Action::History(0))
            }
            Target::Merge => self.confirm_plan(Plan::Start(Merge, name.into(), false)),
            Target::Rebase => self.confirm_plan(Plan::Start(Rebase, name.into(), false)),
        }
    }

    pub fn history_operation(&mut self, key: char) -> io::Result<()> {
        let Some(history) = &self.git.history else {
            return Ok(());
        };
        let Some(commit) = history.commits.get(history.selected) else {
            return Ok(());
        };
        if key == 's' {
            let count = history.page * 100 + history.selected + 1;
            if self.git.history_ref.is_some() || count < 2 {
                return Err(io::Error::other(
                    "Squash · выберите второй или более ранний коммит текущей ветки",
                ));
            }
            let squash = Squash {
                count,
                oldest: commit.id.clone(),
                message: String::new(),
                tip: if history.page == 0 {
                    history.commits[0].id.clone()
                } else {
                    String::new()
                },
            };
            self.ask(
                Ask::Squash(squash),
                &format!("Squash · {count} коммитов · сообщение"),
                vec![],
            );
            return Ok(());
        }
        let op = if key == 'p' { CherryPick } else { Revert };
        self.confirm_plan(Plan::Start(op, commit.id.clone(), commit.merge))
    }

    pub fn squash_message(&mut self, mut squash: Squash, message: &str) -> io::Result<()> {
        if message.is_empty() {
            return Err(io::Error::other("Введите сообщение объединённого коммита"));
        }
        squash.message = message.to_owned();
        self.confirm_plan(Plan::Squash(squash))
    }

    pub fn git_step(&mut self, step: Step) -> io::Result<()> {
        let op = self
            .git
            .progress
            .ok_or_else(|| io::Error::other("Нет приостановленной операции Git · r обновить"))?;
        if op == Merge && step == Step::Skip {
            return Err(io::Error::other("В merge нет шага Skip"));
        }
        self.confirm_plan(Plan::Resume(op, step))
    }

    pub fn choose_conflict_file(&mut self, ours: bool) -> io::Result<()> {
        let Some((Group::Conflicts, file)) = self.git.selected() else {
            return Err(io::Error::other("Выберите файл в Conflicts"));
        };
        self.confirm_plan(Plan::File {
            path: file.path.clone(),
            status: file.status.clone(),
            ours,
        })
    }

    fn confirm_plan(&mut self, plan: Plan) -> io::Result<()> {
        self.check_git()?;
        let description = match &plan {
            Plan::Start(op, name, mainline) => {
                let target = if matches!(op, CherryPick | Revert) {
                    &name[..8]
                } else {
                    short_ref(name)
                };
                let suffix = if *mainline {
                    " · родитель 1"
                } else if *op == Rebase {
                    " · переписать историю"
                } else {
                    ""
                };
                if *op == Merge {
                    format!("merge {target} → {}", self.git.branch)
                } else {
                    format!("{} {target}{suffix}", op.name())
                }
            }
            Plan::Resume(op, step) => {
                let warning = if *step == Step::Continue {
                    ""
                } else {
                    " · отбросить решения"
                };
                format!("{} {}{warning}", op.name(), step.flag())
            }
            Plan::File { path, status, ours } => {
                let side = if *ours { "ours" } else { "theirs" };
                let verb = if absent(status, *ours) {
                    "удалить"
                } else {
                    "заменить целиком"
                };
                format!("{side} · {verb} {}", path.display())
            }
            Plan::Squash(s) => format!(
                "Squash от {} до HEAD включительно · переписать {} коммитов",
                &s.oldest[..8],
                s.count
            ),
        };
        let req = Request {
            root: self.git.root.clone(),
            branch: self.git.branch.clone(),
            plan,
        };
        self.ask(
            Ask::GitConfirm(Box::new(req)),
            &format!("[y/N] {description}"),
            vec![],
        );
        Ok(())
    }

    pub fn confirm_git(&mut self, request: Request) -> io::Result<()> {
        self.ready_for_git(&request)?;
        self.git_action(Action::Check(request))
    }

    fn ready_for_git(&self, req: &Request) -> io::Result<()> {
        self.check_git()?;
        if self.git.root != req.root || self.git.branch != req.branch {
            return Err(io::Error::other(
                "Репозиторий или ветка изменились · повторите операцию",
            ));
        }
        if self.job.is_some()
            || self
                .tabs
                .iter()
                .any(|b| b.dirty() && b.path.starts_with(&req.root))
        {
            return Err(io::Error::other("Сохраните файлы и завершите запуск"));
        }
        Ok(())
    }

    pub fn execute_checked_git(&mut self) -> io::Result<()> {
        let req = self.git.plan.take().unwrap();
        self.ready_for_git(&req)?;
        let git = &mut self.git;
        if matches!(req.plan, Plan::Start(..) | Plan::Squash(_)) {
            if git.progress.is_some() {
                return Err(io::Error::other(
                    "Завершите текущую операцию · C продолжить · A отменить",
                ));
            }
            if git.files.iter().any(|f| f.status != "??") {
                return Err(io::Error::other(
                    "Сначала закоммитьте или уберите незавершённые правки Git",
                ));
            }
        }
        let mut cmd = command();
        let mut kind = Kind::Git;
        let label = match &req.plan {
            Plan::Start(op, target, mainline) => {
                cmd.arg(op.name());
                match op {
                    Merge => {
                        cmd.args(["--no-edit", "--no-autostash"]);
                    }
                    Rebase => {
                        cmd.args(["--no-autostash", "--no-update-refs"]);
                    }
                    CherryPick | Revert => {
                        if *op == Revert {
                            cmd.arg("--no-edit");
                        }
                        if *mainline {
                            cmd.args(["-m", "1"]);
                        }
                    }
                }
                cmd.arg(target);
                op.name()
            }
            Plan::Resume(op, step) => {
                if git.progress != Some(*op) {
                    return Err(io::Error::other("Операция Git изменилась"));
                }
                if *step == Step::Continue && git.files.iter().any(File::conflicted) {
                    return Err(io::Error::other(
                        "Сначала решите конфликты и добавьте файлы в индекс клавишей a",
                    ));
                }
                if *step == Step::Continue && git.files.iter().any(|f| Group::Unstaged.includes(f))
                {
                    return Err(io::Error::other(
                        "Остались правки вне индекса · проверьте Unstaged",
                    ));
                }
                cmd.args([op.name(), step.flag()]);
                op.name()
            }
            Plan::File { path, status, ours } => {
                if !git
                    .files
                    .iter()
                    .any(|f| f.path == *path && f.status == *status && f.conflicted())
                {
                    return Err(io::Error::other("Конфликт уже изменился · r обновить"));
                }
                if absent(status, *ours) {
                    cmd.args(["rm", "--"]).arg(path);
                } else {
                    cmd.args(["checkout", if *ours { "--ours" } else { "--theirs" }, "--"])
                        .arg(path);
                }
                if *ours { "ours" } else { "theirs" }
            }
            Plan::Squash(s) => {
                if git.unborn || git.branch.is_empty() || git.branch.contains(' ') {
                    return Err(io::Error::other("Squash требует локальной ветки"));
                }
                kind = Kind::SquashRange;
                cmd.args([
                    "rev-list",
                    "--first-parent",
                    "--parents",
                    "-n",
                    &s.count.to_string(),
                    "HEAD",
                ]);
                "squash"
            }
        };
        git.spawn_operation(&mut cmd, kind)?;
        git.sync = Some(SyncStatus { label, exit: None });
        if matches!(kind, Kind::SquashRange) {
            git.plan = Some(req);
        }
        git.diff = None;
        git.compare = None;
        git.history = None;
        git.history_ref = None;
        self.restoring = Default::default();
        self.view = View::File;
        Ok(())
    }
}

impl Git {
    fn spawn_operation(&mut self, cmd: &mut Command, kind: Kind) -> io::Result<()> {
        if !self.root.join(".git").exists() {
            return Err(io::Error::other("Репозиторий недоступен"));
        }
        self.job = Some(Job::spawn(cmd, kind, &self.root)?);
        self.raw.clear();
        Ok(())
    }

    // Write the new object first. Only move the named branch if its old tip
    // still matches. Neither the worktree nor the index needs a reset.
    pub fn squash_next(&mut self, kind: Kind) -> io::Result<()> {
        let mut req = self.plan.take().unwrap();
        let Plan::Squash(s) = &mut req.plan else {
            unreachable!()
        };
        let mut cmd = command();
        let output = std::str::from_utf8(&self.raw)
            .map_err(io::Error::other)?
            .trim();
        if matches!(kind, Kind::SquashRange) {
            let mut parent = None;
            let mut count = 0;
            let mut oldest = "";
            for mut ids in output.lines().map(str::split_ascii_whitespace) {
                oldest = ids.next().unwrap_or_default();
                if count == 0 {
                    if !s.tip.is_empty() && s.tip != oldest {
                        return Err(io::Error::other("HEAD изменился · обновите историю"));
                    }
                    s.tip = oldest.to_owned();
                }
                parent = ids.next();
                if ids.next().is_some() {
                    return Err(io::Error::other(
                        "Squash доступен только для линейной истории без merge-коммитов",
                    ));
                }
                count += 1;
            }
            if count != s.count || oldest != s.oldest {
                return Err(io::Error::other(
                    "История изменилась · обновите список коммитов",
                ));
            }
            cmd.arg("commit-tree").arg(format!("{}^{{tree}}", s.tip));
            if let Some(parent) = parent {
                cmd.args(["-p", parent]);
            } else {
                // rev-list reports a shallow boundary as a root, hiding its parents.
                if common_dir(&self.root)?.join("shallow").try_exists()? {
                    return Err(io::Error::other(
                        "Squash до начала неполной истории недоступен",
                    ));
                }
            }
            cmd.args(["-m", &s.message]);
            self.spawn_operation(&mut cmd, Kind::SquashObject)?;
            self.plan = Some(req);
        } else {
            if output.len() != s.tip.len() || !output.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(io::Error::other("Не удалось создать объект коммита"));
            }
            cmd.args([
                "update-ref",
                "-m",
                "IDE squash",
                &format!("refs/heads/{}", req.branch),
                output,
                &s.tip,
            ]);
            self.spawn_operation(&mut cmd, Kind::Git)?;
        }
        Ok(())
    }
}
