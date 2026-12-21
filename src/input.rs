//! Key input: turns key presses into [`Command`]s.
//!
//! All key bindings live in this file: the per-mode tables below plus the
//! few keys that need special handling in [`KeyState::translate`] (count
//! prefix, `gg` / `G`, `q`, text input, dialogs, `Ctrl` in the viewer).

use crate::i18n::tt;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::{backend::Backend, Terminal};
use std::ops::ControlFlow;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};
use std::{io, io::Write};

use crate::annotate::Dir;
use crate::app::App;
use crate::command::Command;
use crate::compare::CompareBy;
use crate::copy_names::CopyAs;
use crate::delete_confirm::{confirm_key, ConfirmAction, DeleteKind};
use crate::drop::{route_paste, DropChoice, PasteUse};
use crate::history::DirListKind;
use crate::ipc;
use crate::keymap::{Key, KeyMode, Keymap};
use crate::mode::{AnnotateStep, Mode};
use crate::mouse::MouseState;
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
    (KeyCode::Char('w'), Command::PlayVideo),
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
    (KeyCode::Char('C'), Command::CopyFiles),
    (KeyCode::Char('t'), Command::CopyNames),
    (KeyCode::Char('x'), Command::Delete(DeleteKind::Normal)),
    (KeyCode::Char('X'), Command::Delete(DeleteKind::Permanent)),
    (KeyCode::Char('r'), Command::RenameStart),
    (KeyCode::Char('E'), Command::BulkRename),
    (KeyCode::Char('/'), Command::SearchStart),
    (KeyCode::Char('s'), Command::SortMenu),
    (KeyCode::Char('M'), Command::ToggleGitFilter),
    (KeyCode::Char('.'), Command::ToggleHidden),
    (KeyCode::Char('i'), Command::ToggleIgnored),
    (KeyCode::Char('L'), Command::ToggleColumns),
    (KeyCode::Char('I'), Command::CountSizes),
    (KeyCode::Char('n'), Command::SearchNext),
    (KeyCode::Char('N'), Command::SearchPrev),
    (KeyCode::Char('D'), Command::Diff),
    (KeyCode::Char('R'), Command::Refresh),
    (KeyCode::Char('A'), Command::ToggleAgentChanges),
    (KeyCode::Char('W'), Command::ToggleWorktrees),
    (KeyCode::Char('S'), Command::ToggleHosts),
    (KeyCode::Char('F'), Command::MakeDirStart),
    (KeyCode::Char('u'), Command::Undo),
    (KeyCode::Char('H'), Command::ToggleHistory),
    (KeyCode::Char('b'), Command::ToggleBookmark),
    (KeyCode::Char('B'), Command::ToggleBookmarks),
    (KeyCode::Char('z'), Command::Zoxide),
    (KeyCode::Char('f'), Command::Find),
    (KeyCode::Char(':'), Command::CommandMenu),
    (KeyCode::Char('+'), Command::MarkPattern),
    (KeyCode::Char('-'), Command::UnmarkPattern),
    (KeyCode::Char('*'), Command::InvertMarks),
    (KeyCode::Char('|'), Command::Mask),
    (KeyCode::Char('='), Command::CompareDirs),
    (KeyCode::Char('{'), Command::NarrowPane),
    (KeyCode::Char('}'), Command::WidenPane),
    (KeyCode::Char('_'), Command::EqualPanes),
    // `Ctrl-i` arrives as `Tab` in a terminal.
    (KeyCode::Tab, Command::HistoryForward(1)),
    (KeyCode::Char('?'), Command::Help),
    (KeyCode::Esc, Command::CancelTask),
];

/// `Ctrl` + key in the file list. Other keys with `Ctrl` act as typed
/// without it.
const FILER_CTRL_KEYS: Bindings = &[
    (KeyCode::Char('o'), Command::HistoryBack(1)),
    (KeyCode::Char('i'), Command::HistoryForward(1)),
    (KeyCode::Char('r'), Command::ReloadConfig),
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
    (KeyCode::Tab, Command::ToggleMyChanges),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
    (KeyCode::Char('?'), Command::Help),
];

/// What the user did (`Tab` in the agent changes list).
const MY_CHANGES_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::PageDown, Command::PageDown(1)),
    (KeyCode::PageUp, Command::PageUp(1)),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Char('R'), Command::Refresh),
    (KeyCode::Char('p'), Command::TogglePrivate),
    (KeyCode::Tab, Command::ToggleMyChanges),
    (KeyCode::Char('A'), Command::ToggleAgentChanges),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
    (KeyCode::Char('?'), Command::Help),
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
    (KeyCode::Char('?'), Command::Help),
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
    (KeyCode::Char('?'), Command::Help),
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
    (KeyCode::Char('?'), Command::Help),
];

/// Folder history list (`H`).
const HISTORY_KEYS: Bindings = &[(KeyCode::Char('H'), Command::ToggleHistory)];

/// Bookmark list (`B`).
const BOOKMARK_KEYS: Bindings = &[
    (KeyCode::Char('B'), Command::ToggleBookmarks),
    (KeyCode::Char('d'), Command::RemoveBookmark),
];

/// External command menu (`:`).
const COMMANDS_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Char(':'), Command::CommandMenu),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
    (KeyCode::Char('?'), Command::Help),
];

/// The menu of how to compare the two folders (`=`).
const COMPARE_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Char('n'), Command::Compare(CompareBy::Name)),
    (KeyCode::Char('t'), Command::Compare(CompareBy::Time)),
    (KeyCode::Char('s'), Command::Compare(CompareBy::Size)),
    (KeyCode::Char('c'), Command::Compare(CompareBy::Contents)),
    (KeyCode::Char('='), Command::CompareDirs),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
    (KeyCode::Char('?'), Command::Help),
];

/// Visual (range) selection.
const VISUAL_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Char('V'), Command::Back),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('?'), Command::Help),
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
    (KeyCode::Char('?'), Command::Help),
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
    (KeyCode::Char('?'), Command::Help),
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
    (KeyCode::Char('w'), Command::PlayVideo),
    (KeyCode::Char('a'), Command::Annotate),
    (KeyCode::Char('f'), Command::ToggleFullscreen),
    // An HTML file: its text instead of the image.
    (KeyCode::Char('T'), Command::ToggleMarkdown),
    (KeyCode::Char('r'), Command::RotateRight),
    (KeyCode::Char('R'), Command::RotateLeft),
    // Zoom (#227). `+` is Shift-`;` on a JIS keyboard: the key code is
    // the character, whatever the modifiers.
    (KeyCode::Char('+'), Command::ZoomIn),
    (KeyCode::Char('-'), Command::ZoomOut),
    (KeyCode::Char('='), Command::ZoomReset),
    (KeyCode::Char('H'), Command::PanLeft),
    (KeyCode::Char('J'), Command::PanDown),
    (KeyCode::Char('K'), Command::PanUp),
    (KeyCode::Char('L'), Command::PanRight),
    (KeyCode::Char('{'), Command::NarrowPane),
    (KeyCode::Char('}'), Command::WidenPane),
    (KeyCode::Char('_'), Command::EqualPanes),
    (KeyCode::Char('?'), Command::Help),
];

/// The red pen on the preview (`a`), while placing frames. Its keys
/// cannot be changed.
const ANNOTATE_KEYS: Bindings = &[
    (KeyCode::Char('h'), Command::MoveLeft),
    (KeyCode::Left, Command::MoveLeft),
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Char('l'), Command::MoveRight),
    (KeyCode::Right, Command::MoveRight),
    (KeyCode::Char('H'), Command::ResizeFrame(Dir::Left)),
    (KeyCode::Char('J'), Command::ResizeFrame(Dir::Down)),
    (KeyCode::Char('K'), Command::ResizeFrame(Dir::Up)),
    (KeyCode::Char('L'), Command::ResizeFrame(Dir::Right)),
    (KeyCode::Char('o'), Command::ToggleShape),
    (KeyCode::Enter, Command::AnnotateConfirm),
    (KeyCode::Char('s'), Command::AnnotateSave),
    (KeyCode::Char('u'), Command::Undo),
    (KeyCode::Char('U'), Command::AnnotateClear),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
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
    (KeyCode::Char('?'), Command::Help),
];

/// The drop menu ([`Mode::Drop`]). Its keys cannot be changed.
const DROP_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Char('c'), Command::DropChoose(DropChoice::Copy)),
    (KeyCode::Char('m'), Command::DropChoose(DropChoice::Move)),
    (KeyCode::Char('o'), Command::DropChoose(DropChoice::Reveal)),
    (
        KeyCode::Char('h'),
        Command::DropInto(crate::mode::PaneType::Left),
    ),
    (
        KeyCode::Left,
        Command::DropInto(crate::mode::PaneType::Left),
    ),
    (
        KeyCode::Char('l'),
        Command::DropInto(crate::mode::PaneType::Right),
    ),
    (
        KeyCode::Right,
        Command::DropInto(crate::mode::PaneType::Right),
    ),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
];

/// The menu of what to copy as text (`t`, [`Mode::CopyNames`]). Its keys
/// cannot be changed.
const COPY_NAMES_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Enter, Command::Open),
    (KeyCode::Char('n'), Command::CopyNamesAs(CopyAs::Name)),
    (KeyCode::Char('r'), Command::CopyNamesAs(CopyAs::Relative)),
    (KeyCode::Char('f'), Command::CopyNamesAs(CopyAs::Full)),
    (KeyCode::Esc, Command::Back),
    (KeyCode::Char('q'), Command::Back),
];

/// Key help (`?`). Its keys cannot be changed.
const HELP_KEYS: Bindings = &[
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
    (KeyCode::Char('?'), Command::Back),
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

/// The approval screen of a plan from an AI ([`crate::plan`]). While it
/// runs, `n` / `q` / `Esc` stop it.
const PLAN_KEYS: Bindings = &[
    (KeyCode::Char('j'), Command::MoveDown(1)),
    (KeyCode::Down, Command::MoveDown(1)),
    (KeyCode::Char('k'), Command::MoveUp(1)),
    (KeyCode::Up, Command::MoveUp(1)),
    (KeyCode::Home, Command::GoTop),
    (KeyCode::End, Command::GoBottom),
    (KeyCode::PageDown, Command::PageDown(1)),
    (KeyCode::PageUp, Command::PageUp(1)),
    (KeyCode::Char(' '), Command::ToggleMark),
    (KeyCode::Char('y'), Command::ConfirmPlan),
    (KeyCode::Enter, Command::ConfirmPlan),
    (KeyCode::Char('n'), Command::Back),
    (KeyCode::Char('q'), Command::Back),
    (KeyCode::Esc, Command::Back),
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
        Mode::MyChanges { .. } => lookup(MY_CHANGES_KEYS, code),
        Mode::Worktrees { .. } => lookup(WORKTREE_KEYS, code),
        Mode::Hosts { .. } => lookup(HOSTS_KEYS, code),
        Mode::Dirs {
            kind: DirListKind::Zoxide,
            ..
        } => zoxide_key(code, false),
        Mode::Dirs {
            kind: DirListKind::Find,
            ..
        } => find_key(code, false),
        Mode::Dirs { kind, .. } => {
            let own = match kind {
                DirListKind::History => HISTORY_KEYS,
                DirListKind::Bookmarks => BOOKMARK_KEYS,
                // Handled above.
                DirListKind::Zoxide | DirListKind::Find => &[],
            };
            lookup(own, code).or_else(|| lookup(DIRS_KEYS, code))
        }
        Mode::Sort { .. } => lookup(SORT_KEYS, code),
        Mode::Commands { .. } => lookup(COMMANDS_KEYS, code),
        Mode::Compare { .. } => lookup(COMPARE_KEYS, code),
        Mode::SendTarget { .. } => lookup(SEND_TARGET_KEYS, code),
        Mode::Drop { .. } => lookup(DROP_KEYS, code),
        Mode::CopyNames { .. } => lookup(COPY_NAMES_KEYS, code),
        Mode::Help { .. } => lookup(HELP_KEYS, code),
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
        Mode::Pattern { .. } => match code {
            KeyCode::Char(c) => Some(Command::InsertChar(c)),
            KeyCode::Backspace => Some(Command::DeleteChar),
            KeyCode::Enter => Some(Command::PatternCommit),
            KeyCode::Esc => Some(Command::Back),
            _ => None,
        },
        Mode::ConfirmDelete { .. } => match confirm_key(code) {
            ConfirmAction::Delete => Some(Command::ConfirmDelete),
            ConfirmAction::Cancel => Some(Command::Back),
            ConfirmAction::Ignore => None,
        },
        Mode::PasteConflict { .. } => conflict_choice(code).map(Command::ResolvePaste),
        // Only `y` goes on; any other key cancels.
        Mode::ConfirmTransfer { .. } => Some(match code {
            KeyCode::Char('y' | 'Y') => Command::ConfirmTransfer,
            _ => Command::Back,
        }),
        Mode::ConfirmQuit { .. } => Some(match code {
            KeyCode::Char('y' | 'Y') => Command::ConfirmQuit,
            _ => Command::Back,
        }),
        // Only `y` uses the new config; any other key keeps the current one.
        Mode::ConfirmReload { .. } => Some(match code {
            KeyCode::Char('y' | 'Y') => Command::ConfirmReload,
            _ => Command::Back,
        }),
        // Only `y` undoes; any other key keeps it.
        Mode::ConfirmUndo { .. } => Some(match code {
            KeyCode::Char('y' | 'Y') => Command::ConfirmUndo,
            _ => Command::Back,
        }),
        // Only `y` renames; any other key cancels.
        Mode::ConfirmBulkRename { .. } => Some(match code {
            KeyCode::Char('y' | 'Y') => Command::ConfirmBulkRename,
            _ => Command::Back,
        }),
        // Only `y` opens the editor; any other key declines.
        Mode::AskEdit => Some(match code {
            KeyCode::Char('y' | 'Y') => Command::ConfirmAskEdit,
            _ => Command::Back,
        }),
        Mode::Plan => lookup(PLAN_KEYS, code),
        Mode::Annotate { step } => match step {
            AnnotateStep::Draw => lookup(ANNOTATE_KEYS, code),
            AnnotateStep::Note { .. } => match code {
                KeyCode::Char(c) => Some(Command::InsertChar(c)),
                KeyCode::Backspace => Some(Command::DeleteChar),
                KeyCode::Enter => Some(Command::AnnotateConfirm),
                KeyCode::Esc => Some(Command::Back),
                _ => None,
            },
            // Only `y` throws the marks away; any other key keeps them.
            AnnotateStep::Discard => Some(match code {
                KeyCode::Char('y' | 'Y') => Command::DiscardAnnotation,
                _ => Command::Back,
            }),
        },
    }
}

/// The zoxide list (`z`): characters narrow it down (so `j` / `k`, `q`,
/// digits and `g` are typed), the arrows and `Ctrl-n` / `Ctrl-p` move.
/// Other keys with `Ctrl` do nothing. Its keys cannot be changed.
fn zoxide_key(code: KeyCode, ctrl: bool) -> Option<Command> {
    if ctrl {
        return match code {
            KeyCode::Char('n') => Some(Command::MoveDown(1)),
            KeyCode::Char('p') => Some(Command::MoveUp(1)),
            _ => None,
        };
    }
    match code {
        KeyCode::Char(c) => Some(Command::InsertChar(c)),
        KeyCode::Backspace => Some(Command::DeleteChar),
        KeyCode::Down => Some(Command::MoveDown(1)),
        KeyCode::Up => Some(Command::MoveUp(1)),
        KeyCode::Home => Some(Command::GoTop),
        KeyCode::End => Some(Command::GoBottom),
        KeyCode::Enter => Some(Command::Open),
        KeyCode::Esc => Some(Command::Back),
        _ => None,
    }
}

/// The list of `f`: the keys of the zoxide list, and `Ctrl-r` to search
/// again. They cannot be changed either.
fn find_key(code: KeyCode, ctrl: bool) -> Option<Command> {
    match code {
        KeyCode::Char('r') if ctrl => Some(Command::Refresh),
        _ => zoxide_key(code, ctrl),
    }
}

/// The default keys of a mode that can be changed, as
/// [`KeyState::translate`] reads them without a config: its table, its
/// `Ctrl` keys, `q` where it quits and `G`. `gg` (see [`has_gg`]) and the
/// count prefix (see [`has_count`]) are not keys of their own.
pub fn default_bindings(mode: KeyMode) -> Vec<(Key, Command)> {
    fn keys(table: Bindings, ctrl: bool) -> Vec<(Key, Command)> {
        table
            .iter()
            .map(|(code, cmd)| (Key { code: *code, ctrl }, cmd.clone()))
            .collect()
    }
    let mut out = match mode {
        KeyMode::Filer => [keys(FILER_KEYS, false), keys(FILER_CTRL_KEYS, true)].concat(),
        KeyMode::Visual => keys(VISUAL_KEYS, false),
        KeyMode::Viewer => [keys(VIEWER_KEYS, false), keys(VIEWER_CTRL_KEYS, true)].concat(),
        KeyMode::Diff => [keys(DIFF_KEYS, false), keys(VIEWER_CTRL_KEYS, true)].concat(),
        KeyMode::Preview => keys(PREVIEW_KEYS, false),
        KeyMode::Changes => keys(CHANGES_KEYS, false),
        KeyMode::MyChanges => keys(MY_CHANGES_KEYS, false),
        KeyMode::Worktrees => keys(WORKTREE_KEYS, false),
        KeyMode::Hosts => keys(HOSTS_KEYS, false),
        KeyMode::History => [keys(HISTORY_KEYS, false), keys(DIRS_KEYS, false)].concat(),
        KeyMode::Bookmarks => [keys(BOOKMARK_KEYS, false), keys(DIRS_KEYS, false)].concat(),
        KeyMode::Commands => keys(COMMANDS_KEYS, false),
        KeyMode::Sort => keys(SORT_KEYS, false),
        KeyMode::Compare => keys(COMPARE_KEYS, false),
    };
    if matches!(mode, KeyMode::Filer | KeyMode::Visual | KeyMode::Sort) {
        out.push((Key::plain(KeyCode::Char('q')), Command::Quit));
    }
    if has_gg(mode) {
        out.push((Key::plain(KeyCode::Char('G')), Command::GoBottom));
    }
    out
}

/// Whether `Ctrl` + `code` does something other than `code` in `mode`
/// (the `Ctrl` tables, and the viewer's page keys that the file list, the
/// directory lists and the preview ignore: `Ctrl-f` is no `f` there).
fn ctrl_has_own_meaning(mode: &Mode, code: KeyCode) -> bool {
    match mode {
        Mode::Viewer { .. } | Mode::Dirs { .. } | Mode::Preview => {
            lookup(VIEWER_CTRL_KEYS, code).is_some()
        }
        Mode::Filer => {
            lookup(FILER_CTRL_KEYS, code).is_some() || lookup(VIEWER_CTRL_KEYS, code).is_some()
        }
        _ => false,
    }
}

/// Whether `gg` and `G` move to the top and bottom in `mode`.
pub fn has_gg(mode: KeyMode) -> bool {
    !matches!(mode, KeyMode::Visual | KeyMode::Sort)
}

/// Whether digits before a key repeat it (`5j`) in `mode`.
pub fn has_count(mode: KeyMode) -> bool {
    !matches!(
        mode,
        KeyMode::Hosts | KeyMode::Commands | KeyMode::Sort | KeyMode::Compare
    )
}

/// Keys typed so far that are waiting for the rest of a sequence, and the
/// keys changed by the config file.
#[derive(Default)]
pub struct KeyState {
    /// Numeric count prefix (`5j`); 0 = none.
    prefix: usize,
    /// The previous key was `g` (first half of `gg`).
    last_key_g: bool,
    /// Keys changed by the config file (empty: the defaults).
    keymap: Keymap,
}

impl KeyState {
    /// With the keys of the config file on top of the defaults.
    pub fn new(keymap: Keymap) -> Self {
        KeyState {
            keymap,
            ..KeyState::default()
        }
    }

    /// Use `keymap` from now on, if it is not the one in use.
    pub fn follow(&mut self, keymap: &Keymap) {
        if self.keymap != *keymap {
            self.keymap = keymap.clone();
        }
    }

    /// Turn a key press in the given mode into a command, if it completes one.
    pub fn translate(&mut self, mode: &Mode, key: KeyEvent) -> Option<Command> {
        let code = key.code;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if let Mode::Dirs {
            kind: DirListKind::Zoxide,
            ..
        } = mode
        {
            self.prefix = 0;
            self.last_key_g = false;
            return zoxide_key(code, ctrl);
        }
        if let Mode::Dirs {
            kind: DirListKind::Find,
            ..
        } = mode
        {
            self.prefix = 0;
            self.last_key_g = false;
            return find_key(code, ctrl);
        }
        // A key changed by the config file wins over every default,
        // including `q`, `gg` / `G` and the digits of a count.
        // `Ctrl` with a key that means nothing of its own acts as the
        // plain key (see below), so it follows that key's change too.
        let changed = KeyMode::of(mode).and_then(|m| {
            self.keymap.lookup(m, Key { code, ctrl }).or_else(|| {
                (ctrl && !ctrl_has_own_meaning(mode, code))
                    .then(|| self.keymap.lookup(m, Key::plain(code)))
                    .flatten()
            })
        });
        if let Some(bound) = changed {
            let count = std::mem::take(&mut self.prefix).max(1);
            self.last_key_g = false;
            return bound.map(|cmd| cmd.with_count(count));
        }
        let viewer_ctrl =
            matches!(mode, Mode::Viewer { .. }) && ctrl && lookup(VIEWER_CTRL_KEYS, code).is_some();
        let filer_ctrl =
            matches!(mode, Mode::Filer) && ctrl && lookup(FILER_CTRL_KEYS, code).is_some();
        // Text-input modes must receive every character (including 'q', 'g', 'G').
        let text_input = matches!(
            mode,
            Mode::Search { .. }
                | Mode::Rename { .. }
                | Mode::MakeDir { .. }
                | Mode::Pattern { .. }
                | Mode::Annotate {
                    step: AnnotateStep::Note { .. }
                }
        );
        // In dialogs 'q' never quits (the delete and send target dialogs
        // treat it as cancel).
        let in_dialog = matches!(
            mode,
            Mode::ConfirmDelete { .. }
                | Mode::PasteConflict { .. }
                | Mode::ConfirmTransfer { .. }
                | Mode::Drop { .. }
                | Mode::CopyNames { .. }
                | Mode::ConfirmQuit { .. }
                | Mode::ConfirmReload { .. }
                | Mode::SendTarget { .. }
                | Mode::Plan
                | Mode::ConfirmUndo { .. }
                | Mode::ConfirmBulkRename { .. }
                | Mode::AskEdit
                | Mode::Annotate { .. }
        );
        // In the full-screen views (text / diff viewer, preview) and the
        // agent changes, worktree, host and directory lists 'q' closes them
        // and returns to the file list (see VIEWER_KEYS, PREVIEW_KEYS, ...).
        let q_closes = matches!(
            mode,
            Mode::Viewer { .. }
                | Mode::Preview
                | Mode::Changes { .. }
                | Mode::MyChanges { .. }
                | Mode::Worktrees { .. }
                | Mode::Hosts { .. }
                | Mode::Dirs { .. }
                | Mode::Commands { .. }
                | Mode::Compare { .. }
                | Mode::Help { .. }
        );
        if code == KeyCode::Char('q') && !text_input && !in_dialog && !q_closes {
            return Some(Command::Quit);
        }

        if let KeyCode::Char(c) = code {
            if matches!(
                mode,
                Mode::Filer
                    | Mode::Visual { .. }
                    | Mode::Viewer { .. }
                    | Mode::Preview
                    | Mode::Changes { .. }
                    | Mode::MyChanges { .. }
                    | Mode::Worktrees { .. }
                    | Mode::Dirs { .. }
            ) && c.is_ascii_digit()
            {
                self.prefix = self
                    .prefix
                    .saturating_mul(10)
                    .saturating_add(c.to_digit(10).map_or(0, |d| d as usize));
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
        // The viewer's page keys (`Ctrl-b` ...) do nothing in the file list,
        // the directory lists and the preview, rather than acting as the
        // plain letter (`b` bookmarks, `d` removes a bookmark, `f` fills
        // the screen with the preview).
        if matches!(mode, Mode::Filer | Mode::Dirs { .. } | Mode::Preview)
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

/// Whether a preview, the text viewer or an archive being entered loads
/// in the background, files are being put on the clipboard (`C`), or `Y`
/// or the worktree list (`W`) waits for an ADE.
fn loading(app: &App) -> bool {
    app.preview.busy()
        || app.text.loading()
        || app.background.archives.active()
        || app.background.dir_open.active()
        || app.background.dir_checks.busy(Instant::now())
        || app.background.clip_files.running
        || app.find.busy()
        || app.agent.ade_sends.busy()
        || app.agent.worktree_agents.busy()
        || app.git_loading()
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
    let mode = watch::parse_watch_mode(crate::config::env_or(watch::WATCH_ENV).as_deref());
    let mut watcher = match DirWatcher::start(mode, tx, |e| e) {
        Ok(w) => w,
        Err(e) => {
            app.notify_error(tt!(
                "File watching disabled: {e}",
                "ファイルの監視を止めた: {e}"
            ));
            None
        }
    };
    let mut keys = KeyState::new(app.keymap.clone());
    let mut mouse = MouseState::default();
    for code in typeahead {
        let key = KeyEvent::from(code);
        if by_user(app, |app| handle_key(terminal, app, &mut keys, key))?.is_break() {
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
                app.notify_error(tt!(
                    "Cannot watch: {e}: {name}",
                    "監視できない: {e}: {name}"
                ));
            }
        }
        // Before drawing: herdr resizes the pane when it zooms it.
        app.sync_pane_zoom();
        if dirty {
            terminal.draw(|f| crate::ui::ui(f, app))?;
            // Images no longer shown leave the terminal's memory.
            crate::kitty::flush_forgotten(terminal.backend_mut())?;
            dirty = false;
        }
        let expiry = app.next_highlight_expiry(SystemTime::now());
        let started = Instant::now();
        let wait = if app.plan_running() {
            Duration::ZERO
        } else if app.background.tasks.active() || app.background.sizes.active() {
            // Its progress is redrawn; an AI waiting for it is answered.
            poll_timeout(expiry, loading(app)).min(crate::task::TICK)
        } else {
            poll_timeout(expiry, loading(app))
        };
        if event::poll(wait)? {
            match event::read()? {
                Event::Key(key) => {
                    dirty = true;
                    if by_user(app, |app| handle_key(terminal, app, &mut keys, key))?.is_break() {
                        return Ok(());
                    }
                }
                // Turned off: not asked for, so not the user's (a stray report).
                Event::Mouse(_) if !crate::terminal::mouse_on() => {}
                Event::Mouse(ev) => match by_user(app, |app| {
                    handle_mouse(terminal, app, &mut keys, &mut mouse, ev)
                })? {
                    ControlFlow::Break(()) => return Ok(()),
                    ControlFlow::Continue(changed) => dirty |= changed,
                },
                Event::Resize(..) => {
                    app.on_resize();
                    dirty = true;
                }
                Event::Paste(text) => {
                    dirty = true;
                    if by_user(app, |app| handle_paste(terminal, app, &mut keys, &text))?.is_break()
                    {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        while let Ok(incoming) = ipc_requests.try_recv() {
            dirty = true;
            if let Some((request, responder)) = incoming.take() {
                app.handle_incoming(request, responder);
            }
        }
        // A plan runs one step per turn, so that its progress is drawn.
        if app.step_plan() {
            dirty = true;
        }
        if app.step_ask(Instant::now()) {
            dirty = true;
        }
        app.publish_private();
        if app.collect_external() {
            dirty = true;
        }
        if app.collect_tasks() {
            dirty = true;
        }
        if app.poll_sizes() {
            dirty = true;
        }
        if app.poll_free_space() {
            dirty = true;
        }
        if app.poll_history() {
            dirty = true;
        }
        if app.poll_dirs() {
            dirty = true;
        }
        if app.poll_git() {
            dirty = true;
        }
        if app.poll_find() {
            dirty = true;
        }
        if app.poll_clip_files() {
            dirty = true;
        }
        if app.poll_claude_ide() {
            dirty = true;
        }
        if app.poll_agent_done() {
            dirty = true;
        }
        if app.poll_ade_sends() {
            dirty = true;
        }
        if app.poll_worktree_agents() {
            dirty = true;
        }
        while let Ok(fs_event) = fs_events.try_recv() {
            app.handle_fs_event(&fs_event);
            dirty = true;
        }
        if app.reload_put_off(Instant::now()) {
            dirty = true;
        }
        if app.preview.poll() {
            dirty = true;
        }
        if app.poll_text_loads() {
            dirty = true;
        }
        if app.poll_archive() {
            dirty = true;
        }
        if app.turn_to_wanted_page() {
            dirty = true;
        }
        if expiry.is_some_and(|d| started.elapsed() >= d) {
            dirty = true;
        }
    }
}

/// Handle something the user did (a key, the mouse, a paste) with
/// `handle`: a pane whose folder or cursor it moved is where the user put
/// it, no longer where a request of an AI left it
/// ([`crate::app::AgentCursor`]).
fn by_user<T>(app: &mut App, handle: impl FnOnce(&mut App) -> T) -> T {
    let before = app.user_event_begins();
    let done = handle(app);
    app.user_moved(before);
    done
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
    app.agent.touched();
    // So does text chosen with the mouse.
    app.text.clear_selection();
    if let Some(cmd) = keys.translate(&app.mode, key) {
        return run_command(terminal, app, keys, cmd);
    }
    Ok(ControlFlow::Continue(()))
}

/// Handle pasted text ([`route_paste`]): typed into the prompt, offered
/// as dropped files on the file list, or ignored. `Break` when the app
/// should quit.
fn handle_paste<B: Backend<Error = io::Error> + Write>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    keys: &mut KeyState,
    text: &str,
) -> io::Result<ControlFlow<()>> {
    app.message = None;
    app.agent.touched();
    // Files dropped on the terminal are on this machine, also when the
    // pane shows an ssh host.
    let exists = |p: &std::path::Path| std::fs::symlink_metadata(p).is_ok();
    match route_paste(
        &app.mode,
        text,
        &exists,
        crate::drop::WslDrop::detect().as_ref(),
    ) {
        PasteUse::Type(chars) => {
            for c in chars.chars() {
                if run_command(terminal, app, keys, Command::InsertChar(c))?.is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
        PasteUse::Drop(paths) => {
            return run_command(terminal, app, keys, Command::OfferDrop(paths))
        }
        PasteUse::NotFiles => app.notify_info(crate::i18n::Tr::new(
            "Pasted text is not a list of existing files",
            "貼り付けられた文字は、実在するファイルの一覧ではない",
        )),
        PasteUse::Unmounted(share) => {
            let share = crate::archive::shown(&share);
            app.notify_info(crate::i18n::both(|| {
                crate::i18n::tf!(
                    "This share is not mounted in WSL: {share}",
                    "この共有は WSL にマウントされていません：{share}",
                )
            }));
        }
        PasteUse::Ignore => {}
    }
    Ok(ControlFlow::Continue(()))
}

/// Handle one mouse event ([`crate::mouse`]): `Break` when the app should
/// quit, else whether the screen changed. A double click acts as the
/// `Enter` key after the click.
fn handle_mouse<B: Backend<Error = io::Error> + Write>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    keys: &mut KeyState,
    mouse: &mut MouseState,
    ev: MouseEvent,
) -> io::Result<ControlFlow<(), bool>> {
    let pages = matches!(app.preview.page(), Some((_, total)) if total > 1);
    // Read each time: the config file may have been read again.
    mouse.set_wheel_rows(crate::config::settings().wheel_rows());
    let action = mouse.translate(
        &app.layout.screen,
        &app.mode,
        app.layout.pane_ratio,
        pages,
        ev,
        Instant::now(),
    );
    // Text chosen with the mouse stays until the button goes down again.
    let cleared = matches!(ev.kind, MouseEventKind::Down(_)) && app.text.clear_selection();
    let Some(action) = action else {
        return Ok(ControlFlow::Continue(cleared));
    };
    app.message = None;
    app.agent.touched();
    for cmd in action.commands {
        if run_command(terminal, app, keys, cmd)?.is_break() {
            return Ok(ControlFlow::Break(()));
        }
    }
    if action.enter && handle_key(terminal, app, keys, KeyEvent::from(KeyCode::Enter))?.is_break() {
        return Ok(ControlFlow::Break(()));
    }
    Ok(ControlFlow::Continue(true))
}

/// Whether `cmd` is held back because a folder is being read to go there
/// ([`crate::dir_check`]): in the file list, only `Esc` (stop waiting),
/// `Ctrl-o` / `Ctrl-i` (step on from the folder waited for) and quitting
/// go through. Before, the folder was read while the keys waited, and
/// they acted on it once it showed; now it may never show (a dead NFS
/// server), and a key like `d` must not act on the folder still shown
/// instead. So they are dropped, with the status line saying why.
fn waits_for_folder(app: &mut App, cmd: &Command) -> bool {
    if !app.background.dir_open.active() || !matches!(app.mode, Mode::Filer) {
        return false;
    }
    if matches!(
        cmd,
        Command::CancelTask
            | Command::HistoryBack(_)
            | Command::HistoryForward(_)
            | Command::Quit
            | Command::ConfirmQuit
    ) {
        return false;
    }
    app.notify_info(crate::i18n::Tr::new(
        "Still opening a folder: Esc stops waiting",
        "フォルダを開いている途中: Esc で待つのをやめる",
    ));
    true
}

/// Carry out a command of the user, then what it left for the event loop
/// (the editor, a command in the terminal, an ssh connection).
fn run_command<B: Backend<Error = io::Error> + Write>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    keys: &mut KeyState,
    cmd: Command,
) -> io::Result<ControlFlow<()>> {
    if waits_for_folder(app, &cmd) {
        return Ok(ControlFlow::Continue(()));
    }
    if app.apply_from(crate::guard::Origin::User, cmd).is_break() {
        return Ok(ControlFlow::Break(()));
    }
    // The config file may have been read again (`Ctrl-r`).
    keys.follow(&app.keymap);
    if let Some(path) = app.pending.edit.take() {
        // Changes made meanwhile are queued and handled in the loop.
        crate::editor::edit(terminal, app, &path)?;
    }
    if let Some(play) = app.pending.play.take() {
        crate::video::play(terminal, app, &play)?;
    }
    if let Some(req) = app.pending.bulk_rename.take() {
        crate::bulk_rename::edit(terminal, app, req)?;
    }
    if std::mem::take(&mut app.pending.ask_edit) {
        crate::ask_edit::edit(terminal, app)?;
    }
    if let Some(run) = app.pending.run.take() {
        crate::external::run_in_terminal(terminal, app, &run)?;
    }
    if let Some(host) = app.pending.connect.take() {
        crate::remote::connect(terminal, app, &host)?;
    }
    // The preview changed its size (`f`).
    if std::mem::take(&mut app.layout.clear_screen) {
        terminal.clear()?;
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
                if matches!(intro, Some(b'[' | b'O')) {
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

    #[test]
    fn a_pane_the_user_moves_is_no_longer_where_an_ai_left_it() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            std::fs::write(tmp.path().join(name), "").unwrap();
        }
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        let left = |app: &mut App| {
            app.left.agent_cursor = Some(crate::app::AgentCursor::fresh("cd"));
            app.right.agent_cursor = Some(crate::app::AgentCursor::fresh("cd"));
        };
        // A key that moves nothing (going to the other pane and back).
        left(&mut app);
        by_user(&mut app, |app| {
            let _ = app.apply(Command::MoveRight);
            let _ = app.apply(Command::MoveLeft);
        });
        assert!(app.left.agent_cursor.is_some() && app.right.agent_cursor.is_some());
        // The cursor of the active pane moved: that pane only.
        by_user(&mut app, |app| {
            let _ = app.apply(Command::MoveDown(1));
        });
        assert_eq!(app.left.agent_cursor, None);
        assert!(app.right.agent_cursor.is_some());
        // Moved for an AI while the key was handled (the edit it asked
        // for): not the user's move.
        left(&mut app);
        by_user(&mut app, |app| {
            let before = app.cursors();
            let _ = app.apply(Command::MoveUp(1));
            let _ = app.agent_acted("ask_edit", &before);
        });
        assert!(app.left.agent_cursor.is_some());
    }

    #[test]
    fn file_list_keys_wait_while_a_folder_is_read() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("a")).unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        assert!(!waits_for_folder(&mut app, &Command::MoveDown(1)));
        app.background.dir_open.threaded = true;
        app.background.dir_open.read = Some(std::sync::Arc::new(|p: &std::path::Path| {
            std::thread::sleep(Duration::from_millis(200));
            crate::vfs::Fs::read_dir(&crate::vfs::LocalFs, p)
        }));
        let a = crate::vfs::Location::Local(tmp.path().join("a"));
        app.open_dir_later(a, None, None);
        assert!(app.background.dir_open.active());
        // `j`, `x`: not on the folder still shown.
        assert!(waits_for_folder(&mut app, &Command::MoveDown(1)));
        let delete = Command::Delete(crate::delete_confirm::DeleteKind::Normal);
        assert!(waits_for_folder(&mut app, &delete));
        assert!(app.message.as_ref().unwrap().text.contains("Esc"));
        // `Esc`, `Ctrl-o` / `Ctrl-i` and quitting go through.
        for cmd in [
            Command::CancelTask,
            Command::HistoryBack(1),
            Command::HistoryForward(1),
            Command::Quit,
        ] {
            assert!(!waits_for_folder(&mut app, &cmd), "{cmd:?}");
        }
        // Another screen: its keys are its own.
        app.mode = Mode::Dirs {
            kind: crate::history::DirListKind::History,
            items: Vec::new(),
            selected: 0,
        };
        assert!(!waits_for_folder(&mut app, &Command::MoveDown(1)));
        app.mode = Mode::Filer;
        let until = Instant::now() + Duration::from_secs(5);
        while app.background.dir_open.active() && Instant::now() < until {
            app.poll_dirs();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.left.current_dir(), tmp.path().join("a"));
        assert!(!waits_for_folder(&mut app, &Command::MoveDown(1)));
    }
    use crate::mode::PatternKind;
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

    /// Into an archive like into a folder, out like out of one, `Esc`
    /// stops reading it (#204).
    #[test]
    fn archive_keys_are_the_folder_keys() {
        let f = Mode::Filer;
        assert_eq!(run(&f, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(run(&f, &[ch('h')]), [Command::MoveLeft]);
        assert_eq!(run(&f, &[KeyCode::Left]), [Command::MoveLeft]);
        assert_eq!(run(&f, &[ch('l')]), [Command::MoveRight]);
        assert_eq!(run(&f, &[KeyCode::Right]), [Command::MoveRight]);
        assert_eq!(run(&f, &[KeyCode::Esc]), [Command::CancelTask]);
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
        // `t`: the names or paths as text (#253).
        assert_eq!(run(&f, &[ch('t')]), [Command::CopyNames]);
        // `C`: as files; `c` stays the copy to the other pane.
        assert_eq!(run(&f, &[ch('C')]), [Command::CopyFiles]);
        assert_eq!(run(&f, &[ch('c')]), [Command::CopyToOther]);
        assert!(run(&viewer(), &[ch('C')]).is_empty());
        assert!(run(&Mode::Preview, &[ch('C')]).is_empty());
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
        assert_eq!(run(&f, &[ch('I')]), [Command::CountSizes]);
        assert_eq!(run(&f, &[ch('i')]), [Command::ToggleIgnored]);
        assert_eq!(run(&f, &[ch('n')]), [Command::SearchNext]);
        assert_eq!(run(&f, &[ch('N')]), [Command::SearchPrev]);
        for c in ['.', 'i', 'L', 'n', 'N'] {
            assert_eq!(run(&search(), &[ch(c)]), [Command::InsertChar(c)]);
        }
        assert_eq!(run(&f, &[ch('Z')]), []);
        assert_eq!(run(&f, &[KeyCode::Insert]), []);
    }

    #[test]
    fn pane_width_keys() {
        for mode in [Mode::Filer, Mode::Preview] {
            assert_eq!(
                run(&mode, &[ch('{'), ch('}'), ch('_')]),
                [Command::NarrowPane, Command::WidenPane, Command::EqualPanes]
            );
        }
        // Not in the viewer.
        assert!(run(&viewer(), &[ch('{')]).is_empty());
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
        // Visual mode counts like the file list, for the line numbers (#228).
        let visual = Mode::Visual {
            anchor: PathBuf::new(),
        };
        assert_eq!(run(&visual, &[ch('5'), ch('j')]), [Command::MoveDown(5)]);
        assert_eq!(
            run(&visual, &[ch('1'), ch('2'), ch('k')]),
            [Command::MoveUp(12)]
        );
        assert!(has_count(KeyMode::Visual));
        assert!(!has_count(KeyMode::Sort));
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
    fn esc_in_the_file_list_cancels_the_copy_running_and_closes_elsewhere() {
        assert_eq!(run(&Mode::Filer, &[KeyCode::Esc]), [Command::CancelTask]);
        assert_eq!(run(&Mode::Preview, &[KeyCode::Esc]), [Command::Back]);
        let help = Mode::Help {
            of: KeyMode::Filer,
            rows: Vec::new(),
            selected: 0,
            back: Box::new(Mode::Filer),
        };
        assert_eq!(run(&help, &[KeyCode::Esc]), [Command::Back]);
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
    fn w_plays_the_video_from_the_file_list_and_the_preview() {
        assert_eq!(run(&Mode::Filer, &[ch('w')]), [Command::PlayVideo]);
        assert_eq!(run(&Mode::Preview, &[ch('w')]), [Command::PlayVideo]);
        // Elsewhere it is not a key (or is typed).
        assert!(run(&viewer(), &[ch('w')]).is_empty());
        assert_eq!(run(&search(), &[ch('w')]), [Command::InsertChar('w')]);
    }

    #[test]
    fn plus_minus_equal_and_hjkl_zoom_in_the_preview_only() {
        let p = &Mode::Preview;
        assert_eq!(run(p, &[ch('+')]), [Command::ZoomIn]);
        assert_eq!(run(p, &[ch('-')]), [Command::ZoomOut]);
        assert_eq!(run(p, &[ch('=')]), [Command::ZoomReset]);
        assert_eq!(run(p, &[ch('H')]), [Command::PanLeft]);
        assert_eq!(run(p, &[ch('J')]), [Command::PanDown]);
        assert_eq!(run(p, &[ch('K')]), [Command::PanUp]);
        assert_eq!(run(p, &[ch('L')]), [Command::PanRight]);
        // `+` typed with Shift (`Shift-;` on a JIS keyboard) is `+` too.
        let shifted = KeyEvent::new(KeyCode::Char('+'), KeyModifiers::SHIFT);
        assert_eq!(run_keys(p, &[shifted]), [Command::ZoomIn]);
        // j / k and the arrows still step through the files.
        assert_eq!(run(p, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(p, &[KeyCode::Up]), [Command::MoveUp(1)]);
        // The file list keeps its own meanings.
        assert_eq!(run(&Mode::Filer, &[ch('+')]), [Command::MarkPattern]);
        assert_eq!(run(&Mode::Filer, &[ch('-')]), [Command::UnmarkPattern]);
        assert_eq!(run(&Mode::Filer, &[ch('=')]), [Command::CompareDirs]);
        assert_eq!(run(&Mode::Filer, &[ch('L')]), [Command::ToggleColumns]);
    }

    #[test]
    fn r_and_capital_r_rotate_in_the_preview_only() {
        assert_eq!(run(&Mode::Preview, &[ch('r')]), [Command::RotateRight]);
        assert_eq!(run(&Mode::Preview, &[ch('R')]), [Command::RotateLeft]);
        // The file list keeps rename and refresh.
        assert_eq!(run(&Mode::Filer, &[ch('r')]), [Command::RenameStart]);
        assert_eq!(run(&Mode::Filer, &[ch('R')]), [Command::Refresh]);
    }

    #[test]
    fn red_pen_keys() {
        use crate::annotate::Dir;
        assert_eq!(run(&Mode::Preview, &[ch('a')]), [Command::Annotate]);
        let draw = Mode::Annotate {
            step: AnnotateStep::Draw,
        };
        assert_eq!(run(&draw, &[ch('h')]), [Command::MoveLeft]);
        assert_eq!(run(&draw, &[KeyCode::Right]), [Command::MoveRight]);
        assert_eq!(run(&draw, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&draw, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(
            run(&draw, &[ch('H'), ch('J'), ch('K'), ch('L')]),
            [
                Command::ResizeFrame(Dir::Left),
                Command::ResizeFrame(Dir::Down),
                Command::ResizeFrame(Dir::Up),
                Command::ResizeFrame(Dir::Right),
            ]
        );
        assert_eq!(run(&draw, &[ch('o')]), [Command::ToggleShape]);
        assert_eq!(run(&draw, &[KeyCode::Enter]), [Command::AnnotateConfirm]);
        assert_eq!(run(&draw, &[ch('s')]), [Command::AnnotateSave]);
        assert_eq!(run(&draw, &[ch('u')]), [Command::Undo]);
        assert_eq!(run(&draw, &[ch('U')]), [Command::AnnotateClear]);
        // `q` leaves like `Esc`, never quits kura.
        assert_eq!(run(&draw, &[ch('q')]), [Command::Back]);
        assert_eq!(run(&draw, &[KeyCode::Esc]), [Command::Back]);
        // The config file cannot change them, and digits are no count.
        assert_eq!(KeyMode::of(&draw), None);
        assert_eq!(run(&draw, &[ch('5'), ch('l')]), [Command::MoveRight]);

        // The note takes every character.
        let note = Mode::Annotate {
            step: AnnotateStep::Note {
                buffer: String::new(),
            },
        };
        assert_eq!(
            run(&note, &[ch('q'), ch('g'), ch('G'), ch('1')]),
            [
                Command::InsertChar('q'),
                Command::InsertChar('g'),
                Command::InsertChar('G'),
                Command::InsertChar('1'),
            ]
        );
        assert_eq!(run(&note, &[KeyCode::Backspace]), [Command::DeleteChar]);
        assert_eq!(run(&note, &[KeyCode::Enter]), [Command::AnnotateConfirm]);
        assert_eq!(run(&note, &[KeyCode::Esc]), [Command::Back]);

        // Only `y` throws the marks away.
        let discard = Mode::Annotate {
            step: AnnotateStep::Discard,
        };
        assert_eq!(run(&discard, &[ch('y')]), [Command::DiscardAnnotation]);
        assert_eq!(run(&discard, &[ch('n')]), [Command::Back]);
        assert_eq!(run(&discard, &[ch('q')]), [Command::Back]);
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
    fn drop_menu_keys() {
        let d = Mode::Drop {
            offer: crate::drop::DropOffer {
                paths: vec![],
                from: crate::drop::DropFrom::Outside,
                to: crate::mode::PaneType::Left,
            },
            selected: 0,
        };
        assert_eq!(run(&d, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&d, &[KeyCode::Down]), [Command::MoveDown(1)]);
        assert_eq!(run(&d, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&d, &[KeyCode::Up]), [Command::MoveUp(1)]);
        assert_eq!(run(&d, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(run(&d, &[ch('c')]), [Command::DropChoose(DropChoice::Copy)]);
        assert_eq!(run(&d, &[ch('m')]), [Command::DropChoose(DropChoice::Move)]);
        assert_eq!(
            run(&d, &[ch('o')]),
            [Command::DropChoose(DropChoice::Reveal)]
        );
        use crate::mode::PaneType::{Left, Right};
        assert_eq!(run(&d, &[ch('h')]), [Command::DropInto(Left)]);
        assert_eq!(run(&d, &[KeyCode::Left]), [Command::DropInto(Left)]);
        assert_eq!(run(&d, &[ch('l')]), [Command::DropInto(Right)]);
        assert_eq!(run(&d, &[KeyCode::Right]), [Command::DropInto(Right)]);
        // `q` cancels, never quits; other keys do nothing.
        assert_eq!(run(&d, &[KeyCode::Esc]), [Command::Back]);
        assert_eq!(run(&d, &[ch('q')]), [Command::Back]);
        assert!(run(&d, &[ch('x'), ch('y'), ch('d')]).is_empty());
    }

    #[test]
    fn copy_names_menu_keys() {
        let m = Mode::CopyNames {
            offer: crate::copy_names::CopyOffer {
                entries: Default::default(),
            },
            selected: 0,
        };
        assert_eq!(run(&m, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&m, &[KeyCode::Down]), [Command::MoveDown(1)]);
        assert_eq!(run(&m, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&m, &[KeyCode::Up]), [Command::MoveUp(1)]);
        assert_eq!(run(&m, &[KeyCode::Enter]), [Command::Open]);
        for how in CopyAs::ALL {
            assert_eq!(run(&m, &[ch(how.key())]), [Command::CopyNamesAs(how)]);
        }
        // `q` cancels, never quits; other keys do nothing (`t` too).
        assert_eq!(run(&m, &[KeyCode::Esc]), [Command::Back]);
        assert_eq!(run(&m, &[ch('q')]), [Command::Back]);
        assert!(run(&m, &[ch('t'), ch('y'), ch('x'), ch('?')]).is_empty());
    }

    #[test]
    fn send_target_keys() {
        let t = Mode::SendTarget {
            targets: vec![],
            selected: 0,
            paths: vec![],
            request: None,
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
    fn an_ai_request_to_fill_in_a_file_opens_only_with_y() {
        let m = Mode::AskEdit;
        assert_eq!(run(&m, &[ch('y')]), [Command::ConfirmAskEdit]);
        assert_eq!(run(&m, &[ch('Y')]), [Command::ConfirmAskEdit]);
        // Every other key declines; `q` does not quit.
        for k in [ch('n'), ch('q'), ch('e'), KeyCode::Enter, KeyCode::Esc] {
            assert_eq!(run(&m, &[k]), [Command::Back]);
        }
    }

    #[test]
    fn the_ai_guard_warning_goes_on_only_with_y() {
        let m = Mode::ConfirmTransfer {
            pending: crate::paste::PendingPaste {
                planner: crate::paste::Planner::new(vec![], PathBuf::from("/")),
                failures: vec![],
                src_fs: std::sync::Arc::new(crate::vfs::LocalFs),
                dst_fs: std::sync::Arc::new(crate::vfs::LocalFs),
                same_fs: true,
                ssh: false,
                dst_local: true,
                transfer: crate::paste::Transfer::Paste,
                clear_marks: true,
                hosts: crate::human_log::Hosts::default(),
            },
            reason: "secret is denied".into(),
        };
        assert_eq!(run(&m, &[ch('y')]), [Command::ConfirmTransfer]);
        assert_eq!(run(&m, &[ch('Y')]), [Command::ConfirmTransfer]);
        // Every other key cancels; `q` does not quit.
        for k in [ch('n'), ch('q'), ch('j'), KeyCode::Enter, KeyCode::Esc] {
            assert_eq!(run(&m, &[k]), [Command::Back], "{k:?}");
        }
    }

    #[test]
    fn shift_e_renames_in_the_editor_and_only_y_renames() {
        assert_eq!(run(&Mode::Filer, &[ch('E')]), [Command::BulkRename]);
        // Not in the other lists.
        assert_eq!(
            run(
                &Mode::Visual {
                    anchor: PathBuf::new()
                },
                &[ch('E')]
            ),
            []
        );
        let m = Mode::ConfirmBulkRename {
            dir: PathBuf::from("/d"),
            fs: std::sync::Arc::new(crate::vfs::LocalFs),
            renames: vec![("a".into(), "b".into())],
        };
        assert_eq!(run(&m, &[ch('y')]), [Command::ConfirmBulkRename]);
        assert_eq!(run(&m, &[ch('Y')]), [Command::ConfirmBulkRename]);
        // Every other key cancels; `q` does not quit.
        for k in [ch('n'), ch('q'), ch('E'), KeyCode::Enter, KeyCode::Esc] {
            assert_eq!(run(&m, &[k]), [Command::Back], "{k:?}");
        }
    }

    #[test]
    fn u_asks_to_undo_and_only_y_undoes() {
        assert_eq!(run(&Mode::Filer, &[ch('u')]), [Command::Undo]);
        let m = Mode::ConfirmUndo {
            question: "Undo: x? (y/n)".into(),
        };
        assert_eq!(run(&m, &[ch('y')]), [Command::ConfirmUndo]);
        assert_eq!(run(&m, &[ch('Y')]), [Command::ConfirmUndo]);
        for k in [ch('n'), ch('q'), ch('u'), KeyCode::Enter, KeyCode::Esc] {
            assert_eq!(run(&m, &[k]), [Command::Back], "{k:?}");
        }
    }

    #[test]
    fn the_plan_screen_keys() {
        let p = Mode::Plan;
        assert_eq!(run(&p, &[ch(' ')]), [Command::ToggleMark]);
        assert_eq!(run(&p, &[ch('y')]), [Command::ConfirmPlan]);
        assert_eq!(run(&p, &[KeyCode::Enter]), [Command::ConfirmPlan]);
        // `q` rejects (never quits), like `n` and `Esc`.
        for k in [ch('n'), ch('q'), KeyCode::Esc] {
            assert_eq!(run(&p, &[k]), [Command::Back], "{k:?}");
        }
        assert_eq!(run(&p, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&p, &[KeyCode::Up]), [Command::MoveUp(1)]);
        assert_eq!(run(&p, &[ch('g'), ch('g')]), [Command::GoTop]);
        assert_eq!(run(&p, &[ch('G')]), [Command::GoBottom]);
        // Keys of the file list do nothing here.
        for k in [
            ch('x'),
            ch('X'),
            ch('m'),
            ch('c'),
            ch('u'),
            ch('Y'),
            ch('?'),
        ] {
            assert_eq!(run(&p, &[k]), [], "{k:?}");
        }
        // No count: digits do nothing.
        assert_eq!(run(&p, &[ch('3'), ch('j')]), [Command::MoveDown(1)]);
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
                dst_local: true,
                transfer: crate::paste::Transfer::Paste,
                clear_marks: true,
                hosts: crate::human_log::Hosts::default(),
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
        // An HTML file's text, from the preview.
        assert_eq!(run(&Mode::Preview, &[ch('T')]), [Command::ToggleMarkdown]);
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
    fn my_changes_keys() {
        let changes = Mode::Changes {
            items: vec![],
            selected: 0,
        };
        let mine = Mode::MyChanges {
            items: vec![],
            selected: 0,
        };
        assert_eq!(run(&changes, &[KeyCode::Tab]), [Command::ToggleMyChanges]);
        assert_eq!(run(&mine, &[KeyCode::Tab]), [Command::ToggleMyChanges]);
        assert_eq!(run(&mine, &[ch('p')]), [Command::TogglePrivate]);
        assert_eq!(run(&mine, &[ch('A')]), [Command::ToggleAgentChanges]);
        assert_eq!(run(&mine, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(run(&mine, &[ch('R')]), [Command::Refresh]);
        assert_eq!(run(&mine, &[ch('2'), ch('j')]), [Command::MoveDown(2)]);
        assert_eq!(run(&mine, &[ch('k')]), [Command::MoveUp(1)]);
        assert_eq!(run(&mine, &[ch('q')]), [Command::Back]);
        assert_eq!(run(&mine, &[KeyCode::Esc]), [Command::Back]);
        // Not a file list: its keys do nothing here.
        assert_eq!(run(&mine, &[ch('x'), ch('Y')]), []);
        // The file list keeps `p` and Tab.
        assert_eq!(run(&Mode::Filer, &[ch('p')]), [Command::Paste]);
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
    fn zoxide_list_keys() {
        let list = Mode::Dirs {
            kind: crate::history::DirListKind::Zoxide,
            items: Vec::new(),
            selected: 0,
        };
        assert_eq!(run(&Mode::Filer, &[ch('z')]), [Command::Zoxide]);
        // Every character is typed, even those that are keys elsewhere.
        assert_eq!(
            run(
                &list,
                &[
                    ch('j'),
                    ch('k'),
                    ch('q'),
                    ch('5'),
                    ch('g'),
                    ch('G'),
                    ch('z'),
                    ch(' ')
                ]
            ),
            ['j', 'k', 'q', '5', 'g', 'G', 'z', ' '].map(Command::InsertChar)
        );
        assert_eq!(run(&list, &[KeyCode::Backspace]), [Command::DeleteChar]);
        // The arrows and Ctrl-n / Ctrl-p move.
        assert_eq!(run(&list, &[KeyCode::Down]), [Command::MoveDown(1)]);
        assert_eq!(run(&list, &[KeyCode::Up]), [Command::MoveUp(1)]);
        assert_eq!(run_keys(&list, &[ctrl('n')]), [Command::MoveDown(1)]);
        assert_eq!(run_keys(&list, &[ctrl('p')]), [Command::MoveUp(1)]);
        assert_eq!(run(&list, &[KeyCode::Home]), [Command::GoTop]);
        assert_eq!(run(&list, &[KeyCode::End]), [Command::GoBottom]);
        assert_eq!(run(&list, &[KeyCode::Enter]), [Command::Open]);
        assert_eq!(run(&list, &[KeyCode::Esc]), [Command::Back]);
        // Other Ctrl keys and other keys do nothing.
        assert!(run_keys(&list, &[ctrl('o'), ctrl('d'), ctrl('b')]).is_empty());
        assert!(run(&list, &[KeyCode::Tab, KeyCode::PageDown]).is_empty());
        // Its keys cannot be changed.
        assert_eq!(KeyMode::of(&list), None);
    }

    #[test]
    fn find_list_keys() {
        let list = Mode::Dirs {
            kind: crate::history::DirListKind::Find,
            items: Vec::new(),
            selected: 0,
        };
        assert_eq!(run(&Mode::Filer, &[ch('f')]), [Command::Find]);
        // Not with Ctrl (the viewer's page down).
        assert!(run_keys(&Mode::Filer, &[ctrl('f')]).is_empty());
        // `[keys.filer]` moves it.
        let km = keymap(KeyMode::Filer, &[("f", "none"), ("O", "find")]);
        assert_eq!(
            run_with(&km, &Mode::Filer, &[key('f'), key('O')]),
            [Command::Find]
        );
        // As in the zoxide list: every character is typed.
        assert_eq!(
            run(
                &list,
                &['f', 'j', 'q', '5', 'g', 'G', 'r', '/', ' '].map(ch)
            ),
            ['f', 'j', 'q', '5', 'g', 'G', 'r', '/', ' '].map(Command::InsertChar)
        );
        assert_eq!(
            run(
                &list,
                &[
                    KeyCode::Backspace,
                    KeyCode::Down,
                    KeyCode::Up,
                    KeyCode::Home,
                    KeyCode::End,
                    KeyCode::Enter,
                    KeyCode::Esc,
                ]
            ),
            [
                Command::DeleteChar,
                Command::MoveDown(1),
                Command::MoveUp(1),
                Command::GoTop,
                Command::GoBottom,
                Command::Open,
                Command::Back,
            ]
        );
        // `Ctrl-r` searches again.
        assert_eq!(
            run_keys(&list, &[ctrl('n'), ctrl('p'), ctrl('r')]),
            [Command::MoveDown(1), Command::MoveUp(1), Command::Refresh]
        );
        assert!(run_keys(&list, &[ctrl('o'), ctrl('f')]).is_empty());
        assert_eq!(KeyMode::of(&list), None);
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

    #[test]
    fn pattern_keys() {
        let f = Mode::Filer;
        assert_eq!(run(&f, &[ch('+')]), [Command::MarkPattern]);
        assert_eq!(run(&f, &[ch('-')]), [Command::UnmarkPattern]);
        assert_eq!(run(&f, &[ch('*')]), [Command::InvertMarks]);
        assert_eq!(run(&f, &[ch('|')]), [Command::Mask]);
        // File list keys only.
        assert_eq!(run(&viewer(), &[ch('*'), ch('|')]), []);
        for kind in [PatternKind::Mark, PatternKind::Unmark, PatternKind::Mask] {
            let prompt = Mode::Pattern {
                kind,
                buffer: String::new(),
            };
            // Every character is typed: q, gg, G, digits and the keys
            // that opened it.
            let typed = ['q', 'g', 'g', 'G', '1', '*', '+', '-', '|', ';', '[', '?'];
            let keys: Vec<KeyCode> = typed.iter().map(|&c| ch(c)).collect();
            let expected: Vec<Command> = typed.iter().map(|&c| Command::InsertChar(c)).collect();
            assert_eq!(run(&prompt, &keys), expected);
            assert_eq!(run(&prompt, &[KeyCode::Backspace]), [Command::DeleteChar]);
            assert_eq!(run(&prompt, &[KeyCode::Enter]), [Command::PatternCommit]);
            assert_eq!(run(&prompt, &[KeyCode::Esc]), [Command::Back]);
            assert_eq!(run(&prompt, &[KeyCode::Down]), []);
        }
    }

    #[test]
    fn compare_keys() {
        assert_eq!(run(&Mode::Filer, &[ch('=')]), [Command::CompareDirs]);
        // File list keys only.
        assert_eq!(run(&viewer(), &[ch('=')]), []);
        assert_eq!(run(&search(), &[ch('=')]), [Command::InsertChar('=')]);
        let menu = Mode::Compare { selected: 0 };
        assert_eq!(run(&menu, &[ch('=')]), [Command::CompareDirs]);
        assert_eq!(run(&menu, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&menu, &[KeyCode::Up]), [Command::MoveUp(1)]);
        assert_eq!(run(&menu, &[KeyCode::End]), [Command::GoBottom]);
        assert_eq!(run(&menu, &[ch('g'), ch('g')]), [Command::GoTop]);
        assert_eq!(run(&menu, &[KeyCode::Enter]), [Command::Open]);
        let ways = [
            ('n', CompareBy::Name),
            ('t', CompareBy::Time),
            ('s', CompareBy::Size),
            ('c', CompareBy::Contents),
        ];
        for (c, by) in ways {
            assert_eq!(run(&menu, &[ch(c)]), [Command::Compare(by)]);
            // Not in the file list, where they are other keys.
            assert_ne!(run(&Mode::Filer, &[ch(c)]), [Command::Compare(by)]);
        }
        // `q` closes the menu instead of quitting kura.
        for close in [ch('q'), KeyCode::Esc] {
            assert_eq!(run(&menu, &[close]), [Command::Back]);
        }
        assert_eq!(run(&menu, &[ch('?')]), [Command::Help]);
        // No count.
        assert_eq!(run(&menu, &[ch('3'), ch('j')]), [Command::MoveDown(1)]);
    }

    /// A mode of each kind whose keys can be changed.
    fn sample(mode: KeyMode) -> Mode {
        let dirs = |kind| Mode::Dirs {
            kind,
            items: Vec::new(),
            selected: 0,
        };
        match mode {
            KeyMode::Filer => Mode::Filer,
            KeyMode::Visual => Mode::Visual {
                anchor: PathBuf::from("/x"),
            },
            KeyMode::Viewer => viewer(),
            KeyMode::Diff => diff_viewer(),
            KeyMode::Preview => Mode::Preview,
            KeyMode::Changes => Mode::Changes {
                items: Vec::new(),
                selected: 0,
            },
            KeyMode::MyChanges => Mode::MyChanges {
                items: Vec::new(),
                selected: 0,
            },
            KeyMode::Worktrees => Mode::Worktrees {
                items: Vec::new(),
                selected: 0,
            },
            KeyMode::Hosts => Mode::Hosts {
                items: Vec::new(),
                selected: 0,
            },
            KeyMode::History => dirs(crate::history::DirListKind::History),
            KeyMode::Bookmarks => dirs(crate::history::DirListKind::Bookmarks),
            KeyMode::Commands => Mode::Commands { selected: 0 },
            KeyMode::Sort => Mode::Sort { selected: 0 },
            KeyMode::Compare => Mode::Compare { selected: 0 },
        }
    }

    fn keymap(mode: KeyMode, binds: &[(&str, &str)]) -> Keymap {
        let mut km = Keymap::default();
        for (key, action) in binds {
            let cmd = crate::keymap::action_by_name(action).map(|(_, c, _)| c.clone());
            km.bind(mode, Key::parse(key).unwrap(), cmd);
        }
        km
    }

    /// Like [`run_keys`], with the keys of a config file.
    fn run_with(km: &Keymap, mode: &Mode, keys: &[KeyEvent]) -> Vec<Command> {
        let mut st = KeyState::new(km.clone());
        keys.iter().filter_map(|&k| st.translate(mode, k)).collect()
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::from(KeyCode::Char(c))
    }

    #[test]
    fn f_switches_the_preview_to_the_whole_screen() {
        let p = Mode::Preview;
        assert_eq!(run(&p, &[ch('f')]), [Command::ToggleFullscreen]);
        // Not with Ctrl (the viewer's page down), not in the file list.
        assert!(run_keys(&p, &[ctrl('f')]).is_empty());
        assert_ne!(run(&Mode::Filer, &[ch('f')]), [Command::ToggleFullscreen]);
        // `[keys.preview]` moves it.
        let km = keymap(
            KeyMode::Preview,
            &[("f", "none"), ("z", "toggle_fullscreen")],
        );
        assert_eq!(run_with(&km, &p, &[key('z')]), [Command::ToggleFullscreen]);
        assert!(run_with(&km, &p, &[key('f')]).is_empty());
    }

    #[test]
    fn only_y_quits_from_the_quit_dialog() {
        let m = Mode::ConfirmQuit {
            running: 1,
            tasks: 0,
            back: Box::new(Mode::Filer),
        };
        assert_eq!(run(&m, &[ch('y')]), [Command::ConfirmQuit]);
        assert_eq!(run(&m, &[ch('Y')]), [Command::ConfirmQuit]);
        for k in [ch('q'), ch('n'), KeyCode::Esc, KeyCode::Enter] {
            assert_eq!(run(&m, &[k]), [Command::Back], "{k:?}");
        }
    }

    #[test]
    fn ctrl_r_reloads_the_config_and_only_y_uses_a_guarded_change() {
        let ctrl = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        assert_eq!(
            run_keys(&Mode::Filer, &[ctrl('r')]),
            [Command::ReloadConfig]
        );
        // Plain `r` still renames; Ctrl-r is no longer `r` there.
        assert_eq!(run_keys(&Mode::Filer, &[key('r')]), [Command::RenameStart]);
        // Elsewhere Ctrl-r is not a reload.
        let viewer = Mode::Preview;
        assert!(!run_keys(&viewer, &[ctrl('r')]).contains(&Command::ReloadConfig));
        let m = Mode::ConfirmReload {
            config: Box::default(),
            changes: vec!["new command \"Zip\": zip {files}".into()],
        };
        assert_eq!(run(&m, &[ch('y')]), [Command::ConfirmReload]);
        assert_eq!(run(&m, &[ch('Y')]), [Command::ConfirmReload]);
        for k in [ch('q'), ch('n'), KeyCode::Esc, KeyCode::Enter] {
            assert_eq!(run(&m, &[k]), [Command::Back], "{k:?}");
        }
        // Its key can be changed like any other action.
        let km = keymap(
            KeyMode::Filer,
            &[("F9", "reload_config"), ("ctrl-r", "none")],
        );
        let mut keys = KeyState::new(km);
        assert_eq!(
            keys.translate(&Mode::Filer, KeyEvent::from(KeyCode::F(9))),
            Some(Command::ReloadConfig)
        );
        assert_eq!(keys.translate(&Mode::Filer, ctrl('r')), None);
    }

    #[test]
    fn key_state_follows_a_reloaded_keymap() {
        let mut keys = KeyState::default();
        assert_eq!(keys.translate(&Mode::Filer, key('Q')), None);
        keys.follow(&keymap(KeyMode::Filer, &[("Q", "quit")]));
        assert_eq!(keys.translate(&Mode::Filer, key('Q')), Some(Command::Quit));
    }

    #[test]
    fn colon_opens_the_command_menu_and_its_keys_run_or_close() {
        let f = Mode::Filer;
        assert_eq!(run(&f, &[ch(':')]), [Command::CommandMenu]);
        let menu = Mode::Commands { selected: 0 };
        assert_eq!(
            run(&menu, &[ch('j'), KeyCode::Up, ch('G'), ch('g'), ch('g')]),
            [
                Command::MoveDown(1),
                Command::MoveUp(1),
                Command::GoBottom,
                Command::GoTop
            ]
        );
        assert_eq!(run(&menu, &[KeyCode::Enter]), [Command::Open]);
        for close in [ch(':'), ch('q'), KeyCode::Esc] {
            let cmd = if close == ch(':') {
                Command::CommandMenu
            } else {
                Command::Back
            };
            assert_eq!(run(&menu, &[close]), [cmd]);
        }
        assert_eq!(run(&menu, &[ch('?')]), [Command::Help]);
        // No count prefix in the menu.
        assert!(run(&menu, &[ch('5')]).is_empty());
    }

    #[test]
    fn a_command_key_from_the_config_runs_it_in_the_file_list_only() {
        let (config, errs) = crate::config::parse(
            "[[commands]]\nname = \"Zip\"\nrun = \"zip {files}\"\nkey = \"ctrl-z\"\n\n\
             [[commands]]\nname = \"Copy\"\nrun = \"cp {file} {other_dir}\"\nkey = \"c\"\n",
        );
        assert!(errs.is_empty(), "{errs:?}");
        let f = Mode::Filer;
        assert_eq!(
            run_with(&config.keys, &f, &[ctrl('z')]),
            [Command::RunExternal(0)]
        );
        // Replaces the default `c`; `F5` still copies.
        assert_eq!(
            run_with(&config.keys, &f, &[key('c')]),
            [Command::RunExternal(1)]
        );
        assert_eq!(
            run_with(&config.keys, &f, &[KeyEvent::from(KeyCode::F(5))]),
            [Command::CopyToOther]
        );
        let visual = Mode::Visual {
            anchor: PathBuf::from("/x"),
        };
        assert!(run_with(&config.keys, &visual, &[key('c')]).is_empty());
    }

    #[test]
    fn config_keys_add_replace_and_remove_bindings() {
        let km = keymap(
            KeyMode::Filer,
            &[
                ("c", "none"),
                ("C", "copy_to_other"),
                ("ctrl-n", "move_down"),
            ],
        );
        let f = Mode::Filer;
        assert!(run_with(&km, &f, &[key('c')]).is_empty());
        assert_eq!(run_with(&km, &f, &[key('C')]), [Command::CopyToOther]);
        assert_eq!(run_with(&km, &f, &[ctrl('n')]), [Command::MoveDown(1)]);
        // Other keys keep their defaults.
        assert_eq!(
            run_with(&km, &f, &[KeyEvent::from(KeyCode::F(5))]),
            [Command::CopyToOther]
        );
        assert_eq!(run_with(&km, &f, &[key('m')]), [Command::MoveToOther]);
        assert_eq!(run_with(&km, &f, &[ctrl('o')]), [Command::HistoryBack(1)]);
    }

    #[test]
    fn ctrl_with_a_plain_key_follows_its_change() {
        let km = keymap(
            KeyMode::Filer,
            &[("x", "none"), ("e", "yank"), ("o", "none")],
        );
        let f = Mode::Filer;
        assert!(run_with(&km, &f, &[ctrl('x')]).is_empty());
        assert_eq!(run_with(&km, &f, &[ctrl('e')]), [Command::Yank]);
        // `Ctrl` keys with a meaning of their own keep it.
        assert_eq!(run_with(&km, &f, &[ctrl('o')]), [Command::HistoryBack(1)]);
        let km = keymap(KeyMode::Filer, &[("b", "yank")]);
        assert!(run_with(&km, &f, &[ctrl('b')]).is_empty());
        let km = keymap(KeyMode::Viewer, &[("f", "back")]);
        assert_eq!(
            run_with(&km, &viewer(), &[ctrl('f')]),
            [Command::PageDown(1)]
        );
        let km = keymap(KeyMode::Preview, &[("o", "none")]);
        assert!(run_with(&km, &Mode::Preview, &[ctrl('o')]).is_empty());
    }

    #[test]
    fn config_keys_apply_only_to_their_mode() {
        let km = keymap(KeyMode::Filer, &[("j", "none"), ("q", "yank")]);
        assert!(run_with(&km, &Mode::Filer, &[key('j')]).is_empty());
        assert_eq!(
            run_with(&km, &viewer(), &[key('j')]),
            [Command::MoveDown(1)]
        );
        assert_eq!(run_with(&km, &viewer(), &[key('q')]), [Command::Back]);
        let visual = sample(KeyMode::Visual);
        assert_eq!(run_with(&km, &visual, &[key('q')]), [Command::Quit]);
    }

    #[test]
    fn config_keys_win_over_q_gg_g_and_counts() {
        let km = keymap(
            KeyMode::Filer,
            &[
                ("q", "yank"),
                ("Q", "quit"),
                ("g", "refresh"),
                ("G", "none"),
                ("5", "paste"),
            ],
        );
        let f = Mode::Filer;
        assert_eq!(run_with(&km, &f, &[key('q')]), [Command::Yank]);
        assert_eq!(run_with(&km, &f, &[key('Q')]), [Command::Quit]);
        assert_eq!(
            run_with(&km, &f, &[key('g'), key('g')]),
            [Command::Refresh, Command::Refresh]
        );
        assert!(run_with(&km, &f, &[key('G')]).is_empty());
        assert_eq!(run_with(&km, &f, &[key('5')]), [Command::Paste]);
        // Other digits still count, also for a changed key.
        let km = keymap(KeyMode::Filer, &[("J", "move_down")]);
        assert_eq!(
            run_with(&km, &f, &[key('3'), key('J')]),
            [Command::MoveDown(3)]
        );
        assert_eq!(
            run_with(&km, &f, &[key('1'), key('2'), key('j')]),
            [Command::MoveDown(12)]
        );
        // A changed key ends a pending `g`.
        assert_eq!(
            run_with(&km, &f, &[key('g'), key('J'), key('g')]),
            [Command::MoveDown(1)]
        );
    }

    #[test]
    fn config_keys_never_reach_dialogs_and_text_input() {
        let mut km = Keymap::default();
        for mode in KeyMode::ALL {
            km.bind(mode, Key::plain(KeyCode::Char('y')), None);
            km.bind(mode, Key::plain(KeyCode::Esc), None);
        }
        assert_eq!(
            run_with(&km, &search(), &[key('y')]),
            [Command::InsertChar('y')]
        );
        assert_eq!(
            run_with(&km, &rename(), &[KeyEvent::from(KeyCode::Esc)]),
            [Command::Back]
        );
        assert_eq!(
            run_with(&km, &confirm(), &[key('y')]),
            [Command::ConfirmDelete]
        );
    }

    #[test]
    fn question_mark_opens_and_closes_the_key_help() {
        for mode in KeyMode::ALL {
            assert_eq!(run(&sample(mode), &[ch('?')]), [Command::Help], "{mode:?}");
        }
        assert_eq!(run(&search(), &[ch('?')]), [Command::InsertChar('?')]);
        assert!(run(&confirm(), &[ch('?')]).is_empty());
        let help = Mode::Help {
            of: KeyMode::Filer,
            rows: Vec::new(),
            selected: 0,
            back: Box::new(Mode::Filer),
        };
        for close in [ch('?'), ch('q'), KeyCode::Esc, KeyCode::Enter] {
            assert_eq!(run(&help, &[close]), [Command::Back]);
        }
        assert_eq!(run(&help, &[ch('j')]), [Command::MoveDown(1)]);
        assert_eq!(run(&help, &[ch('g'), ch('g')]), [Command::GoTop]);
        assert_eq!(run(&help, &[ch('G')]), [Command::GoBottom]);
        assert!(run(&help, &[ch('x')]).is_empty());
    }

    /// Every key the help lists does what the help says, in every mode,
    /// with and without changed keys.
    #[test]
    fn the_key_help_matches_the_key_translation() {
        let changed: &[(&str, &str)] = &[
            ("q", "help"),
            ("Q", "quit"),
            ("g", "none"),
            ("G", "go_top"),
            ("j", "move_up"),
            ("ctrl-j", "move_down"),
            ("7", "back"),
            ("space", "page_down"),
        ];
        for mode in KeyMode::ALL {
            let allowed = crate::keymap::mode_actions(mode);
            let binds: Vec<(&str, &str)> = changed
                .iter()
                .copied()
                .filter(|(_, a)| *a == "none" || allowed.contains(a))
                .collect();
            for km in [Keymap::default(), keymap(mode, &binds)] {
                let m = sample(mode);
                for row in crate::keymap::help_rows(mode, &km) {
                    for k in row.keys.split(' ') {
                        let keys: Vec<KeyEvent> = match k {
                            "1-9" => continue,
                            "gg" => vec![key('g'), key('g')],
                            _ => {
                                let key = Key::parse(k).unwrap();
                                let mods = if key.ctrl {
                                    KeyModifiers::CONTROL
                                } else {
                                    KeyModifiers::NONE
                                };
                                vec![KeyEvent::new(key.code, mods)]
                            }
                        };
                        let got = run_with(&km, &m, &keys);
                        let names: Vec<_> = got.iter().map(crate::keymap::action_name).collect();
                        assert_eq!(names, [Some(row.action)], "{mode:?} {k}");
                    }
                }
            }
        }
    }
}
