//! Key input: turns key presses into [`Command`]s.
//!
//! All key bindings live in this file: the per-mode tables below plus the
//! few keys that need special handling in [`KeyState::translate`] (count
//! prefix, `gg` / `G`, `q`, text input, dialogs, `Ctrl` in the viewer).

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{backend::Backend, Terminal};
use std::ops::ControlFlow;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};
use std::{io, io::Write};

use crate::app::App;
use crate::command::Command;
use crate::delete_confirm::{confirm_key, ConfirmAction, DeleteKind};
use crate::history::DirListKind;
use crate::ipc;
use crate::mode::Mode;
use crate::paste::conflict_choice;
use crate::watch::{self, DirWatcher, FsEvent};

type Bindings = &'static [(KeyCode, Command)];

/// File list.
const FILER_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Char('h'), Command::MoveLeft),
    (KeyCode::Left, Command::MoveLeft),
    (KeyCode::Char('l'), Command::MoveRight),
    (KeyCode::Right, Command::MoveRight),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::PageDown, Command::PageDown(1)),
    (KeyCode::PageUp, Command::PageUp(1)),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Char('o'), Command::OpenExternal),
    (KeyCode::Char('e'), Command::OpenEditor),
    (KeyCode::Char('v'), Command::ToggleMark),
    (KeyCode::Char('V'), Command::VisualStart),
    (KeyCode::Char('y'), Command::Yank),
    (KeyCode::Char('p'), Command::Paste),
    (KeyCode::Char('c'), Command::CopyToOther),
    (KeyCode::F(5), Command::CopyToOther),
    (KeyCode::Char('m'), Command::MoveToOther),
    (KeyCode::F(6), Command::MoveToOther),
    (KeyCode::Char('<'), Command::SyncFromOther),
    (KeyCode::Char('>'), Command::SyncToOther),
    (KeyCode::Char('P'), Command::ToggleTextPreview),
    (KeyCode::Char('T'), Command::ToggleMarkdown),
    (KeyCode::Char('Y'), Command::CopyAtPaths),
    (KeyCode::Char('x'), Command::Delete(DeleteKind::Normal)),
    (KeyCode::Char('X'), Command::Delete(DeleteKind::Permanent)),
    (KeyCode::Char('r'), Command::RenameStart),
    (KeyCode::Char('/'), Command::SearchStart),
    (KeyCode::Char('s'), Command::SortMenu),
    (KeyCode::Char('M'), Command::ToggleGitFilter),
    (KeyCode::Char('.'), Command::ToggleHidden),
    (KeyCode::Char('i'), Command::ToggleIgnored),
    (KeyCode::Char('L'), Command::ToggleColumns),
    (KeyCode::Char('n'), Command::SearchNext),
    (KeyCode::Char('N'), Command::SearchPrev),
    (KeyCode::Char('D'), Command::Diff),
    (KeyCode::Char('R'), Command::Refresh),
    (KeyCode::Char('A'), Command::ToggleAgentChanges),
    (KeyCode::Char('W'), Command::ToggleWorktrees),
    (KeyCode::Char('S'), Command::ToggleHosts),
    (KeyCode::Char('F'), Command::MakeDirStart),
    (KeyCode::Char('H'), Command::ToggleHistory),
    (KeyCode::Char('b'), Command::ToggleBookmark),
    (KeyCode::Char('B'), Command::ToggleBookmarks),
    // `Ctrl-i` arrives as `Tab` in a terminal.
    (KeyCode::Tab, Command::HistoryForward(1)),
];

/// `Ctrl` + key in the file list. Other keys with `Ctrl` act as typed
/// without it.
const FILER_CTRL_KEYS: Bindings = &[
    (KeyCode::Char('o'), Command::HistoryBack(1)),
    (KeyCode::Char('i'), Command::HistoryForward(1)),
];

/// Agent changes list (`A`).
const CHANGES_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::PageDown, Command::PageDown(1)),
    (KeyCode::PageUp, Command::PageUp(1)),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Char('e'), Command::OpenEditor),
    (KeyCode::Char('Y'), Command::CopyAtPaths),
    (KeyCode::Char('R'), Command::Refresh),
    (KeyCode::Char('A'), Command::ToggleAgentChanges),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
];

/// Worktree list (`W`).
const WORKTREE_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Char('R'), Command::Refresh),
    (KeyCode::Char('W'), Command::ToggleWorktrees),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
];

/// ssh host list (`S`).
const HOSTS_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Char('S'), Command::ToggleHosts),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
];

/// Directory lists: the folder history (`H`) and the bookmarks (`B`),
/// after the keys of the kind of list below.
const DIRS_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
];

/// Folder history list (`H`).
const HISTORY_KEYS: Bindings = &[(KeyCode::Char('H'), Command::ToggleHistory)];

/// Bookmark list (`B`).
const BOOKMARK_KEYS: Bindings = &[
    (KeyCode::Char('B'), Command::ToggleBookmarks),
    (KeyCode::Char('d'), Command::RemoveBookmark),
];

/// Visual (range) selection.
const VISUAL_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Char('V'), Command::Back),
    (KeyCode::Esc, Command::Back),
];

/// Text viewer.
const VIEWER_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::PageDown, Command::PageDown(1)),
    (KeyCode::PageUp, Command::PageUp(1)),
    (KeyCode::Char('m'), Command::ToggleMarkdown),
    (KeyCode::Enter, Command::Back),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
];

/// `Ctrl` + key in the text and diff viewers. Elsewhere `Ctrl` is ignored
/// and the key acts as typed without it.
const VIEWER_CTRL_KEYS: Bindings = &[
    (KeyCode::Char('f'), Command::PageDown(1)),
    (KeyCode::Char('b'), Command::PageUp(1)),
    (KeyCode::Char('d'), Command::HalfPageDown(1)),
    (KeyCode::Char('u'), Command::HalfPageUp(1)),
];

/// Diff viewer (`D`): like the text viewer, without `m`.
const DIFF_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::PageDown, Command::PageDown(1)),
    (KeyCode::PageUp, Command::PageUp(1)),
    (KeyCode::Enter, Command::Back),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
];

/// Image / video preview.
const PREVIEW_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    // Pages of a PDF / Office document.
    (KeyCode::PageDown, Command::PageDown(1)),
    (KeyCode::Char(']'), Command::PageDown(1)),
    (KeyCode::PageUp, Command::PageUp(1)),
    (KeyCode::Char('['), Command::PageUp(1)),
    (KeyCode::Enter, Command::Back),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
    (KeyCode::Char('o'), Command::OpenExternal),
];

/// Sort menu.
const SORT_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Enter, Command::SortConfirm),
    (KeyCode::Char('r'), Command::SortReverse),
    (KeyCode::Esc, Command::Back),
];

/// Agent choice for `Y` (send `@path` in herdr).
const SEND_TARGET_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Enter, Command::SendConfirm),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
];

fn lookup(table: Bindings, code: KeyCode) -> Option<Command> {
    table
        .iter()
        .find(|(k, _)| *k == code)
        .map(|(_, cmd)| cmd.clone())
}

/// Key bindings of the current mode (after the global keys are handled).
fn mode_command(mode: &Mode, code: KeyCode) -> Option<Command> {
    match mode {
        Mode::Filer => lookup(FILER_KEYS, code),
        Mode::Visual { .. } => lookup(VISUAL_KEYS, code),
        Mode::Viewer { diff: true, .. } => lookup(DIFF_KEYS, code),
        Mode::Viewer { .. } => lookup(VIEWER_KEYS, code),
        Mode::Preview => lookup(PREVIEW_KEYS, code),
        Mode::Changes { .. } => lookup(CHANGES_KEYS, code),
        Mode::Worktrees { .. } => lookup(WORKTREE_KEYS, code),
        Mode::Hosts { .. } => lookup(HOSTS_KEYS, code),
        Mode::Dirs { kind, .. } => {
            let own = match kind {
                DirListKind::History => HISTORY_KEYS,
                DirListKind::Bookmarks => BOOKMARK_KEYS,
            };
            lookup(own, code).or_else(|| lookup(DIRS_KEYS, code))
        }
        Mode::Sort { .. } => lookup(SORT_KEYS, code),
        Mode::SendTarget { .. } => lookup(SEND_TARGET_KEYS, code),
        Mode::Search { .. } => Some(match code {
            KeyCode::Char(c) => Command::InsertChar(c),
            KeyCode::Backspace => Command::DeleteChar,
            KeyCode::Enter => Command::SearchConfirm,
            KeyCode::Esc => Command::Back,
            // Any other key searches again from the cursor.
            _ => Command::SearchNext,
        }),
        Mode::Rename { .. } => match code {
            KeyCode::Char(c) => Some(Command::InsertChar(c)),
            KeyCode::Backspace => Some(Command::DeleteChar),
            KeyCode::Enter => Some(Command::RenameCommit),
            KeyCode::Esc => Some(Command::Back),
            _ => None,
        },
        Mode::MakeDir { .. } => match code {
            KeyCode::Char(c) => Some(Command::InsertChar(c)),
            KeyCode::Backspace => Some(Command::DeleteChar),
            KeyCode::Enter => Some(Command::MakeDirCommit),
            KeyCode::Esc => Some(Command::Back),
            _ => None,
        },
        Mode::ConfirmDelete { .. } => match confirm_key(code) {
            ConfirmAction::Delete => Some(Command::ConfirmDelete),
            ConfirmAction::Cancel => Some(Command::Back),
            ConfirmAction::Ignore => None,
        },
        Mode::PasteConflict { .. } => conflict_choice(code).map(Command::ResolvePaste),
    }
}

/// Keys typed so far that are waiting for the rest of a sequence.
#[derive(Default)]
pub struct KeyState {
    /// Numeric count prefix (`5j`); 0 = none.
    prefix: usize,
    /// The previous key was `g` (first half of `gg`).
    last_key_g: bool,
}

impl KeyState {
    /// Turn a key press in the given mode into a command, if it completes one.
    pub fn translate(&mut self, mode: &Mode, key: KeyEvent) -> Option<Command> {
        let code = key.code;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let viewer_ctrl =
            matches!(mode, Mode::Viewer { .. }) && ctrl && lookup(VIEWER_CTRL_KEYS, code).is_some();
        let filer_ctrl =
            matches!(mode, Mode::Filer) && ctrl && lookup(FILER_CTRL_KEYS, code).is_some();
        // Text-input modes must receive every character (including 'q', 'g', 'G').
        let text_input = matches!(
            mode,
            Mode::Search { .. } | Mode::Rename { .. } | Mode::MakeDir { .. }
        );
        // In dialogs 'q' never quits (the delete and send target dialogs
        // treat it as cancel).
        let in_dialog = matches!(
            mode,
            Mode::ConfirmDelete { .. } | Mode::PasteConflict { .. } | Mode::SendTarget { .. }
        );
        // In the full-screen views (text / diff viewer, preview) and the
        // agent changes, worktree, host and directory lists 'q' closes them
        // and returns to the file list (see VIEWER_KEYS, PREVIEW_KEYS, ...).
        let q_closes = matches!(
            mode,
            Mode::Viewer { .. }
                | Mode::Preview
                | Mode::Changes { .. }
                | Mode::Worktrees { .. }
                | Mode::Hosts { .. }
                | Mode::Dirs { .. }
        );
        if code == KeyCode::Char('q') && !text_input && !in_dialog && !q_closes {
            return Some(Command::Quit);
        }

        if let KeyCode::Char(c) = code {
            if matches!(
                mode,
                Mode::Filer
                    | Mode::Viewer { .. }
                    | Mode::Preview
                    | Mode::Changes { .. }
                    | Mode::Worktrees { .. }
                    | Mode::Dirs { .. }
            ) && c.is_ascii_digit()
            {
                self.prefix = self
                    .prefix
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).unwrap() as usize);
                return None;
            }
        }
        let count = if self.prefix > 0 { self.prefix } else { 1 };
        self.prefix = 0;

        if viewer_ctrl {
            self.last_key_g = false;
            return lookup(VIEWER_CTRL_KEYS, code).map(|cmd| cmd.with_count(count));
        }
        if filer_ctrl {
            self.last_key_g = false;
            return lookup(FILER_CTRL_KEYS, code).map(|cmd| cmd.with_count(count));
        }
        // The viewer's page keys (`Ctrl-b` ...) do nothing in the file list
        // and the directory lists, rather than acting as the plain letter
        // (`b` bookmarks, `d` removes a bookmark).
        if matches!(mode, Mode::Filer | Mode::Dirs { .. })
            && ctrl
            && lookup(VIEWER_CTRL_KEYS, code).is_some()
        {
            self.last_key_g = false;
            return None;
        }

        // Vim-style 'gg' (go to top) and 'G' (go to bottom), in every
        // non-text mode (they only have an effect in the list and viewer).
        if let (KeyCode::Char(c), false) = (code, text_input) {
            match c {
                'g' => {
                    if self.last_key_g {
                        self.last_key_g = false;
                        return Some(Command::GoTop);
                    }
                    self.last_key_g = true;
                    return None;
                }
                'G' => {
                    self.last_key_g = false;
                    return Some(Command::GoBottom);
                }
                _ => self.last_key_g = false,
            }
        }

        mode_command(mode, code).map(|cmd| cmd.with_count(count))
    }
}

/// Longest wait for a key before checking for directory changes. Input is
/// read on this thread only (never in the background), so an editor started
/// with `e` gets every key; the loop just wakes this often without drawing.
const TICK: Duration = Duration::from_millis(200);

/// Wait while a preview loads in the background, so it shows soon after it
/// is ready (the worker threads cannot wake `event::poll`).
const LOADING_TICK: Duration = Duration::from_millis(20);

/// How long to wait for input: until the next highlight expires, at most
/// [`TICK`] ([`LOADING_TICK`] while a preview loads).
fn poll_timeout(highlight_expiry: Option<Duration>, loading: bool) -> Duration {
    let tick = if loading { LOADING_TICK } else { TICK };
    highlight_expiry.map_or(tick, |d| d.min(tick))
}

/// Main event loop: wait for a key, a directory change or the expiry of a
/// "just changed" highlight, and redraw only when one of them happened.
/// `typeahead` are keys typed before the loop started (see
/// [`crate::graphics::detect`]); they are handled first, in order.
pub fn run_app<B: Backend<Error = io::Error> + Write>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    typeahead: Vec<KeyCode>,
    ipc_requests: &mpsc::Receiver<ipc::Incoming>,
) -> io::Result<()> {
    let (tx, fs_events) = mpsc::channel::<FsEvent>();
    let mode = watch::parse_watch_mode(std::env::var(watch::WATCH_ENV).ok().as_deref());
    let mut watcher = match DirWatcher::start(mode, tx, |e| e) {
        Ok(w) => w,
        Err(e) => {
            app.notify_error(format!("File watching disabled: {e}"));
            None
        }
    };
    let mut keys = KeyState::default();
    for code in typeahead {
        if handle_key(terminal, app, &mut keys, KeyEvent::from(code))?.is_break() {
            return Ok(());
        }
    }
    let mut dirty = true;
    loop {
        if let Some(w) = watcher.as_mut() {
            if let Some((dir, e)) = w.sync(&app.watch_targets()).into_iter().next() {
                let name = dir.file_name().map_or_else(
                    || dir.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                app.notify_error(format!("Cannot watch: {e}: {name}"));
            }
        }
        if dirty {
            terminal.draw(|f| crate::ui::ui(f, app))?;
            dirty = false;
        }
        let expiry = app.next_highlight_expiry(SystemTime::now());
        let started = Instant::now();
        if event::poll(poll_timeout(expiry, app.preview.busy()))? {
            match event::read()? {
                Event::Key(key) => {
                    dirty = true;
                    if handle_key(terminal, app, &mut keys, key)?.is_break() {
                        return Ok(());
                    }
                }
                Event::Resize(..) => {
                    app.on_resize();
                    dirty = true;
                }
                _ => {}
            }
        }
        while let Ok(incoming) = ipc_requests.try_recv() {
            dirty = true;
            incoming.run(|request| app.apply_external(request.into_command()));
        }
        while let Ok(fs_event) = fs_events.try_recv() {
            app.handle_fs_event(&fs_event);
            dirty = true;
        }
        if app.preview.poll() {
            dirty = true;
        }
        if expiry.is_some_and(|d| started.elapsed() >= d) {
            dirty = true;
        }
    }
}

/// Handle one key press; `Break` when the app should quit.
fn handle_key<B: Backend<Error = io::Error> + Write>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    keys: &mut KeyState,
    key: KeyEvent,
) -> io::Result<ControlFlow<()>> {
    // A status message stays until the next key press.
    app.message = None;
    if let Some(cmd) = keys.translate(&app.mode, key) {
        if app.apply(cmd).is_break() {
            return Ok(ControlFlow::Break(()));
        }
        if let Some(path) = app.pending_edit.take() {
            // Changes made meanwhile are queued and handled in the loop.
            crate::editor::edit(terminal, app, &path)?;
        }
        if let Some(host) = app.pending_connect.take() {
            crate::remote::connect(terminal, app, &host)?;
        }
        if app.progress.take_drawn() {
            // The progress was written over the status line.
            terminal.clear()?;
        }
    }
    Ok(ControlFlow::Continue(()))
}

/// Turn raw bytes typed before the event loop started into key presses.
///
/// Covers what is plausible right after launch: text (UTF-8), Enter, Tab,
/// Backspace, Esc and the arrow / navigation keys. Modifiers are not kept
/// (the key tables do not use them); other control bytes and unknown escape
/// sequences are dropped rather than guessed at. Esc followed by a key is
/// read as Esc, then that key.
pub fn typeahead_keys(bytes: &[u8]) -> Vec<KeyCode> {
    let mut keys = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        match b {
            0x1b => {
                let intro = bytes.get(i + 1).copied();
                if matches!(intro, Some(b'[') | Some(b'O')) {
                    let start = i + 2;
                    let end = (start..bytes.len())
                        .find(|&j| !(0x20..=0x3f).contains(&bytes[j]))
                        .unwrap_or(bytes.len());
                    if end < bytes.len() {
                        if let Some(code) = csi_key(&bytes[start..end], bytes[end]) {
                            keys.push(code);
                        }
                        i = end + 1;
                        continue;
                    }
                }
                keys.push(KeyCode::Esc);
                i += 1;
            }
            b'\r' | b'\n' => {
                keys.push(KeyCode::Enter);
                i += 1;
            }
            b'\t' => {
                keys.push(KeyCode::Tab);
                i += 1;
            }
            0x7f | 0x08 => {
                keys.push(KeyCode::Backspace);
                i += 1;
            }
            0x00..=0x1f => i += 1,
            _ => {
                let len = match b {
                    0xc0..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf7 => 4,
                    _ => 1,
                };
                let end = (i + len).min(bytes.len());
                if let Some(c) = std::str::from_utf8(&bytes[i..end])
                    .ok()
                    .and_then(|s| s.chars().next())
                {
                    keys.push(KeyCode::Char(c));
                    i = end;
                } else {
                    i += 1;
                }
            }
        }
    }
    keys
}

/// Key for `ESC [ <params> <fin>` / `ESC O <fin>`.
fn csi_key(params: &[u8], fin: u8) -> Option<KeyCode> {
    Some(match (params, fin) {
        (_, b'A') => KeyCode::Up,
        (_, b'B') => KeyCode::Down,
        (_, b'C') => KeyCode::Right,
        (_, b'D') => KeyCode::Left,
        (_, b'H') => KeyCode::Home,
        (_, b'F') => KeyCode::End,
        (_, b'Z') => KeyCode::BackTab,
        (b"1" | b"7", b'~') => KeyCode::Home,
        (b"2", b'~') => KeyCode::Insert,
        (b"3", b'~') => KeyCode::Delete,
        (b"4" | b"8", b'~') => KeyCode::End,
        (b"5", b'~') => KeyCode::PageUp,
        (b"6", b'~') => KeyCode::PageDown,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delete_confirm::DeleteKind;
    use crate::paste::{ConflictChoice, Resolution};
    use crate::text_view::TextDoc;
    use std::path::PathBuf;

    fn ch(c: char) -> KeyCode {
        KeyCode::Char(c)
    }

    /// Translate a key sequence in a fixed mode, collecting the commands.
    fn run(mode: &Mode, keys: &[KeyCode]) -> Vec<Command> {
        let mut st = KeyState::default();
        keys.iter()
            .filter_map(|&k| st.translate(mode, KeyEvent::from(k)))
            .collect()
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    /// Like [`run`], with modifiers.
    fn run_keys(mode: &Mode, keys: &[KeyEvent]) -> Vec<Command> {
        let mut st = KeyState::default();
        keys.iter().filter_map(|&k| st.translate(mode, k)).collect()
    }

    fn search() -> Mode {
        Mode::Search {
            query: String::new(),
        }
    }

    fn rename() -> Mode {
        Mode::Rename {
            original: "a".into(),
            buffer: "a".into(),
        }
    }

    fn confirm() -> Mode {
        Mode::ConfirmDelete {
            items: vec![PathBuf::from("/x")],
            kind: DeleteKind::Normal,
        }
    }

    fn viewer() -> Mode {
        Mode::Viewer {
            doc: TextDoc::plain(String::new(), ""),
            offset: 0,
            at_end: false,
            diff: false,
        }
    }

    fn diff_viewer() -> Mode {
        Mode::Viewer {
            doc: TextDoc::plain(String::new(), ""),
            offset: 0,
            at_end: false,
            diff: true,
        }
    }

    #[test]
    fn filer_keys() {
        let f = Mode::Filer;
        assert_eq!(run(&f, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&f, &[ch('h')]), [Command::MoveLeft]);
        assert_eq!(run(&f, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(
            run(&f, &[ch('X')]),
            [Command::Delete(DeleteKind::Permanent)]
        );
        assert_eq!(run(&f, &[ch('x')]), [Command::Delete(DeleteKind::Normal)]);
        assert_eq!(run(&f, &[ch('p')]), [Command::Paste]);
        assert_eq!(run(&f, &[ch('P')]), [Command::ToggleTextPreview]);
        assert!(run(&viewer(), &[ch('P')]).is_empty());
        assert!(run(&Mode::Preview, &[ch('P')]).is_empty());
        assert_eq!(run(&f, &[ch('Y')]), [Command::CopyAtPaths]);
        assert_eq!(run(&f, &[ch('M')]), [Command::ToggleGitFilter]);
        assert_eq!(run(&f, &[ch('D')]), [Command::Diff]);
        assert_eq!(run(&f, &[ch('e')]), [Command::OpenEditor]);
        assert_eq!(run(&search(), &[ch('e')]), [Command::InsertChar('e')]);
        assert!(run(&viewer(), &[ch('e')]).is_empty());
        assert_eq!(run(&f, &[ch('R')]), [Command::Refresh]);
        assert_eq!(run(&search(), &[ch('R')]), [Command::InsertChar('R')]);
        assert_eq!(
            run(
                &Mode::Visual {
                    anchor: PathBuf::new()
                },
                &[ch('R')]
            ),
            []
        );
        assert_eq!(run(&search(), &[ch('M')]), [Command::InsertChar('M')]);
        assert_eq!(run(&f, &[ch('.')]), [Command::ToggleHidden]);
        assert_eq!(run(&f, &[ch('L')]), [Command::ToggleColumns]);
        assert_eq!(run(&f, &[ch('i')]), [Command::ToggleIgnored]);
        assert_eq!(run(&f, &[ch('n')]), [Command::SearchNext]);
        assert_eq!(run(&f, &[ch('N')]), [Command::SearchPrev]);
        for c in ['.', 'i', 'L', 'n', 'N'] {
            assert_eq!(run(&search(), &[ch(c)]), [Command::InsertChar(c)]);
        }
        assert_eq!(run(&f, &[ch('z')]), []);
        assert_eq!(run(&f, &[KeyCode::Insert]), []);
    }

    #[test]
    fn arrow_and_navigation_keys_in_the_file_list() {
        let f = Mode::Filer;
        for (arrow, letter) in [
            (KeyCode::Down, ch('j')),
            (KeyCode::Up, ch('k')),
            (KeyCode::Left, ch('h')),
            (KeyCode::Right, ch('l')),
        ] {
            assert_eq!(run(&f, &[arrow]), run(&f, &[letter]), "{arrow:?}");
        }
        assert_eq!(run(&f, &[KeyCode::Home]), [Command::GoTop]);
        assert_eq!(run(&f, &[KeyCode::End]), [Command::GoBottom]);
        assert_eq!(
            run(&f, &[KeyCode::PageDown, KeyCode::PageUp]),
            [Command::PageDown(1), Command::PageUp(1)]
        );
        // A count works as with the letters.
        assert_eq!(run(&f, &[ch('3'), KeyCode::Down]), [Command::MoveDown(3)]);
        assert_eq!(run(&f, &[ch('2'), KeyCode::Up]), [Command::MoveUp(2)]);
        assert_eq!(
            run(&f, &[ch('2'), KeyCode::PageDown]),
            [Command::PageDown(2)]
        );
        // Text input keeps its keys: arrows search again / do nothing.
        assert_eq!(run(&search(), &[KeyCode::Down]), [Command::SearchNext]);
        assert_eq!(run(&search(), &[KeyCode::Home]), [Command::SearchNext]);
        assert_eq!(run(&rename(), &[KeyCode::Up, KeyCode::End]), []);
    }

    #[test]
    fn arrow_keys_in_the_lists_viewers_and_preview() {
        let changes = || Mode::Changes {
            items: vec![PathBuf::from("/x")],
            selected: 0,
        };
        for mode in [viewer(), diff_viewer(), Mode::Preview, changes()] {
            assert_eq!(run(&mode, &[KeyCode::Down]), [Command::MoveDown(1)]);
            assert_eq!(run(&mode, &[KeyCode::Up]), [Command::MoveUp(1)]);
            assert_eq!(
                run(&mode, &[ch('4'), KeyCode::Down]),
                [Command::MoveDown(4)]
            );
        }
        for mode in [viewer(), diff_viewer(), Mode::Preview, changes()] {
            assert_eq!(run(&mode, &[KeyCode::Home]), [Command::GoTop]);
            assert_eq!(run(&mode, &[KeyCode::End]), [Command::GoBottom]);
        }
        // The agent changes list pages like the file list (with a count).
        assert_eq!(
            run(&changes(), &[KeyCode::PageDown, KeyCode::PageUp]),
            [Command::PageDown(1), Command::PageUp(1)]
        );
        assert_eq!(
            run(&changes(), &[ch('2'), KeyCode::PageDown]),
            [Command::PageDown(2)]
        );
        // Visual selection extends the range with the arrows too.
        let visual = Mode::Visual {
            anchor: PathBuf::new(),
        };
        assert_eq!(run(&visual, &[KeyCode::Down]), [Command::MoveDown(1)]);
        assert_eq!(run(&visual, &[KeyCode::Up]), [Command::MoveUp(1)]);
        assert!(run(&visual, &[KeyCode::Home, KeyCode::PageDown]).is_empty());
        // Left / right have no meaning there.
        assert!(run(&viewer(), &[KeyCode::Left, KeyCode::Right]).is_empty());
    }

    #[test]
    fn typeahead_decodes_text_and_common_keys() {
        assert_eq!(
            typeahead_keys("jé\r\t\x7f".as_bytes()),
            [
                ch('j'),
                ch('é'),
                KeyCode::Enter,
                KeyCode::Tab,
                KeyCode::Backspace
            ]
        );
        assert_eq!(
            typeahead_keys(b"\x1b[A\x1bOB\x1b[5~\x1b[3~\x1b[Z"),
            [
                KeyCode::Up,
                KeyCode::Down,
                KeyCode::PageUp,
                KeyCode::Delete,
                KeyCode::BackTab
            ]
        );
    }

    #[test]
    fn typeahead_escape_control_and_unknown_bytes() {
        // Lone Esc, and Esc followed by a key.
        assert_eq!(typeahead_keys(b"\x1b"), [KeyCode::Esc]);
        assert_eq!(typeahead_keys(b"\x1bq"), [KeyCode::Esc, ch('q')]);
        // Other control bytes, unknown sequences and broken UTF-8 are dropped.
        assert_eq!(typeahead_keys(b"\x03\x1b[99~\xffk"), [ch('k')]);
        // A truncated sequence keeps its Esc and the rest as text.
        assert_eq!(typeahead_keys(b"\x1b[1"), [KeyCode::Esc, ch('['), ch('1')]);
    }

    #[test]
    fn typeahead_q_quits_like_a_normal_key_press() {
        // The bytes left over after the terminal replies were split off.
        let scan = crate::graphics::split_replies(b"q\x1b[?62;4c\x1b[0n");
        let keys = typeahead_keys(&scan.input);
        assert_eq!(run(&Mode::Filer, &keys), [Command::Quit]);
        let scan = crate::graphics::split_replies(b"\x1b[0nj2");
        assert_eq!(typeahead_keys(&scan.input), [ch('j'), ch('2')]);
    }

    #[test]
    fn poll_timeout_waits_for_the_next_highlight_expiry_at_most_a_tick() {
        assert_eq!(poll_timeout(None, false), TICK);
        assert_eq!(poll_timeout(None, true), LOADING_TICK);
        assert_eq!(
            poll_timeout(Some(Duration::from_millis(50)), false),
            Duration::from_millis(50)
        );
        assert_eq!(poll_timeout(Some(Duration::from_secs(9)), false), TICK);
    }

    #[test]
    fn count_prefix_applies_to_movement_only() {
        let f = Mode::Filer;
        assert_eq!(
            run(&f, &[ch('1'), ch('2'), ch('j')]),
            [Command::MoveDown(12)]
        );
        assert_eq!(
            run(&f, &[ch('3'), ch('k'), ch('k')]),
            [Command::MoveUp(3), Command::MoveUp(1)]
        );
        assert_eq!(run(&f, &[ch('3'), ch('y')]), [Command::Yank]);
        assert_eq!(run(&viewer(), &[ch('4'), ch('j')]), [Command::MoveDown(4)]);
    }

    #[test]
    fn digits_are_not_a_count_outside_filer_and_viewer() {
        let visual = Mode::Visual {
            anchor: PathBuf::new(),
        };
        assert_eq!(run(&visual, &[ch('5'), ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&search(), &[ch('5')]), [Command::InsertChar('5')]);
    }

    #[test]
    fn gg_and_g() {
        let f = Mode::Filer;
        assert_eq!(run(&f, &[ch('g'), ch('g')]), [Command::GoTop]);
        assert_eq!(run(&f, &[ch('G')]), [Command::GoBottom]);
        assert_eq!(run(&f, &[ch('5'), ch('g'), ch('g')]), [Command::GoTop]);
        // Another character key breaks the sequence ...
        assert_eq!(run(&f, &[ch('g'), ch('v'), ch('g')]), [Command::ToggleMark]);
        // ... but non-character keys and digits do not.
        assert_eq!(
            run(&f, &[ch('g'), KeyCode::Insert, ch('g')]),
            [Command::GoTop]
        );
        assert_eq!(run(&f, &[ch('g'), ch('3'), ch('g')]), [Command::GoTop]);
        // g / G are swallowed in dialogs and menus too.
        assert_eq!(run(&confirm(), &[ch('G')]), [Command::GoBottom]);
        assert_eq!(run(&Mode::Sort { selected: 0 }, &[ch('g')]), []);
    }

    #[test]
    fn q_quits_except_in_text_input_and_dialogs() {
        for mode in [
            Mode::Filer,
            Mode::Visual {
                anchor: PathBuf::new(),
            },
            Mode::Sort { selected: 0 },
        ] {
            assert_eq!(run(&mode, &[ch('q')]), [Command::Quit]);
        }
        // The full-screen viewer and preview go back to the file list.
        for mode in [viewer(), diff_viewer(), Mode::Preview] {
            assert_eq!(run(&mode, &[ch('q')]), [Command::Back]);
        }
        // A count before 'q' is dropped.
        assert_eq!(run(&viewer(), &[ch('3'), ch('q')]), [Command::Back]);
        assert_eq!(run(&search(), &[ch('q')]), [Command::InsertChar('q')]);
        assert_eq!(run(&rename(), &[ch('q')]), [Command::InsertChar('q')]);
        assert_eq!(run(&confirm(), &[ch('q')]), [Command::Back]);
    }

    #[test]
    fn text_input_keys() {
        let s = search();
        assert_eq!(
            run(&s, &[ch('g'), ch('G')]),
            [Command::InsertChar('g'), Command::InsertChar('G')]
        );
        assert_eq!(run(&s, &[KeyCode::Backspace]), [Command::DeleteChar]);
        assert_eq!(run(&s, &[KeyCode::Enter]), [Command::SearchConfirm]);
        assert_eq!(run(&s, &[KeyCode::Esc]), [Command::Back]);
        assert_eq!(run(&s, &[KeyCode::Left]), [Command::SearchNext]);

        let r = rename();
        assert_eq!(run(&r, &[KeyCode::Enter]), [Command::RenameCommit]);
        assert_eq!(run(&r, &[KeyCode::Esc]), [Command::Back]);
        assert_eq!(run(&r, &[KeyCode::Left]), []);
    }

    #[test]
    fn visual_swallows_other_keys() {
        let v = Mode::Visual {
            anchor: PathBuf::new(),
        };
        assert_eq!(run(&v, &[ch('x'), KeyCode::Enter, ch('y')]), []);
        assert_eq!(run(&v, &[ch('V')]), [Command::Back]);
        assert_eq!(run(&v, &[KeyCode::Esc]), [Command::Back]);
    }

    #[test]
    fn viewer_preview_and_sort_keys() {
        assert_eq!(run(&viewer(), &[KeyCode::Enter]), [Command::Back]);
        assert_eq!(run(&viewer(), &[KeyCode::Esc]), [Command::Back]);
        assert_eq!(run(&Mode::Preview, &[KeyCode::Esc]), [Command::Back]);
        assert_eq!(run(&Mode::Preview, &[ch('o')]), [Command::OpenExternal]);
        assert_eq!(run(&Mode::Preview, &[KeyCode::Enter]), [Command::Back]);
        assert_eq!(run(&Mode::Preview, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&Mode::Preview, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(
            run(&Mode::Preview, &[ch('1'), ch('2'), ch('j')]),
            [Command::MoveDown(12)]
        );
        assert_eq!(
            run(&Mode::Preview, &[ch('3'), ch('k')]),
            [Command::MoveUp(3)]
        );
        let s = Mode::Sort { selected: 0 };
        assert_eq!(run(&s, &[KeyCode::Down]), [Command::MoveDown(1)]);
        assert_eq!(run(&s, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&s, &[KeyCode::Enter]), [Command::SortConfirm]);
        assert_eq!(run(&s, &[ch('r')]), [Command::SortReverse]);
    }

    #[test]
    fn send_target_keys() {
        let t = Mode::SendTarget {
            targets: vec![],
            selected: 0,
            paths: vec![],
            back: Box::new(Mode::Filer),
        };
        assert_eq!(run(&t, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&t, &[KeyCode::Down]), [Command::MoveDown(1)]);
        assert_eq!(run(&t, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&t, &[KeyCode::Up]), [Command::MoveUp(1)]);
        assert_eq!(run(&t, &[KeyCode::Enter]), [Command::SendConfirm]);
        assert_eq!(run(&t, &[KeyCode::Esc]), [Command::Back]);
        // 'q' cancels instead of quitting kura.
        assert_eq!(run(&t, &[ch('q')]), [Command::Back]);
        // Filer keys do nothing in the dialog.
        assert_eq!(run(&t, &[ch('Y'), ch('x')]), []);
    }

    #[test]
    fn dialogs_use_their_own_key_functions() {
        let c = confirm();
        assert_eq!(run(&c, &[ch('y')]), [Command::ConfirmDelete]);
        assert_eq!(run(&c, &[KeyCode::Enter]), [Command::Back]);
        assert_eq!(run(&c, &[ch('j')]), []);

        let p = Mode::PasteConflict {
            pending: crate::paste::PendingPaste {
                planner: crate::paste::Planner::new(vec![], PathBuf::from("/")),
                failures: vec![],
                src_fs: std::sync::Arc::new(crate::vfs::LocalFs),
                dst_fs: std::sync::Arc::new(crate::vfs::LocalFs),
                same_fs: true,
                ssh: false,
                transfer: crate::paste::Transfer::Paste,
            },
        };
        assert_eq!(run(&p, &[ch('q')]), []);
        assert_eq!(
            run(&p, &[ch('O')]),
            [Command::ResolvePaste(ConflictChoice::Resolve(
                Resolution::Overwrite,
                true
            ))]
        );
        assert_eq!(
            run(&p, &[KeyCode::Esc]),
            [Command::ResolvePaste(ConflictChoice::Cancel)]
        );
    }

    #[test]
    fn diff_viewer_keys() {
        let d = diff_viewer();
        for key in [ch('q'), KeyCode::Esc, KeyCode::Enter] {
            assert_eq!(run(&d, &[key]), [Command::Back]);
        }
        assert_eq!(run(&d, &[ch('4'), ch('j')]), [Command::MoveDown(4)]);
        assert_eq!(run(&d, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&d, &[ch('g'), ch('g')]), [Command::GoTop]);
        assert_eq!(run(&d, &[ch('G')]), [Command::GoBottom]);
        assert_eq!(run(&d, &[ch('D')]), []);
        // The plain text viewer keeps its keys ('q' and Esc go back there too).
        for key in [ch('q'), KeyCode::Esc, KeyCode::Enter] {
            assert_eq!(run(&viewer(), &[key]), [Command::Back]);
        }
    }

    #[test]
    fn viewer_page_keys() {
        for mode in [viewer(), diff_viewer()] {
            assert_eq!(
                run(&mode, &[KeyCode::PageDown, KeyCode::PageUp]),
                [Command::PageDown(1), Command::PageUp(1)]
            );
            assert_eq!(
                run_keys(&mode, &[ctrl('f'), ctrl('b'), ctrl('d'), ctrl('u')]),
                [
                    Command::PageDown(1),
                    Command::PageUp(1),
                    Command::HalfPageDown(1),
                    Command::HalfPageUp(1),
                ]
            );
            // Without Ctrl the letters do nothing.
            assert!(run(&mode, &[ch('f'), ch('b'), ch('d'), ch('u')]).is_empty());
        }
        // A count scrolls that many pages.
        assert_eq!(
            run_keys(&viewer(), &[KeyEvent::from(ch('3')), ctrl('d')]),
            [Command::HalfPageDown(3)]
        );
        assert_eq!(
            run(&viewer(), &[ch('2'), KeyCode::PageDown]),
            [Command::PageDown(2)]
        );
        // The preview turns document pages with the page keys (see
        // `preview_page_keys`) but has no Ctrl keys; neither has the file
        // list (see `arrow_and_navigation_keys_in_the_file_list`).
        for mode in [Mode::Filer, Mode::Preview] {
            assert!(run_keys(&mode, &[ctrl('f'), ctrl('b'), ctrl('d'), ctrl('u')]).is_empty());
        }
        // Other Ctrl keys still act as the plain key.
        assert_eq!(run_keys(&viewer(), &[ctrl('j')]), [Command::MoveDown(1)]);
    }

    #[test]
    fn preview_page_keys() {
        let p = Mode::Preview;
        assert_eq!(run(&p, &[KeyCode::PageDown]), [Command::PageDown(1)]);
        assert_eq!(run(&p, &[ch(']')]), [Command::PageDown(1)]);
        assert_eq!(run(&p, &[KeyCode::PageUp]), [Command::PageUp(1)]);
        assert_eq!(run(&p, &[ch('[')]), [Command::PageUp(1)]);
        // A count turns that many pages.
        assert_eq!(run(&p, &[ch('3'), ch(']')]), [Command::PageDown(3)]);
        assert_eq!(run(&p, &[ch('2'), KeyCode::PageUp]), [Command::PageUp(2)]);
        // `j` / `k` still step between files.
        assert_eq!(run(&p, &[ch('j')]), [Command::MoveDown(1)]);
        // `[` / `]` mean nothing in the file list.
        assert!(run(&Mode::Filer, &[ch(']'), ch('[')]).is_empty());
    }

    #[test]
    fn markdown_is_m_in_the_viewer_and_t_in_the_file_list() {
        assert_eq!(run(&viewer(), &[ch('m')]), [Command::ToggleMarkdown]);
        assert_eq!(run(&Mode::Filer, &[ch('T')]), [Command::ToggleMarkdown]);
        // `M` stays the git filter; diffs and Visual mode ignore `m`.
        assert_eq!(run(&Mode::Filer, &[ch('M')]), [Command::ToggleGitFilter]);
        assert!(run(&diff_viewer(), &[ch('m')]).is_empty());
        let visual = Mode::Visual {
            anchor: PathBuf::from("/x"),
        };
        assert!(run(&visual, &[ch('m')]).is_empty());
        assert!(run(&visual, &[ch('c')]).is_empty());
    }

    #[test]
    fn c_m_f5_f6_send_to_the_other_pane() {
        let f = Mode::Filer;
        assert_eq!(run(&f, &[ch('c')]), [Command::CopyToOther]);
        assert_eq!(run(&f, &[KeyCode::F(5)]), [Command::CopyToOther]);
        assert_eq!(run(&f, &[ch('m')]), [Command::MoveToOther]);
        assert_eq!(run(&f, &[KeyCode::F(6)]), [Command::MoveToOther]);
        // Not in the viewers.
        assert!(run(&viewer(), &[ch('c'), KeyCode::F(5), KeyCode::F(6)]).is_empty());
        assert!(run(&diff_viewer(), &[ch('m')]).is_empty());
    }

    #[test]
    fn angle_brackets_sync_the_panes_from_the_file_list() {
        let f = Mode::Filer;
        assert_eq!(run(&f, &[ch('<')]), [Command::SyncFromOther]);
        assert_eq!(run(&f, &[ch('>')]), [Command::SyncToOther]);
        // Typed with Shift on most keyboards.
        let shifted = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT);
        assert_eq!(
            run_keys(&f, &[shifted('<'), shifted('>')]),
            [Command::SyncFromOther, Command::SyncToOther]
        );
        // Not in the viewers or the lists.
        assert!(run(&viewer(), &[ch('<'), ch('>')]).is_empty());
        let visual = Mode::Visual {
            anchor: PathBuf::from("/x"),
        };
        assert!(run(&visual, &[ch('<'), ch('>')]).is_empty());
    }

    #[test]
    fn agent_changes_keys() {
        let changes = Mode::Changes {
            items: vec![PathBuf::from("/x")],
            selected: 0,
        };
        assert_eq!(run(&Mode::Filer, &[ch('A')]), [Command::ToggleAgentChanges]);
        assert_eq!(run(&changes, &[ch('A')]), [Command::ToggleAgentChanges]);
        assert_eq!(run(&changes, &[KeyCode::Esc]), [Command::Back]);
        assert_eq!(run(&changes, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(run(&changes, &[ch('e')]), [Command::OpenEditor]);
        assert_eq!(run(&changes, &[ch('Y')]), [Command::CopyAtPaths]);
        assert_eq!(run(&changes, &[ch('R')]), [Command::Refresh]);
        assert_eq!(run(&changes, &[ch('3'), ch('j')]), [Command::MoveDown(3)]);
        assert_eq!(run(&changes, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&changes, &[ch('g'), ch('g')]), [Command::GoTop]);
        assert_eq!(run(&changes, &[ch('G')]), [Command::GoBottom]);
        assert_eq!(run(&changes, &[ch('q')]), [Command::Back]);
        // File-list operations do not apply to the list.
        assert!(run(&changes, &[ch('x')]).is_empty());
        assert!(run(&changes, &[ch('p')]).is_empty());
        assert_eq!(run(&search(), &[ch('A')]), [Command::InsertChar('A')]);
    }

    #[test]
    fn worktree_keys() {
        let list = Mode::Worktrees {
            items: Vec::new(),
            selected: 0,
        };
        assert_eq!(run(&Mode::Filer, &[ch('W')]), [Command::ToggleWorktrees]);
        assert_eq!(run(&list, &[ch('W')]), [Command::ToggleWorktrees]);
        assert_eq!(run(&list, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(run(&list, &[ch('R')]), [Command::Refresh]);
        assert_eq!(run(&list, &[ch('2'), ch('j')]), [Command::MoveDown(2)]);
        assert_eq!(run(&list, &[KeyCode::Down]), [Command::MoveDown(1)]);
        assert_eq!(run(&list, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&list, &[KeyCode::Up]), [Command::MoveUp(1)]);
        assert_eq!(run(&list, &[ch('g'), ch('g')]), [Command::GoTop]);
        assert_eq!(run(&list, &[ch('G')]), [Command::GoBottom]);
        // q and Esc close the list instead of quitting kura.
        assert_eq!(run(&list, &[ch('q')]), [Command::Back]);
        assert_eq!(run(&list, &[KeyCode::Esc]), [Command::Back]);
        // File-list operations do not apply to the list.
        assert!(run(&list, &[ch('x')]).is_empty());
        assert!(run(&list, &[ch('A')]).is_empty());
        assert!(run(&list, &[ch('e')]).is_empty());
        assert_eq!(run(&search(), &[ch('W')]), [Command::InsertChar('W')]);
    }

    #[test]
    fn history_keys_in_the_file_list() {
        let f = Mode::Filer;
        assert_eq!(run_keys(&f, &[ctrl('o')]), [Command::HistoryBack(1)]);
        // Ctrl-i is Tab in a terminal; both go forward.
        assert_eq!(run(&f, &[KeyCode::Tab]), [Command::HistoryForward(1)]);
        assert_eq!(run_keys(&f, &[ctrl('i')]), [Command::HistoryForward(1)]);
        // A count goes that many directories.
        assert_eq!(
            run_keys(&f, &[KeyEvent::from(ch('3')), ctrl('o')]),
            [Command::HistoryBack(3)]
        );
        assert_eq!(
            run(&f, &[ch('2'), KeyCode::Tab]),
            [Command::HistoryForward(2)]
        );
        // Ctrl-o breaks a pending `g`.
        assert_eq!(
            run_keys(
                &f,
                &[KeyEvent::from(ch('g')), ctrl('o'), KeyEvent::from(ch('g'))]
            ),
            [Command::HistoryBack(1)]
        );
        // Plain `o` / `i` keep their meaning.
        assert_eq!(run(&f, &[ch('o')]), [Command::OpenExternal]);
        assert_eq!(run(&f, &[ch('i')]), [Command::ToggleIgnored]);
    }

    #[test]
    fn history_keys_only_work_in_the_file_list() {
        // Typed as text while typing a name or a search.
        let make_dir = Mode::MakeDir {
            buffer: String::new(),
        };
        for mode in [search(), rename(), make_dir] {
            assert_eq!(run_keys(&mode, &[ctrl('o')]), [Command::InsertChar('o')]);
        }
        // The viewer and the preview keep `o` as before.
        assert!(run_keys(&viewer(), &[ctrl('o')]).is_empty());
        assert_eq!(
            run_keys(&Mode::Preview, &[ctrl('o')]),
            [Command::OpenExternal]
        );
        let visual = Mode::Visual {
            anchor: PathBuf::new(),
        };
        assert!(run_keys(&visual, &[ctrl('o')]).is_empty());
        assert!(run(&visual, &[KeyCode::Tab]).is_empty());
        assert!(run(&viewer(), &[KeyCode::Tab]).is_empty());
    }

    #[test]
    fn history_list_keys() {
        let list = Mode::Dirs {
            kind: crate::history::DirListKind::History,
            items: Vec::new(),
            selected: 0,
        };
        assert_eq!(run(&Mode::Filer, &[ch('H')]), [Command::ToggleHistory]);
        assert_eq!(run(&list, &[ch('H')]), [Command::ToggleHistory]);
        assert_eq!(run(&list, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(run(&list, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&list, &[ch('2'), ch('j')]), [Command::MoveDown(2)]);
        assert_eq!(run(&list, &[KeyCode::Down]), [Command::MoveDown(1)]);
        assert_eq!(run(&list, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&list, &[KeyCode::Up]), [Command::MoveUp(1)]);
        assert_eq!(run(&list, &[ch('g'), ch('g')]), [Command::GoTop]);
        assert_eq!(run(&list, &[ch('G')]), [Command::GoBottom]);
        assert_eq!(run(&list, &[KeyCode::Home]), [Command::GoTop]);
        assert_eq!(run(&list, &[KeyCode::End]), [Command::GoBottom]);
        // q and Esc close the list instead of quitting kura.
        assert_eq!(run(&list, &[ch('q')]), [Command::Back]);
        assert_eq!(run(&list, &[KeyCode::Esc]), [Command::Back]);
        // File-list operations and the history keys do not apply.
        assert!(run(&list, &[ch('x')]).is_empty());
        assert!(run(&list, &[KeyCode::Tab]).is_empty());
        assert!(run_keys(&list, &[ctrl('o')]).is_empty());
        assert_eq!(run(&search(), &[ch('H')]), [Command::InsertChar('H')]);
        // Keys of the bookmark list do not apply either.
        assert!(run(&list, &[ch('d')]).is_empty());
        assert!(run(&list, &[ch('B')]).is_empty());
    }

    #[test]
    fn bookmark_keys() {
        let list = Mode::Dirs {
            kind: crate::history::DirListKind::Bookmarks,
            items: Vec::new(),
            selected: 0,
        };
        assert_eq!(run(&Mode::Filer, &[ch('b')]), [Command::ToggleBookmark]);
        assert_eq!(run(&Mode::Filer, &[ch('B')]), [Command::ToggleBookmarks]);
        assert_eq!(run(&list, &[ch('B')]), [Command::ToggleBookmarks]);
        assert_eq!(run(&list, &[ch('d')]), [Command::RemoveBookmark]);
        assert_eq!(run(&list, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(run(&list, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&list, &[ch('2'), ch('k')]), [Command::MoveUp(2)]);
        assert_eq!(run(&list, &[ch('g'), ch('g')]), [Command::GoTop]);
        assert_eq!(run(&list, &[ch('G')]), [Command::GoBottom]);
        assert_eq!(run(&list, &[ch('q')]), [Command::Back]);
        assert_eq!(run(&list, &[KeyCode::Esc]), [Command::Back]);
        // The history and file-list keys do not apply.
        assert!(run(&list, &[ch('H')]).is_empty());
        assert!(run(&list, &[ch('b')]).is_empty());
        assert!(run(&list, &[ch('x')]).is_empty());
        assert!(run_keys(&list, &[ctrl('d'), ctrl('b')]).is_empty());
        assert_eq!(run(&search(), &[ch('b')]), [Command::InsertChar('b')]);
    }

    #[test]
    fn host_list_keys() {
        let list = Mode::Hosts {
            items: Vec::new(),
            selected: 0,
        };
        assert_eq!(run(&Mode::Filer, &[ch('S')]), [Command::ToggleHosts]);
        assert_eq!(run(&list, &[ch('S')]), [Command::ToggleHosts]);
        assert_eq!(run(&list, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(run(&list, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&list, &[KeyCode::Down]), [Command::MoveDown(1)]);
        assert_eq!(run(&list, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&list, &[KeyCode::Home]), [Command::GoTop]);
        assert_eq!(run(&list, &[KeyCode::End]), [Command::GoBottom]);
        assert_eq!(run(&list, &[ch('q')]), [Command::Back]);
        assert_eq!(run(&list, &[KeyCode::Esc]), [Command::Back]);
        assert!(run(&list, &[ch('x')]).is_empty());
        assert!(run(&list, &[ch('F')]).is_empty());
    }

    #[test]
    fn new_folder_keys() {
        assert_eq!(run(&Mode::Filer, &[ch('F')]), [Command::MakeDirStart]);
        let prompt = Mode::MakeDir {
            buffer: String::new(),
        };
        // Every character is typed, including q, g and G.
        assert_eq!(
            run(&prompt, &[ch('q'), ch('g'), ch('G')]),
            [
                Command::InsertChar('q'),
                Command::InsertChar('g'),
                Command::InsertChar('G')
            ]
        );
        assert_eq!(run(&prompt, &[KeyCode::Backspace]), [Command::DeleteChar]);
        assert_eq!(run(&prompt, &[KeyCode::Enter]), [Command::MakeDirCommit]);
        assert_eq!(run(&prompt, &[KeyCode::Esc]), [Command::Back]);
    }
}
