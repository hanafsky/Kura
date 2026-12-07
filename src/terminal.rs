//! Entering and leaving the full-screen TUI.
//!
//! Used at startup and exit, by the panic hook, and to hand the terminal to
//! an external program (`$EDITOR`) and take it back afterwards.

use crossterm::{
    cursor::Show,
    event::{DisableBracketedPaste, EnableBracketedPaste},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

/// kura takes the mouse ([`set_mouse`]); kept across [`restore`] and
/// [`enter`] around an editor or other program.
static MOUSE: AtomicBool = AtomicBool::new(false);
/// Whether kura has the terminal (between [`enter`] and [`restore`]); not
/// while a program it runs (an editor, a player, ssh) has it.
static HELD: AtomicBool = AtomicBool::new(false);

/// Report clicks (1000), drags with a button held (1002) in the SGR form
/// (1006). Not 1003 (every movement), which `crossterm`'s
/// `EnableMouseCapture` also asks for: kura has no use for moves without
/// a button, and each would wake the event loop.
const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1006h";
const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1002l\x1b[?1000l";

/// Switch to raw mode and the alternate screen (and the mouse, if kura
/// takes it). Pasted text comes as one event (bracketed paste), so that
/// files dropped on the terminal are told from typed keys
/// ([`crate::drop`]).
pub fn enter() -> io::Result<()> {
    HELD.store(true, Ordering::SeqCst);
    // Back from a program kura handed the terminal to: the images it sent
    // before may be gone, so they are sent again (#227).
    crate::kitty::screen_changed();
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    if MOUSE.load(Ordering::Relaxed) {
        write_now(MOUSE_ON)?;
    }
    Ok(())
}

/// Start or stop taking the mouse, now and on every later [`enter`].
pub fn set_mouse(on: bool) -> io::Result<()> {
    MOUSE.store(on, Ordering::Relaxed);
    write_now(if on { MOUSE_ON } else { MOUSE_OFF })
}

/// Whether kura takes the mouse ([`set_mouse`]).
pub fn mouse_on() -> bool {
    MOUSE.load(Ordering::Relaxed)
}

fn write_now(seq: &str) -> io::Result<()> {
    let mut out = io::stdout();
    out.write_all(seq.as_bytes())?;
    out.flush()
}

/// Put the terminal back into its normal state. Safe to call more than once
/// (also from the panic hook).
pub fn restore() {
    HELD.store(false, Ordering::SeqCst);
    if MOUSE.load(Ordering::Relaxed) {
        let _ = write_now(MOUSE_OFF);
    }
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
}

/// kura ends (or panics, or is ended by a signal): the images it sent
/// are deleted from the terminal's memory, then [`restore`]. Not when it
/// only hands the terminal to a program (an editor, a video player): it
/// shows those images again afterwards.
pub fn end() {
    crate::kitty::forget_all();
    let _ = crate::kitty::flush_forgotten(&mut io::stdout());
    restore();
}

/// [`end`] unless kura has handed the terminal to a program it runs
/// (that program's screen is not kura's to change): on SIGHUP / SIGTERM.
pub fn restore_if_held() {
    if HELD.load(Ordering::SeqCst) {
        end();
    }
}

/// The terminal settings (termios) after [`restore`], to put back after a
/// program that was handed the terminal: one that dies with the terminal
/// changed (no echo, the mouse reported) would otherwise leave that to
/// the next [`enter`], which keeps it as the state to restore on exit.
pub struct Saved {
    #[cfg(unix)]
    termios: Option<libc::termios>,
}

/// Save the terminal settings of stdin (after [`restore`]).
pub fn save() -> Saved {
    #[cfg(unix)]
    {
        // SAFETY: `termios` is plain data, filled in by `tcgetattr`.
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: `t` is a `termios` that we own; `tcgetattr` only writes to it.
        let ok = unsafe { libc::tcgetattr(libc::STDIN_FILENO, &raw mut t) } == 0;
        Saved {
            termios: ok.then_some(t),
        }
    }
    #[cfg(not(unix))]
    Saved {}
}

impl Saved {
    /// Put the saved settings back and stop any mouse reporting the
    /// program left on (before [`enter`]).
    pub fn put_back(&self) {
        #[cfg(unix)]
        if let Some(t) = &self.termios {
            // SAFETY: `t` came from `tcgetattr`.
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, t);
            }
        }
        // Also the modes kura never uses (every movement, urxvt).
        let _ = write_now(MOUSE_OFF);
        let _ = write_now("\x1b[?1003l\x1b[?1015l");
    }
}

/// Restore the terminal before the default panic message is printed, so the
/// message is readable and the shell is not left in raw mode.
///
/// Only a panic of the thread that installed it (the main thread, which
/// owns the screen) restores the terminal: a worker thread that panics
/// (a preview, an archive listing) is caught and answers with an error,
/// and kura goes on in raw mode on the alternate screen.
pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    let main = std::thread::current().id();
    std::panic::set_hook(Box::new(move |info| {
        on_panic(main, || {
            // Browsers drawing HTML and their folders (#211).
            crate::cleanup::kill_all();
            end();
        });
        default_hook(info);
    }));
}

/// What the panic hook does on the current thread: `restore` the terminal
/// when it is `main`.
fn on_panic(main: std::thread::ThreadId, restore: impl FnOnce()) {
    if std::thread::current().id() == main {
        restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn only_a_panic_on_the_main_thread_restores_the_terminal() {
        let restored = AtomicUsize::new(0);
        let main = std::thread::current().id();
        let restore = || {
            restored.fetch_add(1, Ordering::SeqCst);
        };
        // A worker (a preview, an archive listing) that panics.
        std::thread::scope(|s| {
            s.spawn(|| on_panic(main, restore)).join().unwrap();
        });
        assert_eq!(restored.load(Ordering::SeqCst), 0);
        on_panic(main, restore);
        assert_eq!(restored.load(Ordering::SeqCst), 1);
    }
}
