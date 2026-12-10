use super::*;
use super::{
    dialogs::{centered_rect, fit_dialog, Para},
    help::{help_items, help_layout, wrap_to_width, HelpLayout},
    lists::{changes_footer, fit_hints},
    pane::{draw_pane, PaneExtras},
    status::status_info,
    view::draw_text_preview,
};
use crate::{
    app::Pane,
    columns,
    delete_confirm::DeleteKind,
    i18n::Tr,
    line_numbers::{self, LineNumbers},
    text_view::{self, PreviewContent},
};
use ratatui::widgets::{List, ListItem};
use ratatui::{backend::TestBackend, Terminal};
use std::path::PathBuf;
use std::time::SystemTime;
use unicode_width::UnicodeWidthStr;

mod dialogs;
mod harmless;
mod help;
mod lists;
mod menus;
mod numbers;
mod pane;
mod status;
mod view;

/// Japanese screens: every text of the main screens is translated, and
/// the key hints fit a pane half of 80 columns.
mod japanese;

fn render(items: &[PathBuf], kind: DeleteKind, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| draw_delete_dialog(f, items, kind, None))
        .unwrap();
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The screen after `draw`, one string per row (a wide character once).
fn dialog_rows(w: u16, h: u16, draw: impl FnOnce(&mut Frame)) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(draw).unwrap();
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| {
            let mut out = String::new();
            let mut x = 0;
            while x < w {
                let s = buf[(x, y)].symbol();
                out.push_str(s);
                x += UnicodeWidthStr::width(s).max(1) as u16;
            }
            out
        })
        .collect()
}

/// The text of a dialog, all rows joined, without spaces or borders.
fn squeezed(rows: &[String]) -> String {
    rows.concat()
        .chars()
        .filter(|c| !c.is_whitespace() && !"│─┌┐└┘".contains(*c))
        .collect()
}

/// Asserts that every piece of `wanted` (spaces left out) is on the
/// screen drawn by `draw` at 40x12 and 60x15, in English and Japanese.
fn shows_on_small_screens(what: &str, wanted: impl Fn() -> Vec<String>, draw: impl Fn(&mut Frame)) {
    use crate::i18n::{use_lang, Lang};
    for lang in [Lang::En, Lang::Ja] {
        let _lang = use_lang(lang);
        for (w, h) in [(40, 12), (60, 15)] {
            let rows = dialog_rows(w, h, &draw);
            let text = squeezed(&rows);
            for piece in wanted() {
                let piece: String = piece.split_whitespace().collect();
                assert!(
                    text.contains(&piece),
                    "{what} {lang:?} {w}x{h}: {piece}\n{}",
                    rows.join("\n")
                );
            }
        }
    }
}

/// An app asking about copying a long Japanese name onto one that
/// exists in the other pane.
fn paste_conflict_app() -> (tempfile::TempDir, App) {
    paste_conflict_app_named(&format!("{}.txt", "とても長い名前の会議の議事録".repeat(5)))
}

/// An app asking about copying `name` onto one that exists in the
/// other pane.
fn paste_conflict_app_named(name: &str) -> (tempfile::TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let name = name.to_string();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join(&name), "a").unwrap();
    std::fs::write(root.join("sub").join(&name), "b").unwrap();
    let mut app = App::with_panes(
        ratatui_image::picker::Picker::halfblocks(),
        root.clone(),
        root.join("sub"),
        root.clone(),
    )
    .unwrap();
    let at = app
        .left
        .items
        .iter()
        .position(|e| e.file_name() == name.as_str())
        .unwrap();
    app.left.selected = at;
    let _ = app.apply(crate::command::Command::CopyToOther);
    assert!(matches!(app.mode, Mode::PasteConflict { .. }));
    (tmp, app)
}

/// A name with an escape sequence and a right-to-left override.
const EVIL: &str = "a\u{1b}[2Jb\u{202e}txt.exe";

/// Neither the escape nor the override reaches the screen; the name
/// shows with `?` in their places.
fn harmless(rows: &[String]) {
    let text = rows.concat();
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(!text.contains('\u{202e}'), "{text:?}");
    assert!(text.contains("a?[2Jb?txt.exe"), "{}", rows.join("\n"));
}

/// A pane listing a directory, a file and a file with a wide name, with
/// fixed sizes and times, and the columns on.
fn columns_pane() -> (tempfile::TempDir, Pane, SystemTime) {
    use crate::vfs::{Entry, FileKind, Metadata};
    let tmp = tempfile::tempdir().unwrap();
    let mut pane = Pane::new(tmp.path().to_path_buf()).unwrap();
    pane.git = None;
    // 2025-03-14 12:00 UTC: not this year in any time zone.
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_hours(483_876);
    let meta = |kind, len| Metadata {
        kind,
        len,
        modified: Some(t),
        created: None,
        mode: Some(0o644),
    };
    let dir = tmp.path();
    pane.items = vec![
        Entry::new(dir.join("sub"), Some(meta(FileKind::Dir, 96)), true),
        Entry::new(
            dir.join("notes.txt"),
            Some(meta(FileKind::File, 4300)),
            false,
        ),
        Entry::new(
            dir.join("日本語のとても長いファイル名.md"),
            Some(meta(FileKind::File, 13 << 20)),
            false,
        ),
        Entry::new(dir.join("unreadable"), None, false),
    ];
    pane.show_columns = true;
    (tmp, pane, t)
}

/// A row as text: the cell after a wide character is skipped.
fn text(row: &[String]) -> String {
    let mut out = String::new();
    let mut skip = false;
    for cell in row {
        if !std::mem::take(&mut skip) {
            out.push_str(cell);
            skip = UnicodeWidthStr::width(cell.as_str()) == 2;
        }
    }
    out
}

/// The cells `from..` up to the right border, joined.
fn tail(row: &[String], from: usize) -> String {
    row[from..row.len() - 1].concat()
}

/// Every row of the screen.
fn full_screen(app: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| ui(f, app)).unwrap();
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect()
}
