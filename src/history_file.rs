//! The folder history kept across sessions (#250): each pane's
//! [`DirHistory`] is written to `$XDG_STATE_HOME/kura/history` (else
//! `~/.local/state/kura/history`) and put back, as older entries, when
//! kura starts again. `[general] history_persist = false` neither reads
//! nor writes it; a kura started in private mode reads it but does not
//! write it; one where private mode is turned on later writes nothing
//! more, even after it is turned off again.
//!
//! - **When**: after every move, so that a kura ended by SIGHUP (herdr
//!   closing its pane), SIGTERM or a crash has already saved what it
//!   did; and once more when it quits. Writes happen on a thread of
//!   their own (the state folder may be on a slow disk): the event loop
//!   only hands it the text. Nothing is written before the file was
//!   read, so a slow read never loses the older history.
//! - **Format**: text, like the bookmarks file
//!   ([`crate::bookmarks::parse_line`]): a `[left]` and a `[right]`
//!   section, one folder per line, oldest first; local folders as
//!   absolute paths (`~/...` under the home), folders on an ssh host as
//!   `host:/path`. Folders inside an archive are not kept (going there
//!   reads the archive).
//! - **Safety**: the file may have been tampered with. It is read only if
//!   it is a regular file, up to [`MAX_FILE_BYTES`], [`MAX_LINES`] lines
//!   of up to [`MAX_LINE_BYTES`] bytes each; other lines (not UTF-8,
//!   with control or writing direction characters, not a folder) are
//!   dropped. It is written to a new temporary file (mode 0600) that is renamed over it, so two
//!   kura quitting at once leave one whole file (the last one's).

use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

use crate::bookmarks::{format_line, parse_line};
use crate::history::{newest_once, MAX_HISTORY};
use crate::i18n::tt;
use crate::vfs::Location;

/// Name of the file in kura's state folder.
pub const FILE_NAME: &str = "history";

/// Largest file read; the rest is dropped. Two full histories of long
/// paths fit.
pub const MAX_FILE_BYTES: u64 = 1 << 20;

/// Most lines read.
pub const MAX_LINES: usize = 4 * MAX_HISTORY + 16;

/// Longest line read (a path no longer than `PATH_MAX`).
pub const MAX_LINE_BYTES: usize = 4096;

/// How long quitting waits for the last write.
pub const FINISH_WAIT: Duration = Duration::from_secs(2);

const HEADER: &str = "# kura folder history: [left] and [right] pane, oldest first";

/// Where the history is kept: `$XDG_STATE_HOME/kura/history`, else
/// `~/.local/state/kura/history`. Empty values count as unset.
pub fn history_path(xdg_state_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    crate::guard::state_file(xdg_state_home, home, FILE_NAME)
}

/// [`history_path`] from the environment.
pub fn history_path_from_env() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    history_path(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
    )
}

/// The histories of both panes, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Saved {
    pub left: Vec<Location>,
    pub right: Vec<Location>,
}

/// The file's text for these histories (see [`DirHistory::to_save`]).
/// Folders inside an archive, or that cannot be written on one line, are
/// left out.
pub fn format(left: &[Location], right: &[Location], homes: &[PathBuf]) -> String {
    let mut out = String::from(HEADER);
    out.push('\n');
    for (name, list) in [("[left]", left), ("[right]", right)] {
        out.push_str(name);
        out.push('\n');
        for line in list.iter().filter_map(|l| format_line(l, homes)) {
            if line.len() <= MAX_LINE_BYTES && harmless(&line) {
                out.push_str(&line);
                out.push('\n');
            }
        }
    }
    out
}

/// Without control characters or ones that turn the writing direction
/// around (those [`crate::archive::shown`] replaces).
fn harmless(line: &str) -> bool {
    crate::archive::shown(line) == line
}

/// The histories handed to the history thread, with the private places
/// of the moment (those the log of what you did leaves out,
/// [`crate::human_log::sensitive`]).
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub left: Vec<Location>,
    pub right: Vec<Location>,
    pub sensitive: crate::guard::Sensitive,
}

/// The file's text for `snapshot`, without its private places (an agent
/// can read the file). `None` when the private places could not be read:
/// on doubt, nothing is written (the file is kept as it was). Checking a
/// place may read the disk (links, Claude Code's settings): done on the
/// history thread.
pub fn render(snapshot: &Snapshot, homes: &[PathBuf]) -> Option<String> {
    let sensitive = &snapshot.sensitive;
    if sensitive.is_broken() {
        return None;
    }
    let shown = |list: &[Location]| -> Vec<Location> {
        list.iter()
            .filter(|l| !sensitive.is_private(l))
            .cloned()
            .collect()
    };
    Some(format(
        &shown(&snapshot.left),
        &shown(&snapshot.right),
        homes,
    ))
}

/// The histories in the file's bytes: lines under `[left]` and
/// `[right]`, each folder once (its last place), the newest
/// [`MAX_HISTORY`] of each. Lines past [`MAX_LINES`], longer than
/// [`MAX_LINE_BYTES`], not UTF-8, with control or writing direction
/// characters, outside a known section or not naming a folder are dropped.
pub fn parse(bytes: &[u8], homes: &[PathBuf]) -> Saved {
    #[derive(Clone, Copy)]
    enum Section {
        None,
        Left,
        Right,
    }
    let mut section = Section::None;
    let mut saved = Saved::default();
    for raw in bytes.split(|&b| b == b'\n').take(MAX_LINES) {
        if raw.len() > MAX_LINE_BYTES {
            continue;
        }
        let Ok(line) = std::str::from_utf8(raw) else {
            continue;
        };
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !harmless(line) {
            continue;
        }
        match line.trim() {
            "[left]" => section = Section::Left,
            "[right]" => section = Section::Right,
            t if t.starts_with('[') => section = Section::None,
            // Not `parse_line`'s: `# a:/b` would be the host `# a`.
            t if t.starts_with('#') => {}
            _ => {
                let list = match section {
                    Section::None => continue,
                    Section::Left => &mut saved.left,
                    Section::Right => &mut saved.right,
                };
                if let Some(location) = parse_line(line, homes) {
                    list.push(location);
                }
            }
        }
    }
    for list in [&mut saved.left, &mut saved.right] {
        let mut kept = newest_once(std::mem::take(list));
        let extra = kept.len().saturating_sub(MAX_HISTORY);
        kept.drain(..extra);
        *list = kept;
    }
    saved
}

/// The file's bytes, up to [`MAX_FILE_BYTES`] (a line cut there is
/// dropped); `None` when there is no file. Only a regular file is read:
/// a FIFO or a device put there is an error, without waiting on it.
pub fn read(file: &Path) -> io::Result<Option<Vec<u8>>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Opening a FIFO for reading would wait for a writer.
        options.custom_flags(libc::O_NONBLOCK)
    };
    let f = match options.open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !f.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    let mut bytes = Vec::new();
    f.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        let cut = usize::try_from(MAX_FILE_BYTES).unwrap_or(usize::MAX);
        bytes.truncate(cut);
        let whole = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        bytes.truncate(whole);
    }
    Ok(Some(bytes))
}

/// Temporary files of this process are told apart by this counter (and
/// from other processes' by the pid).
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Replace the file with `text`: written to a new temporary file next to
/// it (readable by the owner only), flushed to disk, then renamed over
/// it, so that a reader, or another kura writing at the same time, never
/// sees half of it. The folder is made (0700) when missing.
pub fn write(file: &Path, text: &str) -> io::Result<()> {
    let dir = file.parent().unwrap_or(Path::new("."));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700)
    };
    builder.create(dir)?;
    let mut tmp_name = temp_prefix(file);
    // The pid may be one of a kura gone long ago that left its file
    // behind: a random part keeps the name new.
    tmp_name.push(format!(
        "{}.{:016x}.{}",
        std::process::id(),
        getrandom::u64().unwrap_or(0),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let tmp = dir.join(tmp_name);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600)
    };
    let mut f = options.open(&tmp)?;
    // Not left behind if kura is killed while writing.
    let _remove = crate::cleanup::remove_on_kill(&tmp);
    let result = f
        .write_all(text.as_bytes())
        .and_then(|()| f.sync_all())
        .and_then(|()| {
            drop(f);
            std::fs::rename(&tmp, file)
        });
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return result;
    }
    // The rename itself on disk too; a disk that cannot is no error.
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Start of the names of the temporary files next to `file`:
/// `.history.tmp.`.
fn temp_prefix(file: &Path) -> std::ffi::OsString {
    let mut prefix = OsStr::new(".").to_os_string();
    prefix.push(file.file_name().unwrap_or(OsStr::new(FILE_NAME)));
    prefix.push(".tmp.");
    prefix
}

/// How old a temporary file must be to count as left behind (by a kura
/// that was killed, or that quit before its write ended).
pub const STALE_TEMP: Duration = Duration::from_secs(60);

/// Remove the temporary files next to `file` last changed more than
/// [`STALE_TEMP`] before `now`; newer ones may be being written by
/// another kura. Only regular files (not links) are removed.
pub fn remove_stale_temps(file: &Path, now: std::time::SystemTime) {
    let dir = file.parent().unwrap_or(Path::new("."));
    let prefix = temp_prefix(file);
    let prefix = prefix.as_encoded_bytes();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().as_encoded_bytes().starts_with(prefix) {
            continue;
        }
        let Ok(meta) = entry.path().symlink_metadata() else {
            continue;
        };
        let stale = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > STALE_TEMP);
        if meta.is_file() && stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// What the history thread tells the event loop.
#[derive(Debug)]
pub enum Event {
    /// The file was read (empty when there is none yet).
    Loaded(io::Result<Saved>),
    /// A write failed.
    WriteFailed(io::Error),
}

/// The thread reading and writing the history file, seen from the event
/// loop ([`crate::app::App::poll_history`]).
#[derive(Default)]
pub struct HistoryStore {
    /// The file, for the errors.
    file: PathBuf,
    /// From the thread; `None` when off.
    events: Option<Receiver<Event>>,
    /// Texts to write; `None` when off or not written (private mode).
    saves: Option<Sender<Snapshot>>,
    /// The file was read (or found missing): from now on it may be written.
    loaded: bool,
    /// The revisions of the panes' histories last handed for writing.
    sent: Option<(u64, u64)>,
    /// A write failed and said so: not again.
    told: bool,
}

/// Whether this kura starts in private mode, for the history: asked for
/// (`asked`: `--private`, `KURA_LOG=off`), or started in a private place.
/// Told apart from `journal`, which says neither when the log is off
/// (`[log] human_changes = false`).
pub fn private_at_start(
    asked: bool,
    journal: &crate::human_log::Journal,
    launch_dir: &Path,
) -> bool {
    asked || journal.is_private() || journal.sensitive.is_private_local(launch_dir)
}

impl HistoryStore {
    /// Off: nothing is read or written.
    pub fn off() -> Self {
        Self::default()
    }

    /// As the settings say: off with `[general] history_persist = false`
    /// (nothing read or written); a kura started in private mode reads
    /// the file but does not write it.
    pub fn from_settings(
        settings: &crate::config::Settings,
        file: Option<PathBuf>,
        homes: Vec<PathBuf>,
        private: bool,
    ) -> Self {
        if !settings.history_persist() {
            return Self::off();
        }
        Self::start(file, homes, !private)
    }

    /// Read `file` on a thread of its own, then write it whenever the
    /// event loop hands a new text (only when `save`). `None` (no home):
    /// off.
    pub fn start(file: Option<PathBuf>, homes: Vec<PathBuf>, save: bool) -> Self {
        let Some(file) = file else {
            return Self::off();
        };
        let shown = file.clone();
        let (event_tx, events) = mpsc::channel();
        let (save_tx, saves) = mpsc::channel::<Snapshot>();
        let spawned = std::thread::Builder::new()
            .name("history".into())
            .spawn(move || work(&file, &homes, &event_tx, &saves));
        if spawned.is_err() {
            return Self::off();
        }
        Self {
            file: shown,
            events: Some(events),
            saves: save.then_some(save_tx),
            ..Self::default()
        }
    }

    /// A store fed by the test instead of a thread.
    #[cfg(test)]
    pub fn manual(save: bool) -> (Self, Sender<Event>, Receiver<Snapshot>) {
        let (event_tx, events) = mpsc::channel();
        let (save_tx, saves) = mpsc::channel();
        let store = Self {
            events: Some(events),
            saves: save.then_some(save_tx),
            ..Self::default()
        };
        (store, event_tx, saves)
    }
}

/// The history thread: read the file, then write the newest histories
/// handed over (without the private places) until the event loop lets
/// go. A panic ends it quietly (it would
/// otherwise mess up the screen).
fn work(file: &Path, homes: &[PathBuf], events: &Sender<Event>, saves: &Receiver<Snapshot>) {
    let read = std::panic::catch_unwind(|| {
        remove_stale_temps(file, std::time::SystemTime::now());
        read(file).map(|bytes| bytes.map_or_else(Saved::default, |b| parse(&b, homes)))
    });
    let Ok(read) = read else {
        return;
    };
    if events.send(Event::Loaded(read)).is_err() {
        return;
    }
    while let Ok(mut snapshot) = saves.recv() {
        // Only the newest matters.
        while let Ok(newer) = saves.try_recv() {
            snapshot = newer;
        }
        let written = std::panic::catch_unwind(|| match render(&snapshot, homes) {
            Some(text) => write(file, &text),
            None => Ok(()),
        });
        match written {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = events.send(Event::WriteFailed(e));
            }
            Err(_) => return,
        }
    }
}

impl crate::app::App {
    /// Called in the event loop: put the history read from the file
    /// before the panes' own, and hand the histories for writing when
    /// they changed (not before the file was read). Whether the screen
    /// changed.
    pub fn poll_history(&mut self) -> bool {
        let mut changed = false;
        if let Some(events) = &self.history_store.events {
            let mut got = Vec::new();
            loop {
                match events.try_recv() {
                    Ok(event) => got.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.history_store.events = None;
                        self.history_store.saves = None;
                        break;
                    }
                }
            }
            for event in got {
                changed |= self.on_history_event(event);
            }
        }
        self.send_history();
        changed
    }

    fn on_history_event(&mut self, event: Event) -> bool {
        match event {
            Event::Loaded(Ok(saved)) => {
                self.history_store.loaded = true;
                let left = self.left.history.merge_older(saved.left);
                let right = self.right.history.merge_older(saved.right);
                let moved = match self.active {
                    crate::mode::PaneType::Left => left,
                    crate::mode::PaneType::Right => right,
                };
                // An entry waiting for its host to connect is where it was.
                if let Some(i) = &mut self.pending_history {
                    *i = i.saturating_add(moved);
                }
                // The `H` list open meanwhile: the older ones go below
                // (newest first), the rows shown keep their places.
                if let crate::mode::Mode::Dirs {
                    kind: crate::history::DirListKind::History,
                    selected,
                    ..
                } = self.mode
                {
                    self.open_history();
                    if let crate::mode::Mode::Dirs { selected: s, .. } = &mut self.mode {
                        *s = selected;
                    }
                }
                true
            }
            Event::Loaded(Err(e)) => {
                // Kept as it is: not replaced by this session only.
                self.history_store.saves = None;
                let e = crate::app::fs_error_message(&e, &self.history_store.file);
                self.notify_error(tt!(
                    "Folder history not read: {e}",
                    "フォルダの履歴を読めない: {e}"
                ));
                true
            }
            Event::WriteFailed(e) => {
                if self.history_store.told {
                    return false;
                }
                self.history_store.told = true;
                let e = crate::app::fs_error_message(&e, &self.history_store.file);
                self.notify_error(tt!(
                    "Folder history not saved: {e}",
                    "フォルダの履歴を保存できない: {e}"
                ));
                true
            }
        }
    }

    /// Hand the histories for writing if they changed since last time
    /// and the file was read.
    fn send_history(&mut self) {
        let store = &mut self.history_store;
        // Private mode turned on: nothing more is written by this kura,
        // also after it is turned off again (like the log of what you did).
        if self.journal.is_private() {
            store.saves = None;
        }
        let Some(saves) = &store.saves else {
            return;
        };
        if !store.loaded {
            return;
        }
        let now = (self.left.history.revision(), self.right.history.revision());
        if store.sent == Some(now) {
            return;
        }
        let snapshot = Snapshot {
            left: self.left.history.to_save(),
            right: self.right.history.to_save(),
            sensitive: self.journal.sensitive.clone(),
        };
        if saves.send(snapshot).is_err() {
            store.saves = None;
        }
        store.sent = Some(now);
    }

    /// Quitting: hand the last histories for writing and wait for the
    /// thread, up to [`FINISH_WAIT`] (a hung disk does not keep kura
    /// open).
    pub fn finish_history(&mut self) {
        let _ = self.poll_history();
        self.history_store.saves = None;
        let Some(events) = self.history_store.events.take() else {
            return;
        };
        let deadline = Instant::now() + FINISH_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(left) {
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use ratatui_image::picker::Picker;

    fn local(p: &str) -> Location {
        Location::Local(PathBuf::from(p))
    }

    fn remote(host: &str, path: &str) -> Location {
        Location::Remote {
            host: host.into(),
            path: path.into(),
        }
    }

    /// An app in `dir` (both panes) with HOME and the state folder under
    /// `tmp`, never the user's.
    fn app_in(tmp: &Path, dir: &Path) -> App {
        let mut app = App::with_dir(Picker::halfblocks(), dir.to_path_buf()).unwrap();
        app.homes = vec![tmp.join("home")];
        app
    }

    fn state_file(tmp: &Path) -> PathBuf {
        history_path(
            Some(tmp.join("state").as_os_str()),
            Some(tmp.join("home").as_os_str()),
        )
        .unwrap()
    }

    fn poll_until(app: &mut App, done: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !done(app) {
            assert!(start.elapsed() < Duration::from_secs(10), "timed out");
            app.poll_history();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn mkdirs(root: &Path, names: &[&str]) -> Vec<PathBuf> {
        names
            .iter()
            .map(|n| {
                let d = root.join(n);
                std::fs::create_dir_all(&d).unwrap();
                d.canonicalize().unwrap()
            })
            .collect()
    }

    #[test]
    fn the_file_is_under_the_state_dir() {
        let os = |s: &str| Some(OsStr::new(s).to_os_string());
        assert_eq!(
            history_path(os("/x/state").as_deref(), os("/home/u").as_deref()),
            Some(PathBuf::from("/x/state/kura/history"))
        );
        assert_eq!(
            history_path(None, os("/home/u").as_deref()),
            Some(PathBuf::from("/home/u/.local/state/kura/history"))
        );
        assert_eq!(history_path(None, None), None);
    }

    #[cfg(unix)]
    #[test]
    fn both_panes_read_back_as_written() {
        let homes = [PathBuf::from("/home/u")];
        let left = vec![local("/home/u/src"), remote("web", "/srv/a b"), local("/")];
        let right = vec![local("/tmp"), local("/home/u")];
        let text = format(&left, &right, &homes);
        assert!(text.contains("\n~/src\n"), "{text}");
        assert_eq!(parse(text.as_bytes(), &homes), Saved { left, right });
        // An empty pane, and one with a folder inside an archive: left out.
        let archive = Location::Archive {
            outer: Box::new(local("/a.zip")),
            path: PathBuf::from("/x"),
        };
        let text = format(&[archive, local("/b")], &[], &homes);
        assert_eq!(
            parse(text.as_bytes(), &homes),
            Saved {
                left: vec![local("/b")],
                right: vec![]
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_read_twice_is_kept_at_its_newest_place() {
        let text = "[left]\n/a\n/b\n/a\n[right]\n/c\n";
        let saved = parse(text.as_bytes(), &[]);
        assert_eq!(saved.left, [local("/b"), local("/a")]);
        assert_eq!(saved.right, [local("/c")]);
    }

    #[cfg(unix)]
    #[test]
    fn reading_stops_at_the_limits() {
        // Entries: the newest MAX_HISTORY of a pane.
        let mut text = String::from("[left]\n");
        for i in 0..MAX_HISTORY + 20 {
            text.push_str(&format!("/{i}\n"));
        }
        let saved = parse(text.as_bytes(), &[]);
        assert_eq!(saved.left.len(), MAX_HISTORY);
        assert_eq!(saved.left[0], local("/20"));
        assert_eq!(
            saved.left[MAX_HISTORY - 1],
            local(&format!("/{}", MAX_HISTORY + 19))
        );

        // Lines: none read past MAX_LINES.
        let mut text = String::from("[left]\n");
        text.push_str(&"#\n".repeat(MAX_LINES));
        text.push_str("/late\n");
        assert!(parse(text.as_bytes(), &[]).left.is_empty());

        // A line too long is dropped; the next one is read.
        let long = format!("/{}", "x".repeat(MAX_LINE_BYTES));
        let text = format!("[left]\n{long}\n/ok\n");
        assert_eq!(parse(text.as_bytes(), &[]).left, [local("/ok")]);
        // And never written.
        assert!(!format(&[local(&long)], &[], &[]).contains("xxxx"));

        // The file: read up to MAX_FILE_BYTES, the line cut there dropped.
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("history");
        let mut big = String::from("[left]\n/first\n");
        let filler = format!("/{}\n", "f".repeat(1000));
        while (big.len() as u64) < MAX_FILE_BYTES + 5000 {
            big.push_str(&filler);
        }
        std::fs::write(&file, &big).unwrap();
        let bytes = read(&file).unwrap().unwrap();
        assert!(bytes.len() as u64 <= MAX_FILE_BYTES);
        assert!(bytes.ends_with(b"\n"));
        let saved = parse(&bytes, &[]);
        assert!(saved
            .left
            .iter()
            .all(|l| l == &local("/first") || l.path().as_os_str().len() == 1001));
    }

    #[cfg(unix)]
    #[test]
    fn broken_lines_are_dropped() {
        let mut bytes =
            b"[left]\n/a\n\xff\xfe/bad\n# web:/not-a-host\n[\n[other]\n/not-kept\n[left]\n"
                .to_vec();
        bytes.extend_from_slice(b"/with\x1b[31mescape\n".as_slice());
        bytes.extend_from_slice(
            "/rtl\u{202e}x\nrelative\nweb:relative\n/b\r\n[right]\n\0\0\0\n".as_bytes(),
        );
        let saved = parse(&bytes, &[]);
        assert_eq!(saved.left, [local("/a"), local("/b")]);
        assert!(saved.right.is_empty());
        // Lines before any section are not taken.
        assert_eq!(parse(b"/a\n", &[]), Saved::default());
        assert_eq!(parse(b"", &[]), Saved::default());
        assert_eq!(parse(&[0xff; 64], &[]), Saved::default());
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_or_a_folder_is_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("history");
        let c = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: mkfifo(3) with a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        // Returns at once (a plain open would wait for a writer).
        assert!(read(&fifo).is_err());
        assert!(read(tmp.path()).is_err());
        assert_eq!(read(&tmp.path().join("none")).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_the_owners_only_and_no_temp_file_is_left() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let file = state_file(tmp.path());
        write(&file, "[left]\n/a\n").unwrap();
        write(&file, "[left]\n/b\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[left]\n/b\n");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let dir_mode = std::fs::metadata(file.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(dir_mode & 0o777, 0o700);
        let names: Vec<_> = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [OsStr::new("history")]);
    }

    #[test]
    fn two_writers_at_once_leave_one_whole_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = state_file(tmp.path());
        // Different lengths: a mix of the two would show.
        let a = format!("[left]\n{}", "/a\n".repeat(3000));
        let b = format!("[left]\n{}", "/bbbbbbbb\n".repeat(500));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (file, stop, a, b) = (
                file.clone(),
                std::sync::Arc::clone(&stop),
                a.clone(),
                b.clone(),
            );
            std::thread::spawn(move || {
                let mut seen = 0;
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(text) = std::fs::read_to_string(&file) {
                        assert!(text == a || text == b, "a torn file: {} bytes", text.len());
                        seen += 1;
                    }
                }
                seen
            })
        };
        let writers: Vec<_> = [a.clone(), b.clone()]
            .into_iter()
            .map(|text| {
                let file = file.clone();
                std::thread::spawn(move || {
                    for _ in 0..200 {
                        write(&file, &text).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        assert!(reader.join().unwrap() > 0);
        let last = std::fs::read_to_string(&file).unwrap();
        assert!(last == a || last == b);
        let names = std::fs::read_dir(file.parent().unwrap()).unwrap().count();
        assert_eq!(names, 1, "temporary files left");
    }

    #[test]
    fn closing_and_starting_again_brings_the_history_back() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let [start, a, b, c] =
            <[PathBuf; 4]>::try_from(mkdirs(&root, &["start", "a", "b", "c"])).unwrap();
        let file = state_file(tmp.path());

        // First run: the left pane goes to a then b, the right one to c.
        let mut app = app_in(tmp.path(), &start);
        app.history_store = HistoryStore::start(Some(file.clone()), app.homes.clone(), true);
        poll_until(&mut app, |app| app.history_store.loaded);
        app.left.change_dir_local(a.clone()).unwrap();
        app.left.change_dir_local(b.clone()).unwrap();
        app.right.change_dir_local(c.clone()).unwrap();
        app.finish_history();
        assert!(file.exists());

        // Second run, started in `start` again.
        let mut app = app_in(tmp.path(), &start);
        app.history_store = HistoryStore::start(Some(file.clone()), app.homes.clone(), true);
        poll_until(&mut app, |app| app.history_store.loaded);
        let local = |p: &PathBuf| Location::Local(p.clone());
        // The older ones first, the start folder newest and current.
        assert_eq!(
            app.left.history.entries(),
            [local(&a), local(&b), local(&start)]
        );
        assert_eq!(app.left.history.index(), 2);
        assert_eq!(app.right.history.entries(), [local(&c), local(&start)]);
        // `H` lists them, newest first.
        app.open_history();
        let crate::mode::Mode::Dirs {
            items, selected, ..
        } = &app.mode
        else {
            panic!("history list expected");
        };
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].location, local(&start));
        assert_eq!(*selected, 0);
        app.finish_history();
    }

    /// A file with an older folder `a`, and an app started in `start`
    /// with the store made from `config` (private mode or not).
    fn started_with(tmp: &Path, config: &str, private: bool) -> (App, PathBuf, PathBuf, Vec<u8>) {
        let root = tmp.join("work");
        let [start, a] = <[PathBuf; 2]>::try_from(mkdirs(&root, &["start", "a"])).unwrap();
        let file = state_file(tmp);
        write(&file, &format!("[left]\n{}\n", a.display())).unwrap();
        let before = std::fs::read(&file).unwrap();
        let (config, errors) = crate::config::parse(config);
        assert!(errors.is_empty(), "{errors:?}");
        let mut app = app_in(tmp, &start);
        app.history_store = HistoryStore::from_settings(
            &config.settings,
            Some(file.clone()),
            app.homes.clone(),
            private,
        );
        (app, file, a, before)
    }

    #[test]
    fn turned_off_it_neither_reads_nor_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut app, file, a, before) =
            started_with(tmp.path(), "[general]\nhistory_persist = false\n", false);
        // Given time to read it, it would have.
        std::thread::sleep(Duration::from_millis(200));
        app.poll_history();
        app.left
            .change_dir_local(a.parent().unwrap().to_path_buf())
            .unwrap();
        app.poll_history();
        app.finish_history();
        assert!(!app.history_store.loaded);
        assert!(!app.left.history.entries().contains(&Location::Local(a)));
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn by_default_it_reads_and_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut app, file, a, before) = started_with(tmp.path(), "", false);
        poll_until(&mut app, |app| app.history_store.loaded);
        assert_eq!(app.left.history.entries()[0], Location::Local(a.clone()));
        app.left
            .change_dir_local(a.parent().unwrap().to_path_buf())
            .unwrap();
        app.finish_history();
        assert_ne!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn private_mode_reads_but_does_not_write() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut app, file, a, before) = started_with(tmp.path(), "", true);
        poll_until(&mut app, |app| app.history_store.loaded);
        assert_eq!(app.left.history.entries()[0], Location::Local(a.clone()));
        app.left
            .change_dir_local(a.parent().unwrap().to_path_buf())
            .unwrap();
        app.finish_history();
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn an_open_history_list_still_goes_where_its_rows_say() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let [start, a, b, old] =
            <[PathBuf; 4]>::try_from(mkdirs(&root, &["start", "a", "b", "old"])).unwrap();
        let mut app = app_in(tmp.path(), &start);
        let (store, events, _saves) = HistoryStore::manual(true);
        app.history_store = store;
        app.left.change_dir_local(a.clone()).unwrap();
        app.left.change_dir_local(b).unwrap();
        // `H`, then down to `a` (newest first: b, a, start).
        app.open_history();
        app.move_dir_cursor(1, true);
        events
            .send(Event::Loaded(Ok(Saved {
                left: vec![Location::Local(old.clone())],
                right: vec![],
            })))
            .unwrap();
        assert!(app.poll_history());
        let crate::mode::Mode::Dirs {
            items, selected, ..
        } = &app.mode
        else {
            panic!("history list expected");
        };
        // The older folder is listed too, below; the cursor stays on `a`.
        assert_eq!(items.len(), 4);
        assert_eq!(items[3].location, Location::Local(old));
        assert_eq!(items[*selected].location, Location::Local(a.clone()));
        app.open_selected_dir();
        assert_eq!(app.left.location, Location::Local(a));
    }

    #[test]
    fn a_history_entry_waiting_for_its_host_is_still_the_same_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let [start] = <[PathBuf; 1]>::try_from(mkdirs(&root, &["start"])).unwrap();
        let mut app = app_in(tmp.path(), &start);
        let (store, events, _saves) = HistoryStore::manual(true);
        app.history_store = store;
        app.left.history.record(&remote("web", "/srv"));
        app.left.history.record(&Location::Local(start.clone()));
        // Going back to `web:/srv` (entry 1) waits for the connection.
        app.pending_history = Some(1);
        events
            .send(Event::Loaded(Ok(Saved {
                left: vec![local("/old1"), local("/old2")],
                right: vec![],
            })))
            .unwrap();
        app.poll_history();
        let i = app.pending_history.unwrap();
        assert_eq!(app.left.history.entries()[i], remote("web", "/srv"));
    }

    /// The private places as kura makes them at startup (see `main.rs`),
    /// for `config` and a home under `tmp`.
    fn sensitive_for(tmp: &Path, config: &str, unsure: bool) -> crate::guard::Sensitive {
        let home = tmp.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let (config, errors) = crate::config::parse(config);
        assert!(errors.is_empty(), "{errors:?}");
        let src = crate::guard::Sources::new(
            &home,
            Some(home.clone()),
            &config.settings,
            unsure.then(|| "a mistake".to_string()),
        );
        let policy = crate::guard::Policy::build(&src).0;
        crate::human_log::sensitive(&policy, &config.settings, Some(&home))
    }

    #[cfg(unix)]
    #[test]
    fn private_places_are_not_written() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = crate::guard::real_path(tmp.path()).unwrap();
        let home = tmp.join("home");
        let config = "[ai]\ndeny = [\"~/tax\"]\n[log]\nprivate = [\"~/hr\", \"web:/etc/secret\"]\n";
        let sensitive = sensitive_for(&tmp, config, false);
        let at = |p: &str| Location::Local(home.join(p));
        let snapshot = Snapshot {
            left: vec![
                at("src"),
                at(".ssh"),
                at("tax/2026"),
                at("hr"),
                remote("web", "/etc/secret/x"),
                remote("web", "/srv"),
            ],
            right: vec![at(".aws"), at("notes")],
            sensitive,
        };
        let homes = [home.clone()];
        let text = render(&snapshot, &homes).unwrap();
        let saved = parse(text.as_bytes(), &homes);
        assert_eq!(saved.left, [at("src"), remote("web", "/srv")]);
        assert_eq!(saved.right, [at("notes")]);
        for word in [".ssh", "tax", "hr", "secret", ".aws"] {
            assert!(!text.contains(word), "{word} in {text}");
        }

        // Private places that could not be read: nothing is written.
        let broken = Snapshot {
            sensitive: sensitive_for(&tmp, "", true),
            ..snapshot
        };
        assert_eq!(render(&broken, &homes), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_private_folder_stays_in_the_list_but_not_in_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = crate::guard::real_path(tmp.path()).unwrap();
        let home = tmp.join("home");
        let [start, ssh] = <[PathBuf; 2]>::try_from(mkdirs(&home, &["work", ".ssh"])).unwrap();
        let file = state_file(&tmp);
        let mut app = app_in(&tmp, &start);
        app.homes = vec![home.clone()];
        app.journal.sensitive = sensitive_for(&tmp, "", false);
        app.history_store = HistoryStore::start(Some(file.clone()), app.homes.clone(), true);
        poll_until(&mut app, |app| app.history_store.loaded);
        app.left.change_dir_local(ssh.clone()).unwrap();
        app.left.change_dir_local(start.clone()).unwrap();
        app.finish_history();
        // In this session's list.
        assert!(app.left.history.entries().contains(&Location::Local(ssh)));
        // Not in the file.
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains(".ssh"), "{text}");
        assert!(text.contains("~/work"), "{text}");
    }

    #[test]
    fn temporary_files_left_behind_are_removed_but_not_new_ones() {
        let tmp = tempfile::tempdir().unwrap();
        let file = state_file(tmp.path());
        let dir = file.parent().unwrap();
        std::fs::create_dir_all(dir).unwrap();
        let now = std::time::SystemTime::now();
        let old = dir.join(".history.tmp.123.0");
        let fresh = dir.join(".history.tmp.456.0");
        let other = dir.join(".historyx.tmp.1");
        for f in [&old, &fresh, &other] {
            std::fs::write(f, "x").unwrap();
        }
        let long_ago = now - STALE_TEMP - Duration::from_secs(5);
        for f in [&old, &other] {
            std::fs::File::options()
                .write(true)
                .open(f)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        std::fs::write(&file, "[left]\n").unwrap();
        remove_stale_temps(&file, now);
        assert!(!old.exists());
        // Maybe another kura's, being written.
        assert!(fresh.exists());
        // Not one of ours; nor the file itself.
        assert!(other.exists());
        assert!(file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_temp_file_left_by_a_reused_pid_does_not_stop_writing() {
        let tmp = tempfile::tempdir().unwrap();
        let file = state_file(tmp.path());
        let dir = file.parent().unwrap();
        std::fs::create_dir_all(dir).unwrap();
        // Left by an older process with this pid, for the next numbers.
        let next = NEXT_TEMP.load(Ordering::Relaxed);
        let pid = std::process::id();
        for n in next..next + 2000 {
            std::fs::write(dir.join(format!(".history.tmp.{pid}.{n}")), "").unwrap();
        }
        write(&file, "[left]\n/a\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[left]\n/a\n");
    }

    #[test]
    fn private_mode_turned_on_later_stops_the_writing_for_good() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let [start, a, b] = <[PathBuf; 3]>::try_from(mkdirs(&root, &["start", "a", "b"])).unwrap();
        let mut app = app_in(tmp.path(), &start);
        app.journal.recording = crate::human_log::Recording::On;
        let (store, events, saves) = HistoryStore::manual(true);
        app.history_store = store;
        events.send(Event::Loaded(Ok(Saved::default()))).unwrap();
        app.poll_history();
        assert!(saves.try_recv().is_ok());
        app.journal.recording = crate::human_log::Recording::Private { auto: false };
        app.left.change_dir_local(a).unwrap();
        app.poll_history();
        assert!(saves.try_recv().is_err());
        // Turned off again: still nothing.
        app.journal.recording = crate::human_log::Recording::On;
        app.left.change_dir_local(b).unwrap();
        app.poll_history();
        app.finish_history();
        assert!(saves.try_recv().is_err());
    }

    /// The journal as `main.rs` starts it, with `[log] human_changes`
    /// off when `log` is false.
    fn journal_for(
        tmp: &Path,
        launch: &Path,
        log: bool,
        private: bool,
    ) -> crate::human_log::Journal {
        crate::human_log::Journal::start(
            Some(tmp.join("state/kura/human-changes.log")),
            launch,
            log,
            private,
            sensitive_for(tmp, "", false),
            crate::human_log::Instance::default(),
            crate::human_log::Keep::default(),
        )
    }

    #[test]
    fn private_mode_is_told_also_with_the_log_off() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = crate::guard::real_path(tmp.path()).unwrap();
        let home = tmp.join("home");
        let [work, ssh] = <[PathBuf; 2]>::try_from(mkdirs(&home, &["work", ".ssh"])).unwrap();
        for log in [true, false] {
            // `--private` / `KURA_LOG=off`.
            let journal = journal_for(&tmp, &work, log, true);
            assert!(private_at_start(true, &journal, &work), "log {log}");
            // Started in a private place.
            let journal = journal_for(&tmp, &ssh, log, false);
            assert!(private_at_start(false, &journal, &ssh), "log {log}");
            // Neither.
            let journal = journal_for(&tmp, &work, log, false);
            assert!(!private_at_start(false, &journal, &work), "log {log}");
        }
    }

    #[test]
    fn with_the_log_off_a_private_start_still_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let config = "[log]\nhuman_changes = false\n";
        let (mut app, file, a, before) = started_with(tmp.path(), config, false);
        let (settings, _) = crate::config::parse(config);
        app.journal = journal_for(tmp.path(), &app.launch_dir, false, true);
        assert!(!app.journal.is_private());
        let private = private_at_start(true, &app.journal, &app.launch_dir);
        app.history_store = HistoryStore::from_settings(
            &settings.settings,
            Some(file.clone()),
            app.homes.clone(),
            private,
        );
        poll_until(&mut app, |app| app.history_store.loaded);
        app.left
            .change_dir_local(a.parent().unwrap().to_path_buf())
            .unwrap();
        app.finish_history();
        assert_eq!(std::fs::read(&file).unwrap(), before);
    }

    #[test]
    fn nothing_is_written_before_the_file_was_read() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let [start, a] = <[PathBuf; 2]>::try_from(mkdirs(&root, &["start", "a"])).unwrap();
        let mut app = app_in(tmp.path(), &start);
        let (store, events, saves) = HistoryStore::manual(true);
        app.history_store = store;
        // Moving while the file is still being read: nothing to write yet
        // (it would replace the older history with this session's).
        app.left.change_dir_local(a.clone()).unwrap();
        app.poll_history();
        assert!(saves.try_recv().is_err());

        events
            .send(Event::Loaded(Ok(Saved {
                left: vec![local("/old")],
                right: vec![],
            })))
            .unwrap();
        assert!(app.poll_history());
        let snapshot = saves.try_recv().unwrap();
        assert_eq!(
            snapshot.left,
            [
                local("/old"),
                Location::Local(start.clone()),
                Location::Local(a)
            ]
        );
        // Unchanged: not written again.
        app.poll_history();
        assert!(saves.try_recv().is_err());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let [start, a] = <[PathBuf; 2]>::try_from(mkdirs(&root, &["start", "a"])).unwrap();
        let mut app = app_in(tmp.path(), &start);
        let (store, events, saves) = HistoryStore::manual(true);
        app.history_store = store;
        events
            .send(Event::Loaded(Err(io::Error::from(
                io::ErrorKind::PermissionDenied,
            ))))
            .unwrap();
        app.poll_history();
        assert!(app.message.is_some());
        app.left.change_dir_local(a).unwrap();
        app.poll_history();
        assert!(saves.try_recv().is_err());
    }
}
