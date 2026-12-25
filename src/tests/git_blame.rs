use super::*;

fn enable(a: &mut App) {
    a.settings.0["git_blame"]["enabled"] = json!(true);
    a.settings.0["git_blame"]["delay_ms"] = json!(0);
    a.tick().unwrap();
    drain(a);
}

fn show(a: &mut App) {
    for key in " gB".chars() {
        a.handle(Key::Ch(key)).unwrap();
    }
    drain(a);
}

#[test]
fn blame_tracks_buffer_edits_without_saving_or_guessing_authors() {
    let (tmp, mut a, file, base) = review_fixture();
    let root = tmp.path();
    let first = git(root, &["rev-parse", "HEAD"]);
    let text = base.replace("line 4\n", "четыре\n");
    fs::write(&file, &text).unwrap();
    git(
        root,
        &[
            "commit",
            "-am",
            "another author",
            "--author=Анна <a@example.invalid>",
            "--date=2026-02-01T00:23:00+09:00",
        ],
    );
    a.open(&file).unwrap();
    a.tabs[0].insert("черновик\n");
    enable(&mut a);
    let at = |i| a.blame.line(&a.tabs[0], i).unwrap();
    assert!(!at(0).committed());
    assert_eq!(at(1).id, first);
    assert_eq!(at(4).author, "Анна");
    assert_eq!(at(4).date, "01.02.2026");
    assert_eq!(at(4).summary, "another author");
    assert_eq!(at(5).id, first);
    a.tabs[0].go(0, 0);
    show(&mut a);
    assert!(a.view == View::File && a.blame.card.is_none());
    assert_eq!(a.message, "Не закоммичено");
    a.tabs[0].go(4, 2);
    show(&mut a);
    let card = a.blame.card.as_ref().unwrap();
    assert_eq!(card.files[0].stats, "+1  -1");
    assert_eq!(card.author, "Анна");
    assert_eq!(fs::read_to_string(&file).unwrap(), text);
    assert!(a.tabs[0].dirty());
    press(&mut a, Key::Esc);
    assert_eq!((a.tabs[0].y, a.tabs[0].x), (4, 2));
    assert!(a.view == View::File && a.focus == Focus::Editor);
}

#[test]
fn blame_reopens_original_path_and_hunk_inside_linked_service() {
    let (tmp, _app, path, base) = review_fixture();
    let service = tmp.path();
    let updated = base
        .replace("line 2\n", "first change\n")
        .replace("line 22\n", "second change\n");
    fs::write(&path, &updated).unwrap();
    fs::write(service.join("added.txt"), "added\n").unwrap();
    git(service, &["add", "."]);
    git(service, &["commit", "-m", "two hunks"]);
    let id = git(service, &["rev-parse", "HEAD"]);
    git(
        service,
        &["update-ref", "refs/remotes/origin/other", "HEAD"],
    );
    git(
        service,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/other",
        ],
    );
    git(
        service,
        &["mv", path.file_name().unwrap().to_str().unwrap(), "new.txt"],
    );
    git(service, &["commit", "-m", "renamed"]);
    let parent = tempdir().unwrap();
    let root = parent.path();
    git(root, &["init", "-b", "outer"]);
    std::os::unix::fs::symlink(service, root.join("linked")).unwrap();
    let mut a = App::new(root.into()).unwrap();
    drain(&mut a);
    a.open(&root.join("linked/new.txt")).unwrap();
    a.tabs[0].go(21, 3);
    a.tabs[0].set_screen_top(10);
    a.git.commit_draft = "outer draft".into();
    show(&mut a);
    let card = a.blame.card.as_ref().unwrap();
    assert_eq!(card.id, id);
    assert_eq!(card.branches, ["main", "↗ origin/other"]);
    assert_eq!(card.files.len(), 2);
    assert_eq!(card.files[card.selected].path, path.file_name().unwrap());
    assert_eq!(card.files[card.selected].status, 'M');
    press(&mut a, Key::Enter);
    let d = a.active_diff().unwrap();
    assert!(!d.writable);
    assert_eq!(d.current, 1);
    assert_eq!(d.hunks.len(), 2);
    press(&mut a, Key::Ch('['));
    assert_eq!(a.active_diff().unwrap().current, 0);
    press(&mut a, Key::Esc);
    assert!(a.view == View::Commit && a.active_diff().is_none());
    press(&mut a, Key::Ch('q'));
    assert!(a.view == View::File && a.panel.is_none());
    assert_eq!(a.tabs[0].screen_top(), 10);
    assert_eq!(a.git.root, root);
    assert_eq!(a.git.commit_draft, "outer draft");
    assert_eq!(git(service, &["status", "--porcelain"]), "");
}

#[test]
fn blame_disabled_cancelled_and_untracked_files_do_not_open_a_stale_card() {
    let (tmp, mut a, path, _) = review_fixture();
    a.settings.0["git_blame"]["show_status_line"] = json!(false);
    a.settings.0["git_blame"]["delay_ms"] = json!(0);
    a.open(&path).unwrap();
    a.tick().unwrap();
    assert!(!a.blame.running());
    assert!(a.blame.line(&a.tabs[0], 0).is_none());
    a.line_commit().unwrap();
    assert!(a.blame.running());
    press(&mut a, Key::Ch('j'));
    assert!(a.view == View::File && a.blame.card.is_none());
    let other = tmp.path().join("untracked.txt");
    fs::write(&other, "new\n").unwrap();
    a.open(&other).unwrap();
    enable(&mut a);
    assert!(a.blame.error().is_some());
    show(&mut a);
    assert!(a.view == View::File && a.blame.card.is_none());
    assert_eq!(a.message, "Нет истории Git");
    let plain = tempdir().unwrap();
    let file = plain.path().join("a.txt");
    fs::write(&file, "file").unwrap();
    a.open(&file).unwrap();
    show(&mut a);
    assert_eq!(a.message, "Файл вне Git");
    assert!(a.view == View::File);
}

#[test]
fn blame_footer_follows_one_row_without_moving_the_gutter_or_resizing_panels() {
    let (_tmp, mut a, file, _) = review_fixture();
    a.open(&file).unwrap();
    let side = a.layout().0;
    let code = a.code_start(side);
    a.settings.0["git_blame"]["delay_ms"] = json!(0);
    a.tick().unwrap();
    drain(&mut a);
    assert_eq!(a.layout().1, a.size.1 - 3);
    assert_eq!(a.code_start(side), code);
    assert!(a.blame.line(&a.tabs[0], 0).is_some());
    assert!(a.blame.line(&a.tabs[0], 1).is_none());
    a.tabs[0].go(1, 0);
    a.tick().unwrap();
    drain(&mut a);
    assert!(a.blame.line(&a.tabs[0], 1).is_some());
    assert!(a.blame.line(&a.tabs[0], 0).is_none());
    a.panel(Panel::Output, false);
    let height = a.dimension(resize::Divider::Bottom(Panel::Output));
    assert_eq!(a.layout().1 + height, a.size.1 - 3);
    a.focus = Focus::Panel;
    assert_eq!(a.layout().1 + height, a.size.1 - 2);
    a.close_panel();
    a.editor_focus();
    a.settings.0["git_blame"]["show_status_line"] = json!(false);
    enable(&mut a);
    assert_eq!(a.layout().1, a.size.1 - 2);
    assert!(a.code_start(side) > code);
    assert!(a.blame.line(&a.tabs[0], 0).is_some());
    assert!(a.blame.line(&a.tabs[0], 1).is_some());
}

#[test]
fn blame_footer_ignores_non_git_files_and_handles_the_empty_last_line() {
    let (tmp, mut a, file, _) = review_fixture();
    a.settings.0["git_blame"]["delay_ms"] = json!(0);
    let plain = tempdir().unwrap();
    let outside = plain.path().join("plain.txt");
    fs::write(&outside, "text").unwrap();
    a.open(&outside).unwrap();
    a.tick().unwrap();
    assert_eq!(a.layout().1, a.size.1 - 2);
    assert!(!a.blame.running());
    fs::write(&file, "one\n").unwrap();
    git(tmp.path(), &["commit", "-am", "one line"]);
    a.open(&file).unwrap();
    a.tabs[a.tab].go(1, 0);
    a.tick().unwrap();
    assert_eq!(a.layout().1, a.size.1 - 3);
    assert!(!a.blame.running());
    assert!(a.blame.error().is_none());
    assert!(a.blame.line(&a.tabs[a.tab], 1).is_none());
}

#[test]
fn blame_wrap_click_uses_logical_row_and_keeps_code_selection_aligned() {
    let (tmp, mut a, file, _) = review_fixture();
    let text = format!("short\n{}\nlast\n", "a".repeat(145));
    fs::write(&file, text).unwrap();
    git(tmp.path(), &["commit", "-am", "wrap"]);
    a.open(&file).unwrap();
    a.size = (76, 20);
    enable(&mut a);
    let side = a.layout().0;
    let code = a.code_start(side);
    let width = a.size.0 - code;
    a.tabs[0].sync_wrap(&a.settings, width);
    let part = a.tabs[0].wrap.part(2);
    assert_eq!((part.row, part.character), (1, width));
    a.handle(Key::Mouse(code + 2, 4, 0)).unwrap();
    a.handle(Key::Mouse(code + 5, 4, 32)).unwrap();
    assert_eq!(a.tabs[0].x, width + 5);
    assert_eq!(a.tabs[0].anchor, Some(Selection::Text(1, width + 2)));
    a.editor_drag = None;
    a.tabs[0].anchor = None;
    press(&mut a, Key::Mouse(side + 1, 4, 0));
    assert_eq!(a.tabs[0].y, 1);
    assert_eq!(a.blame.card.as_ref().unwrap().message, "wrap");
    press(&mut a, Key::Esc);
    assert_eq!(a.tabs[0].x, width);
    assert!(a.tabs[0].points.is_empty());
}

#[test]
fn blame_cache_follows_head_and_scrolling_and_respects_mouse_geometry() {
    let (tmp, mut a, file, _) = review_fixture();
    let text = (0..400)
        .map(|i| format!("long line {i}\n"))
        .collect::<String>();
    fs::write(&file, text).unwrap();
    git(tmp.path(), &["commit", "-am", "large file"]);
    a.open(&file).unwrap();
    let side = a.layout().0;
    let without = a.code_start(side);
    enable(&mut a);
    let code = a.code_start(side);
    assert!(code > without);
    assert!(a.blame.line(&a.tabs[0], 399).is_none());
    a.handle(Key::Mouse(code + 4, 3, 0)).unwrap();
    assert_eq!((a.tabs[0].y, a.tabs[0].x), (1, 4));
    a.handle(Key::Release(code + 4, 3)).unwrap();
    a.tick().unwrap();
    assert!(!a.blame.running());
    a.tabs[0].go(399, 0);
    a.tick().unwrap();
    drain(&mut a);
    assert!(a.blame.line(&a.tabs[0], 180).is_none());
    assert_eq!(a.blame.line(&a.tabs[0], 399).unwrap().summary, "large file");
    git(tmp.path(), &["commit", "--amend", "-m", "new head"]);
    show(&mut a);
    assert_eq!(a.blame.card.as_ref().unwrap().message, "new head");
    press(&mut a, Key::Esc);
    a.tabs[0].go(0, 0);
    a.tabs[0].set_screen_top(0);
    press(&mut a, Key::Mouse(side + 2, 4, 0));
    assert!(a.view == View::Commit);
    assert!(a.tabs[0].points.is_empty());
    assert_eq!(a.tabs[0].y, 2);
}
