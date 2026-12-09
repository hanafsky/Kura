//! Progress of a long copy, deletion or comparison and its cancellation.
//!
//! Each runs as a task on a background thread ([`crate::task`]): it
//! reports each [`Status`] to a shared place the status line is drawn
//! from, and stops once its cancel flag is set (`Esc` on the event loop).
//! A deletion reports before each entry it counts or removes
//! ([`crate::fs_utils::Remover`]), moving to the Trash before each item.
//!
//! Between two reports a job may wait on a stuck ssh host for up to
//! [`crate::sftp::REPLY_TIMEOUT`]. Such a wait gives up once the task's
//! flag is set ([`watch_flag`], [`cancel_while_waiting`]); giving it up
//! closes the connection, and the job stops at its next report. Nothing
//! here reads the terminal.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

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
    /// Moved to the Trash (`x`): `item` of `items` is the entry being
    /// moved. The sizes are not used.
    Trash,
}

/// Told how a copy goes; decides whether it goes on.
pub trait Progress {
    /// Called before each file and after every chunk of it. `false`
    /// cancels the copy.
    fn update(&mut self, status: &Status) -> bool;

    /// The part file a copy writes now (`None`: done with it), for saying
    /// what is left if kura quits before the copy stops.
    fn writing(&mut self, _part: Option<&std::path::Path>) {}
}

/// Reports nothing and never cancels (tests, local copies).
pub struct Silent;

impl Progress for Silent {
    fn update(&mut self, _: &Status) -> bool {
        true
    }
}

/// The error a cancelled copy stops with.
pub fn cancelled() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Interrupted, "Cancelled")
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
    // The name of a file, on the screen ([`crate::archive::shown`]).
    let shown = crate::archive::shown(s.name);
    let name = || match s.sized {
        true => format!("{shown} {}", sizes(s.done, s.total)),
        false => shown.clone(),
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
        Job::Trash => {
            let name = s.name;
            tf!(
                "Moving to Trash {item}/{items} {name}  Esc: cancel",
                "ゴミ箱へ移動中 {item}/{items} {name}  Esc: 止める"
            )
        }
    }
}

thread_local! {
    /// The flag that cancels the task running on this thread
    /// ([`watch_flag`]); waits look at it instead of the terminal.
    static FLAG: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Whether this thread runs a task ([`watch_flag`]).
pub fn on_task_thread() -> bool {
    FLAG.with(|f| f.borrow().is_some())
}

/// While the returned guard lives, waits on an ssh host on this thread
/// give up once `cancel` is set ([`cancel_while_waiting`]): for a task on
/// a background thread ([`crate::task`]), cancelled by `Esc` on the event
/// loop.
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

/// Called by a long wait on an ssh host: whether the task running on this
/// thread was cancelled (under [`watch_flag`]; never elsewhere).
pub fn cancel_while_waiting() -> bool {
    FLAG.with(|f| {
        f.borrow()
            .as_ref()
            .is_some_and(|c| c.load(Ordering::SeqCst))
    })
}

thread_local! {
    /// Whether the work on this thread is no longer wanted, for a worker
    /// that is not a task ([`watch_stop`]).
    static STOP: RefCell<Option<Box<dyn Fn() -> bool>>> = const { RefCell::new(None) };
}

/// While the returned guard lives, [`stop_requested`] on this thread asks
/// `wanted_no_more`: for a worker that is not a task (the text loader),
/// whose result is no longer wanted. Unlike [`watch_flag`], waits on an
/// ssh host do not give up for it (the connection stays).
pub fn watch_stop(wanted_no_more: Box<dyn Fn() -> bool>) -> StopWatch {
    StopWatch {
        before: STOP.with(|s| s.replace(Some(wanted_no_more))),
    }
}

/// See [`watch_stop`].
pub struct StopWatch {
    before: Option<Box<dyn Fn() -> bool>>,
}

impl Drop for StopWatch {
    fn drop(&mut self) {
        let before = self.before.take();
        STOP.with(|s| *s.borrow_mut() = before);
    }
}

/// Whether long work on this thread (decompressing to a member of an
/// archive) should stop: its task was cancelled ([`cancel_while_waiting`])
/// or its result is no longer wanted ([`watch_stop`]).
pub fn stop_requested() -> bool {
    cancel_while_waiting() || STOP.with(|s| s.borrow().as_ref().is_some_and(|f| f()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_names_the_file_harmlessly() {
        for sized in [false, true] {
            let line = text(&Status {
                item: 1,
                items: 2,
                name: "a\u{1b}[2Jb\u{202e}c",
                done: 1,
                total: 2,
                sized,
                job: Job::Copy,
            });
            assert!(!line.contains(['\u{1b}', '\u{202e}']), "{line:?}");
            assert!(line.contains("a?[2Jb?c"), "{line:?}");
        }
    }

    #[test]
    fn a_worker_stops_when_its_result_is_not_wanted() {
        let wanted = Arc::new(AtomicBool::new(true));
        assert!(!stop_requested());
        {
            let w = Arc::clone(&wanted);
            let _stop = watch_stop(Box::new(move || !w.load(Ordering::SeqCst)));
            assert!(!stop_requested());
            wanted.store(false, Ordering::SeqCst);
            assert!(stop_requested());
            // A wait on a host does not give up for it.
            assert!(!cancel_while_waiting());
        };
        assert!(!stop_requested());
    }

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
    fn waits_of_a_task_look_at_its_flag_not_the_terminal() {
        let cancel = Arc::new(AtomicBool::new(false));
        // Outside a task, a wait is never cancelled.
        assert!(!cancel_while_waiting());
        {
            let _flag = watch_flag(Arc::clone(&cancel));
            assert!(!cancel_while_waiting());
            cancel.store(true, Ordering::SeqCst);
            assert!(cancel_while_waiting());
        };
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
