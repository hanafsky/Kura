use super::*;
use crate::vfs::mem::MemFs;
use std::cell::Cell;
use std::fs;

fn done(w: Walked) -> Total {
    match w {
        Walked::Done(t) => t,
        other => panic!("not done: {other:?}"),
    }
}

fn never() -> bool {
    false
}

#[test]
fn a_local_folder_is_added_up_without_following_links() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    fs::create_dir_all(root.join("a/b")).unwrap();
    fs::write(root.join("one"), [0; 100]).unwrap();
    fs::write(root.join("a/two"), [0; 20]).unwrap();
    fs::write(root.join("a/b/three"), [0; 3]).unwrap();
    // A big folder outside, linked from inside: not followed.
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("big"), vec![0; 100_000]).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    let counter = Counter::default();
    let total = done(walk(&Local, &root, &never, &counter));
    let link_len = fs::symlink_metadata(root.join("link")).unwrap().len();
    assert_eq!(total.bytes, 123 + link_len);
    assert_eq!(total.files, 4); // the link counts as itself
    assert_eq!(total.dirs, 2);
    assert!(!total.partial());
    assert_eq!(counter.files.load(Ordering::Relaxed), 4);
}

#[test]
fn a_link_to_a_folder_given_as_the_root_is_followed() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("real")).unwrap();
    fs::write(tmp.path().join("real/f"), [0; 7]).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("real"), tmp.path().join("link")).unwrap();
    let total = done(walk(
        &Local,
        &tmp.path().join("link"),
        &never,
        &Counter::default(),
    ));
    assert_eq!((total.bytes, total.files), (7, 1));
}

#[test]
fn hard_links_count_once() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("d")).unwrap();
    fs::write(tmp.path().join("f"), [0; 50]).unwrap();
    fs::hard_link(tmp.path().join("f"), tmp.path().join("d/g")).unwrap();
    fs::hard_link(tmp.path().join("f"), tmp.path().join("h")).unwrap();
    let total = done(walk(&Local, tmp.path(), &never, &Counter::default()));
    assert_eq!((total.bytes, total.files), (50, 1));
}

#[test]
fn an_unreadable_local_folder_is_skipped_and_said() {
    let tmp = tempfile::tempdir().unwrap();
    let closed = tmp.path().join("closed");
    fs::create_dir(&closed).unwrap();
    fs::write(closed.join("secret"), [0; 9]).unwrap();
    fs::write(tmp.path().join("open"), [0; 4]).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    // root reads it anyway.
    let readable = fs::read_dir(&closed).is_ok();
    let total = done(walk(&Local, tmp.path(), &never, &Counter::default()));
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    if readable {
        return;
    }
    assert_eq!(total.bytes, 4);
    assert_eq!(total.unreadable, 1);
    assert!(total.partial());
}

#[test]
fn a_root_that_is_not_a_folder_fails() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("f"), "x").unwrap();
    let w = walk(&Local, &tmp.path().join("f"), &never, &Counter::default());
    assert!(matches!(w, Walked::Failed(_)));
    let w = walk(
        &Local,
        &tmp.path().join("gone"),
        &never,
        &Counter::default(),
    );
    assert!(matches!(w, Walked::Failed(_)));
}

#[test]
fn on_a_host_unreadable_folders_are_skipped_and_said() {
    let fs = MemFs::with(
        &["/r/empty"],
        &[("/r/a", "12345"), ("/r/s/b", "123"), ("/r/x/c", "1")],
    );
    fs.make_unreadable("/r/x");
    let total = done(walk(
        &OnFs(&*fs),
        Path::new("/r"),
        &never,
        &Counter::default(),
    ));
    assert_eq!(total.bytes, 8);
    assert_eq!(total.files, 2);
    assert_eq!(total.dirs, 2);
    assert_eq!(total.unreadable, 1);
}

#[test]
fn on_a_host_a_broken_connection_ends_the_walk() {
    let fs = MemFs::with(&[], &[("/r/s/b", "123")]);
    fs.make_unreadable("/r/s");
    fs.kill();
    let w = walk(&OnFs(&*fs), Path::new("/r"), &never, &Counter::default());
    assert!(matches!(w, Walked::Failed(_)));
}

#[test]
fn a_walk_stops_when_cancelled() {
    let fs = MemFs::with(&[], &[("/r/a/1", "x"), ("/r/b/2", "y"), ("/r/c/3", "z")]);
    let calls = Cell::new(0);
    // Asked before each folder and each entry: the root, its three
    // folders, the last folder, its file; then cancelled.
    let cancelled = || {
        calls.set(calls.get() + 1);
        calls.get() > 6
    };
    let counter = Counter::default();
    let w = walk(&OnFs(&*fs), Path::new("/r"), &cancelled, &counter);
    assert!(matches!(w, Walked::Cancelled));
    assert_eq!(counter.files.load(Ordering::Relaxed), 1);
}

fn local(p: &Path) -> Location {
    Location::Local(p.to_path_buf())
}

fn root(p: &Path) -> Root {
    Root {
        place: local(p),
        stamp: None,
    }
}

/// `Sizes` with `dir/a` (3 bytes) and `dir/b` (5 bytes) added up.
fn sized(dir: &Path) -> Sizes {
    fs::create_dir_all(dir.join("a")).unwrap();
    fs::create_dir_all(dir.join("b/deep")).unwrap();
    fs::write(dir.join("a/f"), "123").unwrap();
    fs::write(dir.join("b/deep/g"), "12345").unwrap();
    let mut sizes = Sizes::default();
    sizes.start(
        Arc::new(crate::vfs::LocalFs),
        vec![root(&dir.join("a")), root(&dir.join("b"))],
    );
    match sizes.poll() {
        Some(Finished::Done { n, total, .. }) => {
            assert_eq!(n, 2);
            assert_eq!(total.bytes, 8);
        }
        other => panic!("{other:?}"),
    }
    assert!(!sizes.active());
    sizes
}

fn bytes(sizes: &Sizes, p: &Path) -> Option<u64> {
    sizes.get(None, p).map(|s| s.total.bytes)
}

#[test]
fn totals_are_kept_per_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let sizes = sized(tmp.path());
    assert_eq!(bytes(&sizes, &tmp.path().join("a")), Some(3));
    assert_eq!(bytes(&sizes, &tmp.path().join("b")), Some(5));
    assert_eq!(sizes.get(Some("host"), &tmp.path().join("a")), None);
}

#[test]
fn a_change_drops_the_totals_holding_it_and_those_in_it() {
    let tmp = tempfile::tempdir().unwrap();
    let mut sizes = sized(tmp.path());
    sizes.invalidate(&local(&tmp.path().join("b/deep/g")));
    assert_eq!(bytes(&sizes, &tmp.path().join("b")), None);
    assert_eq!(bytes(&sizes, &tmp.path().join("a")), Some(3));
    // The folder holding both.
    sizes.invalidate(&local(tmp.path()));
    assert!(sizes.is_empty());
}

#[test]
fn a_change_on_another_host_keeps_the_totals() {
    let tmp = tempfile::tempdir().unwrap();
    let mut sizes = sized(tmp.path());
    sizes.invalidate(&Location::Remote {
        host: "h".into(),
        path: tmp.path().join("a"),
    });
    assert_eq!(bytes(&sizes, &tmp.path().join("a")), Some(3));
}

#[test]
fn listing_again_drops_folders_gone_or_touched_and_the_folders_above() {
    let tmp = tempfile::tempdir().unwrap();
    let mut sizes = sized(tmp.path());
    let entries = |dir: &Path| crate::vfs::LocalFs.read_dir(dir).unwrap();
    // Their times were not kept (stamp None) but are listed: changed.
    sizes.listed(&local(tmp.path()), &entries(tmp.path()));
    assert!(sizes.is_empty());

    // With the times kept, listing again keeps them.
    let mut sizes = Sizes::default();
    let listed = entries(tmp.path());
    let roots = listed
        .iter()
        .map(|e| Root {
            place: local(e.path()),
            stamp: e.modified(),
        })
        .collect();
    sizes.start(Arc::new(crate::vfs::LocalFs), roots);
    sizes.poll().unwrap();
    sizes.listed(&local(tmp.path()), &entries(tmp.path()));
    assert_eq!(bytes(&sizes, &tmp.path().join("a")), Some(3));
    // Listing `b` drops `b` (something in it may have changed) ...
    sizes.listed(
        &local(&tmp.path().join("b")),
        &entries(&tmp.path().join("b")),
    );
    assert_eq!(bytes(&sizes, &tmp.path().join("b")), None);
    assert_eq!(bytes(&sizes, &tmp.path().join("a")), Some(3));
    // ... and a folder gone from the listing is dropped.
    fs::remove_dir_all(tmp.path().join("a")).unwrap();
    sizes.listed(&local(tmp.path()), &entries(tmp.path()));
    assert!(sizes.is_empty());
}

#[test]
fn a_total_that_changed_while_being_added_up_is_not_kept() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("a")).unwrap();
    let mut sizes = Sizes::default();
    // On the spot: the result waits in the channel until polled.
    sizes.start(
        Arc::new(crate::vfs::LocalFs),
        vec![root(&tmp.path().join("a"))],
    );
    sizes.invalidate(&local(&tmp.path().join("a/new")));
    match sizes.poll() {
        Some(Finished::Done { n, changed, .. }) => assert_eq!((n, changed), (0, 1)),
        other => panic!("{other:?}"),
    }
    assert!(sizes.is_empty());
}

#[test]
fn clearing_forgets_every_total() {
    let tmp = tempfile::tempdir().unwrap();
    let mut sizes = sized(tmp.path());
    sizes.clear();
    assert!(sizes.is_empty());
}

#[test]
fn the_progress_names_the_folder_harmlessly() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("a\u{1b}[2Jb\u{202e}c");
    std::fs::create_dir(&dir).unwrap();
    let mut sizes = Sizes {
        threaded: true,
        ..Sizes::default()
    };
    sizes.start(Arc::new(crate::vfs::LocalFs), vec![root(&dir)]);
    let line = sizes.line().unwrap();
    sizes.cancel();
    assert!(!line.contains(['\u{1b}', '\u{202e}']), "{line:?}");
    assert!(line.contains("a?[2Jb?c"), "{line:?}");
}

#[test]
fn a_running_walk_can_be_cancelled_and_reports_progress() {
    let tmp = tempfile::tempdir().unwrap();
    let mut sizes = Sizes {
        threaded: true,
        ..Sizes::default()
    };
    sizes.start(
        Arc::new(crate::vfs::LocalFs),
        vec![root(tmp.path()), root(tmp.path())],
    );
    assert!(sizes.active());
    let line = sizes.line().unwrap();
    assert!(line.contains("Esc"), "{line}");
    assert!(sizes.cancel());
    assert!(!sizes.active());
    assert!(sizes.line().is_none());
    assert!(!sizes.cancel());
}

#[test]
fn a_folder_that_cannot_be_read_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let mut sizes = Sizes::default();
    sizes.start(
        Arc::new(crate::vfs::LocalFs),
        vec![root(&tmp.path().join("gone"))],
    );
    assert!(matches!(sizes.poll(), Some(Finished::Failed(..))));
}

#[test]
fn a_walk_on_a_host_is_kept_by_host() {
    let fs = MemFs::with(&[], &[("/r/a", "1234")]);
    let mut sizes = Sizes::default();
    let place = Location::Remote {
        host: "h".into(),
        path: PathBuf::from("/r"),
    };
    sizes.start(fs, vec![Root { place, stamp: None }]);
    sizes.poll().unwrap();
    assert_eq!(
        sizes.get(Some("h"), Path::new("/r")).unwrap().total.bytes,
        4
    );
    assert_eq!(sizes.get(None, Path::new("/r")), None);
}

#[test]
fn marked_entries_add_up_and_say_which_folders_are_not_counted() {
    let sum = marked_sum([(false, Some(1024)), (true, Some(2048)), (true, None)].into_iter());
    assert_eq!(
        sum,
        MarkedSum {
            count: 3,
            bytes: 3072,
            uncounted: 1
        }
    );
    assert_eq!(
        marked_text(&sum, false),
        "3 selected 3.0K (1 folder(s) not counted)"
    );
    assert_eq!(marked_text(&sum, true), "3 selected 3.0K+");
    let all = marked_sum([(false, Some(5))].into_iter());
    assert_eq!(marked_text(&all, false), "1 selected 5");
    let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
    assert_eq!(
        marked_text(&sum, false),
        "3 件選択 3.0K（フォルダ 1 件は未計算）"
    );
}

#[test]
fn the_free_space_is_short() {
    assert_eq!(free_text(120 * 1024 * 1024 * 1024), "120G free");
    assert_eq!(free_text(512), "512 free");
    let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
    assert_eq!(free_text(3 << 20), "空き 3.0M");
}

#[test]
fn the_message_at_the_end_says_what_was_left_out() {
    let total = Total {
        bytes: 2048,
        files: 3,
        dirs: 1,
        unreadable: 2,
        other_disks: 1,
    };
    assert_eq!(
        done_text(1, "src", &total, 0),
        "src: 2.0K in 3 file(s); 2 could not be read; other disks not counted"
    );
    assert_eq!(
        done_text(2, "src", &Total::default(), 1),
        "2 folders: 0 in 0 file(s); 1 changed meanwhile, press I again"
    );
}

#[test]
fn cancelling_keeps_the_folders_added_up_already() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("a")).unwrap();
    fs::write(tmp.path().join("a/f"), "12").unwrap();
    let mut sizes = Sizes::default();
    // On the spot: the answer waits in the channel.
    sizes.start(
        Arc::new(crate::vfs::LocalFs),
        vec![root(&tmp.path().join("a"))],
    );
    assert!(sizes.cancel());
    assert_eq!(bytes(&sizes, &tmp.path().join("a")), Some(2));
}

#[test]
fn a_walk_whose_thread_is_gone_ends_with_an_error() {
    let mut sizes = Sizes::default();
    let (tx, rx) = mpsc::channel();
    drop(tx);
    sizes.job = Some(Job {
        roots: vec![root(Path::new("/x"))],
        stale: vec![false],
        answered: 0,
        cancel: Arc::default(),
        counter: Arc::default(),
        at: Arc::default(),
        rx,
        sum: Total::default(),
        done: 0,
        failed: None,
    });
    assert!(matches!(sizes.poll(), Some(Finished::Failed(..))));
    assert!(!sizes.active());
}

#[test]
fn sums_stay_at_the_most_instead_of_wrapping() {
    let sum = marked_sum([(false, Some(u64::MAX)), (false, Some(5))].into_iter());
    assert_eq!(sum.bytes, u64::MAX);
    let counter = Counter::default();
    counter.add(1, u64::MAX);
    counter.add(1, 5);
    assert_eq!(counter.bytes.load(Ordering::Relaxed), u64::MAX);
}
