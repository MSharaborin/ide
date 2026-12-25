use super::*;
use git::{Group, operations::Operation};

fn keys(app: &mut App, sequence: &str) {
    for c in sequence.chars() {
        press(
            app,
            match c {
                '\n' => Key::Enter,
                '\x1b' => Key::Esc,
                _ => Key::Ch(c),
            },
        );
    }
}

fn commit(root: &Path, text: &str, message: &str) {
    fs::write(root.join("src/file.txt"), text).unwrap();
    git(root, &["add", "src/file.txt"]);
    git(root, &["commit", "-m", message]);
}

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    git(&root, &["init", "-b", "main"]);
    configure(&root);
    git(&root, &["config", "rerere.enabled", "false"]);
    git(&root, &["config", "merge.conflictStyle", "diff3"]);
    fs::create_dir(root.join("src")).unwrap();
    commit(&root, "base\n", "base");
    git(&root, &["switch", "-c", "topic"]);
    commit(&root, "topic\n", "feature");
    git(&root, &["switch", "main"]);
    (dir, root)
}

fn editor(root: &Path) -> App {
    let mut app = App::new(root.into()).unwrap();
    drain(&mut app);
    app.open(&root.join("src/file.txt")).unwrap();
    app
}

#[test]
fn remote_picker_tracks_exact_remote_and_reuses_local_commits() {
    let (_dir, root) = fixture();
    for (remote, target) in [("origin", "main"), ("team", "topic")] {
        git(&root, &["remote", "add", remote, "."]);
        let reference = format!("refs/remotes/{remote}/feature/login");
        git(&root, &["update-ref", &reference, target]);
        git(
            &root,
            &[
                "symbolic-ref",
                &format!("refs/remotes/{remote}/HEAD"),
                &reference,
            ],
        );
    }
    let mut a = editor(&root);
    // Open the picker before the panel's background status has completed.
    a.git_action(Action::Status).unwrap();
    press(&mut a, Key::Ch('b'));
    let p = a.prompt.as_ref().unwrap();
    assert_eq!(
        p.items,
        [
            "main",
            "topic",
            "origin/feature/login",
            "team/feature/login"
        ]
    );
    keys(&mut a, "TEAM/feature\n");
    assert_eq!(a.git.branch, "feature/login", "{:?}", a.git.log.lines);
    assert!(a.git.upstream);
    assert_eq!(a.tabs[0].line(), "topic");
    assert_eq!(
        git(&root, &["rev-parse", "--symbolic-full-name", "@{u}"]),
        "refs/remotes/team/feature/login"
    );
    commit(&root, "unpublished\n", "local only");
    let head = git(&root, &["rev-parse", "HEAD"]);
    keys(&mut a, "bmain\nbteam/feature\n");
    assert_eq!(a.git.branch, "feature/login");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    assert_eq!(a.tabs[0].line(), "unpublished");
    keys(&mut a, "bmain\nborigin/feature");
    assert!(
        a.handle(Key::Enter)
            .unwrap_err()
            .to_string()
            .contains("уже существует")
    );
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    assert_eq!(
        git(&root, &["config", "branch.feature/login.remote"]),
        "team"
    );
    git(&root, &["branch", "-m", "feature/login", "local-name"]);
    keys(&mut a, "bteam/feature\n");
    assert_eq!(a.git.branch, "local-name");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), head);
    a.handle(Key::Ch('b')).unwrap();
    a.handle(Key::Esc).unwrap();
    drain(&mut a);
    assert!(a.prompt.is_none(), "late branch list reopened the picker");
}

#[test]
fn remote_switch_respects_local_edits_and_an_interrupted_operation() {
    let (_dir, root) = fixture();
    git(&root, &["remote", "add", "origin", "."]);
    git(&root, &["update-ref", "refs/remotes/origin/new", "topic"]);
    let mut a = editor(&root);
    a.tabs[0].insert("draft ");
    keys(&mut a, " ggborigin/new");
    assert!(
        a.handle(Key::Enter)
            .unwrap_err()
            .to_string()
            .contains("Сохраните")
    );
    assert_eq!(a.tabs[0].line(), "draft base");
    a.tabs[0].undo();
    a.git.progress = Some(Operation::Rebase);
    keys(&mut a, "borigin/new");
    assert!(
        a.handle(Key::Enter)
            .unwrap_err()
            .to_string()
            .contains("приостановлена")
    );
    a.git.progress = None;
    fs::write(root.join("src/file.txt"), "unsaved in Git\n").unwrap();
    keys(&mut a, "borigin/new\n");
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    assert!(git(&root, &["branch", "--list", "new"]).is_empty());
    assert_eq!(
        fs::read_to_string(root.join("src/file.txt")).unwrap(),
        "unsaved in Git\n"
    );
}

#[test]
fn merge_diff3_undo_stage_and_continue() {
    let (_dir, root) = fixture();
    commit(&root, "main\n", "current");
    let main = git(&root, &["rev-parse", "HEAD"]);
    let topic = git(&root, &["rev-parse", "topic"]);
    let mut a = editor(&root);
    keys(&mut a, " ggm\n\x1b");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), main);
    keys(&mut a, "m\ny");
    assert_eq!(
        a.git.progress,
        Some(Operation::Merge),
        "{:?}",
        a.git.log.lines
    );
    assert_eq!(a.git.selected().unwrap().0, Group::Conflicts);
    assert!(a.handle(Key::Ch('a')).is_err());
    keys(&mut a, "Cy");
    assert!(a.message.contains("конфликты"), "{}", a.message);
    keys(&mut a, "\n g3");
    assert_eq!(a.tabs[0].lines.join("\n"), "main\ntopic\n");
    keys(&mut a, "u");
    assert!(a.tabs[0].lines.join("\n").contains("|||||||"));
    keys(&mut a, " g2");
    press(&mut a, Key::Ctrl('s'));
    keys(&mut a, " ggaCy");
    assert_eq!(a.git.progress, None, "{:?}", a.git.log.lines);
    assert_eq!(
        git(&root, &["log", "-1", "--format=%P"]),
        format!("{main} {topic}")
    );
    assert_eq!(git(&root, &["show", "HEAD:src/file.txt"]), "topic");
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
    let merged = git(&root, &["rev-parse", "HEAD"]);
    keys(&mut a, "hjscombine\ny");
    assert!(a.message.contains("линейной"), "{}", a.message);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), merged);
}

#[test]
fn rebase_resume_after_reopen_abort_and_skip() {
    let (_dir, root) = fixture();
    commit(&root, "main\n", "current");
    let main = git(&root, &["rev-parse", "HEAD"]);
    let mut a = editor(&root);
    keys(&mut a, " gMtopic\ny");
    assert_eq!(
        a.git.progress,
        Some(Operation::Rebase),
        "{:?}",
        a.git.log.lines
    );
    drop(a);
    let mut a = editor(&root);
    keys(&mut a, " ggAy");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), main);
    assert_eq!(a.tabs[0].lines[0], "main");
    keys(&mut a, "M\nySy");
    assert_eq!(a.git.progress, None, "{:?}", a.git.log.lines);
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    assert_eq!(
        git(&root, &["rev-parse", "main"]),
        git(&root, &["rev-parse", "topic"])
    );
}

#[test]
fn cherry_pick_from_another_history_and_revert_without_switching() {
    let (_dir, root) = fixture();
    let mut a = editor(&root);
    keys(&mut a, " ghbtopic\n");
    assert_eq!(a.git.history_ref.as_deref(), Some("refs/heads/topic"));
    assert_eq!(git(&root, &["branch", "--show-current"]), "main");
    keys(&mut a, "py");
    assert_eq!(git(&root, &["show", "HEAD:src/file.txt"]), "topic");
    assert_eq!(a.tabs[0].lines[0], "topic");
    keys(&mut a, "hvy");
    assert_eq!(git(&root, &["show", "HEAD:src/file.txt"]), "base");
    assert_eq!(git(&root, &["rev-list", "--count", "main"]), "3");
    assert_eq!(git(&root, &["rev-list", "--count", "topic"]), "2");
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
}

#[test]
fn cherry_pick_modify_delete_choose_file_or_deletion() {
    let (_dir, root) = fixture();
    git(&root, &["rm", "src/file.txt"]);
    git(&root, &["commit", "-m", "delete"]);
    let mut a = App::new(root.clone()).unwrap();
    drain(&mut a);
    keys(&mut a, " ghbtopic\npy");
    assert_eq!(a.git.progress, Some(Operation::CherryPick));
    assert_eq!(a.git.selected().unwrap().1.status, "DU");
    keys(&mut a, "Oy");
    assert!(!root.join("src/file.txt").exists());
    keys(&mut a, "Ayhbtopic\npyTy");
    assert_eq!(
        fs::read_to_string(root.join("src/file.txt")).unwrap(),
        "topic\n"
    );
    keys(&mut a, "aCy");
    assert_eq!(a.git.progress, None, "{:?}", a.git.log.lines);
    assert_eq!(git(&root, &["show", "HEAD:src/file.txt"]), "topic");
}

#[test]
fn squash_preserves_tree_parent_and_refuses_dirty_index() {
    let (_dir, root) = fixture();
    let base = git(&root, &["rev-parse", "HEAD"]);
    commit(&root, "one\n", "one");
    commit(&root, "two\n", "two");
    let before = git(&root, &["rev-parse", "HEAD"]);
    let tree = git(&root, &["rev-parse", "HEAD^{tree}"]);
    let mut a = editor(&root);
    keys(&mut a, " gh");
    assert!(a.handle(Key::Ch('s')).is_err());
    keys(&mut a, "jscombined\n");
    fs::write(root.join("new.txt"), "pending").unwrap();
    git(&root, &["add", "new.txt"]);
    keys(&mut a, "y");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&root, &["show", ":new.txt"]), "pending");
    git(&root, &["restore", "--staged", "new.txt"]);
    keys(&mut a, "hjscombined\ny");
    assert_eq!(
        git(&root, &["log", "-1", "--format=%s"]),
        "combined",
        "{:?}",
        a.git.log.lines
    );
    assert_eq!(git(&root, &["rev-parse", "HEAD^"]), base);
    assert_eq!(git(&root, &["rev-parse", "HEAD^{tree}"]), tree);
    assert_eq!(git(&root, &["status", "--porcelain"]), "?? new.txt");
    keys(&mut a, "hjsroot\ny");
    assert_eq!(git(&root, &["rev-list", "--count", "main"]), "1");
    assert_eq!(git(&root, &["rev-parse", "HEAD^{tree}"]), tree);
}

#[test]
fn rebase_onto_remote_tracking_branch_in_linked_worktree() {
    let (_dir, root) = fixture();
    git(
        &root,
        &["update-ref", "refs/remotes/origin/feature", "topic"],
    );
    let path = root.join("linked");
    git(&root, &["worktree", "add", "-b", "local", "linked", "main"]);
    commit(&path, "local\n", "current");
    let mut a = App::new(path.clone()).unwrap();
    // Queue the picker while the initial status job is still running.
    a.git_targets(git::operations::Target::Rebase).unwrap();
    drain(&mut a);
    assert_eq!(a.git.branch, "local");
    keys(&mut a, "origin/feature\ny");
    assert_eq!(a.git.progress, Some(Operation::Rebase));
    keys(&mut a, "\n g2");
    assert_eq!(a.tabs[0].lines[0], "local");
    press(&mut a, Key::Ctrl('s'));
    keys(&mut a, " ggaCy");
    assert_eq!(a.git.progress, None, "{:?}", a.git.log.lines);
    assert_eq!(
        git(&path, &["rev-parse", "HEAD^"]),
        git(&root, &["rev-parse", "topic"])
    );
    assert_eq!(git(&path, &["branch", "--show-current"]), "local");
    assert_eq!(git(&root, &["show", "HEAD:src/file.txt"]), "base");
}

#[test]
fn conflict_navigation_two_blocks_and_binary_choice() {
    let (_dir, root) = fixture();
    let binary = root.join("src/z.bin");
    let text = |side: &str| format!("{side} first\n{}{}\n", "unchanged\n".repeat(12), side);
    commit(&root, &text("base"), "common lines");
    git(&root, &["switch", "-c", "blocks"]);
    fs::write(&binary, b"\0topic").unwrap();
    git(&root, &["add", "src/z.bin"]);
    commit(&root, &text("topic"), "incoming");
    git(&root, &["switch", "main"]);
    fs::write(&binary, b"\0local").unwrap();
    git(&root, &["add", "src/z.bin"]);
    commit(&root, &text("main"), "local");
    let mut a = editor(&root);
    keys(&mut a, " gmblocks\ny\n]x");
    assert!(a.tabs[0].y > 10);
    keys(&mut a, "[x");
    assert_eq!(a.tabs[0].y, 0);
    keys(&mut a, " g1 g2");
    assert_eq!(a.tabs[0].lines[0], "main first");
    assert_eq!(a.tabs[0].lines[13], "topic");
    press(&mut a, Key::Ctrl('s'));
    keys(&mut a, " gga");
    let (group, file) = a.git.selected().unwrap();
    assert_eq!(group, Group::Conflicts);
    assert_eq!(file.path, Path::new("src/z.bin"));
    keys(&mut a, "TyaCy");
    assert_eq!(a.git.progress, None, "{:?}", a.git.log.lines);
    assert_eq!(fs::read(binary).unwrap(), b"\0topic");
}

#[test]
fn squash_rejects_replaced_tip_even_with_same_range_length() {
    let (_dir, root) = fixture();
    commit(&root, "old\n", "old");
    let mut a = editor(&root);
    keys(&mut a, " ghjsnew\n");
    git(&root, &["commit", "--amend", "-m", "external"]);
    let tip = git(&root, &["rev-parse", "HEAD"]);
    keys(&mut a, "y");
    assert!(a.message.contains("HEAD изменился"), "{}", a.message);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), tip);
}

#[test]
fn revert_conflict_requires_saved_staged_resolution() {
    let (_dir, root) = fixture();
    commit(&root, "first\n", "first");
    commit(&root, "second\n", "second");
    let original = git(&root, &["rev-parse", "HEAD"]);
    let mut a = App::new(root.clone()).unwrap();
    a.git_action(Action::History(0)).unwrap();
    drain(&mut a);
    keys(&mut a, "jvy");
    assert_eq!(
        a.git.progress,
        Some(Operation::Revert),
        "{:?}",
        a.git.log.lines
    );
    keys(&mut a, "\n g2 gg");
    let error = a.handle(Key::Ch('a')).unwrap_err();
    assert!(error.to_string().contains("сохраните решение"));
    keys(&mut a, "\n");
    press(&mut a, Key::Ctrl('s'));
    keys(&mut a, " ggaCy");
    assert_eq!(a.git.progress, None, "{:?}", a.git.log.lines);
    assert_eq!(git(&root, &["rev-parse", "HEAD^"]), original);
    assert_eq!(git(&root, &["show", "HEAD:src/file.txt"]), "base");
}

#[test]
fn branch_comparison_previews_then_resolves_a_confirmed_merge() {
    let (_dir, root) = fixture();
    commit(&root, "local\n", "current");
    let before = git(&root, &["rev-parse", "HEAD"]);
    let objects = git(&root, &["count-objects"]);
    let mut a = editor(&root);
    keys(&mut a, " gdtopic\n");
    assert!(a.view == View::Compare);
    let c = a.git.compare.as_ref().unwrap();
    assert_eq!(c.preview, Some(1), "{:?}", a.git.log.lines);
    assert_eq!(c.files.len(), 1);
    assert!(c.files[0].predicted && !c.files[0].conflict);
    assert_eq!(git(&root, &["count-objects"]), objects);
    press(&mut a, Key::Tab);
    let log = a.git.compare.as_ref().unwrap().log.as_ref().unwrap();
    assert!(log.commits.iter().any(|c| c.subject == "< feature"));
    assert!(log.commits.iter().any(|c| c.subject == "> current"));
    keys(&mut a, "\n\n");
    assert!(a.view == View::Diff);
    press(&mut a, Key::Esc);
    assert!(a.view == View::Compare);
    press(&mut a, Key::Tab);
    keys(&mut a, "\nax");
    let d = a.git.diff.as_ref().unwrap();
    assert!(!d.writable);
    assert_eq!(d.rows[1].left.as_ref().unwrap().1, "topic");
    assert_eq!(d.rows[1].right.as_ref().unwrap().1, "local");
    keys(&mut a, "m\x1b");
    assert_eq!(git(&root, &["rev-parse", "HEAD"]), before);
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
    assert!(!root.join(".git/MERGE_HEAD").exists());
    keys(&mut a, "my");
    assert_eq!(a.git.progress, Some(Operation::Merge));
    keys(&mut a, " gx");
    assert!(a.git.compare.as_ref().unwrap().files[0].conflict);
    keys(&mut a, "\n");
    let d = a.git.diff.as_ref().unwrap();
    assert!(d.source.version == diff::Version::Conflict && !d.writable);
    assert_eq!(d.rows[1].left.as_ref().unwrap().1, "local");
    assert_eq!(d.rows[1].right.as_ref().unwrap().1, "topic");
    keys(&mut a, "\n g3");
    press(&mut a, Key::Ctrl('s'));
    keys(&mut a, " ggaCy");
    assert_eq!(a.git.progress, None);
    assert_eq!(git(&root, &["show", "HEAD:src/file.txt"]), "local\ntopic");
}

#[test]
fn compare_remote_with_disk_including_new_files_without_staging() {
    let (_dir, root) = fixture();
    git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    fs::write(root.join("src/file.txt"), "unsent\n").unwrap();
    fs::write(root.join("new [1].txt"), "fresh\n").unwrap();
    let mut a = editor(&root);
    keys(&mut a, " gdorigin/main\n");
    let c = a.git.compare.as_ref().unwrap();
    assert!(c.files.is_empty());
    assert_eq!(c.preview, Some(0));
    keys(&mut a, "w");
    assert_eq!(a.git.compare.as_ref().unwrap().files.len(), 2);
    keys(&mut a, "\n");
    let d = a.git.diff.as_ref().unwrap();
    assert!(d.source.untracked && !d.writable);
    assert_eq!(d.rows[1].right.as_ref().unwrap().1, "fresh");
    keys(&mut a, "\x1bj\n");
    let d = a.git.diff.as_ref().unwrap();
    assert!(!d.writable);
    assert_eq!(d.rows[1].left.as_ref().unwrap().1, "base");
    assert_eq!(d.rows[1].right.as_ref().unwrap().1, "unsent");
    assert!(git(&root, &["diff", "--cached", "--name-only"]).is_empty());
}

#[test]
fn discover_external_merge_in_a_linked_service_and_inspect_its_index() {
    let (_dir, root) = fixture();
    let linked = root.join("linked service");
    git(
        &root,
        &["worktree", "add", "-b", "local", "linked service", "main"],
    );
    commit(&linked, "mine\n", "current");
    let mut a = App::new(root.clone()).unwrap();
    drain(&mut a);
    a.git = Git::for_repository(&root, Some(Path::new("linked service")), &linked).unwrap();
    keys(&mut a, " gdtopic\n");
    assert_eq!(a.git.compare.as_ref().unwrap().preview, Some(1));
    let out = Command::new("git")
        .current_dir(&linked)
        .args(["merge", "--no-edit", "topic"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    keys(&mut a, " gx");
    let c = a.git.compare.as_ref().unwrap();
    assert!(c.reference.is_none() && c.files.len() == 1 && c.files[0].conflict);
    assert_eq!(a.git.progress, Some(Operation::Merge));
    keys(&mut a, "\x1bd");
    let d = a.git.diff.as_ref().unwrap();
    assert!(d.source.version == diff::Version::Conflict);
    assert_eq!(d.rows[1].left.as_ref().unwrap().1, "mine");
    assert_eq!(d.rows[1].right.as_ref().unwrap().1, "topic");
    keys(&mut a, "T\x1b");
    assert!(
        fs::read_to_string(linked.join("src/file.txt"))
            .unwrap()
            .contains("<<<<<<<")
    );
    keys(&mut a, "TyaCy");
    assert_eq!(git(&linked, &["show", "HEAD:src/file.txt"]), "topic");
    assert_eq!(git(&root, &["show", "HEAD:src/file.txt"]), "base");
}
