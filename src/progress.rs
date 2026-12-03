//! Progress of a long copy or deletion and its cancellation.
//!
//! Copies and moves run as tasks on a background thread
//! ([`crate::task`]): they report each [`Status`] to a shared place the
//! status line is drawn from, and stop once their cancel flag is set
//! (`Esc` on the event loop). A deletion on an ssh host still runs on the
//! event loop's thread: the terminal implementation ([`TerminalProgress`])
//! shows its progress in the status line and checks whether `Esc` was
//! pressed. A deletion reports before each entry it counts or removes
//! ([`crate::fs_utils::Remover`]).
//!
//! Between two reports a job may wait on a stuck ssh host for up to
//! [`crate::sftp::REPLY_TIMEOUT`]. Such a wait gives up once the task's
//! flag is set ([`watch_flag`]), or on the event loop's thread while
//! [`watch_keys`] is in effect, once `Esc` is pressed
//! ([`cancel_while_waiting`]); giving it up closes the connection, and
//! the job stops at its next report.

use std::cell::{Cell, RefCell};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::style::{Attribute, Print, SetAttribute};
use crossterm::{cursor, queue, terminal};
use unicode_width::UnicodeWidthChar;

use crate::i18n::tf;

/// Where a copy is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status<'a> {
    /// The pasted entry being copied (1-based) and how many there are.
    pub item: usize,
    pub items: usize,
    /// Name of the file being copied (inside a folder: that file's).
    pub name: &'a str,
    /// Bytes of that file copied so far, and its size.
    pub done: u64,
    pub total: u64,
    /// Whether `done` and `total` are told (not for a local copy, which
    /// copies each file whole and reports once per file).
    pub sized: bool,
    /// What is being done to the files.
    pub job: Job,
}

/// What a long job with a [`Status`] does to the files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    /// Copied (`c`, `p`).
    Copy,
    /// Moved (`m`).
    Move,
    /// Read and compared with the file of the same name in the other
    /// pane (`=`, by contents; see [`crate::compare`]).
    Compare,
    /// Entries to delete for good being counted before deleting them
    /// (on an ssh host; see [`crate::fs_utils::Remover`]). `item` is the
    /// number found so far; `items` and the sizes are not used.
    Count,
    /// Deleted for good, entry by entry: `item` of `items` is the entry
    /// (a file, a link or a folder made empty) being removed. The sizes
    /// are not used.
    Delete,
}

/// Told how a copy goes; decides whether it goes on.
pub trait Progress {
    /// Called before each file and after every chunk of it. `false`
    /// cancels the copy.
    fn update(&mut self, status: &Status) -> bool;

    /// The part file a copy writes now (`None`: done with it), for saying
    /// what is left if kura quits before the copy stops.
    fn writing(&mut self, _part: Option<&std::path::Path>) {}

    /// Whether it drew on the screen since the last call (the TUI must
    /// then be redrawn from scratch).
    fn take_drawn(&mut self) -> bool {
        false
    }
}

/// Reports nothing and never cancels (tests, local copies).
pub struct Silent;

impl Progress for Silent {
    fn update(&mut self, _: &Status) -> bool {
        true
    }
}

/// The error a cancelled copy stops with.
pub fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Cancelled")
}

/// `12.3/80.0 MiB`: both sizes in the unit that suits the total.
pub fn sizes(done: u64, total: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if total < 1024 {
        return format!("{done}/{total} B");
    }
    let mut unit = 1024.0;
    let mut name = UNITS[0];
    for u in &UNITS[1..] {
        if (total as f64) < unit * 1024.0 {
            break;
        }
        unit *= 1024.0;
        name = u;
    }
    format!(
        "{:.1}/{:.1} {name}",
        done as f64 / unit,
        total as f64 / unit
    )
}

/// The status line text: `Copying 3/10 big.iso 12.3/80.0 MiB  Esc: cancel`
/// (`Moving …` for a move, `Comparing …` for a comparison), in the
/// language of the screen. Deleting counts entries instead of bytes:
/// `Counting 1200 node_modules  Esc: cancel`, then
/// `Deleting 120/3400 index.js  Esc: cancel`.
pub fn text(s: &Status) -> String {
    let (item, items) = (s.item, s.items);
    // A local copy names the file without its size.
    let name = || match s.sized {
        true => format!("{} {}", s.name, sizes(s.done, s.total)),
        false => s.name.to_string(),
    };
    match s.job {
        Job::Move => {
            let name = name();
            tf!(
                "Moving {item}/{items} {name}  Esc: cancel",
                "移動中 {item}/{items} {name}  Esc: 止める"
            )
        }
        Job::Copy => {
            let name = name();
            tf!(
                "Copying {item}/{items} {name}  Esc: cancel",
                "コピー中 {item}/{items} {name}  Esc: 止める"
            )
        }
        Job::Compare => {
            let name = name();
            tf!(
                "Comparing {item}/{items} {name}  Esc: cancel",
                "比較中 {item}/{items} {name}  Esc: 止める"
            )
        }
        Job::Count => {
            let name = s.name;
            tf!(
                "Counting {item} {name}  Esc: cancel",
                "数え中 {item} {name}  Esc: 止める"
            )
        }
        Job::Delete => {
            let name = s.name;
            tf!(
                "Deleting {item}/{items} {name}  Esc: cancel",
                "削除中 {item}/{items} {name}  Esc: 止める"
            )
        }
    }
}

/// `line` cut to `width` terminal columns (a wide character, such as a
/// Japanese one, takes two), so that it does not wrap.
fn fit(line: &str, width: usize) -> String {
    let mut used = 0;
    line.chars()
        .take_while(|c| {
            used += c.width().unwrap_or(0);
            used <= width
        })
        .collect()
}

thread_local! {
    /// Whether waits on this thread look for `Esc` ([`watch_keys`]).
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    /// `Esc` was taken by a wait; the copy stops at its next report.
    static PENDING: Cell<bool> = const { Cell::new(false) };
    /// The flag that cancels the task running on this thread
    /// ([`watch_flag`]); waits look at it instead of the terminal.
    static FLAG: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Whether this thread runs a task ([`watch_flag`]).
pub fn on_task_thread() -> bool {
    FLAG.with(|f| f.borrow().is_some())
}

/// While the returned guard lives, waits on an ssh host on this thread
/// give up once `cancel` is set ([`cancel_while_waiting`]), without
/// reading the terminal: for a task on a background thread
/// ([`crate::task`]), cancelled by `Esc` on the event loop.
pub fn watch_flag(cancel: Arc<AtomicBool>) -> FlagWatch {
    FlagWatch {
        before: FLAG.with(|f| f.replace(Some(cancel))),
    }
}

/// See [`watch_flag`].
pub struct FlagWatch {
    before: Option<Arc<AtomicBool>>,
}

impl Drop for FlagWatch {
    fn drop(&mut self) {
        let before = self.before.take();
        FLAG.with(|f| *f.borrow_mut() = before);
    }
}

/// While the returned guard lives, waits on an ssh host on this thread
/// look for `Esc` / `Ctrl-C` in the terminal ([`cancel_while_waiting`]).
/// For a copy with a [`TerminalProgress`], on the event loop's thread
/// (other threads must not take its keys).
pub fn watch_keys() -> KeyWatch {
    KeyWatch {
        before: WATCHING.with(|w| w.replace(true)),
    }
}

/// See [`watch_keys`].
pub struct KeyWatch {
    before: bool,
}

impl Drop for KeyWatch {
    fn drop(&mut self) {
        WATCHING.with(|w| w.set(self.before));
        PENDING.with(|p| p.set(false));
    }
}

/// Called by a long wait on an ssh host: whether the task's flag is set
/// (under [`watch_flag`]), or else whether `Esc` or `Ctrl-C` was
/// pressed (only under [`watch_keys`]). If so, the next
/// [`Progress::update`] of a [`TerminalProgress`] cancels the copy.
pub fn cancel_while_waiting() -> bool {
    if let Some(cancel) = FLAG.with(|f| f.borrow().clone()) {
        return cancel.load(Ordering::SeqCst);
    }
    if !WATCHING.with(Cell::get) || !esc_pressed() {
        return false;
    }
    PENDING.with(|p| p.set(true));
    true
}

/// Whether `Esc` or `Ctrl-C` is among the keys pressed (the others are
/// dropped).
fn esc_pressed() -> bool {
    while event::poll(Duration::ZERO).unwrap_or(false) {
        if let Ok(Event::Key(k)) = event::read() {
            let ctrl_c =
                k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL);
            if k.kind == KeyEventKind::Press && (k.code == KeyCode::Esc || ctrl_c) {
                return true;
            }
        }
    }
    false
}

/// How often the status line is redrawn.
const REDRAW: Duration = Duration::from_millis(100);

/// Draws the progress in the bottom row of the terminal (the status line)
/// and cancels on `Esc` or `Ctrl-C`. Other keys pressed meanwhile are
/// dropped.
#[derive(Default)]
pub struct TerminalProgress {
    last_draw: Option<Instant>,
    drawn: bool,
}

impl Progress for TerminalProgress {
    fn update(&mut self, status: &Status) -> bool {
        if PENDING.with(|p| p.replace(false)) || esc_pressed() {
            return false;
        }
        if self.last_draw.is_some_and(|t| t.elapsed() < REDRAW) {
            return true;
        }
        self.last_draw = Some(Instant::now());
        self.drawn = true;
        let (w, h) = terminal::size().unwrap_or((80, 24));
        let line = fit(&text(status), w as usize);
        let mut out = io::stdout();
        let _ = queue!(
            out,
            cursor::MoveTo(0, h.saturating_sub(1)),
            terminal::Clear(terminal::ClearType::CurrentLine),
            SetAttribute(Attribute::Bold),
            Print(line),
            SetAttribute(Attribute::Reset),
        );
        let _ = out.flush();
        true
    }

    fn take_drawn(&mut self) -> bool {
        self.last_draw = None;
        std::mem::take(&mut self.drawn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_use_the_unit_of_the_total() {
        assert_eq!(sizes(10, 900), "10/900 B");
        assert_eq!(sizes(512, 2048), "0.5/2.0 KiB");
        assert_eq!(sizes(12_900_000, 83_886_080), "12.3/80.0 MiB");
        assert_eq!(sizes(0, 3 << 30), "0.0/3.0 GiB");
    }

    #[test]
    fn status_line_text() {
        let s = Status {
            item: 3,
            items: 10,
            name: "big.iso",
            done: 12_900_000,
            total: 83_886_080,
            sized: true,
            job: Job::Copy,
        };
        assert_eq!(text(&s), "Copying 3/10 big.iso 12.3/80.0 MiB  Esc: cancel");
        let s = Status {
            job: Job::Move,
            ..s
        };
        assert_eq!(text(&s), "Moving 3/10 big.iso 12.3/80.0 MiB  Esc: cancel");
        let s = Status {
            job: Job::Compare,
            ..s
        };
        assert_eq!(
            text(&s),
            "Comparing 3/10 big.iso 12.3/80.0 MiB  Esc: cancel"
        );
        // A local copy names each file without its size.
        let s = Status { sized: false, ..s };
        assert_eq!(text(&s), "Comparing 3/10 big.iso  Esc: cancel");
        let s = Status {
            job: Job::Copy,
            ..s
        };
        assert_eq!(text(&s), "Copying 3/10 big.iso  Esc: cancel");
        // Deleting counts entries, not bytes.
        let s = Status {
            item: 1200,
            items: 0,
            name: "node_modules",
            done: 0,
            total: 0,
            sized: false,
            job: Job::Count,
        };
        assert_eq!(text(&s), "Counting 1200 node_modules  Esc: cancel");
        let s = Status {
            item: 120,
            items: 3400,
            name: "index.js",
            job: Job::Delete,
            ..s
        };
        assert_eq!(text(&s), "Deleting 120/3400 index.js  Esc: cancel");
    }

    #[test]
    fn the_line_is_cut_to_the_columns() {
        assert_eq!(fit("Copying 1/1 a", 9), "Copying 1");
        assert_eq!(fit("Copying 1/1 a", 80), "Copying 1/1 a");
        // Japanese takes two columns a character; one that does not fit
        // whole is left out.
        assert_eq!(fit("コピー中 1/1", 8), "コピー中");
        assert_eq!(fit("コピー中 1/1", 7), "コピー");
        assert_eq!(fit("移動中 写真.jpg", 11), "移動中 写真");
    }

    #[test]
    fn waits_look_for_esc_only_under_watch_keys() {
        // Outside a copy, a wait never takes the terminal's keys.
        assert!(!cancel_while_waiting());
        let watch = watch_keys();
        assert!(WATCHING.with(Cell::get));
        PENDING.with(|p| p.set(true));
        // The pending cancel stops the copy at its next report.
        assert!(!TerminalProgress::default().update(&Status {
            item: 1,
            items: 1,
            name: "a",
            done: 0,
            total: 1,
            sized: true,
            job: Job::Copy,
        }));
        assert!(!PENDING.with(Cell::get));
        PENDING.with(|p| p.set(true));
        drop(watch);
        assert!(!WATCHING.with(Cell::get));
        assert!(!PENDING.with(Cell::get));
    }

    #[test]
    fn waits_of_a_task_look_at_its_flag_not_the_terminal() {
        let cancel = Arc::new(AtomicBool::new(false));
        {
            // Even under `watch_keys`, the task's flag decides.
            let _keys = watch_keys();
            let _flag = watch_flag(cancel.clone());
            assert!(!cancel_while_waiting());
            cancel.store(true, Ordering::SeqCst);
            assert!(cancel_while_waiting());
            assert!(!PENDING.with(Cell::get));
        }
        // Gone with the guard.
        assert!(FLAG.with(|f| f.borrow().is_none()));
        assert!(!cancel_while_waiting());
    }

    #[test]
    fn status_line_text_in_japanese() {
        let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
        let s = Status {
            item: 3,
            items: 10,
            name: "big.iso",
            done: 12_900_000,
            total: 83_886_080,
            sized: true,
            job: Job::Copy,
        };
        assert_eq!(text(&s), "コピー中 3/10 big.iso 12.3/80.0 MiB  Esc: 止める");
        let s = Status {
            job: Job::Move,
            ..s
        };
        assert_eq!(text(&s), "移動中 3/10 big.iso 12.3/80.0 MiB  Esc: 止める");
        let s = Status {
            job: Job::Compare,
            ..s
        };
        assert_eq!(text(&s), "比較中 3/10 big.iso 12.3/80.0 MiB  Esc: 止める");
        let s = Status {
            item: 1200,
            items: 0,
            name: "node_modules",
            done: 0,
            total: 0,
            sized: false,
            job: Job::Count,
        };
        assert_eq!(text(&s), "数え中 1200 node_modules  Esc: 止める");
        let s = Status {
            item: 120,
            items: 3400,
            name: "index.js",
            job: Job::Delete,
            ..s
        };
        assert_eq!(text(&s), "削除中 120/3400 index.js  Esc: 止める");
    }
}
