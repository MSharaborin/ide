use super::*;
use git::Action;
use serde_json::json;
use std::{
    process::Command,
    thread,
    time::{Duration, Instant},
};
use tempfile::tempdir;

mod git_blame;
mod git_operations;

#[test]
fn unicode_history_and_disk_conflict() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("тест.py");
    fs::write(&path, "ёж\r\n").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    b.go(0, 1);
    b.insert("中\nаб");
    b.save().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "ё中\r\nабж\r\n");
    b.undo();
    assert!(b.dirty());
    assert_eq!(b.line(), "ёж");
    b.redo();
    assert!(!b.dirty());
    b.query = Some(regex::Regex::new("中").unwrap());
    assert!(b.find(false));
    assert_eq!((b.y, b.x), (0, 1));
    b.erase(true);
    b.go(1, 0);
    b.erase(true);
    assert_eq!(b.line(), "中абж");
    fs::write(&path, "external changes").unwrap();
    assert!(b.save().is_err());
    assert_eq!(fs::read_to_string(path).unwrap(), "external changes");
}

#[test]
fn disk_refresh_preserves_view_and_clamps_shorter_files() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "old\nabc\nlong line").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    b.go(2, 6);
    b.top = 1;
    b.left = 2;
    b.points.extend([0, 2]);
    b.query = Some(regex::Regex::new("abc").unwrap());
    b.anchor = Some(Selection::Text(2, 2));
    let before = b.changed;
    assert!(!b.poll_disk());
    let temp = dir.path().join("replacement");
    fs::write(&temp, "new\nabc\nlong line").unwrap();
    fs::rename(temp, &path).unwrap();
    assert!(b.poll_disk());
    assert_ne!(before, b.changed);
    assert_eq!(b.lines[0], "new");
    assert_eq!((b.y, b.x, b.top, b.left), (2, 6, 1, 2));
    assert!(b.anchor.is_none());
    assert!(b.query.is_some());
    assert!(!b.dirty());
    fs::write(&path, "я").unwrap();
    assert!(b.poll_disk());
    assert_eq!((b.y, b.x, b.top, b.left), (0, 1, 0, 1));
    assert_eq!(b.points.into_iter().collect::<Vec<_>>(), [0]);
}

#[test]
fn disk_refresh_waits_for_local_undo_and_ignores_own_saves() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("a.txt");
    fs::write(&path, "one").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    b.insert("local ");
    b.save().unwrap();
    assert!(!b.poll_disk());
    b.undo();
    assert_eq!(b.line(), "one");
    assert!(b.dirty());
    fs::write(&path, "agent").unwrap();
    assert!(b.poll_disk());
    assert!(!b.poll_disk());
    assert!(b.disk_warning().is_some());
    assert!(b.save().is_err());
    assert_eq!(b.line(), "one");
    assert_eq!(fs::read_to_string(&path).unwrap(), "agent");
    b.redo();
    assert!(!b.dirty());
    assert!(b.poll_disk());
    assert_eq!(b.line(), "agent");
    assert!(b.disk_warning().is_none());
    fs::write(&path, b"binary\0").unwrap();
    assert!(b.poll_disk());
    assert!(b.disk_warning().is_some());
    assert_eq!(b.line(), "agent");
    fs::write(&path, "fixed\r\n").unwrap();
    assert!(b.poll_disk());
    assert!(b.disk_warning().is_none());
    b.go(0, 0);
    b.insert("ok ");
    b.save().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "ok fixed\r\n");
}

#[test]
fn disk_refresh_keeps_project_replacement_preview_consistent() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("a.txt");
    fs::write(&path, "old").unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&path).unwrap();
    a.substitution("old/new/p").unwrap();
    fs::write(&path, "old from agent").unwrap();
    a.last_disk_poll = Instant::now() - Duration::from_secs(1);
    a.tick().unwrap();
    assert_eq!(a.tabs[0].line(), "old");
    assert!(a.handle(Key::Ch('y')).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "old from agent");
    a.tick().unwrap();
    assert_eq!(a.tabs[0].line(), "old from agent");
}

#[test]
fn bounded_output() {
    let mut l = Log::default();
    for i in 0..5100 {
        l.push(&i.to_string());
    }
    assert_eq!(l.lines.len(), 5000);
    assert_eq!(l.lines.front().unwrap(), "100");
    l.push(&"ф".repeat(1_100_000));
    assert_eq!(l.lines.len(), 1);
    assert_eq!(l.lines[0].len(), 2 * 1024 * 1024);
}
#[test]
fn tree_lazy_and_filtered() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    for d in [
        "target",
        "node_modules",
        ".git",
        ".venv",
        "__pycache__",
        "src",
    ] {
        fs::create_dir(root.join(d)).unwrap();
        fs::write(root.join(d).join("main.rs"), "").unwrap();
    }
    let mut t = Tree::new(root.into()).unwrap();
    assert_eq!(t.rows.len(), 1);
    t.toggle().unwrap();
    assert_eq!(t.rows.len(), 2);
    assert_eq!(t.files(), ["src/main.rs"]);
    assert!(explorer::child(root, "../bad").is_err());
}
#[test]
fn cargo_multiple_targets() {
    let input = json!({"packages":[{"name":"tools","targets":[{"name":"tools","kind":["lib"]},{"name":"one","kind":["bin"]},{"name":"two","kind":["bin"]}]}]});
    let bins = runner::binaries(input.to_string().as_bytes()).unwrap();
    assert_eq!(
        bins,
        vec![
            ("tools".into(), "one".into()),
            ("tools".into(), "two".into())
        ]
    );
}
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{:?}: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}
fn configure(dir: &Path) {
    for (name, value) in [
        ("user.email", "ide@example.invalid"),
        ("user.name", "Test"),
        ("commit.gpgSign", "false"),
        ("core.hooksPath", "/dev/null"),
    ] {
        git(dir, &["config", "--local", name, value]);
    }
}

#[test]
fn private_project_before_git_init_and_explicit_shared_roots() {
    let temp = tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let mut app = App::new(root.clone()).unwrap();
    app.toggle_source(false).unwrap();
    fs::create_dir_all(root.join(".venv/bin")).unwrap();
    std::os::unix::fs::symlink("/bin/sh", root.join(".venv/bin/python")).unwrap();
    app.set_venv(".venv").unwrap();
    let local = fs::read(root.join(".ide/project.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&local).unwrap(),
        json!({"source_roots":["src"],"venv":".venv"})
    );
    git(&root, &["init", "-b", "main"]);
    git(&root, &["add", "."]);
    assert!(git(&root, &["ls-files", "--", ".ide"]).is_empty());
    app.share_project_config().unwrap();
    drain(&mut app);
    assert_eq!(
        git(&root, &["status", "--porcelain", "-uall", "--", ".ide"]),
        "?? .ide/shared.json"
    );
    git(&root, &["add", "."]);
    assert_eq!(git(&root, &["ls-files", "--", ".ide"]), ".ide/shared.json");
    let shared = fs::read(root.join(".ide/shared.json")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&shared).unwrap(),
        json!({"source_roots":["src"]})
    );

    let copy = tempdir().unwrap();
    let other = copy.path();
    fs::create_dir(other.join(".ide")).unwrap();
    fs::write(other.join(".ide/shared.json"), &shared).unwrap();
    let mut teammate = App::new(other.into()).unwrap();
    teammate.reload_project_config().unwrap();
    assert_eq!(teammate.settings.sources(other), [other.join("src")]);
    assert!(teammate.settings.venv(other).is_none());
    assert!(!other.join(".ide/project.json").exists());
    teammate.toggle_source(true).unwrap();
    assert_eq!(
        teammate.settings.sources(other),
        [other.join("src"), other.into()]
    );
    assert_eq!(fs::read(other.join(".ide/shared.json")).unwrap(), shared);

    git(&root, &["add", "-f", ".ide/project.json"]);
    assert!(app.toggle_source(true).is_err());
    assert_eq!(fs::read(root.join(".ide/project.json")).unwrap(), local);
}

#[test]
fn project_editor_validates_before_saving_and_keeps_unsaved_changes() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let mut app = App::new(root.into()).unwrap();
    app.open_project_config().unwrap();
    let file = root.join(".ide/project.json");
    let before = fs::read(&file).unwrap();
    app.tabs[0].insert("!");
    assert!(app.toggle_source(true).is_err());
    assert!(app.save_buffer(0).is_err());
    assert_eq!(fs::read(&file).unwrap(), before);
    app.tabs[0].undo();
    app.toggle_source(true).unwrap();
    assert_eq!(app.settings.sources(root), [root.to_owned()]);
    assert!(app.tabs[0].lines.join("\n").contains("source_roots"));
    app.change_project_config("source_roots", json!(["../outside"]))
        .unwrap();
    assert!(app.share_project_config().is_err());
    assert!(!root.join(".ide/shared.json").exists());
}

fn drain(a: &mut App) {
    let start = Instant::now();
    while a.git.job.is_some() || a.job.is_some() || a.blame.running() {
        assert!(start.elapsed() < Duration::from_secs(12), "job timeout");
        a.tick().unwrap();
        thread::sleep(Duration::from_millis(5));
    }
}
fn action(a: &mut App, act: Action) {
    a.git_action(act).unwrap();
    drain(a);
    assert!(
        !a.git
            .log
            .lines
            .iter()
            .any(|l| l.starts_with("fatal:") || l.starts_with("error:")),
        "{:?}",
        a.git.log.lines
    );
}
#[test]
fn git_init_prompts_for_origin_without_staging_or_publishing() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("demo.py"), "print(1)\n").unwrap();
    let mut app = App::new(root.into()).unwrap();
    app.open(&root.join("demo.py")).unwrap();
    for ch in " gi".chars() {
        press(&mut app, Key::Ch(ch));
    }
    assert_eq!(git(root, &["symbolic-ref", "--short", "HEAD"]), "main");
    assert!(matches!(app.prompt.as_ref().unwrap().ask, Ask::Origin));
    assert_eq!(app.git.files[0].status, "??");
    press(&mut app, Key::Esc);
    assert!(root.join(".git").is_dir());
    assert!(git(root, &["remote"]).is_empty());
    press(&mut app, Key::Ch('i'));
    let url = "git@example.org:group/project.git";
    press(&mut app, Key::Paste(url.into()));
    press(&mut app, Key::Enter);
    assert_eq!(git(root, &["remote", "get-url", "origin"]), url);
    assert!(git(root, &["ls-files"]).is_empty());
    assert!(app.git.unborn);
    assert!(!app.git.upstream);
    assert!(app.git.log.lines.iter().all(|l| !l.contains(url)));
}

#[test]
fn git_service_picker_handles_an_unversioned_project_and_retargeted_links() {
    use std::os::unix::fs::symlink;
    let temp = tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let project = parent.join("workspace");
    let link = project.join("api");
    fs::create_dir(&project).unwrap();
    for service in ["one", "two"] {
        git(&parent, &["init", "-b", service, service]);
        fs::create_dir(parent.join(service).join("src")).unwrap();
    }
    symlink("../one/src", &link).unwrap();
    symlink("api", project.join("alias")).unwrap();
    symlink("absent", project.join("broken")).unwrap();
    symlink(".", project.join("loop")).unwrap();
    let mut app = App::new(project.clone()).unwrap();
    let list = |app: &mut App| {
        app.pick_repository().unwrap();
        let start = Instant::now();
        loop {
            app.poll_repositories();
            let p = app.prompt.as_ref().unwrap();
            if matches!(&p.ask, Ask::Repositories(r) if !r.scanning) {
                assert_eq!(p.items.len(), 2);
                assert!(p.items[0].contains("без Git"));
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            thread::sleep(Duration::from_millis(5));
        }
        press(app, Key::Down);
    };
    list(&mut app);
    fs::remove_file(&link).unwrap();
    symlink("../two/src", &link).unwrap();
    assert!(app.handle(Key::Enter).is_err());
    assert_eq!(app.git.root, project);
    list(&mut app);
    press(&mut app, Key::Enter);
    assert_eq!(app.git.root, parent.join("two"));
    assert_eq!(app.git.branch, "two");
    assert_eq!(app.tree.root, project);
    assert!(!project.join(".git").exists());
    list(&mut app);
    press(&mut app, Key::Home);
    press(&mut app, Key::Enter);
    assert_eq!(app.git.root, project);
    assert!(app.git.branch.is_empty());
}

#[test]
fn git_submodule_status_and_index_are_independent_from_parent() {
    let temp = tempdir().unwrap();
    let parent = temp.path().canonicalize().unwrap();
    let project = parent.join("project");
    let source = parent.join("source");
    let service = project.join("nested");
    for path in [&source, &project] {
        fs::create_dir(path).unwrap();
        git(path, &["init", "-b", "main"]);
        configure(path);
        fs::write(path.join("same.txt"), "base\n").unwrap();
        git(path, &["add", "same.txt"]);
        git(path, &["commit", "-m", "base"]);
    }
    git(
        &project,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            source.to_str().unwrap(),
            "nested",
        ],
    );
    git(&project, &["commit", "-am", "add service"]);
    git(&service, &["switch", "--detach"]);
    fs::write(service.join("same.txt"), "child\n").unwrap();
    fs::write(project.join("same.txt"), "parent\n").unwrap();
    assert!(service.join(".git").is_file());
    let mut app = App::new(project.clone()).unwrap();
    drain(&mut app);
    app.git = Git::for_repository(&project, Some(Path::new("nested")), &service).unwrap();
    action(&mut app, Action::Status);
    assert!(app.git.branch.contains("HEAD"));
    assert_eq!(app.git.files.len(), 1);
    action(&mut app, Action::Stage);
    assert_eq!(
        git(&service, &["diff", "--cached", "--name-only"]),
        "same.txt"
    );
    assert!(git(&project, &["diff", "--cached", "--name-only"]).is_empty());
    fs::rename(service.join(".git"), service.join("old-git")).unwrap();
    assert!(app.git.start(Action::Unstage).is_err());
}

#[test]
fn git_setup_keeps_existing_repo_and_remote() {
    let temp = tempdir().unwrap();
    let root = temp.path();
    git(root, &["init", "-b", "dev"]);
    git(
        root,
        &[
            "remote",
            "add",
            "upstream",
            "https://example.org/upstream.git",
        ],
    );
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    let mut app = App::new(sub.clone()).unwrap();
    action(&mut app, Action::Init);
    assert!(matches!(app.prompt.as_ref().unwrap().ask, Ask::Origin));
    // Another client may set origin while the prompt is open.
    git(
        root,
        &["remote", "add", "origin", "https://example.org/old.git"],
    );
    press(&mut app, Key::Paste("https://example.org/new.git".into()));
    press(&mut app, Key::Enter);
    assert!(app.message.contains("Не удалось"));
    action(&mut app, Action::Init);
    assert!(app.prompt.is_none());
    assert!(app.message.contains("уже настроен"));
    assert!(!sub.join(".git").exists());
    assert_eq!(app.git.branch, "dev");
    assert_eq!(
        git(root, &["remote", "get-url", "origin"]),
        "https://example.org/old.git"
    );
    assert_eq!(git(root, &["remote"]), "origin\nupstream");
}

#[test]
fn git_origin_accepts_clone_urls_only() {
    for url in [
        "https://example.org/g/repo.git",
        "ssh://git@example.org:2222/g/repo",
        "git@example.org:g/repo.git",
        "file:///tmp/test.git",
    ] {
        assert!(git::valid_origin(url));
    }
    for url in [
        "",
        "git clone https://example.org/x",
        "https://",
        "https://user:pass@example.org/x",
        "ext::command",
        "-x:foo",
        "two\nlines",
    ] {
        assert!(!git::valid_origin(url));
    }
}

#[test]
fn commit_editor_keeps_failed_draft_and_commits_only_the_index() {
    use Key::*;
    let temp = tempdir().unwrap();
    let root = temp.path();
    git(root, &["init", "-b", "main"]);
    configure(root);
    let file = root.join("demo.py");
    fs::write(&file, "first\n").unwrap();
    let mut app = App::new(root.into()).unwrap();
    app.open(&file).unwrap();
    for ch in " gc".chars() {
        press(&mut app, Ch(ch));
    }
    assert!(app.panel == Some(Panel::Git) && app.focus == Focus::Panel);
    press(&mut app, Enter);
    assert!(matches!(app.prompt.as_ref().unwrap().ask, Ask::Commit));
    assert!(app.message.contains("Введите сообщение"));
    press(&mut app, Paste("Тет".into()));
    press(&mut app, Left);
    press(&mut app, Ch('с'));
    press(&mut app, Enter);
    assert!(app.git.unborn);
    assert_eq!(app.git.commit_draft, "Тест");
    assert!(app.message.contains("Коммит не создан"));
    press(&mut app, Ch('a'));
    fs::write(&file, "later\n").unwrap();
    press(&mut app, Ch('c'));
    press(&mut app, Paste("\r\n\r\nОписание".into()));
    press(&mut app, Enter);
    assert!(app.prompt.is_none() && app.git.commit_draft.is_empty());
    assert_eq!(git(root, &["log", "-1", "--format=%B"]), "Тест\n\nОписание");
    assert_eq!(git(root, &["show", "HEAD:demo.py"]), "first");
    assert_eq!(fs::read_to_string(file).unwrap(), "later\n");
    assert_eq!(app.git.files[0].status, " M");
}

#[test]
fn git_local_roundtrip() {
    let temp = tempdir().unwrap();
    let root = temp.path().join("checkout");
    git(temp.path(), &["init", "--bare", "-b", "main", "remote.git"]);
    git(temp.path(), &["clone", "remote.git", "checkout"]);
    configure(&root);
    let path = root.join("file name.py");
    fs::write(&path, "print(123)\n").unwrap();
    let mut app = App::new(root.clone()).unwrap();
    drain(&mut app);
    assert_eq!(app.git.branch, "main");
    assert_eq!(app.git.files[0].status, "??");
    action(&mut app, Action::History(0));
    assert!(app.git.history.as_ref().unwrap().commits.is_empty());
    press(&mut app, Key::Esc);
    action(&mut app, Action::Diff(false));
    assert!(app.view == View::Diff);
    assert_eq!(
        app.git.diff.as_ref().unwrap().rows[1]
            .right
            .as_ref()
            .unwrap()
            .1,
        "print(123)"
    );
    action(&mut app, Action::Toggle);
    assert!(app.git.files[0].staged());
    action(&mut app, Action::Toggle);
    assert!(!app.git.files[0].staged());
    action(&mut app, Action::Toggle);
    action(&mut app, Action::Diff(true));
    assert!(app.git.diff.as_ref().unwrap().source.version == diff::Version::Index);
    action(&mut app, Action::Commit("initial".into()));
    assert!(app.git.files.is_empty());
    app.handle(Key::Ch('P')).unwrap();
    let sync = app.git.sync.as_ref().unwrap();
    assert_eq!(sync.label, "P  Push");
    assert_eq!(sync.exit, None);
    drain(&mut app);
    assert_eq!(app.git.sync.as_ref().unwrap().exit, Some(0));
    assert!(app.git.upstream);
    action(&mut app, Action::Create("test".into()));
    assert!(app.git.sync.is_none());
    assert_eq!(app.git.branch, "test");
    action(&mut app, Action::Branches);
    assert!(
        app.prompt
            .take()
            .unwrap()
            .items
            .contains(&"main".to_owned())
    );
    action(&mut app, Action::Switch("main".into()));
    assert_eq!(app.git.branch, "main");
    git(temp.path(), &["clone", "remote.git", "second"]);
    let second = temp.path().join("second");
    configure(&second);
    fs::write(second.join("file name.py"), "print(456)\n").unwrap();
    git(&second, &["commit", "-am", "update"]);
    git(&second, &["push"]);
    app.open(&path).unwrap();
    let head = git(&root, &["rev-parse", "HEAD"]);
    app.tabs[0].insert("#");
    for ch in " gf".chars() {
        press(&mut app, Key::Ch(ch));
    }
    let sync = app.git.sync.as_ref().unwrap();
    assert_eq!(sync.label, "f  Fetch");
    assert_eq!(sync.exit, Some(0));
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(&root, &["rev-parse", "origin/main"]),
        git(&second, &["rev-parse", "HEAD"])
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "print(123)\n");
    assert_eq!(app.tabs[0].line(), "#print(123)");
    app.tabs[0].undo();
    for ch in " gp".chars() {
        press(&mut app, Key::Ch(ch));
    }
    let sync = app.git.sync.as_ref().unwrap();
    assert_eq!(sync.label, "p  Pull");
    assert_eq!(sync.exit, Some(0));
    assert_eq!(app.tabs[0].line(), "print(456)");
    app.tabs[0].insert("#");
    assert!(app.git_action(Action::Switch("test".into())).is_err());
}
#[test]
fn stop_process_group() {
    let d = tempdir().unwrap();
    let mut a = App::new(d.path().into()).unwrap();
    a.job = Some(Job::spawn(Command::new("sleep").arg("60"), runner::Kind::Run, d.path()).unwrap());
    a.stop().unwrap();
    drain(&mut a);
    assert!(a.log.lines.back().unwrap().ends_with("-1"));
}
#[test]
fn dap_transport_and_steps() {
    let d = tempdir().unwrap();
    let mut job = Job::spawn(&mut Command::new("cat"), runner::Kind::Dap, d.path()).unwrap();
    let mut dbg = Debugger::default();
    let mut log = Log::default();
    let path = d.path().join("пример.rs");
    let points = debug::Points::from([(path.clone(), vec![2])]);
    let read = |job: &Job| {
        let runner::Msg::Packet(p) = job.rx.recv_timeout(Duration::from_secs(2)).unwrap() else {
            panic!("missing packet")
        };
        p
    };
    dbg.receive(
        &mut job,
        json!({"event":"initialized","type":"event"}),
        &points,
        &mut log,
    )
    .unwrap();
    let request = read(&job);
    assert_eq!(request["arguments"]["breakpoints"][0]["line"], 3);
    assert_eq!(read(&job)["command"], "configurationDone");
    for step in [
        "next",
        "stepIn",
        "stepOut",
        "continue",
        "stepBack",
        "reverseContinue",
    ] {
        if step == "stepBack" {
            dbg.receive(
                &mut job,
                json!({"type":"event","event":"capabilities",
                "body":{"capabilities":{"supportsStepBack":true}}}),
                &points,
                &mut log,
            )
            .unwrap();
        }
        dbg.receive(
            &mut job,
            json!({"type":"event","event":"stopped","body":{"threadId":42}}),
            &points,
            &mut log,
        )
        .unwrap();
        let trace = read(&job);
        assert_eq!(trace["command"], "stackTrace");
        dbg.receive(&mut job,json!({"type":"response","command":"stackTrace","request_seq":trace["seq"],"body":{"stackFrames":[{"id":7,"line":3,"name":"main","source":{"path":path}}]}}),&points,&mut log).unwrap();
        assert_eq!(dbg.pause().location, Some((path.clone(), 2)));
        assert_eq!(read(&job)["arguments"]["frameId"], 7);
        dbg.step(&mut job, step).unwrap();
        let request = read(&job);
        assert_eq!(request["command"], step);
        assert_eq!(request["arguments"]["threadId"], 42);
        assert!(!dbg.paused);
        if step == "reverseContinue" {
            let result = dbg.receive(
                &mut job,
                json!({"type":"response","command":step,
                "request_seq":request["seq"], "success":false, "message":"cannot rewind"}),
                &points,
                &mut log,
            );
            assert!(result.unwrap_err().to_string().contains("cannot rewind"));
            assert!(dbg.paused);
            assert_eq!(dbg.pause().location, Some((path.clone(), 2)));
        }
    }
}

#[test]
fn breakpoint_navigation_wraps_across_open_tabs() {
    let d = tempdir().unwrap();
    let mut app = App::new(d.path().into()).unwrap();
    for name in ["first.py", "second.py"] {
        let path = d.path().join(name);
        fs::write(&path, "a = 1\nb = 2\nprint(a + b)\n").unwrap();
        app.open(&path).unwrap();
    }
    assert!(app.jump_breakpoint(true).is_err());
    app.tabs[0].points.extend([0, 2]);
    app.tabs[1].points.insert(1);
    for (forward, tab, row) in [
        (true, 1, 1),
        (true, 0, 0),
        (true, 0, 2),
        (false, 0, 0),
        (false, 1, 1),
    ] {
        app.jump_breakpoint(forward).unwrap();
        assert_eq!((app.tab, app.tabs[app.tab].y), (tab, row));
    }
}

#[test]
fn incremental_stdout() {
    let mut log = Log::default();
    log.append("вы");
    assert_eq!(log.lines[0], "вы");
    log.append("вод\r\nтест");
    log.append(" 2\n");
    assert_eq!(log.lines, ["вывод", "тест 2"]);
}

#[test]
fn ctrl_f_searches_selected_text_and_tab_reuses_it_in_the_project() {
    use Key::*;
    let dir = tempdir().unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    let path = dir.path().join("first.txt");
    let other = dir.path().join("other.txt");
    fs::write(&path, "ёж+1 ёж+1\nёж1").unwrap();
    fs::write(&other, "ёж+1").unwrap();
    app.open(&other).unwrap();
    app.open(&path).unwrap();

    // Select backwards, including the literal '+' and both endpoints.
    for key in [Ch('l'), Ch('l'), Ch('l'), Ch('v'), Ch('0'), Ctrl('f')] {
        app.handle(key).unwrap();
    }
    let search = app.search.as_ref().unwrap();
    assert_eq!(search.text, "ёж+1");
    assert!(!search.project);
    assert_eq!(search.hits.len(), 2);
    assert_eq!(search.hits[1].col, 5);
    app.handle(Tab).unwrap();
    let search = app.search.as_ref().unwrap();
    assert!(search.project);
    assert_eq!(search.text, "ёж+1");
    assert_eq!(search.hits.len(), 3);
    app.handle(Enter).unwrap();
    assert_eq!(app.tabs[app.tab].path, other);
    assert!(app.tabs[1].anchor.is_none());
    app.handle(Ctrl('f')).unwrap();
    assert!(app.search.as_ref().unwrap().text.is_empty());
}

#[test]
fn ctrl_f_searches_the_visual_word_and_allows_editing_the_query() {
    use Key::*;
    let dir = tempdir().unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "cache_hit()").unwrap();
    app.open(&path).unwrap();
    for key in [Ch('v'), Ch('i'), Ch('w'), Ctrl('f')] {
        app.handle(key).unwrap();
    }
    let search = app.search.as_ref().unwrap();
    assert_eq!(search.text, "cache_hit");
    assert_eq!(search.hits.len(), 1);
    app.handle(Ch('(')).unwrap();
    assert_eq!(app.search.as_ref().unwrap().text, "cache_hit(");
    app.handle(Esc).unwrap();
    assert_eq!(app.tabs[0].line(), "cache_hit()");
    assert!(!app.tabs[0].dirty());
}

#[test]
fn literal_file_search_wraps_in_both_directions() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("тест.py");
    fs::write(&path, "Я+1 и я+1\nя1\nя+1").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    app.begin_search(false);
    app.handle(Key::Paste("я+1".into())).unwrap();
    assert_eq!(app.search.as_ref().unwrap().hits.len(), 3);
    app.handle(Key::Enter).unwrap();
    for (key, row, col) in [('N', 2, 0), ('n', 0, 0), ('n', 0, 6), ('N', 0, 0)] {
        app.handle(Key::Ch(key)).unwrap();
        assert_eq!((app.tabs[0].y, app.tabs[0].x), (row, col));
    }
    app.handle(Key::Esc).unwrap();
    assert!(app.tabs[0].query.is_none());
    app.begin_search(false);
    app.handle(Key::Paste("Я+1".into())).unwrap();
    assert_eq!(app.search.as_ref().unwrap().hits.len(), 1);
}

#[test]
fn search_centers_in_the_visible_editor_and_stops_at_the_first_line() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("search.txt");
    fs::write(
        &path,
        format!("hit{}hit{}hit", "\n".repeat(40), "\n".repeat(6)),
    )
    .unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    app.size = (100, 30);
    app.panel(Panel::Output, false);
    app.settings.0["layout"]["output_height"] = 10.into();
    app.begin_search(false);
    app.handle(Key::Paste("hit".into())).unwrap();
    let (top, _, _) = app.search.as_ref().unwrap().layout(app.size.1);
    app.handle(Key::Mouse(5, top + 1, 0)).unwrap();
    let position = |app: &App| (app.tabs[0].y, app.tabs[0].top);
    assert_eq!(position(&app), (40, 32)); // 16 visible rows
    app.handle(Key::Ch('n')).unwrap();
    assert_eq!(position(&app), (46, 38));
    app.close_panel();
    app.handle(Key::Ch('N')).unwrap();
    assert_eq!(position(&app), (40, 27)); // 26 visible rows
    app.handle(Key::Ch('N')).unwrap();
    assert_eq!(position(&app), (0, 0));
}

#[test]
fn definition_centers_in_the_same_file_with_output_open() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.rs");
    fs::write(
        &path,
        format!("fn main() {{ run(); }}{}fn run() {{}}", "\n".repeat(60)),
    )
    .unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    app.tabs[0].go(0, 12);
    app.size = (100, 30);
    app.panel(Panel::Output, false);
    app.settings.0["layout"]["output_height"] = 10.into();
    app.follow_definition(&json!([{
        "targetUri": definition::uri(&path),
        "targetSelectionRange": {"start": {"line": 60, "character": 3}}
    }]))
    .unwrap();
    let b = &app.tabs[app.tab];
    assert_eq!((b.y, b.x, b.top), (60, 3, 52));
    app.handle(Key::Ctrl('o')).unwrap();
    let b = &app.tabs[0];
    assert_eq!((b.y, b.x, b.top), (0, 12, 0));
    app.handle(Key::Ctrl('i')).unwrap();
    let b = &app.tabs[0];
    assert_eq!((b.y, b.x, b.top), (60, 3, 52));
    app.follow_definition(&json!({
        "uri": definition::uri(&path),
        "range": {"start": {"line": 0, "character": 3}}
    }))
    .unwrap();
    app.close_panel();
    app.handle(Key::Ctrl('o')).unwrap();
    let b = &app.tabs[0];
    assert_eq!((b.y, b.x, b.top), (60, 3, 47));
}

#[test]
fn definition_history_moves_both_ways_and_branches_only_on_success() {
    let dir = tempdir().unwrap();
    let paths = ["start.rs", "next.rs", "end.rs"].map(|p| dir.path().join(p));
    for path in &paths {
        fs::write(path, "fn test() {}\n🐍abc\n").unwrap();
    }
    let mut a = App::new(dir.path().into()).unwrap();
    let at = |a: &App| {
        let b = &a.tabs[a.tab];
        (b.path.clone(), b.y, b.x)
    };
    let target = |n: usize| {
        json!({
            "uri": definition::uri(&paths[n]),
            "range": {"start":{"line":1, "character":3}}
        })
    };
    a.open(&paths[0]).unwrap();
    a.tabs[0].go(0, 4);
    a.follow_definition(&target(1)).unwrap();
    a.tabs[1].go(0, 7);
    a.follow_definition(&target(2)).unwrap();
    assert_eq!(at(&a), (paths[2].clone(), 1, 2));
    a.handle(Key::Ctrl('o')).unwrap();
    assert_eq!(at(&a), (paths[1].clone(), 0, 7));
    a.handle(Key::Ctrl('o')).unwrap();
    assert_eq!(at(&a), (paths[0].clone(), 0, 4));
    assert!(a.handle(Key::Ctrl('o')).is_err());
    a.handle(Key::Ctrl('i')).unwrap();
    assert_eq!(at(&a), (paths[1].clone(), 0, 7));
    assert!(a.follow_definition(&json!([])).is_err());
    a.handle(Key::Ctrl('l')).unwrap();
    assert_eq!(at(&a), (paths[2].clone(), 1, 2));
    a.handle(Key::Ctrl('o')).unwrap();
    a.follow_definition(&target(0)).unwrap();
    assert!(a.handle(Key::Ctrl('i')).is_err());
    assert_eq!(at(&a), (paths[0].clone(), 1, 2));
    a.handle(Key::Ctrl('o')).unwrap();
    assert_eq!(at(&a), (paths[1].clone(), 0, 7));
    a.handle(Key::Tab).unwrap();
    assert!(a.tabs[1].dirty());
    a.handle(Key::Ch('i')).unwrap();
    a.handle(Key::Ctrl('l')).unwrap();
    assert_eq!(a.tab, 1);
    a.handle(Key::Esc).unwrap();
    a.handle(Key::Ctrl('l')).unwrap();
    assert_eq!(at(&a), (paths[0].clone(), 1, 2));
}

#[test]
fn definition_history_can_reopen_a_closed_tab_and_retry_an_unavailable_file() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("caller.py");
    let target = dir.path().join("lib.py");
    fs::write(&source, "result = f()").unwrap();
    fs::write(&target, "def f(): pass").unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&source).unwrap();
    a.follow_definition(&json!({
        "uri": definition::uri(&target), "range":{"start":{"line":0,"character":4}}
    }))
    .unwrap();
    a.handle(Key::Ctrl('o')).unwrap();
    a.select_view(1);
    a.close(false, false);
    assert_eq!(a.tabs.len(), 1);
    fs::remove_file(&target).unwrap();
    assert!(a.handle(Key::Ctrl('i')).is_err());
    assert_eq!(a.tabs[a.tab].path, source);
    fs::write(&target, "def f(): pass").unwrap();
    a.handle(Key::Ctrl('i')).unwrap();
    assert_eq!(a.tabs[a.tab].path, target);
    assert_eq!(a.tabs[a.tab].x, 4);
}

#[test]
fn editor_pages_move_the_viewport_and_keep_the_cursor_column_and_selection() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("pages.txt");
    fs::write(&path, "abcde\n".repeat(60) + "ab").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    app.size = (100, 30);
    app.tabs[0].go(4, 3);
    let pos = |app: &App| {
        let b = &app.tabs[0];
        (b.top, b.y, b.x)
    };
    app.handle(Key::PgDn).unwrap();
    assert_eq!(pos(&app), (26, 30, 3));
    app.handle(Key::PgUp).unwrap();
    assert_eq!(pos(&app), (0, 4, 3));
    app.handle(Key::Ch('v')).unwrap();
    app.handle(Key::PgUp).unwrap();
    assert_eq!(pos(&app), (0, 0, 3));
    app.handle(Key::PgDn).unwrap();
    assert!(matches!(app.tabs[0].anchor, Some(Selection::Text(4, 3))));
    assert_eq!(pos(&app), (26, 26, 3));
    app.handle(Key::Esc).unwrap();
    app.handle(Key::Ch('i')).unwrap();
    for _ in 0..3 {
        app.handle(Key::PgDn).unwrap();
    }
    assert_eq!(pos(&app), (35, 60, 2));
    assert!(app.insert && !app.tabs[0].dirty());
}

#[test]
fn editor_paging_uses_remaining_height_only_when_editor_has_focus() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("pages.txt");
    fs::write(&path, "line\n".repeat(120)).unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    app.size = (100, 30);
    app.panel(Panel::Output, false);
    app.settings.0["layout"]["output_height"] = 10.into();
    app.handle(Key::PgDn).unwrap();
    assert_eq!((app.tabs[0].top, app.tabs[0].y), (16, 16));
    app.settings.0["layout"]["output_height"] = 14.into();
    app.handle(Key::PgUp).unwrap();
    assert_eq!((app.tabs[0].top, app.tabs[0].y), (4, 4));
    app.handle(Key::Ctrl('w')).unwrap();
    assert!(app.output_focused());
    app.handle(Key::PgDn).unwrap();
    assert_eq!((app.tabs[0].top, app.tabs[0].y), (4, 4));
}

#[test]
fn class_and_struct_jumps_center_in_both_directions() {
    let dir = tempdir().unwrap();
    for (name, first, second) in [
        ("types.py", "class First: pass", "class Second: pass"),
        ("types.rs", "struct First;", "struct Second;"),
    ] {
        let path = dir.path().join(name);
        fs::write(
            &path,
            format!("{}{first}{}{second}", "\n".repeat(40), "\n".repeat(32)),
        )
        .unwrap();
        let mut app = App::new(dir.path().into()).unwrap();
        app.open(&path).unwrap();
        app.size = (100, 30);
        app.panel(Panel::Output, false);
        app.settings.0["layout"]["output_height"] = 10.into();
        for (keys, row) in [("]c", 40), ("]c", 72), ("[c", 40)] {
            for c in keys.chars() {
                app.handle(Key::Ch(c)).unwrap();
            }
            let b = &app.tabs[0];
            assert_eq!((b.y, b.x, b.top), (row, 0, row - 8), "{name} {keys}");
        }
    }
}

#[test]
fn copy_does_not_replace_existing_files_or_follow_links() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let src = root.join("копия.bin");
    fs::write(&src, [0, 255, 1]).unwrap();
    fs::write(root.join("копия copy.bin"), "original").unwrap();
    let mut tree = Tree::new(root.into()).unwrap();
    tree.select(&src);
    tree.copy().unwrap();
    tree.paste(false).unwrap();
    assert_eq!(
        fs::read(root.join("копия copy 2.bin")).unwrap(),
        [0, 255, 1]
    );
    assert_eq!(fs::read(root.join("копия copy.bin")).unwrap(), b"original");
    fs::remove_file(&src).unwrap();
    std::os::unix::fs::symlink(root.join("копия copy.bin"), &src).unwrap();
    assert!(tree.paste(true).is_err());
}

fn review_fixture() -> (tempfile::TempDir, App, PathBuf, String) {
    let temp = tempdir().unwrap();
    let dir = temp.path();
    git(dir, &["init", "-b", "main"]);
    configure(dir);
    let path = dir.join("файл с пробелами.txt");
    let base = (1..=24)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&path, &base).unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "Первый коммит"]);
    let mut a = App::new(dir.into()).unwrap();
    drain(&mut a);
    (temp, a, path, base)
}

fn press(a: &mut App, key: Key) {
    a.handle(key).unwrap();
    drain(a);
}

#[test]
fn diff_accept_discard_and_unstage_independent_hunks() {
    let (_temp, mut a, path, base) = review_fixture();
    let first = base.replace("line 2\n", "первая\n");
    let second = base.replace("line 24", "последняя");
    let both = first.replace("line 24", "последняя");
    fs::write(&path, &both).unwrap();
    a.open(&path).unwrap();
    action(&mut a, Action::Status);
    press(&mut a, Key::Enter);
    assert!(a.view == View::Diff);
    assert_eq!(a.git.diff.as_ref().unwrap().hunks.len(), 2);
    press(&mut a, Key::Ch(']'));
    press(&mut a, Key::Ch('a'));
    assert_eq!(
        git(&a.tree.root, &["show", ":файл с пробелами.txt"]),
        second
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), both);
    assert_eq!(a.git.diff.as_ref().unwrap().hunks.len(), 1);
    press(&mut a, Key::Mouse(14, 2, 0));
    press(&mut a, Key::Ch('n'));
    assert_eq!(fs::read_to_string(&path).unwrap(), both);
    press(&mut a, Key::Ch('x'));
    press(&mut a, Key::Ch('y'));
    assert_eq!(fs::read_to_string(&path).unwrap(), second);
    assert_eq!(a.tabs[0].lines[1], "line 2");
    press(&mut a, Key::Esc);
    press(&mut a, Key::Ch('D'));
    press(&mut a, Key::Mouse(2, 2, 0));
    assert_eq!(git(&a.tree.root, &["show", ":файл с пробелами.txt"]), base);
    assert_eq!(fs::read_to_string(&path).unwrap(), second);
    press(&mut a, Key::Esc);
    press(&mut a, Key::Enter);
    press(&mut a, Key::Mouse(1, 2, 0));
    press(&mut a, Key::Esc);
    press(&mut a, Key::Ch('D'));
    press(&mut a, Key::Ch('x'));
    press(&mut a, Key::Ch('y'));
    assert_eq!(fs::read_to_string(&path).unwrap(), base);
    assert!(a.git.files.is_empty());
}

#[test]
fn diff_rejects_unsaved_and_outdated_edits() {
    let (_temp, mut a, path, base) = review_fixture();
    fs::write(&path, base.replace("line 24", "new")).unwrap();
    a.open(&path).unwrap();
    action(&mut a, Action::Status);
    action(&mut a, Action::Diff(false));
    a.tabs[0].insert("unsaved");
    assert!(a.apply_hunk(true).is_err());
    a.tabs[0].undo();
    fs::write(&path, "external changes").unwrap();
    assert!(a.apply_hunk(true).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "external changes");
    press(&mut a, Key::Ch('r'));
    assert!(a.git.diff.as_ref().unwrap().rows.iter().any(|row| {
        row.right
            .as_ref()
            .is_some_and(|(_, text)| text == "external changes")
    }));
}
#[test]
fn diff_added_file_and_unstaged_edits() {
    let (_temp, mut a, _, _) = review_fixture();
    let path = a.tree.root.join("new.txt");
    fs::write(&path, "first\n").unwrap();
    action(&mut a, Action::Status);
    press(&mut a, Key::Enter);
    assert!(a.git.diff.as_ref().unwrap().added);
    press(&mut a, Key::Ch('a'));
    assert_eq!(git(&a.tree.root, &["show", ":new.txt"]), "first");
    press(&mut a, Key::Esc);
    press(&mut a, Key::Ch('D'));
    fs::write(&path, "second\n").unwrap();
    assert!(a.apply_hunk(true).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "second\n");
    press(&mut a, Key::Ch('u'));
    press(&mut a, Key::Esc);
    press(&mut a, Key::Enter);
    press(&mut a, Key::Ch('x'));
    assert!(a.prompt.as_ref().unwrap().label.contains("Удалить"));
    press(&mut a, Key::Ch('y'));
    assert!(!path.exists());
    assert!(a.git.files.is_empty());
}

#[test]
fn history_opens_commit_files_as_read_only_diff() {
    let (_temp, mut a, path, base) = review_fixture();
    fs::write(&path, "replacement").unwrap();
    git(&a.tree.root, &["commit", "-am", "Второй коммит"]);
    action(&mut a, Action::History(0));
    assert!(a.view == View::History);
    assert_eq!(
        a.git.history.as_ref().unwrap().commits[0].subject,
        "Второй коммит"
    );
    for i in 0..2 {
        press(&mut a, Key::Mouse(2, 3 + i, 0));
        assert_eq!(
            a.git.history.as_ref().unwrap().files.as_ref().unwrap(),
            &[path.file_name().unwrap()]
        );
        press(&mut a, Key::Ch('o'));
        assert!(a.view == View::File);
        assert_eq!(a.tabs.len(), 1);
        assert_eq!(a.tabs[0].line(), "replacement");
        a.tabs[0].insert("draft ");
        a.cycle_view(false);
        press(&mut a, Key::Enter);
        let d = a.git.diff.as_ref().unwrap();
        assert!(!d.writable);
        assert!(d.rows.len() > 20);
        assert!(a.apply_hunk(true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
        press(&mut a, Key::Ch('o'));
        assert!(a.view == View::File);
        assert_eq!(a.tabs.len(), 1);
        assert_eq!(a.tabs[0].line(), "draft replacement");
        a.tabs[0].undo();
        a.cycle_view(true);
        press(&mut a, Key::Esc);
        assert!(a.view == View::History);
        press(&mut a, Key::Esc);
    }
    assert_eq!(
        git(&a.tree.root, &["show", "HEAD~1:файл с пробелами.txt"]),
        base
    );
}

#[test]
fn edit_block_roundtrip_and_undo() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    let original = "    пример = 1\r\n\r\n\t# старый\r\n  pass";
    fs::write(&path, original).unwrap();
    let mut b = Buffer::load(&path).unwrap();
    b.points.insert(2);
    b.go(0, 7);
    b.anchor = Some(Selection::Lines(3));
    b.toggle_comment().unwrap();
    assert_eq!(
        b.lines,
        ["    # пример = 1", "", "\t# # старый", "  # pass"]
    );
    assert_eq!(b.x, 9);
    assert_eq!(b.anchor, Some(Selection::Lines(3)));
    b.toggle_comment().unwrap();
    assert_eq!(b.x, 7);
    b.save().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    b.indent(4, true);
    assert_eq!(b.lines, ["пример = 1", "", "# старый", "pass"]);
    assert_eq!(b.x, 3);
    b.undo();
    assert_eq!(b.lines.join("\r\n"), original);
    assert_eq!(b.x, 7);
    assert!(b.points.contains(&2));
    b.redo();
    assert_eq!(b.line(), "пример = 1");
    b.insert("    ");
    b.back_tab(4);
    assert_eq!(b.line(), "пример = 1");
    assert_eq!(b.x, 3);
}

#[test]
fn completion_filters_language_and_non_code() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(
        &path,
        "пример = 1\n# private_comment\nprint('private_string')\n",
    )
    .unwrap();
    let mut b = Buffer::load(&path).unwrap();
    b.go(3, 0);
    b.insert("пр");
    let m = completion::Completion::new(&b, false).unwrap();
    assert_eq!(m.items, ["пример"]);
    b.undo();
    let m = completion::Completion::new(&b, true).unwrap();
    assert!(m.items.iter().any(|i| i == "nonlocal"));
    assert!(
        !m.items
            .iter()
            .any(|i| i.starts_with("private") || i == "mut")
    );
    b.insert("# пр");
    assert!(completion::Completion::new(&b, false).is_none());
    b.undo();
    b.insert("if x:");
    b.newline(2, true);
    assert_eq!(b.line(), "  ");
    b.path = dir.path().join("demo.rs");
    let m = completion::Completion::new(&b, true).unwrap();
    assert!(m.items.iter().any(|i| i == "mut"));
    assert!(!m.items.iter().any(|i| i == "nonlocal"));
}

#[test]
fn python_completion_distinguishes_f_string_fields_from_text() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "результат = 42\n").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    b.go(1, 0);
    for (before, after) in [
        (r#"f"Result: {ре"#, r#"} режим""#),
        ("Fr'{{режим}} {ре", ""),
        ("rf'{obj[ре", "]}'"),
        ("F'{value:>{ре", "}}'"),
        (r#"f"{f'{ре"#, r#"}'}""#),
        ("f'''text\n{ре", "}'''"),
    ] {
        b.insert(&format!("{before}{after}"));
        b.go(b.y, before.split('\n').next_back().unwrap().chars().count());
        let menu = completion::Completion::new(&b, false).unwrap();
        assert_eq!(menu.items, ["результат"], "{before}");
        b.undo();
    }
    for text in [
        r#""{ре"#,
        r#"f"ре"#,
        "f'{{ре",
        "f'{value} ре",
        "f'{value:ре",
        "f'{data[\"ре",
        "# f'{ре",
        "f'''text\nре",
    ] {
        b.insert(text);
        assert!(completion::Completion::new(&b, true).is_none(), "{text}");
        assert!(!completion::wants_server(&b, true), "{text}");
        b.undo();
    }
    b.insert("f'{результат.");
    assert!(completion::wants_server(&b, false));
}

#[test]
fn rust_format_colors_named_captures_and_preserves_every_character() {
    use syntax::{CYAN, DIM, GOLD, GREEN, TEXT};
    let mut rust = syntax::rust::Rust::default();
    let line = r#"println!("Итог {{literal}} \u{abcd} {result:?} {имя:>8} {0} {}", "{text}"); // {comment}"#;
    let mut spans = Vec::new();
    rust.spans(line, |s, c| spans.push((s, c)));
    assert_eq!(spans.iter().map(|(s, _)| *s).collect::<String>(), line);
    for pair in [
        (r#""Итог {{literal}} \u{abcd} "#, GREEN),
        ("{", CYAN),
        ("result", TEXT),
        (":?", GREEN),
        ("имя", TEXT),
        ("0", GOLD),
        ("}", CYAN),
        (r#""{text}""#, GREEN),
        ("// {comment}", DIM),
    ] {
        assert!(spans.contains(&pair), "{pair:?} in {spans:?}");
    }
}

#[test]
fn python_string_color_is_consistent_in_conditions_and_calls() {
    use syntax::{CYAN, GREEN};
    let mut python = syntax::python::Python::default();
    for (line, literal, color) in [
        (r#"if mode == "none":"#, r#""none""#, GREEN),
        (
            r#"    self._log_graph_response(graph, "cache_hit", points)"#,
            r#""cache_hit""#,
            GREEN,
        ),
        ("elif mode == 'cache_hit' :", "'cache_hit'", GREEN),
        (r#"    labels = {"none": "cache_hit"}"#, r#""none""#, CYAN),
        (r#"    log(f"{'none':>5}")"#, "'none'", GREEN),
    ] {
        let mut spans = Vec::new();
        python.spans(line, |s, c| spans.push((s, c)));
        assert!(spans.contains(&(literal, color)), "{spans:?}");
    }
}

#[test]
fn python_f_string_colors_expressions_and_preserves_every_character() {
    use syntax::{BLUE, CYAN, DIM, GOLD, GREEN, PURPLE, TEXT};
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    let line = r#"f"Итог {{raw}} {count!r} {total:{width}.2f} {len({'k': items[1:]}) if ok else 0}" # end"#;
    fs::write(&path, line).unwrap();
    let b = Buffer::load(&path).unwrap();
    let mut spans = Vec::new();
    b.syntax_at_top().spans(b.line(), |s, c| spans.push((s, c)));
    assert_eq!(spans.iter().map(|(s, _)| *s).collect::<String>(), line);
    for pair in [
        (r#"f"Итог {{raw}} "#, GREEN),
        ("{", CYAN),
        ("count", TEXT),
        ("total", TEXT),
        ("width", TEXT),
        (".2f", GREEN),
        ("len", BLUE),
        ("items", TEXT),
        ("1", GOLD),
        ("if", PURPLE),
        ("ok", TEXT),
        ("else", PURPLE),
        ("# end", DIM),
    ] {
        assert!(spans.contains(&pair), "{pair:?} in {spans:?}");
    }
}

#[test]
fn path_completion_is_relative_to_the_edited_file_and_accepts_mouse() {
    let dir = tempdir().unwrap();
    let sub = dir.path().join("docs");
    fs::create_dir(&sub).unwrap();
    fs::write(dir.path().join("file-root.jpg"), "").unwrap();
    fs::write(sub.join("filename.jpg"), [0xff, 0xd8]).unwrap();
    fs::write(sub.join(".hidden"), "").unwrap();
    let path = sub.join("page.md");
    fs::write(&path, "![image](./fi)").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    app.tabs[0].go(0, 13);
    app.handle(Key::Ch('i')).unwrap();
    app.handle(Key::Ctrl('n')).unwrap();
    assert!(!app.merge_completion(&json!([{"label":"filter"}]), false));
    let menu = app.completion.as_mut().unwrap();
    assert_eq!(menu.items, ["filename.jpg"]);
    menu.area = Some((10, 4, 20, 1, 0));
    app.handle(Key::Mouse(11, 4, 0)).unwrap();
    assert_eq!(app.tabs[0].line(), "![image](./filename.jpg)");
    assert!(app.completion.is_none());
    app.handle(Key::Back).unwrap();
    assert!(app.completion.is_some());
    app.handle(Key::Ctrl('e')).unwrap();
    assert!(app.completion.is_none());
    assert!(app.insert);
}

#[test]
fn path_completion_stops_at_boundaries() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    for (line, expected) in [
        ("./", Some("./")),
        ("../", Some("../")),
        ("../../", Some("../../")),
        (
            "image = '../../../my files/фо",
            Some("../../../my files/фо"),
        ),
        ("![image](../../img/p", Some("../../img/p")),
        ("./assets/../icons/", Some("./assets/../icons/")),
        ("'../first' + '../../second", Some("../../second")),
        (".../", None),
        ("obj../", None),
        ("https://example.org/../../", None),
        ("image = './my files/фо'", None),
        ("image = './my files/фо", Some("./my files/фо")),
        ("image = './foo' + number", None),
        ("./photo.jpg other", None),
        ("https://example.org/./", None),
        ("obj./", None),
    ] {
        b.lines[0] = line.into();
        b.x = b.len();
        assert_eq!(completion::path_context(&b), expected, "{line}");
    }
    b.lines[0] = "./filename.jpg".into();
    b.x = 4;
    assert!(completion::path_context(&b).is_none());
}

#[test]
fn separate_clicks_do_not_select_a_word() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.txt");
    fs::write(&path, "word()").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    let x = app.layout().0 + 8;
    app.handle(Key::Mouse(x, 2, 0)).unwrap();
    app.handle(Key::Release(x, 2)).unwrap();
    app.last_editor_click.as_mut().unwrap().1 -= Duration::from_secs(1);
    app.handle(Key::Mouse(x, 2, 0)).unwrap();
    assert!(app.tabs[0].anchor.is_none());
    app.handle(Key::Release(x, 2)).unwrap();
    app.handle(Key::Mouse(x + 1, 2, 0)).unwrap();
    assert!(app.tabs[0].anchor.is_none());
    assert!(app.register.is_none());
}

#[test]
fn words_follow_identifiers_punctuation_and_line_breaks() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.rs");
    fs::write(&path, "имя_2::next   test\n\n  \t\n  last").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    let stops = [(0, 0), (0, 5), (0, 7), (0, 14), (3, 2)];
    for pos in &stops[1..] {
        b.word(false);
        assert_eq!((b.y, b.x), *pos);
    }
    for pos in stops[..4].iter().rev() {
        b.word(true);
        assert_eq!((b.y, b.x), *pos);
    }
    b.word(true);
    assert_eq!((b.y, b.x), (0, 0));
    b.go(0, 4);
    b.word(true);
    assert_eq!(b.x, 0);
    b.go(0, 12);
    b.word(false);
    assert_eq!(b.x, 14);
    b.go(3, 5);
    b.word(false);
    assert_eq!(b.x, 5);
}

#[test]
fn visual_word_selection_forward_backward_and_across_lines() {
    use Key::Ch;
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "привет user_id\nдва слова").unwrap();
    let mut a = App::new(dir.path().to_owned()).unwrap();
    a.open(&path).unwrap();
    for c in "vw".chars() {
        press(&mut a, Ch(c));
    }
    assert_eq!(a.tabs[0].selected_columns(0), Some(0..=7));
    assert_eq!(a.tabs[0].selected_columns(1), None);
    press(&mut a, Key::Esc);
    for c in "llviwy".chars() {
        press(&mut a, Ch(c));
    }
    assert!(matches!(&a.register,Some(editor::Register::Text(s)) if s == "user_id"));
    assert!(!a.tabs[0].dirty());
    for c in "wvbd".chars() {
        press(&mut a, Ch(c));
    }
    assert_eq!(a.tabs[0].lines, ["привет ва слова"]);
    assert!(matches!(&a.register,Some(editor::Register::Text(s)) if s == "user_id\nд"));
    press(&mut a, Ch('u'));
    assert_eq!(a.tabs[0].lines, ["привет user_id", "два слова"]);
    assert!(!a.tabs[0].dirty());
    for c in "VjyGp".chars() {
        press(&mut a, Ch(c));
    }
    assert_eq!(
        a.tabs[0].lines,
        ["привет user_id", "два слова", "привет user_id", "два слова"]
    );
}

#[test]
fn percent_delete_clears_only_the_current_buffer_in_one_undo_step() {
    let dir = tempdir().unwrap();
    let other = dir.path().join("other.txt");
    let path = dir.path().join("demo.txt");
    let original = "первая\r\n\r\nтретья\r\n";
    fs::write(&other, "keep").unwrap();
    fs::write(&path, original).unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&other).unwrap();
    app.open(&path).unwrap();
    app.tabs[1].go(2, 3);
    for _ in 0..2 {
        for ch in ":%d".chars() {
            press(&mut app, Key::Ch(ch));
        }
        press(&mut app, Key::Enter);
    }
    let b = &app.tabs[1];
    assert_eq!(b.lines, [""]);
    assert_eq!((b.y, b.x), (0, 0));
    assert!(b.dirty());
    assert!(matches!(&app.register, Some(editor::Register::Lines(s)) if s == "первая\n\nтретья\n"));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert_eq!(app.tabs[0].line(), "keep");
    press(&mut app, Key::Ch('u'));
    let b = &app.tabs[1];
    assert_eq!(b.lines.join("\r\n"), original);
    assert_eq!((b.y, b.x), (2, 3));
    assert!(!b.dirty());
    press(&mut app, Key::Ctrl('r'));
    press(&mut app, Key::Ctrl('s'));
    assert!(fs::read(path).unwrap().is_empty());
}

#[test]
fn word_end_selects_name_without_parentheses_and_pastes_below() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "life()\nnext\n\n  имя_2").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    app.tabs[0].points.insert(1);
    for c in "ve".chars() {
        app.handle(Key::Ch(c)).unwrap();
    }
    assert_eq!(app.tabs[0].selected_columns(0), Some(0..=3));
    for c in "ylP".chars() {
        app.handle(Key::Ch(c)).unwrap();
    }
    let b = &mut app.tabs[0];
    assert_eq!(b.lines, ["life()", "life", "next", "", "  имя_2"]);
    assert_eq!((b.y, b.x), (1, 0));
    assert!(b.points.contains(&2));
    b.undo();
    assert!(b.points.contains(&1));
    assert!(!b.dirty());
    b.word_end();
    assert_eq!(b.x, 3);
    b.word_end();
    assert_eq!(b.x, 5);
    b.word_end();
    assert_eq!((b.y, b.x), (1, 3));
    b.word_end();
    assert_eq!((b.y, b.x), (3, 6));
    b.word_end();
    assert_eq!((b.y, b.x), (3, 6));
    for c in "ggved".chars() {
        app.handle(Key::Ch(c)).unwrap();
    }
    assert_eq!(app.tabs[0].line(), "()");
}

#[test]
fn dh_and_dl_cut_a_single_character_without_joining_lines() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("chars.txt");
    fs::write(&path, "top\nя界!\n\nend").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    for (motion, x, cut, remaining, cursor) in [
        ('h', 1, "я", "界!", 0),
        ('l', 1, "界", "я!", 1),
        ('h', 3, "!", "я界", 2),
    ] {
        app.tabs[0].go(1, x);
        app.handle(Key::Ch('d')).unwrap();
        app.handle(Key::Ch(motion)).unwrap();
        let b = &app.tabs[0];
        assert_eq!((b.line(), b.y, b.x), (remaining, 1, cursor));
        assert!(matches!(&app.register, Some(editor::Register::Text(s)) if s == cut));
        app.handle(Key::Ch('u')).unwrap();
        let b = &app.tabs[0];
        assert_eq!((b.line(), b.y, b.x), ("я界!", 1, x));
        assert!(!b.dirty());
    }
    for (y, x, motion) in [(1, 0, 'h'), (1, 3, 'l'), (2, 0, 'h'), (2, 0, 'l')] {
        app.tabs[0].go(y, x);
        app.handle(Key::Ch('d')).unwrap();
        app.handle(Key::Ch(motion)).unwrap();
        assert!(!app.tabs[0].dirty());
        assert!(matches!(&app.register, Some(editor::Register::Text(s)) if s == "!"));
    }
}

#[test]
fn dj_and_dk_cut_only_the_neighbor_and_keep_the_cursor_on_the_same_text() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("lines.txt");
    fs::write(&path, "верх\r\nцентр\r\nниз\r\n").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    app.tabs[0].go(1, 3);
    for (motion, cut, remaining, cursor) in [
        ('j', "низ", ["верх", "центр", ""], 1),
        ('k', "верх", ["центр", "низ", ""], 0),
    ] {
        app.handle(Key::Ch('d')).unwrap();
        app.handle(Key::Ch(motion)).unwrap();
        let b = &app.tabs[0];
        assert_eq!(b.lines, remaining);
        assert_eq!((b.y, b.x), (cursor, 3));
        assert!(matches!(&app.register, Some(editor::Register::Lines(s)) if s == cut));
        app.handle(Key::Ch('u')).unwrap();
        let b = &app.tabs[0];
        assert_eq!((b.y, b.x), (1, 3));
        assert!(!b.dirty());
    }
    for (y, motion) in [(0, 'k'), (2, 'j'), (3, 'j')] {
        app.tabs[0].go(y, 0);
        app.handle(Key::Ch('d')).unwrap();
        app.handle(Key::Ch(motion)).unwrap();
        assert!(!app.tabs[0].dirty());
        assert!(matches!(&app.register, Some(editor::Register::Lines(s)) if s == "верх"));
    }
}

#[test]
fn de_cuts_through_word_end_as_one_undoable_edit() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "life() имя_2!\n  next()\n").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    for (x, cut, remaining) in [
        (0, "life", "() имя_2!"),
        (1, "ife", "l() имя_2!"),
        (4, "()", "life имя_2!"),
        (6, " имя_2", "life()!"),
        (8, "мя_2", "life() и!"),
        (12, "!\n  next", "life() имя_2()"),
    ] {
        app.tabs[0].go(0, x);
        app.handle(Key::Ch('d')).unwrap();
        app.handle(Key::Ch('e')).unwrap();
        assert_eq!(app.tabs[0].line(), remaining);
        assert!(matches!(&app.register, Some(editor::Register::Text(s)) if s == cut));
        assert!(app.tabs[0].anchor.is_none());
        app.handle(Key::Ch('u')).unwrap();
        assert_eq!((app.tabs[0].y, app.tabs[0].x), (0, x));
        assert!(!app.tabs[0].dirty());
    }
    for c in "Gde".chars() {
        app.handle(Key::Ch(c)).unwrap();
    }
    assert!(!app.tabs[0].dirty());
    assert!(matches!(&app.register, Some(editor::Register::Text(s)) if s == "!\n  next"));
}

#[test]
fn visual_shift_p_replaces_a_word_and_keeps_the_source_for_repeated_paste() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "имя old() other!\nnext\n").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    for c in "viwywviwP".chars() {
        app.handle(Key::Ch(c)).unwrap();
    }
    let b = &app.tabs[0];
    assert_eq!(b.lines, ["имя имя() other!", "next", ""]);
    assert_eq!((b.y, b.x, b.anchor), (0, 4, None));
    for c in "wwviwP".chars() {
        app.handle(Key::Ch(c)).unwrap();
    }
    assert_eq!(app.tabs[0].line(), "имя имя() имя!");
    app.handle(Key::Ch('u')).unwrap();
    assert_eq!(app.tabs[0].line(), "имя имя() other!");
    app.handle(Key::Ctrl('r')).unwrap();
    assert_eq!(app.tabs[0].line(), "имя имя() имя!");
}

#[test]
fn visual_shift_p_replaces_reversed_multiline_and_line_selections_in_one_edit() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.txt");
    let original = "до abc\r\ndef после\r\nlast\r\n";
    fs::write(&path, original).unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    app.tabs[0].points.insert(2);
    app.tabs[0].go(0, 3);
    app.tabs[0].anchor = Some(Selection::Text(1, 2));
    app.register = Some(editor::Register::Text("界\nдва\nтри".into()));
    app.handle(Key::Ch('P')).unwrap();
    let b = &mut app.tabs[0];
    assert_eq!(b.lines, ["до 界", "два", "три после", "last", ""]);
    assert!(b.points.contains(&3));
    b.undo();
    assert!(!b.dirty() && b.points.contains(&2));
    app.register = Some(editor::Register::Lines("замена".into()));
    for c in "VjP".chars() {
        app.handle(Key::Ch(c)).unwrap();
    }
    let b = &mut app.tabs[0];
    assert_eq!(b.lines, ["замена", "last", ""]);
    assert!(b.points.contains(&1));
    b.save().unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "замена\r\nlast\r\n");
}

#[test]
fn visual_shift_p_with_an_empty_register_leaves_the_selection_intact() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.txt");
    fs::write(&path, "text").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    for c in "veP".chars() {
        app.handle(Key::Ch(c)).unwrap();
    }
    assert_eq!(app.tabs[0].selected_columns(0), Some(0..=3));
    assert!(!app.tabs[0].dirty());
}

#[test]
fn paste_below_preserves_blocks_blank_lines_and_final_newline() {
    use editor::Register;
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.rs");
    fs::write(&path, "a\r\n\r\nb\r\n").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    let text = Register::Text("one\n  два".into());
    b.paste(&text, true);
    assert_eq!(b.lines, ["a", "one", "  два", "b", ""]);
    b.undo();
    assert_eq!(b.lines, ["a", "", "b", ""]);
    b.go(1, 0);
    b.paste(&text, true);
    assert_eq!(b.lines, ["a", "", "one", "  два", "b", ""]);
    b.undo();
    b.go(2, 0);
    b.paste(&Register::Lines("x\ny".into()), true);
    b.save().unwrap();
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        "a\r\n\r\nb\r\nx\r\ny\r\n"
    );
}

#[test]
fn move_blocks_and_open_lines() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "first\n  строка\n  other\nlast\n").unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&path).unwrap();
    a.tabs[0].points.extend([1, 3]);
    for c in "jllvjJ".chars() {
        press(&mut a, Key::Ch(c));
    }
    let b = &a.tabs[0];
    assert_eq!(&b.lines, &["first", "last", "  строка", "  other", ""]);
    assert_eq!(b.anchor, Some(Selection::Text(2, 2)));
    assert_eq!((b.y, b.x), (3, 2));
    assert_eq!(b.points.iter().copied().collect::<Vec<_>>(), [1, 2]);
    for c in "Ju".chars() {
        press(&mut a, Key::Ch(c));
    }
    assert!(!a.tabs[0].dirty());
    assert_eq!(a.tabs[0].points.iter().copied().collect::<Vec<_>>(), [1, 3]);
    for c in "VkK".chars() {
        press(&mut a, Key::Ch(c));
    }
    assert_eq!(a.tabs[0].anchor, Some(Selection::Lines(1)));
    assert_eq!(a.tabs[0].line(), "  строка");
    press(&mut a, Key::Esc);
    press(&mut a, Key::Ch('O'));
    assert!(a.insert);
    assert_eq!(a.tabs[0].line(), "  ");
    assert_eq!(a.tabs[0].x, 2);
    press(&mut a, Key::Esc);
    for c in "ujo".chars() {
        press(&mut a, Key::Ch(c));
    }
    assert!(a.insert);
    assert_eq!(a.tabs[0].y, 2);
    assert_eq!(a.tabs[0].line(), "  ");
}

#[test]
fn file_replacement_literal_unicode_one_undo() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("тест.py");
    let text = "А.* /тест/ А.*\r\nа.* А.*\r\n";
    fs::write(&path, text).unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&path).unwrap();
    a.substitution(r"А.*/a\/b/fall").unwrap();
    assert_eq!(a.tabs[0].lines, ["a/b /тест/ a/b", "а.* a/b", ""]);
    assert_eq!(fs::read_to_string(&path).unwrap(), text);
    a.tabs[0].undo();
    assert!(!a.tabs[0].dirty());
    a.substitution(r"\/тест\///f").unwrap();
    a.save_all().unwrap();
    assert_eq!(
        fs::read_to_string(path).unwrap(),
        text.replace("/тест/", "")
    );
    for expr in ["/text/p", "foo/bar", "foo/bar/j"] {
        assert!(a.substitution(expr).is_err());
    }
}

#[test]
fn project_replacement_confirm_conflict_and_dirty_buffers() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let open = root.join("a");
    let dirty = root.join("b");
    let closed = root.join("c");
    for path in [&open, &dirty, &closed] {
        fs::write(path, "old old\r\n").unwrap();
    }
    fs::write(root.join("bin"), b"old\0").unwrap();
    fs::write(root.join("latin1"), b"old\xff").unwrap();
    fs::create_dir(root.join("env")).unwrap();
    fs::write(root.join("env/pyvenv.cfg"), "old").unwrap();
    std::os::unix::fs::symlink(&closed, root.join("link")).unwrap();
    let mut a = App::new(root.into()).unwrap();
    a.open(&open).unwrap();
    a.open(&dirty).unwrap();
    a.tabs[1].insert("old draft ");
    a.substitution("old/new/p").unwrap();
    assert_eq!(a.prompt.as_ref().unwrap().items.len(), 3);
    press(&mut a, Key::Esc);
    assert_eq!(fs::read_to_string(&open).unwrap(), "old old\r\n");
    a.substitution("old/new/p").unwrap();
    fs::write(&closed, "old external\r\n".repeat(1002)).unwrap();
    assert!(a.handle(Key::Ch('y')).is_err());
    assert_eq!(a.tabs[1].line(), "old draft old old");
    assert_eq!(fs::read_to_string(&open).unwrap(), "old old\r\n");
    a.substitution("old/new/p").unwrap();
    press(&mut a, Key::Ch('y'));
    assert_eq!(
        fs::read_to_string(&closed).unwrap(),
        "new external\r\n".repeat(1002)
    );
    assert_eq!(fs::read_to_string(&open).unwrap(), "new new\r\n");
    assert_eq!(fs::read_to_string(&dirty).unwrap(), "old old\r\n");
    assert_eq!(a.tabs[1].line(), "new draft new new");
    assert!(a.tabs[1].dirty());
    assert!(!a.tabs[0].dirty());
    a.tabs[0].undo();
    assert_eq!(a.tabs[0].line(), "old old");
    assert!(a.tabs[0].dirty());
}

#[test]
fn python_unused_names_count_f_string_code_but_not_escaped_braces_or_format_text() {
    let source = r#"def render():
    amount = 2
    width = 8
    label = "price"
    hidden = 1
    precision = 3
    item = {}
    threshold = 0
    return RF"""{{hidden}} {label=}
        {amount:{width}.{precision}f}
        {item['hidden'] if amount >= threshold else None}
    """"#;
    let lines = source.lines().map(String::from).collect::<Vec<_>>();
    let warnings = analysis::index("Python", &lines).unused;
    assert_eq!(warnings.len(), 1);
    assert_eq!(&lines[4][warnings[&4][0].span.clone()], "hidden");
}

#[test]
fn python_unused_names_exclude_model_fields_but_include_method_locals() {
    let source = r#"from django.db import models
from typing import Final
import os

registry = {}
MAX_LENGTH = 100
UNUSED_2: int = 2
timeout: Final[int] = 30

class Product(
    models.Model,
):
    title = models.CharField(
        max_length=MAX_LENGTH,
    )
    price: int = 0
    LABEL = "product"
    class Meta:
        db_table = "products"

    async def render(
        self,
        default="",
    ):
        title = default
        price = 3
        return dict(
            title=f"{self.title}",
            price=price,
        )

    enabled = True

def build():
    class Nested:
        value = 1
        FLAG = True
        def method(self):
            local = 1
    temp = 2
    return Nested()
"#;
    let lines = source.lines().map(String::from).collect::<Vec<_>>();
    let index = analysis::index("Python", &lines);
    let mut warnings = Vec::new();
    for (row, entries) in index.unused {
        for warning in entries {
            warnings.push((warning.kind, &lines[row][warning.span]));
        }
    }
    assert_eq!(
        warnings,
        [
            ("импорт", "os"),
            ("константа", "UNUSED_2"),
            ("константа", "timeout"),
            ("переменная", "title"),
            ("переменная", "local"),
            ("переменная", "temp"),
        ]
    );
}

#[test]
fn code_index_motions_and_unused_names() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(
        &path,
        r#"import os, sys as system
from tools import A as B, C
'''example
def hidden(): pass
class Hidden: ...
'''
class Demo:
    async def work(self):
        лишнее: int = 0
        value = B()
        return f"{value}"
def other():
    лишнее = 1
    print(лишнее, os)
# system C
"#,
    )
    .unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&path).unwrap();
    for (keys, pos) in [
        ("]f", (7, 4)),
        ("]f", (11, 0)),
        ("[f", (7, 4)),
        ("[c", (6, 0)),
        ("gg]c", (6, 0)),
    ] {
        for c in keys.chars() {
            press(&mut a, Key::Ch(c));
        }
        assert_eq!((a.tabs[0].y, a.tabs[0].x), pos);
    }
    let names = |b: &Buffer| {
        b.analysis()
            .unused
            .iter()
            .flat_map(|(&row, list)| {
                list.iter()
                    .map(move |w| b.lines[row][w.span.clone()].to_owned())
            })
            .collect::<Vec<_>>()
    };
    let b = &mut a.tabs[0];
    assert_eq!(names(b), ["system", "C", "лишнее"]);
    b.go(b.lines.len() - 1, 0);
    b.insert("print(C, system)");
    assert_eq!(names(b), ["лишнее"]);
    b.undo();
    assert_eq!(names(b), ["system", "C", "лишнее"]);
    let path = dir.path().join("demo.rs");
    fs::write(
        &path,
        r##"use std::{io, fmt::Debug as D};
fn main() {
    let mut left = 0;
    let used = io::stdin();
    println!("{used:?}");
    let _doc = r#"
struct NotHere;
fn hidden() {}
"#;
}
/* fn none() {}
struct Hidden; */
pub(crate) struct Unused;
impl Other {
    pub async fn run() {}
}
"##,
    )
    .unwrap();
    a.open(&path).unwrap();
    let b = &a.tabs[1];
    assert_eq!(names(b), ["D", "left", "Unused", "run"]);
    assert_eq!(b.analysis().jump(0, false, true), Some((12, 0)));
    assert_eq!(b.analysis().jump(1, true, true), Some((14, 4)));
    assert_eq!(b.analysis().jump(14, true, false), Some((1, 0)));
    assert_eq!(b.analysis().jump(14, true, true), None);
}

#[test]
fn rust_unused_names_distinguish_captures_from_literal_braces() {
    let source = r##"fn main() {
    let result = 5;
    let width = 8;
    let escaped = 1;
    let text = 2;
    println!(
        r#"{{escaped}} {result:>width$}"#
    );
    println!("{{escaped}}");
    let _string = "{text}";
}"##;
    let lines = source.lines().map(String::from).collect::<Vec<_>>();
    let warnings = analysis::index("Rust", &lines).unused;
    assert_eq!(warnings.keys().copied().collect::<Vec<_>>(), [3, 4]);
}

#[test]
fn rust_declarations_ignore_multiline_strings_and_close_trait_signatures() {
    let source = r#"trait Service {
    fn request(&self);
}
fn real() {
    let _example = "
fn fake() {}
struct NotCode;
";
}
struct Real;
"#;
    let lines = source.lines().map(String::from).collect::<Vec<_>>();
    let index = analysis::index("Rust", &lines);
    assert_eq!(index.jump(0, true, true), Some((1, 4)));
    assert_eq!(index.jump(1, true, true), Some((3, 0)));
    assert_eq!(index.jump(3, true, true), None);
    assert_eq!(index.jump(0, false, true), Some((9, 0)));
}

#[test]
fn explorer_and_search_switch_open_tabs_without_reopening_files() {
    let dir = tempdir().unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    press(&mut a, Key::DoubleShift);
    assert!(a.prompt.is_none());
    for i in 0..20 {
        let folder = dir.path().join(format!("проект{i:02}"));
        fs::create_dir(&folder).unwrap();
        let path = folder.join("demo.py");
        fs::write(&path, "pass").unwrap();
        a.open(&path).unwrap();
    }
    a.tabs[19].insert("draft");
    a.tree_visible = false;
    press(&mut a, Key::Ch('E'));
    assert!(a.tree_visible && a.focus == Focus::Tree);
    assert_eq!(a.tree.rows[a.tree.index].0, a.tabs[19].path);
    press(&mut a, Key::Ch('E'));
    assert!(a.focus == Focus::Editor);
    press(&mut a, Key::Ch('L'));
    assert_eq!(a.tab, 0);
    press(&mut a, Key::Ch('H'));
    assert_eq!(a.tab, 19);
    press(&mut a, Key::DoubleShift);
    let list = a.prompt.as_ref().unwrap();
    assert_eq!(list.items.len(), 20);
    assert_eq!(list.index, 19);
    assert_eq!(list.items[19], "● проект19/demo.py");
    press(&mut a, Key::PgUp);
    press(&mut a, Key::Enter);
    assert_eq!(a.tab, 3);
    for c in " ftПРОЕКТ19/".chars() {
        press(&mut a, Key::Ch(c));
    }
    press(&mut a, Key::Enter);
    assert_eq!(a.tab, 19);
    assert_eq!(a.tabs[19].line(), "draftpass");
    assert_eq!(a.tabs.len(), 20);
    press(&mut a, Key::Ch('i'));
    press(&mut a, Key::DoubleShift);
    press(&mut a, Key::Esc);
    for c in "EHL".chars() {
        press(&mut a, Key::Ch(c));
    }
    assert!(a.insert);
    assert_eq!(a.tabs[19].line(), "draftEHLpass");
}

#[test]
fn keep_current_tab_protects_edits_and_never_exits() {
    let dir = tempdir().unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    let only = |a: &mut App| {
        press(a, Key::Ch(' '));
        press(a, Key::Ch('Q'));
    };
    only(&mut a);
    assert!(!a.exit);
    for name in ["one", "two", "three"] {
        let path = dir.path().join(name);
        fs::write(&path, "original").unwrap();
        a.open(&path).unwrap();
    }
    a.select_view(1);
    a.tabs[1].insert("keep");
    a.tabs[2].insert("discard");
    fs::write(&a.tabs[2].path, "external").unwrap();
    only(&mut a);
    assert!(a.handle(Key::Ch('s')).is_err());
    assert_eq!(a.tabs.len(), 3);
    only(&mut a);
    press(&mut a, Key::Ch('y'));
    assert_eq!(a.tabs.len(), 1);
    assert_eq!(a.tab, 0);
    assert_eq!(a.tabs[0].line(), "keeporiginal");
    assert_eq!(a.tabs[0].x, 4);
    assert_eq!(
        fs::read_to_string(dir.path().join("three")).unwrap(),
        "external"
    );
    only(&mut a);
    assert!(a.prompt.is_none() && !a.exit);
    a.tabs[0].undo();
    assert!(!a.tabs[0].dirty());
}

#[test]
fn keep_current_tab_includes_git_views() {
    let (_temp, mut a, path, _) = review_fixture();
    for view in [
        View::Diff,
        View::History,
        View::Compare,
        View::Commit,
        View::File,
    ] {
        a.open(&path).unwrap();
        a.line_commit().unwrap();
        drain(&mut a);
        assert!(a.blame.card.is_some(), "{}", a.message);
        a.compare(None, false).unwrap();
        drain(&mut a);
        action(&mut a, Action::History(0));
        press(&mut a, Key::Enter);
        press(&mut a, Key::Enter);
        assert!(a.git.diff.is_some() && a.git.history.is_some());
        a.select_view(match view {
            View::File => 0,
            View::History => 1,
            View::Compare => 2,
            View::Diff => 3,
            View::Commit => 4,
        });
        press(&mut a, Key::Ch(' '));
        press(&mut a, Key::Ch('Q'));
        assert!(a.view == view && !a.exit);
        assert_eq!(a.tabs.len(), usize::from(view == View::File));
        assert_eq!(a.git.history.is_some(), view == View::History);
        assert_eq!(a.git.compare.is_some(), view == View::Compare);
        assert_eq!(a.git.diff.is_some(), view == View::Diff);
        assert_eq!(a.blame.card.is_some(), view == View::Commit);
    }
}

#[test]
fn shift_enter_splits_at_insert_gap_or_after_normal_cursor() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "  ёж(а)\nnext").unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&path).unwrap();
    a.tabs[0].points.insert(1);
    a.tabs[0].go(0, 3);
    a.handle(Key::ShiftEnter).unwrap();
    assert_eq!(a.tabs[0].lines, ["  ёж", "(а)", "next"]);
    assert_eq!((a.tabs[0].y, a.tabs[0].x), (1, 0));
    assert!(!a.insert && a.tabs[0].points.contains(&2));
    a.handle(Key::Ch('u')).unwrap();
    assert!(a.tabs[0].points.contains(&1));
    assert_eq!((a.tabs[0].y, a.tabs[0].x), (0, 3));
    a.handle(Key::Ch('i')).unwrap();
    a.handle(Key::ShiftEnter).unwrap();
    assert_eq!(a.tabs[0].lines, ["  ё", "ж(а)", "next"]);
    assert!(a.insert);
}

#[test]
fn replace_waits_for_one_literal_character_and_can_cancel() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "имя = 42\nabc.").unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&path).unwrap();
    for c in "rX".chars() {
        a.handle(Key::Ch(c)).unwrap();
    }
    assert_eq!(a.tabs[0].line(), "Xмя = 42");
    for c in "uviwr".chars() {
        a.handle(Key::Ch(c)).unwrap();
    }
    a.handle(Key::Esc).unwrap();
    assert!(!a.tabs[0].dirty() && a.tabs[0].anchor.is_some());
    for c in "r(".chars() {
        a.handle(Key::Ch(c)).unwrap();
    }
    assert_eq!(a.tabs[0].line(), "( = 42");
    assert!(a.tabs[0].anchor.is_none());
    a.tabs[0].undo();
    let b = &mut a.tabs[0];
    b.go(0, 4);
    b.anchor = Some(Selection::Text(1, 2));
    b.replace_char('界');
    assert_eq!(b.lines, ["имя 界."]);
    b.undo();
    assert_eq!(b.lines, ["имя = 42", "abc."]);
    b.go(0, b.len());
    b.replace_char('a');
    assert!(!b.dirty());
}

#[test]
fn case_toggle_keeps_cursor_and_selection_across_repeated_presses() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.rs");
    fs::write(&path, "ёж 1\nЯß!").unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&path).unwrap();
    a.handle(Key::Ch('~')).unwrap();
    assert_eq!(a.tabs[0].line(), "Ёж 1");
    a.handle(Key::Ch('~')).unwrap();
    assert_eq!(a.tabs[0].line(), "ёж 1");
    a.tabs[0].go(0, 1);
    a.tabs[0].anchor = Some(Selection::Text(1, 1));
    a.handle(Key::Ch('~')).unwrap();
    assert_eq!(a.tabs[0].lines, ["ёЖ 1", "ЯSS!"]);
    assert_eq!(a.tabs[0].anchor, Some(Selection::Text(1, 2)));
    a.handle(Key::Ch('~')).unwrap();
    assert_eq!(a.tabs[0].lines, ["ёж 1", "яss!"]);
    a.tabs[0].undo();
    assert_eq!(a.tabs[0].lines, ["ёЖ 1", "ЯSS!"]);
}

#[test]
fn surround_visual_word_is_one_edit_independent_of_insert_pairs() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "x = имя()").unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&path).unwrap();
    a.settings.0["auto_pairs"] = json!(false);
    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}'), ('\'', '\''), ('"', '"')] {
        a.tabs[0].go(0, 5);
        for c in "viw".chars().chain([open]) {
            a.handle(Key::Ch(c)).unwrap();
        }
        let expected = format!("x = {open}имя{close}()");
        assert_eq!(a.tabs[0].line(), expected);
        assert_eq!(a.tabs[0].x, 8);
        assert!(a.tabs[0].anchor.is_none() && a.prefix.is_empty() && !a.insert);
        a.handle(Key::Ch('u')).unwrap();
        assert_eq!(a.tabs[0].line(), "x = имя()");
        assert!(!a.tabs[0].dirty());
        a.handle(Key::Ctrl('r')).unwrap();
        assert_eq!(a.tabs[0].line(), expected);
        a.tabs[0].undo();
    }
    a.settings.0["surround_selection"] = json!(false);
    for c in "viw(".chars() {
        a.handle(Key::Ch(c)).unwrap();
    }
    assert!(!a.tabs[0].dirty());
}

#[test]
fn surround_reversed_multiline_text_and_whole_rows() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.rs");
    fs::write(&path, "x = первый\n\n界я;").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    b.points.insert(2);
    b.anchor = Some(Selection::Text(2, 1));
    b.go(0, 4);
    assert!(b.surround_selection('['));
    assert_eq!(b.lines, ["x = [первый", "", "界я];"]);
    assert_eq!((b.y, b.x), (2, 2));
    assert!(b.points.contains(&2));
    b.undo();
    assert_eq!(b.lines, ["x = первый", "", "界я;"]);
    assert_eq!((b.y, b.x), (0, 4));
    b.anchor = Some(Selection::Lines(2));
    assert!(b.surround_selection('{'));
    assert_eq!(b.lines, ["{x = первый", "", "界я;}"]);
}

#[test]
fn paired_input_keeps_the_cursor_inside_and_undoes_in_one_step() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "ёж = ;").unwrap();
    for pair in ["()", "[]", "{}", "''", "\"\""] {
        let mut b = Buffer::load(&path).unwrap();
        b.go(0, 5);
        let mut chars = pair.chars();
        b.type_char(chars.next().unwrap(), true);
        let expected = format!("ёж = {pair};");
        assert_eq!(b.line(), expected);
        assert_eq!(b.x, 6);
        b.undo();
        assert_eq!(b.line(), "ёж = ;");
        assert!(!b.dirty());
        b.redo();
        assert_eq!(b.x, 6);
        b.backspace(true);
        assert_eq!(b.line(), "ёж = ;");
        assert_eq!(b.x, 5);
        b.undo();
        assert_eq!(b.line(), expected);
        b.type_char('я', true);
        b.type_char(chars.next().unwrap(), true);
        assert_eq!(b.x, 8);
        b.undo();
        assert_eq!(b.line(), expected);
    }
}

#[test]
fn paired_input_handles_nested_literals_lifetimes_and_escaped_quotes() {
    let dir = tempdir().unwrap();
    for (name, code) in [
        (
            "demo.py",
            r#"print([{"ключ": f'{value}'}], "don't", 'it\'s', "\"")"#,
        ),
        ("demo.rs", r#"fn name<'a>(s: &'a str) -> &'a str { "é" }"#),
        ("demo.rs", r#"let quote = '\''; let byte = b'a';"#),
    ] {
        let path = dir.path().join(name);
        fs::write(&path, "").unwrap();
        let mut b = Buffer::load(&path).unwrap();
        for c in code.chars() {
            b.type_char(c, true);
        }
        assert_eq!(b.line(), code);
        assert_eq!(b.x, code.chars().count());
    }
}

#[test]
fn paired_input_indents_blocks_but_leaves_paste_and_disabled_setting_literal() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.rs");
    fs::write(&path, "  fn demo() ").unwrap();
    let mut a = App::new(dir.path().into()).unwrap();
    a.open(&path).unwrap();
    a.settings.0["tab_size"] = json!(2);
    press(&mut a, Key::Ch('A'));
    press(&mut a, Key::Ch('{'));
    press(&mut a, Key::Enter);
    assert_eq!(a.tabs[0].lines, ["  fn demo() {", "    ", "  }"]);
    assert_eq!((a.tabs[0].y, a.tabs[0].x), (1, 4));
    a.tabs[0].undo();
    assert_eq!(a.tabs[0].line(), "  fn demo() {}");
    press(&mut a, Key::Back);
    press(&mut a, Key::Paste("([".into()));
    assert_eq!(a.tabs[0].line(), "  fn demo() ([");
    a.settings.0["auto_pairs"] = json!(false);
    press(&mut a, Key::Ch('"'));
    assert_eq!(a.tabs[0].line(), "  fn demo() ([\"");
}

#[test]
fn language_diagnostics_are_independent_and_follow_unicode_edits() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "🐍name\nother\n").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    let b = &mut app.tabs[0];
    b.set_diagnostics(
        "ty",
        &[json!({"message":"type", "severity":2, "range":{"start":{"line":0,"character":2}}})],
    );
    b.set_diagnostics(
        "ruff",
        &[json!({"message":"unknown", "code":"F821","location":{"row":2,"column":3}})],
    );
    assert!(!b.row_diagnostics(0)[0].error);
    assert_eq!(b.row_diagnostics(1)[0].message, "F821 unknown");
    app.handle(Key::Ch(']')).unwrap();
    app.handle(Key::Ch('d')).unwrap();
    assert_eq!((app.tabs[0].y, app.tabs[0].x), (0, 1));
    app.handle(Key::Ch('[')).unwrap();
    app.handle(Key::Ch('d')).unwrap();
    assert_eq!((app.tabs[0].y, app.tabs[0].x), (1, 2));
    app.reset_servers(false, true, false);
    assert!(app.tabs[0].row_diagnostics(0).is_empty());
    assert_eq!(app.tabs[0].row_diagnostics(1).len(), 1);
    app.tabs[0].insert("test");
    assert!(app.tabs[0].diagnostics.is_empty());
}

#[test]
fn server_results_keep_local_choice_and_skip_unsafe_edits() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("demo.py");
    fs::write(&path, "lookup = local\nobj.lo").unwrap();
    let mut app = App::new(dir.path().into()).unwrap();
    app.open(&path).unwrap();
    let b = &mut app.tabs[0];
    b.go(1, 6);
    assert!(completion::wants_server(b, false));
    let mut menu = completion::Completion::new(b, false).unwrap();
    menu.selected = 1;
    app.completion = Some(menu);
    assert!(app.merge_completion(
        &json!([
            {"label":"lookup"}, {"label":"lower"}, {"label":"lower"},
            {"insertText":"log($1)", "insertTextFormat":2},
            {"label":"log","additionalTextEdits":[{}]},
            {"label":"not_matching"}
        ]),
        false
    ));
    let menu = app.completion.as_ref().unwrap();
    assert_eq!(menu.items, ["local", "lookup", "lower"]);
    assert_eq!(menu.local_count, 2);
    assert_eq!(menu.selected, 1);
    app.insert = true;
    app.completion_key(&Key::Enter);
    assert_eq!(app.tabs[0].line(), "obj.lookup");
}

#[test]
fn explorer_git_status_uses_repo_paths_and_only_unstaged_ancestors() {
    use git::Group::*;
    let root = tempdir().unwrap();
    let base = root.path().join("project");
    let mut git = Git::new(root.path());
    git.raw = b"## main\0 M project/src/sub/a\0MM project/src/sub/b\0AM project/partial\0 D project/gone/file\0?? project/new/one\0A  project/added/one\0D  project/back\0?? project/back\0".to_vec();
    git.status();
    git.filter_changes(Some(Staged));
    for path in ["src", "src/sub", "gone"] {
        assert_eq!(git.explorer_group(&base.join(path), true), Some(Unstaged));
    }
    for path in ["sr", "src/s", "src/sub2", "new", "added"] {
        assert_eq!(git.explorer_group(&base.join(path), true), None);
    }
    for (path, group) in [
        ("src/sub/a", Unstaged),
        ("src/sub/b", Unstaged),
        ("partial", Unstaged),
        ("new/one", Untracked),
        ("added/one", Staged),
        ("back", Untracked),
    ] {
        assert_eq!(git.explorer_group(&base.join(path), false), Some(group));
    }
    git.raw = b"## main\0".to_vec();
    git.status();
    assert_eq!(git.explorer_group(&base.join("src"), true), None);
    assert_eq!(git.explorer_group(&base.join("src/sub/a"), false), None);
}

#[test]
fn git_tree_routes_partial_changes_and_tracks_staging_by_path() {
    use Key::*;
    use git::Group::*;
    let temp = tempdir().unwrap();
    let dir = temp.path();
    git(dir, &["init", "-b", "main"]);
    configure(dir);
    fs::create_dir_all(dir.join("src/модуль")).unwrap();
    let file = "src/модуль/с пробелом.py";
    let path = dir.join(file);
    fs::write(&path, "base\n").unwrap();
    git(dir, &["add", "--", file]);
    git(dir, &["commit", "-m", "base"]);
    fs::write(&path, "index\n").unwrap();
    git(dir, &["add", "--", file]);
    fs::write(&path, "work\n").unwrap();
    fs::write(dir.join("src/new.py"), "new\n").unwrap();
    let mut a = App::new(dir.into()).unwrap();
    drain(&mut a);
    a.panel(Panel::Git, true);
    assert_eq!(a.git.changes.rows.len(), 6);
    assert!(a.git.selected().is_none());
    assert!(a.git.start(Action::Stage).is_err());
    let first_folder = a.layout().1 + 2;
    press(&mut a, Mouse(3, first_folder, 0));
    assert_eq!(a.git.changes.rows.len(), 7);
    press(&mut a, Mouse(3, first_folder + 1, 0));
    assert_eq!(a.git.changes.rows.len(), 8);
    press(&mut a, Down);
    assert_eq!(a.git.selected().unwrap().0, Staged);
    press(&mut a, Ch('r'));
    assert_eq!(a.git.selected().unwrap().1.path, Path::new(file));
    press(&mut a, Enter);
    assert!(a.git.diff.as_ref().unwrap().source.version == diff::Version::Index);
    press(&mut a, Ch('o'));
    assert!(a.view == View::File);
    assert_eq!(a.tabs[a.tab].line(), "work");
    press(&mut a, Ch('g'));
    press(&mut a, Ch('t'));
    assert!(a.view == View::Diff);
    press(&mut a, Esc);
    press(&mut a, Ch('2'));
    assert_eq!(a.git.changes.rows.len(), 2);
    for key in [Enter, Down, Enter, Down, Enter] {
        press(&mut a, key);
    }
    assert!(a.git.diff.as_ref().unwrap().source.version == diff::Version::Work);
    press(&mut a, Esc);
    press(&mut a, Ch('s'));
    assert_eq!(git(dir, &["show", &format!(":{file}")]), "work");
    assert_eq!(a.git.changes.rows.len(), 1);
    press(&mut a, Ch('1'));
    press(&mut a, Ch('G'));
    assert_eq!(a.git.selected().unwrap().0, Staged);
    press(&mut a, Ch('s'));
    assert_eq!(git(dir, &["show", &format!(":{file}")]), "base");
    assert_eq!(fs::read_to_string(path).unwrap(), "work\n");
    for key in [Ch('3'), Right, Right, Ch('0'), Ch('G')] {
        press(&mut a, key);
    }
    assert_eq!(a.git.selected().unwrap().0, Untracked);
    press(&mut a, Ch('s'));
    let (group, entry) = a.git.selected().unwrap();
    assert_eq!(group, Staged);
    assert_eq!(entry.path, Path::new("src/new.py"));
    press(&mut a, Ch('s'));
    assert_eq!(a.git.selected().unwrap().0, Untracked);
}

#[test]
fn git_page_keys_and_mouse_share_the_visible_tree() {
    use Key::*;
    let temp = tempdir().unwrap();
    let mut a = App::new(temp.path().into()).unwrap();
    a.panel(Panel::Git, true);
    a.settings.0["layout"]["git_height"] = json!(5);
    a.git.raw = b"## main\0".to_vec();
    for i in 0..12 {
        a.git
            .raw
            .extend_from_slice(format!("?? folder/f{i:02}.txt\0").as_bytes());
    }
    a.git.status();
    assert_eq!(a.git.changes.rows.len(), 2);
    press(&mut a, Enter);
    assert_eq!(a.git.changes.rows.len(), 14);
    for key in [Ch('G'), Ch('g'), Ch('g')] {
        press(&mut a, key);
    }
    assert_eq!(a.git.changes.index, 0);
    press(&mut a, PgDn);
    assert_eq!((a.git.changes.index, a.git.changes.top), (4, 4));
    assert_eq!(
        a.git.selected().unwrap().1.path,
        Path::new("folder/f02.txt")
    );
    press(&mut a, PgUp);
    assert_eq!((a.git.changes.index, a.git.changes.top), (0, 0));
    press(&mut a, Ch('G'));
    assert_eq!(a.git.changes.index, 13);
    press(&mut a, Left);
    assert_eq!(a.git.changes.index, 1);
    press(&mut a, Left);
    assert_eq!(a.git.changes.rows.len(), 2);
    press(&mut a, PgDn);
    assert_eq!(a.git.changes.index, 1);
    press(&mut a, Home);
    press(&mut a, Enter);
    assert_eq!(a.git.changes.rows.len(), 1);
}

#[test]
fn yaml_viewport_follows_edits_and_comments() {
    let dir = tempdir().unwrap();
    for ext in ["yml", "yaml", "YAML"] {
        let path = dir.path().join(format!("config.{ext}"));
        fs::write(&path, "body: |\n  # text\nend: true\n").unwrap();
        let mut b = Buffer::load(&path).unwrap();
        assert_eq!(b.lang(), "YAML");
        b.top = 1;
        let color = |b: &mut Buffer| {
            let mut result = None;
            b.syntax_at_top()
                .spans(&b.lines[b.top], |_, c| result = Some(c));
            result
        };
        assert_eq!(color(&mut b), Some(syntax::GREEN));
        b.toggle_comment().unwrap();
        assert_eq!(b.lines[0], "# body: |");
        assert_eq!(color(&mut b), Some(syntax::DIM));
        b.undo();
        assert_eq!(color(&mut b), Some(syntax::GREEN));
    }
}

#[test]
fn docker_filenames_comments_and_cached_continuations() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("Dockerfile");
    fs::write(&path, "RUN echo \\\n  FROM scratch").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    let second_line = |b: &Buffer| {
        let mut color = None;
        b.syntax_at(1).spans(&b.lines[1], |text, fg| {
            if text == "FROM" {
                color = Some(fg);
            }
        });
        color
    };
    assert_eq!(second_line(&b), Some(syntax::TEXT));
    b.toggle_comment().unwrap();
    assert_eq!(second_line(&b), Some(syntax::PURPLE));
    b.undo();
    assert_eq!(second_line(&b), Some(syntax::TEXT));
    for (name, language) in [
        ("Dockerfile", "Dockerfile"),
        ("Dockerfile.dev", "Dockerfile"),
        ("api.DOCKERFILE", "Dockerfile"),
        ("Containerfile", "Dockerfile"),
        ("docker-compose.yml", "Docker Compose"),
        ("docker-compose.override.yaml", "Docker Compose"),
        ("docker-compose-dev.yml", "Docker Compose"),
        ("compose.YAML", "Docker Compose"),
        ("Compose.prod.yml", "Docker Compose"),
        ("composer.yml", "YAML"),
        ("dockerfile.yml", "YAML"),
        ("stack.yml", "YAML"),
    ] {
        b.rename(dir.path().join(name));
        assert_eq!(b.lang(), language, "{name}");
        b.anchor = Some(Selection::Lines(1));
        b.toggle_comment().unwrap();
        assert_eq!(b.lines[1], "  # FROM scratch");
        b.toggle_comment().unwrap();
        assert_eq!(b.lines[1], "  FROM scratch");
    }
    for name in [
        "Dockerfile.dockerignore",
        "Dockerfiles",
        "compose.yaml.example",
    ] {
        b.rename(dir.path().join(name));
        assert_eq!(b.lang(), "Text", "{name}");
    }
}

#[test]
fn database_extensions_and_line_comments() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("query.sql");
    fs::write(&path, "  first\n  second").unwrap();
    let mut b = Buffer::load(&path).unwrap();
    for (name, language, marker) in [
        ("report.SQL", "SQL", "--"),
        ("report.pg.sql", "PostgreSQL", "--"),
        ("query.PgSQL", "PostgreSQL", "--"),
        ("schema.psql", "PostgreSQL", "--"),
        ("schema.postgres", "PostgreSQL", "--"),
        ("query.mongodb.js", "MongoDB", "//"),
        ("query.mongo.json", "MongoDB", "//"),
        ("query.MONGO", "MongoDB", "//"),
        ("query.mongosh", "MongoDB", "//"),
        ("query.mql", "MongoDB", "//"),
    ] {
        b.rename(dir.path().join(name));
        assert_eq!(b.lang(), language);
        b.anchor = Some(Selection::Lines(1));
        b.toggle_comment().unwrap();
        assert_eq!(b.lines[1], format!("  {marker} second"));
        b.toggle_comment().unwrap();
        assert_eq!(b.lines, ["  first", "  second"]);
    }
    b.rename(dir.path().join("config.json"));
    assert_eq!(b.lang(), "JSON");
    b.rename(dir.path().join("app.js"));
    assert_eq!(b.lang(), "Text");
}

#[test]
fn query_scrolling_edits_and_undo_restore_multiline_state() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("example.sql");
    fs::write(
        &path,
        "$body$\nSELECT\n$body$;\n/* outer\n/* inner */\nSELECT\n*/\nSELECT",
    )
    .unwrap();
    let mut b = Buffer::load(&path).unwrap();
    let color = |b: &mut Buffer, top| {
        b.top = top;
        let mut result = None;
        b.syntax_at_top()
            .spans(&b.lines[top], |_, c| result = Some(c));
        result
    };
    assert_eq!(color(&mut b, 7), Some(syntax::PURPLE));
    assert_eq!(color(&mut b, 5), Some(syntax::DIM));
    assert_eq!(color(&mut b, 1), Some(syntax::GREEN));
    b.toggle_comment().unwrap();
    assert_eq!(color(&mut b, 1), Some(syntax::PURPLE));
    b.undo();
    assert_eq!(color(&mut b, 5), Some(syntax::DIM));
    b.rename(dir.path().join("example.mongo"));
    assert_eq!(color(&mut b, 5), Some(syntax::TEXT));
}

#[test]
fn git_folded_folder_and_section_limit_changes_to_selected_group() {
    use Key::*;
    let d = tempdir().unwrap();
    let dir = d.path();
    git(dir, &["init", "-b", "main"]);
    configure(dir);
    fs::create_dir_all(dir.join("src/nested")).unwrap();
    fs::create_dir_all(dir.join("src2")).unwrap();
    let file = "src/nested/точка [1].py";
    let removed = "src/old";
    let added = "src/nested/-new\nliteral*";
    for path in [file, removed, "src2/other"] {
        fs::write(dir.join(path), "base\n").unwrap();
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "base"]);
    fs::write(dir.join(file), "index\n").unwrap();
    git(dir, &["add", file]);
    fs::write(dir.join(file), "work\n").unwrap();
    fs::write(dir.join("src2/other"), "outside\n").unwrap();
    fs::remove_file(dir.join(removed)).unwrap();
    fs::write(dir.join(added), "new\n").unwrap();
    let mut a = App::new(dir.into()).unwrap();
    drain(&mut a);
    a.panel(Panel::Git, true);
    press(&mut a, Ch('2'));
    assert!(a.git.start(Action::Unstage).is_err());
    press(&mut a, Ch('a'));
    assert!(a.message.ends_with("файлов 2"));
    assert_eq!(a.git.changes.filter, Some(git::Group::Unstaged));
    assert_eq!(git(dir, &["show", &format!(":{file}")]), "work");
    assert_eq!(git(dir, &["show", ":src2/other"]), "base");
    assert_eq!(
        git(dir, &["diff", "--cached", "--diff-filter=D", "--name-only"]),
        removed
    );
    assert_eq!(git(dir, &["ls-files", "--", added]), "");
    press(&mut a, Ch('3'));
    press(&mut a, Ch('s'));
    assert_eq!(git(dir, &["show", &format!(":{added}")]), "new");
    assert!(a.git.start(Action::Toggle).is_err());
    // Unstage the entire folded section, leaving both edits and deletions on disk.
    for key in [Ch('1'), Home, Enter, Ch('u')] {
        press(&mut a, key);
    }
    assert!(a.message.ends_with("файлов 3"));
    assert_eq!(git(dir, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), "work\n");
    assert_eq!(fs::read_to_string(dir.join(added)).unwrap(), "new\n");
    assert!(!dir.join(removed).exists());
}

#[test]
fn git_folder_before_first_commit_and_renamed_paths() {
    use Key::*;
    let d = tempdir().unwrap();
    let dir = d.path();
    git(dir, &["init", "-b", "main"]);
    configure(dir);
    fs::create_dir(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/a"), "one\n").unwrap();
    fs::write(dir.join("sub/b"), "two\n").unwrap();
    let mut a = App::new(dir.into()).unwrap();
    drain(&mut a);
    a.panel(Panel::Git, true);
    press(&mut a, Ch('s'));
    assert_eq!(git(dir, &["ls-files"]), "sub/a\nsub/b");
    fs::write(dir.join("sub/a"), "modified\n").unwrap();
    press(&mut a, Ch('u'));
    assert_eq!(git(dir, &["ls-files"]), "");
    assert_eq!(fs::read_to_string(dir.join("sub/a")).unwrap(), "modified\n");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-m", "first"]);
    fs::create_dir(dir.join("other")).unwrap();
    git(dir, &["mv", "sub/a", "other/renamed"]);
    fs::write(dir.join("other/renamed"), "work\n").unwrap();
    action(&mut a, Action::Status);
    press(&mut a, Ch('1'));
    press(&mut a, Ch('s'));
    assert_eq!(git(dir, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(
        fs::read_to_string(dir.join("other/renamed")).unwrap(),
        "work\n"
    );
    assert!(!dir.join("sub/a").exists());
}

#[test]
fn test_directories_are_project_local_and_independent_from_sources() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    for path in ["qa", "tests"] {
        fs::create_dir(root.join(path)).unwrap();
    }
    let mut app = App::new(root.to_owned()).unwrap();
    for key in "STj pt".chars() {
        press(&mut app, Key::Ch(key));
    }
    assert_eq!(app.test_roots(), [root.join("qa"), root.join("tests")]);
    assert_eq!(app.settings.sources(root), [root.join("qa")]);
    let mut reopened = App::new(root.to_owned()).unwrap();
    reopened.reload_project_config().unwrap();
    assert_eq!(reopened.test_roots(), app.test_roots());
    press(&mut reopened, Key::Ch('T'));
    assert_eq!(reopened.test_roots(), [root.join("tests")]);
    assert_eq!(reopened.settings.sources(root), [root.join("qa")]);
    let config = root.join(".ide/project.json");
    for invalid in [
        json!("qa"),
        json!(["../outside"]),
        json!(["/absolute"]),
        json!([""]),
    ] {
        fs::write(&config, json!({"test_roots":invalid}).to_string()).unwrap();
        assert!(reopened.reload_project_config().is_err());
        assert_eq!(reopened.test_roots(), [root.join("tests")]);
    }
}
