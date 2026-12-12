use super::*;
use crate::app::{media_flags, prefetch_paths, Hiding, MessageLevel, Pane};
use crate::diff;
use crate::drop::{DropChoice, DropFrom};
use crate::fs_utils::{SortBy, DIRS_FIRST_ROW, REVERSE_ROW};
use crate::text_view::{self, PreviewContent, Renderer, TextDoc};
use ratatui_image::picker::Picker;
use std::fs;
use std::path::Path;
use std::sync::Arc;

mod copy;
mod files;
mod listing;
mod marks;
mod media;
mod moves;
mod open;
mod places;
mod prompt;
mod search;
mod view;
mod watch;

/// `Y` with `[agent] claude_ide` (#25): to the connected Claude Code
/// as `@` mentions, else as before.
#[cfg(unix)]
mod claude_ide;

#[cfg(unix)]
mod herdr;

/// `Y` in a real tmux of the test's own ([`crate::ade::tmux::tests`]).
#[cfg(unix)]
mod tmux;

/// `Y` in Rex, with a `rex` command of the test's own
/// ([`crate::ade::rex::tests::fake`]).
#[cfg(unix)]
mod rex;

/// A pane on an ssh host (an in-memory stand-in for the SFTP
/// filesystem): listing and file operations go through its `Fs`,
/// local-only features refuse.
mod elsewhere;

mod ai_guard;

/// Files dropped on kura: from outside (pasted paths) and dragged from
/// the other pane; see [`crate::drop`].
mod drops;

mod drops_elsewhere;

fn app_in(dir: &Path) -> App {
    App::with_dir(Picker::halfblocks(), dir.to_path_buf()).unwrap()
}

/// A temp dir with files `a`, `b`, `c`, `d` (sorted by name).
fn abcd() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c", "d"] {
        fs::write(tmp.path().join(name), name).unwrap();
    }
    tmp
}

fn selected_name(app: &App) -> String {
    let pane = app.current_pane();
    pane.items[pane.selected]
        .file_name()
        .to_string_lossy()
        .into_owned()
}

/// Indices of the marked entries, in list order.
fn marked(app: &App) -> Vec<usize> {
    let pane = app.current_pane();
    (0..pane.items.len())
        .filter(|&i| pane.marked.contains(pane.items[i].path()))
        .collect()
}

#[test]
fn pane_width_keys_change_the_ratio_of_the_active_pane() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    assert_eq!(app.layout.pane_ratio, 500);
    let _ = app.apply(Command::NarrowPane);
    assert_eq!(app.layout.pane_ratio, 450);
    let _ = app.apply(Command::WidenPane);
    let _ = app.apply(Command::WidenPane);
    assert_eq!(app.layout.pane_ratio, 550);
    // The right pane narrows by giving the left one more.
    app.switch_pane();
    let _ = app.apply(Command::NarrowPane);
    assert_eq!(app.layout.pane_ratio, 600);
    let _ = app.apply(Command::WidenPane);
    assert_eq!(app.layout.pane_ratio, 550);
    // Never past the limits.
    for _ in 0..30 {
        let _ = app.apply(Command::NarrowPane);
    }
    assert_eq!(app.layout.pane_ratio, crate::mouse::MAX_RATIO);
    let _ = app.apply(Command::EqualPanes);
    assert_eq!(app.layout.pane_ratio, 500);
    let _ = app.apply(Command::SetPaneRatio(5));
    assert_eq!(app.layout.pane_ratio, crate::mouse::MIN_RATIO);
    let _ = app.apply(Command::SetPaneRatio(333));
    assert_eq!(app.layout.pane_ratio, 333);
}

/// A name with an escape sequence and a right-to-left override.
const EVIL: &str = "a\u{1b}[2Jb\u{202e}txt";

/// Names in list order.
fn names(app: &App) -> Vec<String> {
    app.current_pane()
        .items
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

fn viewer_at_end(app: &App) -> bool {
    match &app.mode {
        Mode::Viewer { at_end, .. } => *at_end,
        _ => panic!("not in the viewer"),
    }
}

fn last_copy() -> Option<String> {
    crate::clipboard::LAST_COPY.with(|c| c.borrow_mut().take())
}

/// Only `dir` allowed to AI, with these `[ai] deny` entries.
fn deny_policy(dir: &Path, deny: &[&str]) -> crate::guard::Policy {
    let src = crate::guard::Sources {
        launch_dir: dir.to_path_buf(),
        deny: deny.iter().map(std::string::ToString::to_string).collect(),
        ..Default::default()
    };
    crate::guard::Policy::build(&src).0
}

/// Run git in `dir` for test setup; returns false if git is unavailable.
fn git(dir: &Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_WORK_TREE")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn names_of(pane: &crate::app::Pane) -> Vec<String> {
    pane.items
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

/// Type `text` into the open prompt and press `Enter` on it.
fn type_pattern(app: &mut App, start: Command, text: &str) {
    let _ = app.apply(start);
    assert!(matches!(app.mode, Mode::Pattern { .. }));
    for c in text.chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
    let _ = app.apply(Command::PatternCommit);
    assert!(matches!(app.mode, Mode::Filer));
}

fn message(app: &App) -> &str {
    app.message.as_ref().map_or("", |m| m.text.as_str())
}

/// `app_in(dir)` keeping its bookmarks in `state/kura/bookmarks`.
fn app_with_bookmarks(dir: &Path, state: &Path) -> App {
    let mut app = app_in(dir);
    app.bookmarks_file = Some(state.join("kura").join("bookmarks"));
    app
}

fn bookmark_file(app: &App) -> String {
    fs::read_to_string(app.bookmarks_file.as_ref().unwrap()).unwrap_or_default()
}

fn bookmark_rows(app: &App) -> Vec<(PathBuf, bool)> {
    let Mode::Dirs {
        kind: crate::history::DirListKind::Bookmarks,
        items,
        ..
    } = &app.mode
    else {
        panic!("bookmark list expected");
    };
    items
        .iter()
        .map(|r| {
            let now = std::time::Instant::now();
            let gone = app.dir_presence(&r.location, now) == crate::dir_check::Presence::Gone;
            (r.location.path().to_path_buf(), gone)
        })
        .collect()
}
