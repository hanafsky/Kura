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
    if MOUSE.load(Ordering::Relaxed) {
        let _ = write_now(MOUSE_OFF);
    }
    let _ = execute!(io::stdout(), DisableBracketedPaste);
    let _ = disable_raw_mode();
    let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
}

/// Restore the terminal before the default panic message is printed, so the
/// message is readable and the shell is not left in raw mode.
pub fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore();
        default_hook(info);
    }));
}
