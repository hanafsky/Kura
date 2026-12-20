use super::scan::{depots, Folder, Local, Look};
use super::*;
use crate::command::Command;
use crate::vfs::Location;
use ratatui_image::picker::Picker;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::AtomicBool;

/// Longest wait for the threads before a test fails.
const LONG: Duration = Duration::from_secs(20);

/// The UI must come back well before a held read does.
const QUICK: Duration = Duration::from_millis(500);

/// A temporary folder with `files` (folders are made as needed; a name
/// ending in `/` is an empty folder), by its real path.
fn tree(files: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    for f in files {
        let path = root.join(f);
        if f.ends_with('/') {
            fs::create_dir_all(path).unwrap();
        } else {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
    }
    (tmp, root)
}

/// An app in `dir` whose search depends on nothing outside it.
fn app_in(dir: &Path) -> App {
    let mut app = App::with_dir(Picker::halfblocks(), dir.to_path_buf()).unwrap();
    app.homes = Vec::new();
    app.find.julia = None;
    app.find.library = false;
    app.migemo.mode = Some(crate::migemo::Mode::Kana);
    app
}

/// Poll until `done`; fails after [`LONG`].
fn wait_for(app: &mut App, done: impl Fn(&App) -> bool) {
    let until = Instant::now() + LONG;
    loop {
        app.poll_find();
        if done(app) {
            return;
        }
        assert!(Instant::now() < until, "{:?}", app.find.line());
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Everything was read and the list is for the latest query.
fn settled(app: &App) -> bool {
    !app.find.busy() && last_answer(app)
}

/// No answer waits to be taken, and none is still to come.
fn last_answer(app: &App) -> bool {
    app.find.list.as_ref().is_none_or(|l| {
        let found = l.scan.progress.found.load(Ordering::Relaxed);
        // With nothing typed, every entry matches.
        !app.find.query.is_empty() || l.matched == found
    })
}

/// `f`, then `query` typed, waited for. The walk is waited for first, so
/// that the answer is for all names.
fn find(app: &mut App, query: &str) {
    let _ = app.apply(Command::Find);
    assert!(app.finding(), "{:?}", app.message.as_ref().map(|m| &m.text));
    wait_for(app, settled);
    type_in(app, query);
}

fn type_in(app: &mut App, text: &str) {
    for c in text.chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
    wait_for(app, settled);
}

fn rows(app: &App) -> &[DirRow] {
    match &app.mode {
        Mode::Dirs {
            kind: DirListKind::Find,
            items,
            ..
        } => items,
        _ => panic!("the list of f expected"),
    }
}

/// The rows as paths from `root`.
fn shown(app: &App, root: &Path) -> Vec<String> {
    rows(app)
        .iter()
        .map(|r| {
            let path = r.location.path().strip_prefix(root).unwrap();
            path.to_string_lossy().into_owned()
        })
        .collect()
}

fn sorted(mut names: Vec<String>) -> Vec<String> {
    names.sort();
    names
}

fn message(app: &App) -> &str {
    app.message.as_ref().map_or("", |m| m.text.as_str())
}

fn line(app: &App) -> String {
    app.find.line().unwrap()
}

type LookAt = Box<dyn Fn(&Path, io::Result<Look>) -> io::Result<Look> + Send + Sync>;
type Each<'a> = &'a mut dyn FnMut(io::Result<(OsString, bool)>) -> bool;
type ListOf = Box<dyn Fn(&Path, Each) -> Option<io::Result<()>> + Send + Sync>;

/// The local disk, but for what `look` makes of a folder and for the
/// folders `list` answers for.
struct Odd {
    look: LookAt,
    list: ListOf,
    /// Folders that are not there can be entered: all is made up.
    unreal: bool,
}

impl Odd {
    /// `look` answers for some folders itself.
    fn looking(look: impl Fn(&Path) -> Option<io::Result<Look>> + Send + Sync + 'static) -> Self {
        Odd {
            look: Box::new(move |dir, real| look(dir).unwrap_or(real)),
            list: Box::new(|_, _| None),
            unreal: false,
        }
    }

    fn listing(
        list: impl Fn(&Path, Each) -> Option<io::Result<()>> + Send + Sync + 'static,
    ) -> Self {
        Odd {
            look: Box::new(|_, real| real),
            list: Box::new(list),
            unreal: false,
        }
    }
}

/// A folder of [`Odd`], which knows where it is.
struct OddFolder {
    odd: Arc<Odd>,
    path: PathBuf,
    real: Option<Box<dyn Folder>>,
}

/// [`Odd`] as a disk.
struct OddDisk(Arc<Odd>);

fn odd(odd: Odd) -> Arc<dyn Disk> {
    Arc::new(OddDisk(Arc::new(odd)))
}

impl Disk for OddDisk {
    fn open(&self, path: &Path) -> io::Result<Box<dyn Folder>> {
        Ok(Box::new(OddFolder {
            odd: Arc::clone(&self.0),
            path: path.to_path_buf(),
            real: Some(Local.open(path)?),
        }))
    }
}

fn not_there() -> io::Error {
    io::ErrorKind::NotFound.into()
}

impl Folder for OddFolder {
    fn look(&self) -> io::Result<Look> {
        let real = self
            .real
            .as_ref()
            .map_or_else(|| Err(not_there()), |r| r.look());
        (self.odd.look)(&self.path, real)
    }

    fn enter(&self, name: &OsStr) -> io::Result<Box<dyn Folder>> {
        let real = match self.real.as_ref().map(|r| r.enter(name)) {
            Some(Ok(real)) => Some(real),
            _ if self.odd.unreal => None,
            Some(Err(e)) => return Err(e),
            None => return Err(not_there()),
        };
        Ok(Box::new(OddFolder {
            odd: Arc::clone(&self.odd),
            path: self.path.join(name),
            real,
        }))
    }

    fn holds(&self, name: &OsStr) -> bool {
        self.real.as_ref().is_some_and(|r| r.holds(name))
    }

    fn list(&self, each: Each) -> io::Result<()> {
        match ((self.odd.list)(&self.path, each), &self.real) {
            (Some(result), _) => result,
            (None, Some(real)) => real.list(each),
            (None, None) => Err(not_there()),
        }
    }
}

/// Holds reads until it is opened (or a minute passed, so that a failed
/// test leaves no thread for good).
#[derive(Clone, Default)]
struct Gate(Arc<AtomicBool>);

impl Gate {
    fn hold(&self) {
        let until = Instant::now() + Duration::from_secs(60);
        while !self.0.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn open(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        // The test's own, going out of scope: lets the threads end.
        if Arc::strong_count(&self.0) <= 2 {
            self.open();
        }
    }
}

#[test]
fn finds_what_is_deep_in_the_folder_and_goes_there() {
    let (_tmp, root) = tree(&["a/b/c/report.txt", "a/b/c/other", "a/note", "top"]);
    let mut app = app_in(&root);
    find(&mut app, "REPORT");
    assert_eq!(shown(&app, &root), ["a/b/c/report.txt"]);
    assert!(
        line(&app).contains("7 looked at, 1 match"),
        "{}",
        line(&app)
    );
    assert!(!line(&app).contains(NOT_ALL.get()), "{}", line(&app));
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Filer));
    let dir = root.join("a/b/c");
    assert_eq!(app.left.location, Location::Local(dir.clone()));
    assert_eq!(app.left.selected_path(), Some(dir.join("report.txt")));
    // `Ctrl-o` goes back.
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.location, Location::Local(root));
}

#[test]
fn a_folder_found_is_shown_in_the_folder_it_is_in() {
    let (_tmp, root) = tree(&["x/deep/file", "x/a"]);
    let mut app = app_in(&root);
    find(&mut app, "deep");
    assert_eq!(shown(&app, &root), ["x/deep"]);
    assert!(rows(&app)[0].is_dir);
    let _ = app.apply(Command::Open);
    assert_eq!(app.left.location, Location::Local(root.join("x")));
    assert_eq!(app.left.selected_path(), Some(root.join("x/deep")));
}

#[test]
fn an_entry_in_the_folder_shown_keeps_the_marks() {
    let (_tmp, root) = tree(&["a", "b", "c"]);
    let mut app = app_in(&root);
    app.left.mark_index(0);
    find(&mut app, "c");
    let _ = app.apply(Command::Open);
    assert_eq!(app.left.selected_path(), Some(root.join("c")));
    assert_eq!(app.left.marked_count(), 1);
}

#[test]
fn every_word_must_match_and_the_best_come_first() {
    let (_tmp, root) = tree(&[
        "x/y/memo",
        "my memo.txt",
        "memo-2026.txt",
        "z/memo 2026.md",
        "z/2026",
    ]);
    let mut app = app_in(&root);
    // The name itself, then those starting with it (less deep first),
    // then those it is somewhere in.
    find(&mut app, "memo");
    assert_eq!(
        shown(&app, &root),
        ["x/y/memo", "memo-2026.txt", "z/memo 2026.md", "my memo.txt"]
    );
    type_in(&mut app, " 2026");
    assert_eq!(shown(&app, &root), ["memo-2026.txt", "z/memo 2026.md"]);
    // Taken back, the others are there again.
    for _ in 0..5 {
        let _ = app.apply(Command::DeleteChar);
    }
    wait_for(&mut app, settled);
    assert_eq!(rows(&app).len(), 4);
}

#[test]
fn a_word_with_a_slash_is_about_the_folders_too() {
    let (_tmp, root) = tree(&["docs/a/plan.md", "src/plan.md", "docs.md", "x/mydocs/plan"]);
    let mut app = app_in(&root);
    // Without one, only the name counts.
    find(&mut app, "docs plan");
    assert!(rows(&app).is_empty());
    find_again_for(&mut app, "docs/ plan");
    // The name itself first.
    assert_eq!(shown(&app, &root), ["x/mydocs/plan", "docs/a/plan.md"]);
    find_again_for(&mut app, "/docs/ plan");
    assert_eq!(shown(&app, &root), ["docs/a/plan.md"]);
    find_again_for(&mut app, "src/pl");
    assert_eq!(shown(&app, &root), ["src/plan.md"]);
}

/// Close the list and look for `query`.
fn find_again_for(app: &mut App, query: &str) {
    let _ = app.apply(Command::Back);
    find(app, query);
}

#[test]
fn romaji_finds_japanese_names() {
    let (_tmp, root) = tree(&[
        "a/かいぎ.txt",
        "a/カイギ 2026.md",
        "会議資料.pptx",
        "b/memo",
    ]);
    let mut app = app_in(&root);
    find(&mut app, "kaigi");
    assert_eq!(
        sorted(shown(&app, &root)),
        ["a/かいぎ.txt", "a/カイギ 2026.md"]
    );
    type_in(&mut app, " 2026");
    assert_eq!(shown(&app, &root), ["a/カイギ 2026.md"]);
    // With cmigemo, the kanji too.
    let fake = tempfile::tempdir().unwrap();
    app.migemo = crate::migemo::testing::engine(fake.path());
    find_again_for(&mut app, "kaigi");
    assert_eq!(rows(&app).len(), 3);
}

#[test]
fn names_decomposed_by_macos_are_found() {
    // `が` as `か` and a mark; typed as one character.
    let (_tmp, root) = tree(&["x/か\u{3099}いと\u{3099}.md"]);
    let mut app = app_in(&root);
    find(&mut app, "がいど");
    assert_eq!(rows(&app).len(), 1);
}

#[test]
fn links_are_listed_but_not_followed() {
    let (_tmp, root) = tree(&["in/a", "outside/secret"]);
    let (inside, outside) = (root.join("in"), root.join("outside"));
    std::os::unix::fs::symlink(&outside, inside.join("link")).unwrap();
    std::os::unix::fs::symlink(&inside, inside.join("loop")).unwrap();
    let mut app = app_in(&inside);
    find(&mut app, "");
    assert_eq!(sorted(shown(&app, &inside)), ["a", "link", "loop"]);
}

#[test]
fn a_folder_replaced_by_a_link_meanwhile_is_not_followed() {
    let (_tmp, root) = tree(&["in/sub/a", "outside/secret"]);
    let (inside, outside) = (root.join("in"), root.join("outside"));
    let mut app = app_in(&inside);
    let top = inside.clone();
    app.find.disk = odd(Odd::listing(move |dir, each| {
        if dir != top {
            return None;
        }
        // Listed as a folder, a link by the time it is read.
        each(Ok(("sub".into(), true)));
        fs::rename(top.join("sub"), top.join("old")).unwrap();
        std::os::unix::fs::symlink(&outside, top.join("sub")).unwrap();
        Some(Ok(()))
    }));
    find(&mut app, "");
    assert_eq!(shown(&app, &inside), ["sub"]);
}

#[test]
fn a_folder_above_replaced_by_a_link_meanwhile_is_not_followed() {
    let (_tmp, root) = tree(&["in/a/b/mine", "outside/b/secret"]);
    let (inside, outside) = (root.join("in"), root.join("outside"));
    let mut app = app_in(&inside);
    let a = inside.join("a");
    app.find.disk = odd(Odd::listing(move |dir, each| {
        if dir != a {
            return None;
        }
        // `a/b` is known; before it is read, `a` leads elsewhere.
        each(Ok(("b".into(), true)));
        fs::rename(&a, a.with_file_name("old")).unwrap();
        std::os::unix::fs::symlink(&outside, &a).unwrap();
        Some(Ok(()))
    }));
    find(&mut app, "");
    // What was in `a/b` may be listed (a thread that has `a` open still
    // reads the real one), what the link leads to never.
    let names = shown(&app, &inside);
    assert!(names.contains(&"a/b".to_string()), "{names:?}");
    assert!(!names.iter().any(|n| n.ends_with("secret")), "{names:?}");
    // Nor is anything read through the link in a new walk.
    let _ = app.apply(Command::Back);
    app.find.disk = Arc::new(Local);
    app.find.kept = None;
    find(&mut app, "");
    assert_eq!(
        sorted(shown(&app, &inside)),
        ["a", "old", "old/b", "old/b/mine"]
    );
}

#[test]
fn a_folder_reached_twice_is_read_once() {
    // As `/Users` and `/System/Volumes/Data/Users` of macOS are.
    let (_tmp, root) = tree(&["one/x", "two/x", "three/y"]);
    let mut app = app_in(&root);
    let one = Local.open(&root.join("one")).unwrap().look().unwrap();
    app.find.disk = odd(Odd::looking(move |dir| {
        dir.ends_with("two").then_some(Ok(one))
    }));
    find(&mut app, "");
    let names = shown(&app, &root);
    let twice = names.iter().filter(|n| n.ends_with("/x")).count();
    assert_eq!(twice, 1, "{names:?}");
    assert_eq!(names.len(), 5, "{names:?}");
}

#[test]
fn what_tools_make_is_left_out() {
    let (_tmp, root) = tree(&[
        "src/main.rs",
        "node_modules/a/index.js",
        "web/node_modules/b/index.js",
        ".git/config",
        "target/debug/kura",
        "py/__pycache__/m.pyc",
        "py/.tox/log",
        "py/.mypy_cache/x",
        "py/.pytest_cache/x",
        "py/.ruff_cache/x",
        "py/.venv/pyvenv.cfg",
        "py/.venv/lib/site.py",
        "old/venv/pyvenv.cfg",
        "old/venv/lib/site.py",
        // Not an environment, only named like one.
        "town/venv/map.txt",
        // Files named like them are files.
        "docs/target",
    ]);
    let mut app = app_in(&root);
    find(&mut app, "");
    assert_eq!(
        sorted(shown(&app, &root)),
        [
            "docs",
            "docs/target",
            "old",
            "py",
            "src",
            "src/main.rs",
            "town",
            "town/venv",
            "town/venv/map.txt",
            "web",
        ]
    );
    assert!(
        line(&app).contains("11 folder(s) left out"),
        "{}",
        line(&app)
    );
}

#[test]
fn julia_s_depots_are_left_out_but_for_the_user_s_own() {
    let files = [
        "depot/packages/A/a.jl",
        "depot/artifacts/b",
        "depot/compiled/c",
        "depot/registries/General/d",
        "depot/dev/Mine/mine.jl",
        "depot/config/startup.jl",
        "work/packages/p.jl",
    ];
    let (_tmp, root) = tree(&files);
    let mut app = app_in(&root);
    app.find.julia = Some(root.join("depot").into_os_string());
    find(&mut app, "");
    let names = sorted(shown(&app, &root));
    assert!(
        names.contains(&"depot/dev/Mine/mine.jl".into()),
        "{names:?}"
    );
    assert!(names.contains(&"depot/config/startup.jl".into()));
    assert!(names.contains(&"work/packages/p.jl".into()));
    for out in ["packages", "artifacts", "compiled", "registries"] {
        let out = format!("depot/{out}");
        assert!(!names.iter().any(|n| n.starts_with(&out)), "{names:?}");
    }
    // Without the variable, `~/.julia`.
    fs::rename(root.join("depot"), root.join(".julia")).unwrap();
    app.find.julia = None;
    app.homes = vec![root.clone()];
    let _ = app.apply(Command::Back);
    app.find.kept = None;
    find(&mut app, "");
    let names = shown(&app, &root);
    assert!(names.contains(&".julia/dev/Mine/mine.jl".into()));
    assert!(!names.iter().any(|n| n.starts_with(".julia/packages")));
}

#[test]
fn the_depot_variable_is_read_like_julia_does() {
    let home = Path::new("/home/u");
    let of = |v: &str| depots(Some(OsStr::new(v)), Some(home));
    let default = PathBuf::from("/home/u/.julia");
    assert_eq!(depots(None, Some(home)), std::slice::from_ref(&default));
    assert_eq!(of(""), std::slice::from_ref(&default));
    assert_eq!(of("/d/one"), [PathBuf::from("/d/one")]);
    // An empty entry is the default depot.
    assert_eq!(of("/d/one:"), [PathBuf::from("/d/one"), default]);
    assert_eq!(of("~/jl"), [PathBuf::from("/home/u/jl")]);
    assert!(of("relative").is_empty());
    assert!(depots(None, None).is_empty());
}

#[test]
fn the_library_of_the_home_is_left_out_on_macos() {
    let (_tmp, root) = tree(&["Library/Caches/x", "Documents/Library/book"]);
    let mut app = app_in(&root);
    app.homes = vec![root.clone()];
    app.find.library = true;
    find(&mut app, "");
    assert_eq!(
        sorted(shown(&app, &root)),
        ["Documents", "Documents/Library", "Documents/Library/book"]
    );
    // Searched when the pane is in it.
    let mut app = app_in(&root.join("Library"));
    app.homes = vec![root.clone()];
    app.find.library = true;
    find(&mut app, "x");
    assert_eq!(rows(&app).len(), 1);
}

#[test]
fn a_folder_left_out_elsewhere_is_searched_when_the_pane_is_in_it() {
    let files = [
        ".venv/pyvenv.cfg",
        ".venv/lib/site.py",
        ".venv/lib/__pycache__/site.pyc",
        "node_modules/a/node_modules/b/index.js",
    ];
    let (_tmp, root) = tree(&files);
    for dir in [".venv", ".venv/lib"] {
        let mut app = app_in(&root.join(dir));
        find(&mut app, "site");
        // What is left out for another reason still is.
        assert_eq!(rows(&app).len(), 1, "{dir}");
    }
    let mut app = app_in(&root.join("node_modules"));
    find(&mut app, "index");
    assert_eq!(rows(&app).len(), 1);
}

#[test]
fn hidden_files_follow_the_pane() {
    let (_tmp, root) = tree(&[".config/x/deep", ".env", "a", "b:Zone.Identifier"]);
    let mut app = app_in(&root);
    find(&mut app, "");
    assert_eq!(
        sorted(shown(&app, &root)),
        [".config", ".config/x", ".config/x/deep", ".env", "a"]
    );
    let _ = app.apply(Command::Back);
    app.left.hiding = Hiding::All;
    find(&mut app, "");
    assert_eq!(shown(&app, &root), ["a"]);
    assert!(line(&app).contains("not the hidden ones"), "{}", line(&app));
    let _ = app.apply(Command::Back);
    app.left.hiding = Hiding::Nothing;
    find(&mut app, "zone");
    assert_eq!(shown(&app, &root), ["b:Zone.Identifier"]);
}

#[test]
fn other_disks_and_folders_in_the_cloud_are_not_entered() {
    let (_tmp, root) = tree(&["mnt/far", "cloud/away", "here/near"]);
    let mut app = app_in(&root);
    app.find.disk = odd(Odd {
        unreal: false,
        look: Box::new(|dir, real| {
            let mut look = real?;
            if dir.ends_with("mnt") {
                look.dev = look.dev.wrapping_add(1);
            }
            look.away = dir.ends_with("cloud");
            Ok(look)
        }),
        // Read, it would be fetched.
        list: Box::new(|dir, _| {
            assert!(!dir.ends_with("cloud") && !dir.ends_with("mnt"));
            None
        }),
    });
    find(&mut app, "");
    assert_eq!(
        sorted(shown(&app, &root)),
        ["cloud", "here", "here/near", "mnt"]
    );
    let line = line(&app);
    assert!(line.contains("1 on other disks"), "{line}");
    assert!(line.contains("1 only in the cloud"), "{line}");
    assert!(!line.contains("could not be read"), "{line}");
}

#[test]
fn unreadable_folders_are_counted_and_the_rest_goes_on() {
    let (_tmp, root) = tree(&["no/x", "broken/y", "bug/z", "yes/found"]);
    let mut app = app_in(&root);
    app.find.disk = odd(Odd {
        unreal: false,
        look: Box::new(|dir, real| {
            if dir.ends_with("no") {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            real
        }),
        list: Box::new(|dir, each| {
            assert!(!dir.ends_with("bug"), "a bug (expected in this test)");
            if dir.ends_with("broken") {
                each(Err(io::Error::other("bad entry")));
                // A name that would lead out of the folder.
                each(Ok(("../../etc".into(), true)));
                return Some(Ok(()));
            }
            None
        }),
    });
    find(&mut app, "");
    assert_eq!(
        sorted(shown(&app, &root)),
        ["broken", "bug", "no", "yes", "yes/found"]
    );
    assert!(line(&app).contains("4 could not be read"), "{}", line(&app));
}

#[test]
fn the_folder_itself_unreadable_is_an_error() {
    let (_tmp, root) = tree(&["sub/a"]);
    let dir = root.join("sub");
    let mut app = app_in(&dir);
    fs::remove_dir_all(&dir).unwrap();
    let _ = app.apply(Command::Find);
    wait_for(&mut app, |app| !app.finding());
    assert!(matches!(app.mode, Mode::Filer));
    assert!(message(&app).ends_with(": sub"), "{}", message(&app));
}

/// Endless entries in every folder, counted. Nothing of it is on the
/// disk.
fn endless() -> (Arc<AtomicUsize>, Arc<dyn Disk>) {
    let made = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&made);
    let folders = AtomicUsize::new(0);
    let disk = Odd {
        unreal: true,
        // Each folder is another one of the same disk.
        look: Box::new(move |_, _| {
            Ok(Look {
                dev: 0,
                ino: folders.fetch_add(1, Ordering::SeqCst) as u64,
                away: false,
            })
        }),
        list: Box::new(move |_, each| loop {
            let n = count.fetch_add(1, Ordering::SeqCst);
            if !each(Ok((format!("f{n}").into(), n.is_multiple_of(100)))) {
                return Some(Ok(()));
            }
        }),
    };
    (made, odd(disk))
}

#[test]
fn a_walk_stops_at_the_limits() {
    let (_tmp, root) = tree(&[]);
    let limits = [
        Limits {
            entries: 3000,
            ..Limits::default()
        },
        Limits {
            bytes: 12_000,
            ..Limits::default()
        },
    ];
    for limits in limits {
        let mut app = app_in(&root);
        let (made, disk) = endless();
        app.find.disk = disk;
        app.find.limits = limits;
        find(&mut app, "");
        // The folders have no end, the walk has: every thread is done.
        wait_for(&mut app, |app| app.find.alive.load(Ordering::SeqCst) == 0);
        let read = made.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(made.load(Ordering::SeqCst), read);
        // No more is kept than the limits allow.
        let list = app.find.list.as_ref().unwrap();
        let total = list.matched;
        assert!(total > 0 && total <= limits.entries, "{total}");
        let names = list.scan.names.read().unwrap();
        let bytes: usize = (0..names.len()).map(|i| names.name(i).len()).sum();
        assert!(bytes <= limits.bytes, "{bytes}");
        drop(names);
        // It is said that this is not everything, which a whole walk
        // does not say.
        assert!(line(&app).contains(NOT_ALL.get()), "{}", line(&app));
        // The list is shorter than what matched, and says how long.
        let shown = rows(&app).len();
        assert!(shown > 0 && shown < total, "{shown} of {total}");
        assert!(line(&app).contains(&thousands(shown)), "{}", line(&app));
        // What was found is kept like that of a whole walk.
        let _ = app.apply(Command::Back);
        assert!(app.find.kept.is_some());
    }
}

#[test]
fn esc_stops_the_walk_at_once() {
    let (_tmp, root) = tree(&[]);
    let mut app = app_in(&root);
    let (made, disk) = endless();
    app.find.disk = disk;
    app.find.limits = Limits {
        entries: usize::MAX,
        bytes: usize::MAX,
    };
    let _ = app.apply(Command::Find);
    // The list fills while the walk goes on.
    wait_for(&mut app, |app| !rows(app).is_empty());
    assert!(app.find.busy());
    assert!(line(&app).starts_with("Searching"), "{}", line(&app));
    let before = Instant::now();
    let _ = app.apply(Command::Back);
    assert!(before.elapsed() < QUICK);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(!app.find.busy());
    wait_for(&mut app, |app| app.find.alive.load(Ordering::SeqCst) == 0);
    let stopped = made.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(made.load(Ordering::SeqCst), stopped);
    // Half a walk is not shown as if it were one.
    assert!(app.find.kept.is_none());
}

#[test]
fn a_read_that_never_returns_holds_up_nothing() {
    let (_tmp, root) = tree(&["dead/x", "live/found", "also"]);
    let mut app = app_in(&root);
    let gate = Gate::default();
    let held = gate.clone();
    let stuck = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&stuck);
    app.find.disk = odd(Odd::looking(move |dir| {
        if dir.ends_with("dead") {
            count.fetch_add(1, Ordering::SeqCst);
            held.hold();
        }
        None
    }));
    let before = Instant::now();
    let _ = app.apply(Command::Find);
    assert!(before.elapsed() < QUICK);
    // The rest is found, and can be gone to.
    type_in_now(&mut app, "found");
    wait_for(&mut app, |app| rows(app).len() == 1);
    wait_for(&mut app, |_| stuck.load(Ordering::SeqCst) == 1);
    assert!(app.find.busy());
    // The line says what it waits for after a while.
    let list = app.find.list.as_mut().unwrap();
    list.progress.1 = Instant::now().checked_sub(STALLED).unwrap();
    let names = Arc::downgrade(&list.scan.names);
    assert!(line(&app).contains("does not answer"), "{}", line(&app));
    let before = Instant::now();
    let _ = app.apply(Command::Open);
    assert!(before.elapsed() < QUICK);
    assert_eq!(app.left.selected_path(), Some(root.join("live/found")));
    // The stuck thread is still there, but holds no names.
    wait_for(&mut app, |app| app.find.alive.load(Ordering::SeqCst) == 1);
    wait_for(&mut app, |_| names.strong_count() == 0);
    // More searches run until too many threads are stuck.
    app.left.change_dir(root.clone()).unwrap();
    for n in 2.. {
        let _ = app.apply(Command::Find);
        if !app.finding() {
            break;
        }
        assert!(n <= MAX_ALIVE);
        wait_for(&mut app, |_| stuck.load(Ordering::SeqCst) == n);
        let _ = app.apply(Command::Back);
        wait_for(&mut app, |app| app.find.alive.load(Ordering::SeqCst) == n);
    }
    assert!(
        message(&app).contains("too many folders"),
        "{}",
        message(&app)
    );
    gate.open();
    wait_for(&mut app, |app| app.find.alive.load(Ordering::SeqCst) == 0);
}

/// Type `text` without waiting for the answer.
fn type_in_now(app: &mut App, text: &str) {
    for c in text.chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
}

#[test]
fn an_answer_to_an_older_query_is_dropped() {
    let (_tmp, root) = tree(&["abc", "abd", "x"]);
    let mut app = app_in(&root);
    find(&mut app, "ab");
    let older = app.find.generation;
    type_in(&mut app, "c");
    assert_eq!(shown(&app, &root), ["abc"]);
    // The thread was slow: its answer to `ab` comes now.
    let late = Found {
        generation: older,
        rows: vec![DirRow::new(Location::Local(root.join("abd")))],
        matched: 1,
        caught_up: true,
    };
    let slot = Arc::clone(&app.find.list.as_ref().unwrap().slot);
    *scan::lock(&slot.found) = Some(late);
    assert!(!app.poll_find());
    assert_eq!(shown(&app, &root), ["abc"]);
}

#[test]
fn a_walk_of_another_folder_does_not_reach_the_list() {
    let (_tmp, root) = tree(&["one/old", "two/new"]);
    let mut app = app_in(&root.join("one"));
    let gate = Gate::default();
    let held = gate.clone();
    let one = root.join("one");
    app.find.disk = odd(Odd::looking(move |dir| {
        if dir == one {
            held.hold();
        }
        None
    }));
    let _ = app.apply(Command::Find);
    let _ = app.apply(Command::Back);
    app.left.change_dir(root.join("two")).unwrap();
    let _ = app.apply(Command::Find);
    gate.open();
    wait_for(&mut app, |app| app.find.alive.load(Ordering::SeqCst) == 0);
    wait_for(&mut app, settled);
    assert_eq!(shown(&app, &root), ["two/new"]);
}

#[test]
fn enter_before_the_answer_goes_to_what_was_typed() {
    let (_tmp, root) = tree(&["first", "sub/second"]);
    let mut app = app_in(&root);
    find(&mut app, "");
    // The list still shows `first` on top.
    type_in_now(&mut app, "second");
    let _ = app.apply(Command::Open);
    wait_for(&mut app, |app| !app.finding());
    assert_eq!(app.left.selected_path(), Some(root.join("sub/second")));
    // Nothing matches: the list stays.
    find(&mut app, "");
    type_in_now(&mut app, "nothing");
    let _ = app.apply(Command::Open);
    wait_for(&mut app, settled);
    let _ = app.apply(Command::Open);
    assert!(app.finding());
    assert!(rows(&app).is_empty());
}

#[test]
fn the_cursor_stays_on_its_entry_while_the_list_fills() {
    let (_tmp, root) = tree(&["b", "d"]);
    let mut app = app_in(&root);
    find(&mut app, "");
    let _ = app.apply(Command::MoveDown(1));
    let row = |name: &str| DirRow {
        location: Location::Local(root.join(name)),
        is_dir: false,
    };
    let more = Found {
        generation: app.find.generation,
        rows: ["a", "b", "c", "d"].map(row).into(),
        matched: 4,
        caught_up: true,
    };
    assert!(app.take_found(more));
    let Mode::Dirs { selected, .. } = app.mode else {
        panic!("the list of f expected");
    };
    assert_eq!(selected, 3);
}

#[test]
fn the_same_folder_is_not_read_twice_until_asked_to() {
    let (_tmp, root) = tree(&["a"]);
    let mut app = app_in(&root);
    find(&mut app, "");
    let _ = app.apply(Command::Back);
    fs::write(root.join("new"), "").unwrap();
    find(&mut app, "");
    assert_eq!(shown(&app, &root), ["a"]);
    assert!(line(&app).contains("as found before"), "{}", line(&app));
    type_in(&mut app, "n");
    assert!(rows(&app).is_empty());
    // `Ctrl-r` keeps what was typed.
    let _ = app.apply(Command::Refresh);
    wait_for(&mut app, |app| settled(app) && !rows(app).is_empty());
    assert_eq!(shown(&app, &root), ["new"]);
    assert!(!line(&app).contains("as found before"), "{}", line(&app));
    // Another folder, or other things hidden: read.
    let _ = app.apply(Command::Back);
    app.left.hiding = Hiding::All;
    find(&mut app, "");
    assert!(!line(&app).contains("as found before"), "{}", line(&app));
}

#[test]
fn an_entry_gone_or_hidden_is_said() {
    let (_tmp, root) = tree(&["sub/gone.txt", "sub/masked.txt", "sub/z.md"]);
    let mut app = app_in(&root);
    find(&mut app, "gone");
    fs::remove_file(root.join("sub/gone.txt")).unwrap();
    let _ = app.apply(Command::Open);
    assert_eq!(app.left.location, Location::Local(root.join("sub")));
    assert!(message(&app).ends_with(": gone.txt"), "{}", message(&app));
    app.left.change_dir(root.clone()).unwrap();
    app.left
        .set_mask(crate::pattern::Pattern::parse("*.md"))
        .unwrap();
    find(&mut app, "masked");
    let _ = app.apply(Command::Open);
    assert_eq!(message(&app), "Hidden by a filter: masked.txt");
}

#[test]
fn f_is_refused_inside_an_archive() {
    let (_tmp, root) = tree(&[]);
    let mut app = app_in(&root);
    app.left.location = Location::Archive {
        outer: Box::new(Location::Local(root.join("a.zip"))),
        path: root.join("a.zip/in"),
    };
    let _ = app.apply(Command::Find);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(message(&app), crate::archive_fs::NOT_INSIDE.en);
}

#[test]
fn an_ai_can_neither_open_nor_use_the_list() {
    use crate::ipc::Request;
    let (_tmp, root) = tree(&["a", "b"]);
    let mut app = app_in(&root);
    let act = |app: &mut App, action: &str| {
        let action = action.to_string();
        app.handle_request(Request::Do { action, count: 1 })
    };
    assert_eq!(act(&mut app, "find").unwrap_err().reason, "not_exposed");
    assert!(matches!(app.mode, Mode::Filer));
    find(&mut app, "");
    for action in ["move_down", "back", "refresh"] {
        assert_eq!(act(&mut app, action).unwrap_err().reason, "prompt");
    }
    let path = root.join("b");
    assert!(app.handle_request(Request::Reveal { path }).is_err());
    assert!(app.finding());
    // It is told that the list is open, not what is in it.
    let state = app.handle_request(Request::State).unwrap();
    assert_eq!(state["state"]["mode"], "find");
}

#[test]
fn counts_are_written_in_groups() {
    for (n, text) in [
        (0, "0"),
        (999, "999"),
        (1000, "1,000"),
        (2_835_553, "2,835,553"),
    ] {
        assert_eq!(thousands(n), text);
    }
}
