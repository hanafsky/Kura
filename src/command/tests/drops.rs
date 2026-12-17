use super::*;

/// The left pane lists `dst` (active), the right one `other`; the
/// files dropped from outside are in a third folder.
fn setup() -> (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir, App) {
    let dst = tempfile::tempdir().unwrap();
    fs::write(dst.path().join("x"), "x").unwrap();
    let other = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("my file.txt"), "hello").unwrap();
    fs::create_dir(outside.path().join("写真")).unwrap();
    fs::write(outside.path().join("写真/a.jpg"), "jpg").unwrap();
    let mut app = app_in(dst.path());
    app.right.change_dir(other.path().to_path_buf()).unwrap();
    (dst, other, outside, app)
}

fn dropped(outside: &Path) -> Vec<PathBuf> {
    vec![outside.join("my file.txt"), outside.join("写真")]
}

#[test]
fn a_drop_from_outside_opens_the_menu_for_the_active_pane() {
    let (_dst, _other, outside, mut app) = setup();
    app.switch_pane();
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let Mode::Drop { offer, selected } = &app.mode else {
        panic!("no drop menu");
    };
    assert_eq!(*selected, 0, "Copy is the default");
    assert_eq!(offer.from, DropFrom::Outside);
    assert_eq!(offer.to, PaneType::Right);
    assert_eq!(offer.paths, dropped(outside.path()));
    // Not while another mode is open, and not for nothing.
    app.mode = Mode::Filer;
    let _ = app.apply(Command::OfferDrop(vec![]));
    assert!(matches!(app.mode, Mode::Filer));
    app.mode = Mode::Sort { selected: 0 };
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    assert!(matches!(app.mode, Mode::Sort { .. }));
}

#[test]
fn copy_puts_the_dropped_files_in_the_folder_and_undo_takes_them_back() {
    let (dst, _other, outside, mut app) = setup();
    let _ = app.apply(Command::ToggleMark); // x: the marks stay
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::Open); // Copy
    assert!(matches!(app.mode, Mode::Filer));
    assert!(message(&app).starts_with("Copied 2 item(s) to "));
    assert_eq!(
        fs::read_to_string(dst.path().join("my file.txt")).unwrap(),
        "hello"
    );
    assert!(dst.path().join("写真/a.jpg").is_file());
    assert!(outside.path().join("my file.txt").is_file());
    assert_eq!(app.left.marked.len(), 1);
    assert!(app.left.items.iter().any(|e| e.file_name() == "写真"));

    let _ = app.apply(Command::Undo);
    let _ = app.apply(Command::ConfirmUndo);
    assert!(!dst.path().join("my file.txt").exists());
    assert!(!dst.path().join("写真").exists());
    assert!(outside.path().join("my file.txt").is_file());
}

#[test]
fn move_takes_the_dropped_files_and_undo_puts_them_back() {
    let (dst, _other, outside, mut app) = setup();
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::DropChoose(DropChoice::Move));
    assert!(message(&app).starts_with("Moved 2 item(s) to "));
    assert!(dst.path().join("my file.txt").is_file());
    assert!(!outside.path().join("my file.txt").exists());
    assert!(!outside.path().join("写真").exists());

    let _ = app.apply(Command::Undo);
    let _ = app.apply(Command::ConfirmUndo);
    assert!(outside.path().join("my file.txt").is_file());
    assert!(outside.path().join("写真/a.jpg").is_file());
    assert!(!dst.path().join("my file.txt").exists());
}

#[test]
fn the_menu_moves_and_cancels() {
    let (dst, _other, outside, mut app) = setup();
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::MoveDown(1));
    assert!(matches!(app.mode, Mode::Drop { selected: 1, .. }));
    let _ = app.apply(Command::GoBottom);
    assert!(matches!(app.mode, Mode::Drop { selected: 3, .. }));
    let _ = app.apply(Command::MoveDown(5));
    assert!(matches!(app.mode, Mode::Drop { selected: 3, .. }));
    let _ = app.apply(Command::Open); // Cancel
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(message(&app), "Drop cancelled");
    for cancel in [Command::Back, Command::DropChoose(DropChoice::Cancel)] {
        let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
        let _ = app.apply(cancel);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "Drop cancelled");
    }
    assert!(!dst.path().join("my file.txt").exists());
    // A click on a row chooses it.
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::SelectRow(1));
    assert!(matches!(app.mode, Mode::Drop { selected: 1, .. }));
}

#[test]
fn a_name_taken_asks_like_a_paste() {
    let (dst, _other, outside, mut app) = setup();
    fs::write(dst.path().join("my file.txt"), "old").unwrap();
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::PasteConflict { .. }));
    let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
        crate::paste::Resolution::Overwrite,
        false,
    )));
    assert_eq!(
        fs::read_to_string(dst.path().join("my file.txt")).unwrap(),
        "hello"
    );
}

#[test]
fn dropping_into_the_same_folder_copies_but_does_not_move() {
    let (dst, _other, _outside, mut app) = setup();
    let x = dst.path().join("x");
    let _ = app.apply(Command::OfferDrop(vec![x.clone()]));
    let _ = app.apply(Command::DropChoose(DropChoice::Move));
    assert_eq!(message(&app), "Already in this folder: x");
    assert!(x.is_file());
    assert_eq!(fs::read_dir(dst.path()).unwrap().count(), 1);
    // A copy keeps both, like `p`.
    let _ = app.apply(Command::OfferDrop(vec![x.clone()]));
    let _ = app.apply(Command::DropChoose(DropChoice::Copy));
    assert!(dst.path().join("x (copy)").is_file());
}

#[test]
fn a_folder_is_not_dropped_into_itself() {
    let (dst, _other, _outside, mut app) = setup();
    let sub = dst.path().join("sub");
    fs::create_dir(&sub).unwrap();
    app.left.change_dir(sub.clone()).unwrap();
    for choice in [DropChoice::Copy, DropChoice::Move] {
        let _ = app.apply(Command::OfferDrop(vec![sub.clone()]));
        let _ = app.apply(Command::DropChoose(choice));
        assert!(message(&app).contains("into itself"), "{}", message(&app));
    }
    assert_eq!(fs::read_dir(&sub).unwrap().count(), 0);
}

#[test]
fn dragging_to_the_other_pane_copies_or_moves_the_marked_entries() {
    let (dst, other, _outside, mut app) = setup();
    fs::write(dst.path().join("y"), "y").unwrap();
    fs::write(dst.path().join("z"), "z").unwrap();
    app.left.refresh().unwrap();
    let _ = app.apply(Command::ToggleMark); // x
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleMark); // y
    let _ = app.apply(Command::MoveDown(1)); // z under the cursor
    let _ = app.apply(Command::DragHover(Some(PaneType::Right)));
    assert_eq!(app.drag_hover, Some(PaneType::Right));
    let _ = app.apply(Command::DragToPane {
        from: PaneType::Left,
    });
    assert_eq!(app.drag_hover, None);
    let Mode::Drop { offer, .. } = &app.mode else {
        panic!("no drop menu");
    };
    assert_eq!(offer.from, DropFrom::Pane(PaneType::Left));
    assert_eq!(offer.to, PaneType::Right);
    assert_eq!(offer.paths, [dst.path().join("x"), dst.path().join("y")]);
    let _ = app.apply(Command::DropChoose(DropChoice::Move));
    assert!(other.path().join("x").is_file());
    assert!(other.path().join("y").is_file());
    assert!(!dst.path().join("x").exists());
    assert!(dst.path().join("z").exists());
    assert!(app.left.marked.is_empty());

    // Without marks: the entry under the cursor (pressed), copied.
    app.left.selected = 0; // z
    let _ = app.apply(Command::DragToPane {
        from: PaneType::Left,
    });
    let _ = app.apply(Command::Open);
    assert_eq!(fs::read_to_string(other.path().join("z")).unwrap(), "z");
    assert!(dst.path().join("z").exists());

    // From the right pane, while the left one was active.
    app.right.refresh().unwrap();
    app.right.selected = 0;
    let _ = app.apply(Command::DragToPane {
        from: PaneType::Right,
    });
    assert!(matches!(app.active, PaneType::Right));
    let Mode::Drop { offer, .. } = &app.mode else {
        panic!("no drop menu");
    };
    assert_eq!(offer.to, PaneType::Left);
}

/// The entries the pane `p` shows: its folder, the name under the
/// cursor and the marked names (sorted).
fn shown(p: &Pane) -> (PathBuf, String, Vec<String>) {
    let mut marked: Vec<String> = p
        .marked
        .iter()
        .map(|m| m.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    marked.sort();
    let cursor = p.items[p.selected]
        .file_name()
        .to_string_lossy()
        .into_owned();
    (p.location.path().to_path_buf(), cursor, marked)
}

#[test]
fn reveal_opens_the_folder_of_a_dropped_file_without_taking_it_in() {
    let (dst, _other, outside, mut app) = setup();
    fs::write(outside.path().join("b.txt"), "b").unwrap();
    let file = outside.path().join("my file.txt");
    let _ = app.apply(Command::OfferDrop(vec![file.clone()]));
    let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(
        shown(&app.left),
        (outside.path().to_path_buf(), "my file.txt".into(), vec![])
    );
    assert!(!dst.path().join("my file.txt").exists());
    assert!(file.is_file());
    // A folder is selected in its parent, as a file is.
    let _ = app.apply(Command::OfferDrop(vec![outside.path().join("写真")]));
    let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
    assert_eq!(
        shown(&app.left),
        (outside.path().to_path_buf(), "写真".into(), vec![])
    );
}

#[test]
fn reveal_marks_the_dropped_entries_in_the_folder_and_counts_the_others() {
    let (dst, _other, outside, mut app) = setup();
    fs::write(outside.path().join("b.txt"), "b").unwrap();
    let elsewhere = dst.path().join("x");
    let mut paths = dropped(outside.path());
    paths.push(elsewhere);
    let _ = app.apply(Command::OfferDrop(paths));
    let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
    assert_eq!(
        shown(&app.left),
        (
            outside.path().to_path_buf(),
            "my file.txt".into(),
            vec!["my file.txt".into(), "写真".into()]
        )
    );
    assert_eq!(
        message(&app),
        "1 dropped item(s) in other folders not shown"
    );
    // The marks are the dropped entries only, even in the folder
    // the pane showed already.
    app.left.marked.clear();
    app.left.selected = app
        .left
        .items
        .iter()
        .position(|e| e.file_name() == "b.txt")
        .unwrap();
    let _ = app.apply(Command::ToggleMark);
    assert_eq!(shown(&app.left).2, ["b.txt".to_string()]);
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
    assert_eq!(
        shown(&app.left).2,
        ["my file.txt".to_string(), "写真".to_string()]
    );
}

#[test]
fn reveal_opens_the_folder_in_the_pane_chosen_in_the_menu() {
    let (dst, _other, outside, mut app) = setup();
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::DropInto(PaneType::Right));
    let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
    assert_eq!(app.active, PaneType::Right);
    assert_eq!(app.right.location.path(), outside.path());
    assert_eq!(app.left.location.path(), dst.path());
}

#[test]
fn reveal_on_an_ssh_host_switches_the_pane_to_the_local_files() {
    use crate::vfs::{mem::MemFs, Location};
    let (_dst, _other, outside, mut app) = setup();
    let fs = MemFs::with(&["/r"], &[("/r/a.txt", "hello")]);
    let remote = Location::Remote {
        host: "web".into(),
        path: "/r".into(),
    };
    app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
    assert_eq!(app.left.location, remote);
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
    assert_eq!(
        app.left.location,
        Location::Local(outside.path().to_path_buf())
    );
    assert_eq!(app.left.items[app.left.selected].file_name(), "my file.txt");
    // Ctrl-o goes back to the host, on the open session.
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.location, remote);
    assert_eq!(app.pending.connect, None);
    assert_eq!(app.left.items[0].file_name(), "a.txt");
}

#[test]
fn reveal_of_a_hidden_first_entry_tells_both_and_selects_one_shown() {
    let (dst, _other, outside, mut app) = setup();
    fs::write(outside.path().join(".dot"), "d").unwrap();
    fs::write(outside.path().join("b.txt"), "b").unwrap();
    // Dot entries hidden (`.`).
    app.left.hiding = crate::app::Hiding::All;
    let paths = vec![
        outside.path().join(".dot"),
        outside.path().join("my file.txt"),
        dst.path().join("x"),
    ];
    let _ = app.apply(Command::OfferDrop(paths));
    let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
    assert_eq!(
        shown(&app.left),
        (
            outside.path().to_path_buf(),
            "my file.txt".into(),
            vec!["my file.txt".into()]
        )
    );
    assert_eq!(
        message(&app),
        "Hidden by a filter: .dot; 1 dropped item(s) in other folders not shown"
    );
    // Alone, the filter is told of as by `reveal`.
    let _ = app.apply(Command::OfferDrop(vec![outside.path().join(".dot")]));
    let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
    assert_eq!(message(&app), "Hidden by a filter: .dot");
}

#[test]
fn a_drag_between_the_panes_offers_no_reveal() {
    let (dst, other, _outside, mut app) = setup();
    let _ = app.apply(Command::DragToPane {
        from: PaneType::Left,
    });
    let Mode::Drop { offer, .. } = &app.mode else {
        panic!("no drop menu");
    };
    assert!(!offer.choices().contains(&DropChoice::Reveal));
    let _ = app.apply(Command::GoBottom);
    assert!(matches!(app.mode, Mode::Drop { selected: 2, .. }));
    let _ = app.apply(Command::Open); // Cancel
    assert_eq!(message(&app), "Drop cancelled");
    // Its key does nothing there: the menu stays.
    let _ = app.apply(Command::DragToPane {
        from: PaneType::Left,
    });
    let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
    assert!(matches!(app.mode, Mode::Drop { .. }));
    assert_eq!(app.left.location.path(), dst.path());
    assert_eq!(app.right.location.path(), other.path());
    assert!(!other.path().join("x").exists());
}

#[test]
fn the_menu_chooses_the_pane_the_dropped_files_go_into() {
    let (dst, other, outside, mut app) = setup();
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::DropInto(PaneType::Right));
    assert!(matches!(
        &app.mode,
        Mode::Drop { offer, .. } if offer.to == PaneType::Right
    ));
    let _ = app.apply(Command::Open); // Copy
    assert!(other.path().join("my file.txt").is_file());
    assert!(other.path().join("写真/a.jpg").is_file());
    assert!(!dst.path().join("my file.txt").exists());
    assert!(matches!(app.active, PaneType::Left), "the focus stays");
    assert!(app.right.items.iter().any(|e| e.file_name() == "写真"));

    // And back: the right pane active, dropped into the left one.
    app.switch_pane();
    let _ = app.apply(Command::OfferDrop(vec![outside.path().join("my file.txt")]));
    let _ = app.apply(Command::DropInto(PaneType::Left));
    let _ = app.apply(Command::DropInto(PaneType::Left));
    let _ = app.apply(Command::DropChoose(DropChoice::Move));
    assert!(dst.path().join("my file.txt").is_file());
    assert!(!outside.path().join("my file.txt").exists());
}

#[test]
fn the_pane_of_a_drag_and_one_hidden_by_the_preview_stay() {
    let (dst, _other, outside, mut app) = setup();
    // Dragged between the panes: the pane it was let go on.
    let _ = app.apply(Command::DragToPane {
        from: PaneType::Left,
    });
    let _ = app.apply(Command::DropInto(PaneType::Left));
    assert!(matches!(
        &app.mode,
        Mode::Drop { offer, .. } if offer.to == PaneType::Right
    ));
    let _ = app.apply(Command::Back);
    // The text preview covers the right pane.
    fs::write(dst.path().join("t.txt"), "t").unwrap();
    app.left.refresh().unwrap();
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(app.text.preview.is_some());
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    let _ = app.apply(Command::DropInto(PaneType::Right));
    assert!(matches!(
        &app.mode,
        Mode::Drop { offer, .. } if offer.to == PaneType::Left
    ));
    // Outside the menu it does nothing.
    let _ = app.apply(Command::Back);
    let _ = app.apply(Command::DropInto(PaneType::Right));
    assert!(matches!(app.mode, Mode::Filer));
}

#[test]
fn a_drag_does_nothing_outside_the_file_list() {
    let (_dst, _other, _outside, mut app) = setup();
    app.mode = Mode::Sort { selected: 0 };
    let _ = app.apply(Command::DragHover(Some(PaneType::Right)));
    assert_eq!(app.drag_hover, None);
    let _ = app.apply(Command::DragToPane {
        from: PaneType::Left,
    });
    assert!(matches!(app.mode, Mode::Sort { .. }));
}

#[test]
fn the_drop_menu_refuses_kura_msg_meanwhile() {
    let (_dst, other, outside, mut app) = setup();
    let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
    assert!(app
        .apply_external(Command::ChangeDir(other.path().to_path_buf()))
        .is_err());
    assert!(matches!(app.mode, Mode::Drop { .. }));
}

/// Names with spaces, in text as the terminals write it, all the way to the
/// files: one and several, copied and moved.
#[test]
fn names_with_spaces_are_copied_and_moved() {
    let names = [
        "海 と 空.jpg",
        "全角\u{3000}と 半角.txt",
        "Shot 10.00.00\u{202f}AM.png",
        "末尾 ",
        "it's a.txt",
    ];
    type Quote = fn(&str) -> String;
    let styles: [(&str, Quote); 4] = [
        ("backslashes", |p| {
            p.replace(' ', r"\ ").replace('\'', r"\'")
        }),
        ("quotes", |p| format!("'{}'", p.replace('\'', r"'\''"))),
        ("only spaces escaped", |p| p.replace(' ', r"\ ")),
        ("as it is", str::to_string),
    ];
    let sets = names.iter().map(std::slice::from_ref).chain([&names[..]]);
    for set in sets {
        for (style, quote) in styles {
            for choice in [DropChoice::Copy, DropChoice::Move] {
                let (dst, _other, outside, mut app) = setup();
                let mut text = Vec::new();
                for name in set {
                    let path = outside.path().join(name);
                    fs::write(&path, name).unwrap();
                    text.push(quote(path.to_str().unwrap()));
                }
                let text = text.join(" ");
                let exists = |p: &Path| fs::symlink_metadata(p).is_ok();
                let used = crate::drop::route_paste(&app.mode, &text, &exists, None);
                let crate::drop::PasteUse::Drop(paths) = used else {
                    panic!("{style}: {text:?} is {used:?}");
                };
                let _ = app.apply(Command::OfferDrop(paths));
                let _ = app.apply(Command::DropChoose(choice));
                for name in set {
                    let got = fs::read_to_string(dst.path().join(name)).unwrap();
                    assert_eq!(got, *name, "{style}");
                    let left = outside.path().join(name).exists();
                    assert_eq!(left, choice == DropChoice::Copy, "{style}: {name:?}");
                }
            }
        }
    }
}
