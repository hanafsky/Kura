use super::*;
use crate::app::{App, Pane};
use crate::command::Command;
use crate::vfs::{Fs, LocalFs, Location};
use ratatui_image::picker::Picker;
use std::collections::HashSet;
use std::fs;
use std::sync::Mutex;

/// How long a held git is held at most: long enough to tell waiting from
/// not waiting, short enough that a test whose UI waits (the negative
/// control) fails within seconds instead of hanging.
const HELD: Duration = Duration::from_secs(3);

/// The UI must come back well before a held git does.
const QUICK: Duration = Duration::from_millis(500);

/// A git status whose branch is `name`, to tell answers apart.
fn status(name: &str) -> GitStatus {
    git::parse_status(format!("# branch.head {name}\0").as_bytes(), "")
}

/// A status with the change `M changed` and the ignored `junk`.
fn status_with_changes(name: &str) -> GitStatus {
    git::parse_status(
        format!("# branch.head {name}\x001 .M N... 100644 100644 100644 a a changed\0! junk\0")
            .as_bytes(),
        "",
    )
}

/// A fake git status read: held per folder until let go (at most
/// [`HELD`]), then the status made by `answer` for the folder. It does
/// not stop when told to unless `stops` (a git stuck in the kernel does
/// not die).
#[derive(Clone)]
struct Held {
    open: Arc<Mutex<HashSet<PathBuf>>>,
    until: Instant,
    /// Folders read, in order.
    calls: Arc<Mutex<Vec<PathBuf>>>,
    stops: bool,
}

impl Held {
    fn new(stops: bool) -> Self {
        Held {
            open: Arc::default(),
            until: Instant::now() + HELD,
            calls: Arc::default(),
            stops,
        }
    }

    fn go(&self, dir: &Path) {
        self.open.lock().unwrap().insert(dir.to_path_buf());
    }

    fn calls(&self) -> Vec<PathBuf> {
        self.calls.lock().unwrap().clone()
    }

    /// Reading the status as `answer` makes it, once let go.
    fn read(&self, answer: fn(&str) -> GitStatus) -> ReadStatus {
        self.read_maybe(move |name| Some(answer(name)))
    }

    /// Reading the status as `answer` makes it (`None`: outside a
    /// repository), once let go.
    fn read_maybe(
        &self,
        answer: impl Fn(&str) -> Option<GitStatus> + Send + Sync + 'static,
    ) -> ReadStatus {
        let held = self.clone();
        Arc::new(move |dir: &Path, stopped: &dyn Fn() -> bool| {
            held.calls.lock().unwrap().push(dir.to_path_buf());
            while !held.open.lock().unwrap().contains(dir) && Instant::now() < held.until {
                if held.stops && stopped() {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            answer(&name)
        })
    }
}

/// A temp dir with the folders `a`, `b` and the files `changed`, `junk`,
/// `same` in each.
fn tree() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for dir in ["a", "b"] {
        fs::create_dir(tmp.path().join(dir)).unwrap();
        for name in ["changed", "junk", "same"] {
            fs::write(tmp.path().join(dir).join(name), name).unwrap();
        }
    }
    tmp
}

/// A pane on `dir` reading git in the background with `read`, counting
/// its threads in `live`.
fn pane_in(dir: &Path, read: ReadStatus, live: &Arc<AtomicUsize>) -> Pane {
    let mut pane = Pane::new(dir.to_path_buf()).unwrap();
    pane.git_load = GitLoad::with_live(Arc::clone(live));
    pane.git_load.read = Some(read);
    pane.git = None;
    pane
}

/// Poll the pane until `done` holds (at most 5 s).
fn poll_until(pane: &mut Pane, done: impl Fn(&Pane) -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !done(pane) && Instant::now() < until {
        let _ = pane.poll_git();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(done(pane), "never came");
}

fn branch(pane: &Pane) -> Option<&str> {
    pane.git.as_ref()?.branch.as_deref()
}

fn names(pane: &Pane) -> Vec<String> {
    pane.items
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

/// Wait until no thread of `live` is left (at most 5 s).
fn threads_end(live: &AtomicUsize) -> bool {
    threads_end_within(live, Duration::from_secs(5))
}

/// Wait until no thread of `live` is left, at most `limit`.
fn threads_end_within(live: &AtomicUsize, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    while live.load(Ordering::SeqCst) > 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    live.load(Ordering::SeqCst) == 0
}

#[test]
fn a_slow_git_does_not_hold_up_the_listing() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, held.read(status), &live);

    let start = Instant::now();
    pane.refresh().unwrap();
    pane.change_dir(tmp.path().join("b")).unwrap();
    pane.go_parent().unwrap();
    assert!(
        start.elapsed() < QUICK,
        "waited for git: {:?}",
        start.elapsed()
    );
    // Listed at once, without the status.
    assert_eq!(names(&pane), ["a", "b"]);
    assert_eq!(pane.git, None);
    assert!(pane.git_loading());

    held.go(tmp.path());
    poll_until(&mut pane, |p| p.git.is_some());
    let root = tmp.path().file_name().unwrap().to_str().unwrap().to_owned();
    assert_eq!(branch(&pane), Some(root.as_str()));
    assert!(!pane.git_loading());
    assert!(threads_end(&live));
}

#[test]
fn a_late_status_of_a_folder_left_is_dropped() {
    let tmp = tree();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    // The git of `a` does not stop: it comes after `b`'s.
    let held = Held::new(false);
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, held.read(status), &live);
    pane.refresh().unwrap();
    pane.change_dir(b.clone()).unwrap();

    held.go(&b);
    poll_until(&mut pane, |p| p.git.is_some());
    assert_eq!(branch(&pane), Some("b"));
    held.go(&a);
    assert!(threads_end(&live));
    for _ in 0..5 {
        let _ = pane.poll_git();
    }
    assert_eq!(
        branch(&pane),
        Some("b"),
        "the status of `a` was shown in `b`"
    );
}

#[test]
fn a_late_status_does_not_overwrite_a_folder_read_in_the_background() {
    let tmp = tree();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    let held = Held::new(false);
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, held.read(status), &live);
    pane.refresh().unwrap();
    // A folder whose entries were read in the background
    // ([`crate::dir_check`]): its own status is asked for.
    let entries = LocalFs.read_dir(&b).unwrap();
    pane.show_read(Arc::new(LocalFs), Location::Local(b.clone()), entries);
    assert_eq!(pane.git, None);
    assert!(pane.git_loading());

    held.go(&a);
    for _ in 0..5 {
        let _ = pane.poll_git();
    }
    held.go(&b);
    poll_until(&mut pane, |p| p.git.is_some());
    assert_eq!(branch(&pane), Some("b"));
    assert!(threads_end(&live));
    for _ in 0..5 {
        let _ = pane.poll_git();
    }
    assert_eq!(branch(&pane), Some("b"));
}

#[test]
fn a_folder_read_in_the_background_away_from_the_local_disk_runs_no_git() {
    let tmp = tree();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, held.read(status), &live);
    pane.git = Some(status("old"));
    // An ssh host, then inside an archive (read here through the local
    // disk).
    let away = [
        Location::Remote {
            host: "h".into(),
            path: b.clone(),
        },
        Location::Archive {
            outer: Box::new(Location::Local(tmp.path().join("x.zip"))),
            path: b.clone(),
        },
    ];
    for location in away {
        let entries = LocalFs.read_dir(&b).unwrap();
        pane.show_read(Arc::new(LocalFs), location, entries);
        assert!(!pane.git_loading());
        assert!(!pane.git_column());
        assert_eq!(pane.git, None);
    }
    assert!(threads_end(&live));
    assert_eq!(held.calls(), Vec::<PathBuf>::new());
}

#[test]
fn refreshes_while_git_runs_run_it_once_more_at_most() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, held.read(status), &live);
    for _ in 0..50 {
        pane.refresh().unwrap();
        let _ = pane.poll_git();
    }
    assert_eq!(held.calls().len(), 1, "a git per refresh");
    assert!(live.load(Ordering::SeqCst) <= 1);

    // It ends with its answer, and runs once more for the refreshes
    // after it started.
    held.go(&a);
    poll_until(&mut pane, |p| p.git.is_some());
    poll_until(&mut pane, |p| !p.git_loading());
    assert_eq!(held.calls().len(), 2);
    assert!(threads_end(&live));
}

#[test]
fn git_threads_stay_within_the_limit_when_they_do_not_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs: Vec<PathBuf> = (0..MAX_THREADS * 2)
        .map(|i| {
            let d = tmp.path().join(format!("d{i}"));
            fs::create_dir(&d).unwrap();
            d
        })
        .collect();
    // Stuck: stopping them does not end them.
    let held = Held::new(false);
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(tmp.path(), held.read(status), &live);
    for d in &dirs {
        pane.change_dir(d.clone()).unwrap();
        let _ = pane.poll_git();
        assert!(live.load(Ordering::SeqCst) <= MAX_THREADS);
    }
    // A thread counts as live before it reaches git: wait for the ones
    // started to get there.
    let until = Instant::now() + Duration::from_secs(5);
    while held.calls().len() < MAX_THREADS && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(held.calls().len(), MAX_THREADS);
    // Still waited for: it starts once a thread ends.
    assert!(pane.git_loading());
    let last = dirs.last().unwrap();
    for d in &dirs {
        held.go(d);
    }
    poll_until(&mut pane, |p| p.git.is_some());
    assert_eq!(branch(&pane), last.file_name().unwrap().to_str());
    assert!(threads_end(&live));
}

#[test]
fn panes_away_from_the_local_disk_run_no_git() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, held.read(status), &live);
    pane.refresh().unwrap();
    assert!(pane.git_loading());
    // The git of `a` is running by now: a thread stopped before it starts
    // reads nothing, and that is not what is looked at here.
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while held.calls().is_empty() && std::time::Instant::now() < limit {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    // An ssh host (read here through the local disk).
    pane.open(
        Arc::new(LocalFs),
        Location::Remote {
            host: "h".into(),
            path: tmp.path().join("b"),
        },
    )
    .unwrap();
    pane.refresh().unwrap();
    assert!(!pane.git_loading());
    assert!(!pane.git_column());
    assert_eq!(pane.git, None);
    assert_eq!(held.calls(), [a]);
    assert!(threads_end(&live));
}

#[test]
fn a_refresh_keeps_the_marks_until_the_new_status_comes() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, held.read(status), &live);
    pane.git = Some(status("old"));
    pane.refresh().unwrap();
    assert_eq!(branch(&pane), Some("old"));
    held.go(&a);
    poll_until(&mut pane, |p| branch(p) == Some("a"));
    assert!(threads_end(&live));
}

#[test]
fn the_status_column_stays_while_a_folder_entered_from_a_repository_is_read() {
    let tmp = tree();
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(tmp.path(), held.read(status), &live);
    pane.git = Some(status("main"));
    let a = tmp.path().join("a");
    pane.change_dir(a.clone()).unwrap();
    // Not the status of the folder left.
    assert_eq!(pane.git, None);
    assert!(pane.git_column());
    held.go(&a);
    poll_until(&mut pane, |p| p.git.is_some());
    assert!(pane.git_column());
    assert!(threads_end(&live));

    // Entered from outside a repository: no column until it comes.
    let mut pane = pane_in(tmp.path(), held.read(status), &live);
    pane.change_dir(tmp.path().join("b")).unwrap();
    assert!(!pane.git_column());
    assert!(threads_end(&live));
}

/// An app whose panes read git with `read` in the background.
fn app_with(dir: &Path, read: &ReadStatus, live: &Arc<AtomicUsize>) -> App {
    let mut app = App::with_dir(Picker::halfblocks(), dir.to_path_buf()).unwrap();
    for pane in [&mut app.left, &mut app.right] {
        pane.git_load = GitLoad::with_live(Arc::clone(live));
        pane.git_load.read = Some(Arc::clone(read));
        pane.git = None;
    }
    app
}

/// Poll the app until `done` holds (at most 5 s).
fn poll_app_until(app: &mut App, done: impl Fn(&App) -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !done(app) && Instant::now() < until {
        app.poll_git();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(done(app), "never came");
}

#[test]
fn changed_only_pressed_before_the_status_comes_works_once_it_comes() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let read = held.read(status_with_changes);
    let mut app = app_with(&a, &read, &live);
    app.left.refresh().unwrap();
    let _ = app.apply(Command::ToggleGitFilter);
    assert_eq!(
        app.message.as_ref().map(|m| m.text.as_str()),
        Some("Showing changed files only")
    );
    assert_eq!(names(&app.left), ["changed", "junk", "same"]);
    held.go(&a);
    poll_app_until(&mut app, |app| app.left.git.is_some());
    assert_eq!(names(&app.left), ["changed"]);
    assert!(threads_end(&live));

    // Outside a repository (nothing read), it is refused as before.
    app.left.git_load.forget();
    app.left.git = None;
    let _ = app.apply(Command::ToggleGitFilter);
    assert_eq!(
        app.message.as_ref().map(|m| m.text.as_str()),
        Some("Not a git repository")
    );
}

#[test]
fn esc_stops_a_slow_git() {
    let tmp = tree();
    let a = tmp.path().join("a");
    // Its git does not answer by itself while the test looks: only
    // stopping it ends it.
    let held = Held {
        until: Instant::now() + Duration::from_secs(60),
        ..Held::new(true)
    };
    let live = Arc::new(AtomicUsize::new(0));
    let read = held.read(status);
    let mut app = app_with(&a, &read, &live);
    app.left.git = Some(status("old"));
    app.left.refresh().unwrap();
    // Quick ones are not shown (nor stopped).
    assert_eq!(app.git_line(), None);
    let until = Instant::now() + Duration::from_secs(5);
    while app.git_line().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        app.git_line().as_deref(),
        Some("Reading the git status of a…  Esc: cancel")
    );
    let _ = app.apply(Command::CancelTask);
    assert_eq!(
        app.message.as_ref().map(|m| m.text.as_str()),
        Some("Stopped reading the git status")
    );
    assert!(!app.left.git_loading());
    assert!(threads_end_within(&live, QUICK), "git did not stop");
    // The marks it had stay.
    assert_eq!(branch(&app.left), Some("old"));
}

/// A fake `git` in `bin`: `rev-parse` answers at once, `status` in the
/// folder `stuck` starts a `sleep` of its own (its pid goes in `pid`)
/// and waits for it, elsewhere answers at once.
#[cfg(unix)]
fn fake_git(bin: &Path, stuck: &Path) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let pid = bin.join("pid");
    let script = bin.join("git");
    let body = format!(
        "#!/bin/sh\n\
         case \"$4\" in\n\
         rev-parse) printf '\\n' ;;\n\
         status) if [ \"$3\" = '{}' ]; then sleep 30 & echo $! > '{}'; wait; fi\n\
         printf '# branch.head main\\000' ;;\n\
         esac\n",
        stuck.display(),
        pid.display()
    );
    fs::write(&script, body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    (script, pid)
}

/// Whether the process whose pid is in `pid` is gone (waiting at most
/// 5 s for it to start and to end).
#[cfg(unix)]
fn gone(pid: &Path) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    let pid = loop {
        if let Some(p) = fs::read_to_string(pid)
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
        {
            break p;
        }
        assert!(Instant::now() < until, "the fake git never started");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(pid > 0);
    loop {
        // SAFETY: kill(2) with signal 0 only checks that `pid` exists.
        if unsafe { libc::kill(pid, 0) } != 0 {
            return true;
        }
        if Instant::now() >= until {
            // Not left behind for other tests.
            // SAFETY: kill(2) on the sleep this test started.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
#[test]
fn the_git_of_a_folder_left_is_stopped_with_its_children() {
    let tmp = tree();
    let bin = tempfile::tempdir().unwrap();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    let (git, pid) = fake_git(bin.path(), &a);
    let read: ReadStatus = Arc::new(move |dir: &Path, stopped: &dyn Fn() -> bool| {
        git::read_status_with(git.as_os_str(), dir, Duration::from_secs(60), stopped)
    });
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, read, &live);
    pane.refresh().unwrap();
    // Running, its sleep started.
    let until = Instant::now() + Duration::from_secs(5);
    while !pid.exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let start = Instant::now();
    pane.change_dir(b).unwrap();
    assert!(start.elapsed() < QUICK);
    assert!(gone(&pid), "the sleep of the git left was left running");
    assert!(threads_end(&live));
    // The folder gone to gets its status.
    poll_until(&mut pane, |p| p.git.is_some());
    assert_eq!(branch(&pane), Some("main"));
    assert!(threads_end(&live));
}

fn message(app: &App) -> Option<&str> {
    app.message.as_ref().map(|m| m.text.as_str())
}

#[test]
fn the_line_of_a_slow_git_is_drawn_once_it_is_slow() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let read = held.read(status);
    let mut app = app_with(&a, &read, &live);
    let start = Instant::now();
    app.left.refresh().unwrap();
    // Quick: nothing to draw.
    assert!(!app.poll_git());
    let until = Instant::now() + Duration::from_secs(5);
    let mut drawn = 0;
    while Instant::now() < until && start.elapsed() < SLOW + Duration::from_millis(300) {
        if app.poll_git() {
            assert!(start.elapsed() >= SLOW, "drawn early");
            drawn += 1;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // With no answer, the screen is drawn again once, for its line.
    assert_eq!(drawn, 1);
    assert!(app.git_line().is_some());
    app.left.git_load.stop();
    assert!(threads_end(&live));
}

#[test]
fn changed_only_pressed_outside_a_repository_is_put_back() {
    let tmp = tree();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    // `a` is outside a repository, `b` inside one.
    let read = held.read_maybe(|name| (name == "b").then(|| status_with_changes(name)));
    let mut app = app_with(&a, &read, &live);
    app.left.refresh().unwrap();
    let _ = app.apply(Command::ToggleGitFilter);
    let _ = app.apply(Command::ToggleIgnored);
    assert!(app.left.git_filter && app.left.hide_ignored);
    held.go(&a);
    poll_app_until(&mut app, |app| !app.left.git_loading());
    assert!(!app.left.git_filter, "M stays on outside a repository");
    assert!(!app.left.hide_ignored, "i stays on outside a repository");
    assert_eq!(message(&app), Some("Not a git repository"));

    // So the next repository lists everything.
    app.left.change_dir(b.clone()).unwrap();
    held.go(&b);
    poll_app_until(&mut app, |app| app.left.git.is_some());
    assert_eq!(names(&app.left), ["changed", "junk", "same"]);
    assert!(threads_end(&live));
}

#[test]
fn changed_only_pressed_and_moved_away_from_the_local_disk_is_put_back() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let read = held.read(status_with_changes);
    let mut app = app_with(&a, &read, &live);
    app.left.refresh().unwrap();
    let _ = app.apply(Command::ToggleGitFilter);
    app.left
        .open(
            Arc::new(LocalFs),
            Location::Remote {
                host: "h".into(),
                path: tmp.path().join("b"),
            },
        )
        .unwrap();
    app.poll_git();
    assert!(!app.left.git_filter);
    assert_eq!(message(&app), Some("Not a git repository"));
    assert!(threads_end(&live));
}

/// A git status read that takes `took` and gives nothing (out of time
/// past a limit shorter than `took`), counting its calls.
fn too_slow(took: Duration, calls: &Arc<AtomicUsize>) -> ReadStatus {
    let calls = Arc::clone(calls);
    Arc::new(move |_: &Path, _: &dyn Fn() -> bool| {
        calls.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(took);
        None
    })
}

#[test]
fn a_status_out_of_time_keeps_the_marks_of_the_folder() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let calls = Arc::new(AtomicUsize::new(0));
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, too_slow(Duration::from_millis(150), &calls), &live);
    pane.git_load.limit = Duration::from_millis(100);
    pane.git = Some(status("old"));
    pane.refresh().unwrap();
    poll_until(&mut pane, |p| !p.git_load.running_for_test());
    assert_eq!(
        branch(&pane),
        Some("old"),
        "the marks went when git ran out of time"
    );

    // Read again only once as long again has passed.
    let asked = Instant::now();
    pane.refresh().unwrap();
    while calls.load(Ordering::SeqCst) < 2 && asked.elapsed() < Duration::from_secs(5) {
        let _ = pane.poll_git();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(
        asked.elapsed() >= Duration::from_millis(50),
        "read back to back"
    );
    pane.git_load.stop();
    assert!(threads_end(&live));

    // A quick "not a repository" does clear them.
    let quick: ReadStatus = Arc::new(|_: &Path, _: &dyn Fn() -> bool| None);
    let mut pane = pane_in(&a, quick, &live);
    pane.git = Some(status("old"));
    pane.refresh().unwrap();
    poll_until(&mut pane, |p| p.git.is_none());
    assert!(threads_end(&live));
}

#[test]
fn a_git_waiting_for_a_thread_shows_and_esc_drops_it() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let held = Held::new(true);
    // Every thread is taken.
    let live = Arc::new(AtomicUsize::new(MAX_THREADS));
    let read = held.read(status);
    let mut app = app_with(&a, &read, &live);
    app.left.refresh().unwrap();
    assert!(app.left.git_loading());
    assert!(app.poll_git(), "its line was not drawn");
    assert_eq!(
        app.git_line().as_deref(),
        Some("Waiting for git to read a: too many are running…  Esc: cancel")
    );
    let _ = app.apply(Command::CancelTask);
    assert_eq!(message(&app), Some("Stopped reading the git status"));
    assert!(!app.left.git_loading());
    assert_eq!(app.git_line(), None);
    // A thread freed later starts nothing.
    live.store(0, Ordering::SeqCst);
    app.poll_git();
    assert!(held.calls().is_empty());
}

#[test]
fn a_folder_put_off_after_git_ran_out_of_time_does_not_keep_the_loop_busy() {
    let tmp = tree();
    let a = tmp.path().join("a");
    let calls = Arc::new(AtomicUsize::new(0));
    let live = Arc::new(AtomicUsize::new(0));
    let read = too_slow(Duration::from_millis(350), &calls);
    let mut app = app_with(&a, &read, &live);
    app.left.git_load.limit = Duration::from_millis(300);
    app.left.refresh().unwrap();
    poll_app_until(&mut app, |app| !app.left.git_load.running_for_test());
    app.left.refresh().unwrap();
    // Put off: still waited for, but the loop need not wake often.
    assert!(app.left.git_loading());
    assert!(!app.git_loading(), "the loop is kept busy while put off");
    // Polled only at the slow tick, it starts once the time is up.
    let mut ticks = 0;
    while !app.left.git_load.running_for_test() && ticks < 5 {
        std::thread::sleep(Duration::from_millis(200));
        app.poll_git();
        ticks += 1;
    }
    assert!(app.left.git_load.running_for_test(), "never started");
    assert!(ticks <= 2, "started late: {ticks} ticks");
    app.left.git_load.stop();
    assert!(threads_end(&live));
}

#[test]
fn entering_a_folder_whose_git_ran_out_of_time_reads_it_at_once() {
    let tmp = tree();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    let calls = Arc::new(AtomicUsize::new(0));
    let live = Arc::new(AtomicUsize::new(0));
    let mut pane = pane_in(&a, too_slow(Duration::from_millis(150), &calls), &live);
    pane.git_load.limit = Duration::from_millis(100);
    pane.refresh().unwrap();
    poll_until(&mut pane, |p| !p.git_load.running_for_test());
    // Gone to `b`, read in the background ([`crate::dir_check`]), and
    // back.
    let entries = LocalFs.read_dir(&b).unwrap();
    pane.show_read(Arc::new(LocalFs), Location::Local(b), entries);
    pane.change_dir(a).unwrap();
    // Started on the spot, not put off.
    assert!(pane.git_load.running_for_test());
    assert!(threads_end(&live));
}

#[test]
fn esc_puts_back_changed_only_waiting_for_the_git_it_stops() {
    let tmp = tree();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    let held = Held::new(true);
    let live = Arc::new(AtomicUsize::new(0));
    let read = held.read(status_with_changes);
    let mut app = app_with(&a, &read, &live);
    app.left.refresh().unwrap();
    let _ = app.apply(Command::ToggleGitFilter);
    assert!(app.left.git_filter);
    let until = Instant::now() + Duration::from_secs(5);
    while app.git_line().is_none() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = app.apply(Command::CancelTask);
    assert!(!app.left.git_filter, "M stays on after Esc");
    assert_eq!(
        message(&app),
        Some("Stopped reading the git status: M and i are off again")
    );
    // The repository entered next lists everything.
    app.left.change_dir(b.clone()).unwrap();
    held.go(&b);
    poll_app_until(&mut app, |app| app.left.git.is_some());
    assert_eq!(names(&app.left), ["changed", "junk", "same"]);
    assert!(threads_end(&live));
}
