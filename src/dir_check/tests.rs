use super::*;
use crate::command::Command;
use ratatui_image::picker::Picker;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize};

/// How long a slow `stat` or read is held at most, counted from when its
/// gate was made: long enough to tell waiting from not waiting, short
/// enough that a test whose UI waits (the negative control) fails within
/// seconds instead of hanging.
const HELD: Duration = Duration::from_secs(2);

/// The UI must come back well before a held `stat` does.
const QUICK: Duration = Duration::from_millis(500);

/// Holds calls until `go()`, or until [`HELD`] after it was made.
#[derive(Clone)]
struct Gate {
    open: Arc<AtomicBool>,
    until: Instant,
    /// Calls started.
    calls: Arc<AtomicUsize>,
}

impl Gate {
    fn new() -> Self {
        Gate::holding(HELD)
    }

    /// Holding calls at most `held`.
    fn holding(held: Duration) -> Self {
        Gate {
            open: Arc::new(AtomicBool::new(false)),
            until: Instant::now() + held,
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Wait for the gate to open (at most until its deadline).
    fn hold(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        while !self.open.load(Ordering::SeqCst) && Instant::now() < self.until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn go(&self) {
        self.open.store(true, Ordering::SeqCst);
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// A `stat` held by the gate, then answering as the disk does.
    fn stat(&self) -> Stat {
        let gate = self.clone();
        Arc::new(move |p: &Path| {
            gate.hold();
            p.is_dir()
        })
    }

    /// A folder read held by the gate.
    fn read(&self) -> ReadDir {
        let gate = self.clone();
        Arc::new(move |p: &Path| {
            gate.hold();
            LocalFs.read_dir(p)
        })
    }
}

fn threaded(stat: Stat) -> DirChecks {
    let mut checks = DirChecks::with_stat(stat);
    checks.threaded = true;
    checks
}

/// Poll until `done` (at most a few seconds).
fn poll_until(checks: &mut DirChecks, done: impl Fn(&DirChecks) -> bool) {
    let until = Instant::now() + 2 * HELD;
    while !done(checks) && Instant::now() < until {
        checks.poll(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn asking_does_not_wait_for_a_slow_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::new();
    let mut checks = threaded(gate.stat());
    let here = tmp.path().to_path_buf();
    let gone = tmp.path().join("gone");

    let started = Instant::now();
    checks.ask(&here, started);
    checks.ask(&gone, started);
    assert!(started.elapsed() < QUICK, "waited {:?}", started.elapsed());
    let now = Instant::now();
    assert_eq!(checks.presence(&here, now), Presence::Checking);
    assert_eq!(checks.presence(&gone, now), Presence::Checking);
    assert!(checks.busy(now));
    // Not asked twice while asking.
    checks.ask(&here, now);

    gate.go();
    poll_until(&mut checks, |c| !c.busy(Instant::now()));
    let now = Instant::now();
    assert_eq!(checks.presence(&here, now), Presence::Here);
    assert_eq!(checks.presence(&gone, now), Presence::Gone);
    assert_eq!(gate.calls(), 2);
}

#[test]
fn a_folder_that_does_not_answer_shows_no_reply_and_is_not_asked_again() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::new();
    let mut checks = threaded(gate.stat());
    let dead = tmp.path().join("nfs");
    let t0 = Instant::now();
    checks.ask(&dead, t0);
    assert_eq!(checks.presence(&dead, t0), Presence::Checking);
    let late = t0 + CHECK_LIMIT;
    assert_eq!(checks.presence(&dead, late), Presence::NoReply);
    // Passing the limit changes what the list shows.
    assert!(checks.poll(late));
    assert!(!checks.busy(late));
    // Asked again (the list opened again): no other thread.
    checks.ask(&dead, late);
    checks.poll(late);
    assert_eq!(checks.running.len(), 1);
    assert_eq!(checks.presence(&dead, late), Presence::NoReply);
    gate.go();
    poll_until(&mut checks, |c| c.running.is_empty());
    assert_eq!(gate.calls(), 1);
}

#[test]
fn a_late_answer_to_an_older_question_is_dropped() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::new();
    let mut checks = threaded(gate.stat());
    // Gone while asked...
    let dir = tmp.path().join("d");
    checks.ask(&dir, Instant::now());
    // ...then there when read to go there: newer than the question.
    fs::create_dir(&dir).unwrap();
    checks.learn(&dir, true, Instant::now());
    fs::remove_dir(&dir).unwrap();
    // The question answers "gone" afterwards: not taken.
    gate.go();
    poll_until(&mut checks, |c| c.running.is_empty());
    assert!(checks.running.is_empty(), "the answer did not come");
    assert_eq!(checks.presence(&dir, Instant::now()), Presence::Here);
}

#[test]
fn only_a_few_folders_are_asked_at_a_time() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::new();
    let mut checks = threaded(gate.stat());
    let now = Instant::now();
    let paths: Vec<PathBuf> = (0..40).map(|i| tmp.path().join(i.to_string())).collect();
    for p in &paths {
        checks.ask(p, now);
    }
    assert_eq!(checks.running.len(), MAX_ACTIVE);
    // The ones past the limit leave room for the others.
    let late = now + CHECK_LIMIT;
    checks.poll(late);
    assert_eq!(checks.running.len(), 2 * MAX_ACTIVE);
    // Never more threads than the cap, however many never come back.
    let mut at = late;
    for _ in 0..20 {
        at += CHECK_LIMIT;
        checks.poll(at);
    }
    assert!(checks.running.len() <= MAX_THREADS);
    gate.go();
    poll_until(&mut checks, |c| !c.busy(Instant::now()));
    assert!(paths
        .iter()
        .all(|p| checks.presence(p, Instant::now()) == Presence::Gone));
}

#[test]
fn a_full_pool_of_stuck_threads_does_not_make_the_others_no_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let gate = Gate::new();
    let stuck_gate = gate.clone();
    // Only the numbered folders hang; `ok` (there) and `gone` answer.
    let mut checks = threaded(Arc::new(move |p: &Path| {
        if p.file_name()
            .is_some_and(|n| n.to_string_lossy().parse::<u32>().is_ok())
        {
            stuck_gate.hold();
        }
        p.is_dir()
    }));
    let ok = tmp.path().to_path_buf();
    let gone = tmp.path().join("gone");
    // Answered once before.
    checks.ask(&ok, Instant::now());
    poll_until(&mut checks, |c| {
        c.presence(&ok, Instant::now()) == Presence::Here
    });
    let mut at = Instant::now() + FRESH;
    let paths: Vec<PathBuf> = (0..MAX_THREADS)
        .map(|i| tmp.path().join(i.to_string()))
        .collect();
    for p in &paths {
        checks.ask(p, at);
    }
    for _ in 0..MAX_THREADS {
        if checks.running.len() >= MAX_THREADS {
            break;
        }
        at += CHECK_LIMIT;
        checks.poll(at);
    }
    assert_eq!(checks.running.len(), MAX_THREADS);
    // No thread left: they wait, showing what was known.
    checks.ask(&ok, at);
    checks.ask(&gone, at);
    let later = at + 10 * CHECK_LIMIT;
    assert_eq!(checks.presence(&ok, later), Presence::Here);
    assert_eq!(checks.presence(&gone, later), Presence::Checking);
    gate.go();
    poll_until(&mut checks, |c| !c.busy(Instant::now()));
    assert_eq!(checks.presence(&gone, Instant::now()), Presence::Gone);
}

#[test]
fn a_panicking_check_leaves_the_folder_unknown() {
    let mut checks = threaded(Arc::new(|_: &Path| panic!("broken")));
    let p = Path::new("/nowhere");
    checks.ask(p, Instant::now());
    poll_until(&mut checks, |c| c.running.is_empty());
    assert_eq!(checks.presence(p, Instant::now()), Presence::Unknown);
}

fn app_in(dir: &Path) -> App {
    App::with_dir(Picker::halfblocks(), dir.to_path_buf()).unwrap()
}

/// A temp dir with folders `a`, `b`, `c`, and an app that visited
/// `a`, then `b`.
fn visited() -> (tempfile::TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        fs::create_dir(tmp.path().join(name)).unwrap();
    }
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ChangeDir(tmp.path().join("a")));
    let _ = app.apply(Command::ChangeDir(tmp.path().join("b")));
    (tmp, app)
}

/// Both the checks and the reading held by `gate`, on threads.
fn slow(app: &mut App, gate: &Gate) {
    app.background.dir_checks = threaded(gate.stat());
    app.background.dir_open.read = Some(gate.read());
    app.background.dir_open.threaded = true;
}

fn poll_app_until(app: &mut App, done: impl Fn(&App) -> bool) {
    let until = Instant::now() + 2 * HELD;
    while !done(app) && Instant::now() < until {
        app.poll_dirs();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn ctrl_o_does_not_wait_for_a_slow_folder() {
    let (tmp, mut app) = visited();
    let gate = Gate::new();
    slow(&mut app, &gate);

    let started = Instant::now();
    let _ = app.apply(Command::HistoryBack(1));
    assert!(started.elapsed() < QUICK, "waited {:?}", started.elapsed());
    // Still where it was, reading `a`.
    assert_eq!(app.left.current_dir(), tmp.path().join("b"));
    assert!(app.background.dir_open.active());
    assert!(app.background.dir_open.line().unwrap().contains("Opening"));

    gate.go();
    poll_app_until(&mut app, |a| !a.background.dir_open.active());
    assert_eq!(app.left.current_dir(), tmp.path().join("a"));
    assert_eq!(app.left.history.index(), 1);
    // Forward again: `b` was not dropped.
    let _ = app.apply(Command::HistoryForward(1));
    poll_app_until(&mut app, |a| !a.background.dir_open.active());
    assert_eq!(app.left.current_dir(), tmp.path().join("b"));
}

#[test]
fn the_history_list_does_not_wait_for_a_slow_folder() {
    let (tmp, mut app) = visited();
    let gate = Gate::new();
    slow(&mut app, &gate);

    let started = Instant::now();
    let _ = app.apply(Command::ToggleHistory);
    assert!(started.elapsed() < QUICK, "waited {:?}", started.elapsed());
    let a = Location::Local(tmp.path().join("a"));
    assert_eq!(app.dir_presence(&a, Instant::now()), Presence::Checking);

    fs::remove_dir(tmp.path().join("a")).unwrap();
    gate.go();
    poll_app_until(&mut app, |a| !a.background.dir_checks.busy(Instant::now()));
    assert_eq!(app.dir_presence(&a, Instant::now()), Presence::Gone);
    let b = Location::Local(tmp.path().join("b"));
    assert_eq!(app.dir_presence(&b, Instant::now()), Presence::Here);
}

#[test]
fn a_folder_read_after_the_pane_moved_is_not_shown() {
    let (tmp, mut app) = visited();
    let gate = Gate::new();
    slow(&mut app, &gate);
    let _ = app.apply(Command::HistoryBack(1));
    assert!(app.background.dir_open.active());
    // Elsewhere meanwhile (read at once: not from the history).
    let _ = app.apply(Command::ChangeDir(tmp.path().join("c")));
    assert_eq!(app.left.current_dir(), tmp.path().join("c"));
    // Dropped at once, before `a` is read, saying so.
    app.message = None;
    assert!(app.poll_dirs());
    assert!(!app.background.dir_open.active());
    let msg = app.message.as_ref().unwrap();
    assert!(msg.text.contains("the pane moved"), "{}", msg.text);
    gate.go();
    std::thread::sleep(Duration::from_millis(50));
    app.poll_dirs();
    assert_eq!(app.left.current_dir(), tmp.path().join("c"));
}

#[test]
fn esc_stops_waiting_for_a_folder() {
    let (tmp, mut app) = visited();
    let gate = Gate::new();
    slow(&mut app, &gate);
    let _ = app.apply(Command::HistoryBack(1));
    assert!(app.background.dir_open.active());
    app.cancel_task();
    assert!(!app.background.dir_open.active());
    assert!(app
        .message
        .as_ref()
        .unwrap()
        .text
        .starts_with("Stopped opening"));
    gate.go();
    std::thread::sleep(Duration::from_millis(50));
    app.poll_dirs();
    assert_eq!(app.left.current_dir(), tmp.path().join("b"));
    assert_eq!(app.left.history.index(), 2);
}

#[test]
fn ctrl_o_goes_past_a_folder_found_gone_when_read() {
    let (tmp, mut app) = visited();
    let gate = Gate::new();
    slow(&mut app, &gate);
    // Not known to be gone yet: tried, found gone, gone past.
    fs::remove_dir(tmp.path().join("a")).unwrap();
    let _ = app.apply(Command::HistoryBack(1));
    gate.go();
    poll_app_until(&mut app, |a| {
        a.left.current_dir() == a.left.history.entries()[0].path()
    });
    assert_eq!(app.left.current_dir(), tmp.path());
    assert_eq!(app.left.history.index(), 0);
    assert!(
        app.message.is_none(),
        "{:?}",
        app.message.as_ref().map(|m| &m.text)
    );
}

#[test]
fn ctrl_o_goes_past_a_folder_that_does_not_answer() {
    let (tmp, mut app) = visited();
    // `a` hangs well past its limit.
    let gate = Gate::holding(4 * HELD);
    let held = tmp.path().join("a");
    let stat_gate = gate.clone();
    app.background.dir_checks = threaded(Arc::new(move |p: &Path| {
        if p == held {
            stat_gate.hold();
        }
        p.is_dir()
    }));
    app.background.dir_checks.limit = Duration::from_secs(1);
    app.background.dir_open.threaded = true;
    let entries = app.left.history.entries().to_vec();
    app.background.dir_checks.ask_all(&entries, Instant::now());
    let a = Location::Local(tmp.path().join("a"));
    assert!(!app.dir_skipped(&a, Instant::now()));
    // The others answer; `a` passes the limit.
    let root = Location::Local(tmp.path().to_path_buf());
    poll_app_until(&mut app, |app| {
        let now = Instant::now();
        app.dir_presence(&root, now) == Presence::Here && app.dir_skipped(&a, now)
    });
    assert_eq!(app.dir_presence(&a, Instant::now()), Presence::NoReply);
    let _ = app.apply(Command::HistoryBack(1));
    poll_app_until(&mut app, |a| !a.background.dir_open.active());
    assert_eq!(app.left.current_dir(), tmp.path());
    assert_eq!(app.left.history.index(), 0);
    gate.go();
}

#[test]
fn ctrl_o_pressed_again_while_reading_steps_on_from_the_folder_waited_for() {
    let (tmp, mut app) = visited();
    let gate = Gate::new();
    slow(&mut app, &gate);
    let _ = app.apply(Command::HistoryBack(1));
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.background.dir_open.history_target(true), Some(0));
    gate.go();
    poll_app_until(&mut app, |a| !a.background.dir_open.active());
    assert_eq!(app.left.current_dir(), tmp.path());
    assert_eq!(app.left.history.index(), 0);
    // Forward twice from there.
    let gate = Gate::new();
    slow(&mut app, &gate);
    let _ = app.apply(Command::HistoryForward(1));
    let _ = app.apply(Command::HistoryForward(1));
    gate.go();
    poll_app_until(&mut app, |a| !a.background.dir_open.active());
    assert_eq!(app.left.current_dir(), tmp.path().join("b"));
}

#[test]
fn a_folder_still_read_is_not_read_again_and_reads_are_capped() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs: Vec<PathBuf> = (0..=MAX_READS)
        .map(|i| {
            let d = tmp.path().join(i.to_string());
            fs::create_dir(&d).unwrap();
            d
        })
        .collect();
    let mut app = app_in(tmp.path());
    let gate = Gate::new();
    slow(&mut app, &gate);
    // Enter, Esc, again and again on a folder that does not answer.
    for _ in 0..5 {
        app.open_dir_later(Location::Local(dirs[0].clone()), None, None);
        assert!(app.background.dir_open.active());
        assert!(app.cancel_dir_open());
    }
    assert_eq!(app.background.dir_open.reads.len(), 1);
    // Chosen again: waits for the same read, which shows it.
    app.open_dir_later(Location::Local(dirs[0].clone()), None, None);
    assert_eq!(app.background.dir_open.reads.len(), 1);
    // As many as the cap, then no more.
    for d in &dirs[1..MAX_READS] {
        app.open_dir_later(Location::Local(d.clone()), None, None);
        assert!(app.cancel_dir_open());
    }
    assert_eq!(app.background.dir_open.reads.len(), MAX_READS);
    app.message = None;
    app.open_dir_later(Location::Local(dirs[MAX_READS].clone()), None, None);
    assert!(!app.background.dir_open.active());
    assert_eq!(app.background.dir_open.reads.len(), MAX_READS);
    let msg = app.message.as_ref().unwrap();
    assert!(msg.text.contains("too many"), "{}", msg.text);
    gate.go();
    poll_app_until(&mut app, |a| a.background.dir_open.reads.is_empty());
    assert!(app.background.dir_open.reads.is_empty());
}

#[test]
fn a_cancelled_read_chosen_again_is_shown_when_it_comes() {
    let (tmp, mut app) = visited();
    let gate = Gate::new();
    slow(&mut app, &gate);
    let c = Location::Local(tmp.path().join("c"));
    app.open_dir_later(c.clone(), None, None);
    assert!(app.cancel_dir_open());
    app.open_dir_later(c, None, None);
    assert_eq!(app.background.dir_open.reads.len(), 1);
    gate.go();
    poll_app_until(&mut app, |a| !a.background.dir_open.active());
    assert_eq!(app.left.current_dir(), tmp.path().join("c"));
}

/// The git of each read: the folder, and whether it was stopped. Each
/// waits to be stopped, at most [`HELD`].
type GitLog = Arc<std::sync::Mutex<Vec<(PathBuf, bool)>>>;

/// Reading on threads, with a git that waits to be stopped (gives a
/// status when it is not). Also counts the gits started.
fn watching_git(app: &mut App) -> (GitLog, Arc<AtomicUsize>) {
    let log = GitLog::default();
    let started = Arc::new(AtomicUsize::new(0));
    let (seen, count) = (Arc::clone(&log), Arc::clone(&started));
    app.background.dir_open.status = Some(Arc::new(move |path: &Path, stop: &dyn Fn() -> bool| {
        count.fetch_add(1, Ordering::SeqCst);
        let until = Instant::now() + HELD;
        while !stop() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        let stopped = stop();
        seen.lock().unwrap().push((path.to_path_buf(), stopped));
        (!stopped).then(GitStatus::default)
    }));
    app.background.dir_open.threaded = true;
    (log, started)
}

/// Waits (at most [`HELD`]) until `n` gits have started.
fn wait_started(started: &AtomicUsize, n: usize) {
    let until = Instant::now() + HELD;
    while started.load(Ordering::SeqCst) < n {
        assert!(Instant::now() < until, "git never started");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits for the git of `path` to end (at most `2 * HELD`): whether it was
/// stopped, and how long that took.
fn git_of(log: &GitLog, path: &Path) -> (bool, Duration) {
    let start = Instant::now();
    loop {
        if let Some((_, stopped)) = log.lock().unwrap().iter().find(|(p, _)| p == path) {
            return (*stopped, start.elapsed());
        }
        assert!(
            start.elapsed() < 2 * HELD,
            "the git of {path:?} never ended"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn esc_stops_the_git_of_the_folder() {
    let (tmp, mut app) = visited();
    let (log, started) = watching_git(&mut app);
    let _ = app.apply(Command::HistoryBack(1));
    assert!(app.background.dir_open.active());
    wait_started(&started, 1);
    app.cancel_task();
    let (stopped, took) = git_of(&log, &tmp.path().join("a"));
    assert!(stopped);
    assert!(took < QUICK, "took {took:?}");
}

#[test]
fn moving_the_pane_stops_the_git_of_the_folder() {
    let (tmp, mut app) = visited();
    let (log, started) = watching_git(&mut app);
    let _ = app.apply(Command::HistoryBack(1));
    wait_started(&started, 1);
    let _ = app.apply(Command::ChangeDir(tmp.path().join("c")));
    assert!(app.poll_dirs());
    let (stopped, took) = git_of(&log, &tmp.path().join("a"));
    assert!(stopped);
    assert!(took < QUICK, "took {took:?}");
}

#[test]
fn choosing_another_folder_stops_only_the_git_of_the_first() {
    let (tmp, mut app) = visited();
    let (log, started) = watching_git(&mut app);
    let _ = app.apply(Command::HistoryBack(1));
    wait_started(&started, 1);
    let _ = app.apply(Command::HistoryBack(1));
    let (stopped, took) = git_of(&log, &tmp.path().join("a"));
    assert!(stopped);
    assert!(took < QUICK, "took {took:?}");
    // The one waited for runs to its end, and is shown.
    let (stopped, _) = git_of(&log, tmp.path());
    assert!(!stopped);
    poll_app_until(&mut app, |a| !a.background.dir_open.active());
    assert_eq!(app.left.current_dir(), tmp.path());
}

#[test]
fn a_folder_whose_git_was_stopped_chosen_again_gets_its_git_status() {
    let (tmp, mut app) = visited();
    let (log, started) = watching_git(&mut app);
    let c = tmp.path().join("c");
    app.open_dir_later(Location::Local(c.clone()), None, None);
    wait_started(&started, 1);
    assert!(app.cancel_dir_open());
    assert!(git_of(&log, &c).0);
    // Chosen again: read anew, its git not stopped.
    app.open_dir_later(Location::Local(c.clone()), None, None);
    poll_app_until(&mut app, |a| !a.background.dir_open.active());
    assert_eq!(app.left.current_dir(), c);
    assert_eq!(started.load(Ordering::SeqCst), 2);
    assert!(app.left.git.is_some(), "shown without its git status");
}

#[test]
fn a_folder_left_before_it_is_read_does_not_start_git() {
    let (tmp, mut app) = visited();
    let gate = Gate::new();
    slow(&mut app, &gate);
    let (_, started) = watching_git(&mut app);
    let _ = app.apply(Command::HistoryBack(1));
    app.cancel_task();
    gate.go();
    poll_app_until(&mut app, |a| a.background.dir_open.reads.is_empty());
    assert!(app.background.dir_open.reads.is_empty());
    assert_eq!(started.load(Ordering::SeqCst), 0);
    assert_eq!(app.left.current_dir(), tmp.path().join("b"));
}

fn stage(at: u8) -> Stage {
    Stage(AtomicU8::new(at))
}

#[test]
fn a_read_chosen_again_while_git_is_about_to_start_runs_git() {
    let s = stage(Stage::READING);
    s.cancel();
    // The reading thread sees it not waited for...
    let seen = s.0.load(Ordering::Acquire);
    assert_eq!(seen, Stage::READING_UNWAITED);
    // ...and the folder is chosen again before it decides.
    assert!(s.resume());
    // Its decision on what it saw does not stand: it decides again.
    assert_eq!(s.start_git_from(seen), Err(Stage::READING));
    assert_eq!(s.0.load(Ordering::Acquire), Stage::READING);
    assert!(s.start_git());
    assert_eq!(s.0.load(Ordering::Acquire), Stage::GIT);
}

#[test]
fn the_stages_of_a_read() {
    // Waited for: git runs, and stops when left.
    let s = stage(Stage::READING);
    assert!(s.start_git());
    assert!(s.resume());
    s.cancel();
    assert!(s.git_stopped());
    assert!(!s.resume());
    // Left while reading: git does not start; chosen again then, it is
    // read anew.
    let s = stage(Stage::READING);
    s.cancel();
    assert!(!s.start_git());
    assert!(s.git_stopped());
    assert!(!s.resume());
    // Left and chosen again while reading: git runs.
    let s = stage(Stage::READING);
    s.cancel();
    assert!(s.resume());
    assert!(s.start_git());
}
