use super::*;
use crate::command::Command;
use crate::git::GitStatus;
use crate::git_load::{GitLoad, ReadStatus};
use ratatui_image::picker::Picker;
use std::fs;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// How long a slow `stat` or read is held at most, counted from when its
/// gate was made: long enough to tell waiting from not waiting, short
/// enough that a test whose UI waits (the negative control) fails within
/// seconds instead of hanging.
const HELD: Duration = Duration::from_secs(2);

/// The UI must come back well before a held `stat` does.
const QUICK: Duration = Duration::from_millis(500);

/// Held until let go by hand: a gate that must not open by itself while
/// the test looks (it opens in the end, so that a failed test leaves no
/// thread for good).
const NEVER: Duration = Duration::from_secs(60);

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

/// A git status whose branch is `name`, to tell answers apart.
fn status(name: &str) -> GitStatus {
    crate::git::parse_status(format!("# branch.head {name}\0").as_bytes(), "")
}

/// A status with the change `M changed`.
fn status_with_change(name: &str) -> GitStatus {
    crate::git::parse_status(
        format!("# branch.head {name}\x001 .M N... 100644 100644 100644 a a changed\0").as_bytes(),
        "",
    )
}

/// A fake git for the panes: the status of each folder of `held` waits
/// for its gate (the others answer at once), then is made by `answer`
/// from the folder's name. Told to stop, it does only if `stops` (a git
/// stuck in the kernel does not die). `calls` gets the folders read.
struct FakeGit {
    held: Vec<(PathBuf, Gate)>,
    stops: bool,
    answer: fn(&str) -> GitStatus,
    calls: Arc<std::sync::Mutex<Vec<PathBuf>>>,
    /// The git threads not ended.
    live: Arc<AtomicUsize>,
}

impl FakeGit {
    fn new(held: Vec<(PathBuf, Gate)>, stops: bool) -> Self {
        FakeGit {
            held,
            stops,
            answer: status,
            calls: Arc::default(),
            live: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// The panes of `app` read their git status with it, on threads; so
    /// are the folders read.
    fn install(&self, app: &mut App) {
        let (held, stops, answer) = (self.held.clone(), self.stops, self.answer);
        let calls = Arc::clone(&self.calls);
        let read: ReadStatus = Arc::new(move |dir: &Path, stopped: &dyn Fn() -> bool| {
            calls.lock().unwrap().push(dir.to_path_buf());
            if let Some((_, gate)) = held.iter().find(|(p, _)| p == dir) {
                while !gate.open.load(Ordering::SeqCst) && Instant::now() < gate.until {
                    if stops && stopped() {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            Some(answer(&dir.file_name().unwrap().to_string_lossy()))
        });
        for pane in [&mut app.left, &mut app.right] {
            pane.git_load = GitLoad::with_live(Arc::clone(&self.live));
            pane.git_load.read = Some(Arc::clone(&read));
            pane.git = None;
        }
        app.background.dir_open.threaded = true;
    }

    fn calls(&self) -> Vec<PathBuf> {
        self.calls.lock().unwrap().clone()
    }

    /// Wait until its threads ended (at most `2 * HELD`); whether they did.
    fn ended(&self) -> bool {
        self.ended_within(2 * HELD)
    }

    /// Wait until its threads ended, at most `limit`; whether they did.
    fn ended_within(&self, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        while self.live.load(Ordering::SeqCst) > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        self.live.load(Ordering::SeqCst) == 0
    }
}

/// Poll the folders and the git of the panes until `done` (at most
/// `2 * HELD`).
fn poll_all_until(app: &mut App, done: impl Fn(&App) -> bool) {
    let until = Instant::now() + 2 * HELD;
    while !done(app) && Instant::now() < until {
        app.poll_dirs();
        app.poll_git();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn branch(app: &App) -> Option<&str> {
    app.left.git.as_ref()?.branch.as_deref()
}

fn names(app: &App) -> Vec<String> {
    app.left
        .items
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn a_folder_entered_is_listed_while_its_git_does_not_answer() {
    let (tmp, mut app) = visited();
    let a = tmp.path().join("a");
    fs::write(a.join("file"), "").unwrap();
    // The git of `a` does not answer until let go.
    let gate = Gate::holding(NEVER);
    let git = FakeGit::new(vec![(a.clone(), gate.clone())], true);
    git.install(&mut app);
    let _ = app.apply(Command::HistoryBack(1));
    poll_all_until(&mut app, |app| !app.background.dir_open.active());
    // Listed while git is still held: not waited for.
    assert!(
        !app.background.dir_open.active(),
        "the listing waits for git"
    );
    assert_eq!(app.left.current_dir(), a);
    assert_eq!(names(&app), ["file"]);
    assert_eq!(app.left.git, None);
    assert!(app.left.git_loading());

    // The marks and the branch come once git answers.
    gate.go();
    poll_all_until(&mut app, |app| app.left.git.is_some());
    assert_eq!(branch(&app), Some("a"));
    assert!(!app.left.git_loading());
    assert_eq!(git.calls(), [a]);
    assert!(git.ended());
}

#[test]
fn the_git_of_a_folder_entered_and_left_is_not_shown_in_the_next() {
    let (tmp, mut app) = visited();
    let (a, c) = (tmp.path().join("a"), tmp.path().join("c"));
    // The git of `a` does not stop: it answers after `c`'s, once let go.
    let gate = Gate::holding(NEVER);
    let git = FakeGit::new(vec![(a.clone(), gate.clone())], false);
    git.install(&mut app);
    let _ = app.apply(Command::HistoryBack(1));
    poll_all_until(&mut app, |app| app.left.current_dir() == a);
    assert_eq!(app.left.current_dir(), a);
    // Its git is running by now (a thread stopped before it starts reads
    // nothing, and that is not what is looked at here).
    let until = Instant::now() + HELD;
    while git.calls().is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(git.calls(), std::slice::from_ref(&a));

    // On to `c`, read in the background too, before the git of `a` came.
    app.open_dir_later(Location::Local(c.clone()), None, None);
    poll_all_until(&mut app, |app| app.left.git.is_some());
    assert_eq!(app.left.current_dir(), c);
    assert_eq!(branch(&app), Some("c"));
    gate.go();
    assert!(git.ended());
    for _ in 0..5 {
        app.poll_dirs();
        app.poll_git();
    }
    assert_eq!(branch(&app), Some("c"), "the status of `a` shown in `c`");
}

#[test]
fn the_slow_git_of_a_folder_entered_shows_and_esc_stops_it() {
    let (tmp, mut app) = visited();
    let a = tmp.path().join("a");
    // Its git does not answer by itself: only stopping it ends it.
    let gate = Gate::holding(NEVER);
    let git = FakeGit::new(vec![(a.clone(), gate.clone())], true);
    git.install(&mut app);
    let _ = app.apply(Command::HistoryBack(1));
    poll_all_until(&mut app, |app| app.left.current_dir() == a);
    assert_eq!(app.left.current_dir(), a);
    // Nothing is opened any more: `Esc` is for the git now.
    assert!(!app.background.dir_open.active());
    poll_all_until(&mut app, |app| app.git_line().is_some());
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
    assert!(git.ended_within(QUICK), "git did not stop");
    // Still in the folder, without its marks.
    assert_eq!(app.left.current_dir(), a);
    assert_eq!(app.left.git, None);
    assert!(!gate.open.load(Ordering::SeqCst));
}

#[test]
fn a_folder_left_before_it_is_read_runs_no_git() {
    let (tmp, mut app) = visited();
    let gate = Gate::new();
    let git = FakeGit::new(Vec::new(), true);
    git.install(&mut app);
    slow(&mut app, &gate);
    // Enter, Esc, again and again on a folder that does not answer, then
    // the pane moves while it is waited for.
    for _ in 0..5 {
        let _ = app.apply(Command::HistoryBack(1));
        assert!(app.background.dir_open.active());
        app.cancel_task();
    }
    let _ = app.apply(Command::HistoryBack(1));
    let c = tmp.path().join("c");
    let _ = app.apply(Command::ChangeDir(c.clone()));
    assert!(app.poll_dirs());
    assert_eq!(app.background.dir_open.reads.len(), 1);
    poll_all_until(&mut app, |app| app.left.git.is_some());
    gate.go();
    poll_all_until(&mut app, |app| app.background.dir_open.reads.is_empty());
    assert!(app.background.dir_open.reads.is_empty());
    assert!(git.ended());
    // Only the folder the pane went to was read by git; `a` never.
    assert_eq!(git.calls(), std::slice::from_ref(&c));
    assert_eq!(app.left.current_dir(), c);
    assert_eq!(branch(&app), Some("c"));
}

#[test]
fn a_folder_entered_does_not_keep_the_marks_of_the_one_left() {
    let (tmp, mut app) = visited();
    let a = tmp.path().join("a");
    let gate = Gate::new();
    let git = FakeGit::new(vec![(a.clone(), gate.clone())], true);
    git.install(&mut app);
    // `b`, where the pane is, is in a repository.
    app.left.git = Some(status("old"));
    let _ = app.apply(Command::HistoryBack(1));
    poll_all_until(&mut app, |app| app.left.current_dir() == a);
    assert_eq!(app.left.current_dir(), a);
    // Not the marks of `b`; their column stays, so that the listing does
    // not move sideways and back.
    assert_eq!(app.left.git, None);
    assert!(app.left.git_column());
    gate.go();
    poll_all_until(&mut app, |app| app.left.git.is_some());
    assert_eq!(branch(&app), Some("a"));
    assert!(git.ended());
}

#[test]
fn changed_only_waits_for_the_git_of_the_folder_entered() {
    let (tmp, mut app) = visited();
    let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
    for name in ["changed", "same"] {
        fs::write(a.join(name), "").unwrap();
    }
    let (gate_a, gate_b) = (Gate::new(), Gate::new());
    let mut git = FakeGit::new(vec![(a.clone(), gate_a.clone()), (b, gate_b)], true);
    git.answer = status_with_change;
    git.install(&mut app);
    // `M` pressed in `b` before its status came: it waits for one.
    app.left.refresh().unwrap();
    let _ = app.apply(Command::ToggleGitFilter);
    assert!(app.left.git_filter);
    let _ = app.apply(Command::HistoryBack(1));
    poll_all_until(&mut app, |app| app.left.current_dir() == a);
    // Listed in full, and `M` not put back: not known to be outside a
    // repository.
    assert_eq!(names(&app), ["changed", "same"]);
    assert!(app.left.git_filter, "M was put back before git answered");
    gate_a.go();
    poll_all_until(&mut app, |app| app.left.git.is_some());
    assert_eq!(names(&app), ["changed"]);
    assert!(git.ended());
}
