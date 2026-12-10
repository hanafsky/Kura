use super::*;
use crate::vfs::{mem::MemFs, Location};

#[test]
fn a_drop_on_a_host_pane_uploads() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("up.txt"), "up").unwrap();
    let memfs = MemFs::with(&["/r"], &[]);
    let mut app = app_in(tmp.path());
    let host = Location::Remote {
        host: "web".into(),
        path: "/r".into(),
    };
    app.left = Pane::with_fs(Arc::<MemFs>::clone(&memfs), host).unwrap();
    let _ = app.apply(Command::OfferDrop(vec![outside.path().join("up.txt")]));
    let _ = app.apply(Command::DropChoose(DropChoice::Copy));
    assert!(matches!(app.mode, Mode::Filer), "{}", message(&app));
    assert!(app.left.items.iter().any(|e| e.file_name() == "up.txt"));
    assert!(outside.path().join("up.txt").is_file());
}

#[test]
fn choosing_a_host_pane_in_the_menu_uploads() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("up.txt"), "up").unwrap();
    let memfs = MemFs::with(&["/r"], &[]);
    let mut app = app_in(tmp.path());
    let host = Location::Remote {
        host: "web".into(),
        path: "/r".into(),
    };
    app.right = Pane::with_fs(Arc::<MemFs>::clone(&memfs), host).unwrap();
    let _ = app.apply(Command::OfferDrop(vec![outside.path().join("up.txt")]));
    let _ = app.apply(Command::DropInto(PaneType::Right));
    let _ = app.apply(Command::DropChoose(DropChoice::Copy));
    assert!(matches!(app.mode, Mode::Filer), "{}", message(&app));
    assert!(app.right.items.iter().any(|e| e.file_name() == "up.txt"));
    assert!(!tmp.path().join("up.txt").exists());
}
