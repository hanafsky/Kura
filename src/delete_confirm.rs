//! Delete confirmation dialog: key handling and dialog contents.
//!
//! Kept free of terminal I/O so the behaviour can be unit tested.

use crossterm::event::KeyCode;
use std::path::PathBuf;

use crate::actions::display_name;
use crate::i18n::{tf, Tr};

/// How the confirmed items will be removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteKind {
    /// `x`: move to the OS trash.
    Normal,
    /// `X`: permanent delete that cannot be undone.
    Permanent,
}

/// Maximum number of file names listed in the dialog.
pub const MAX_LISTED_NAMES: usize = 10;

/// Outcome of a key press while the dialog is open.
#[derive(Debug, PartialEq, Eq)]
pub enum ConfirmAction {
    Delete,
    Cancel,
    /// Key has no meaning in the dialog; keep it open.
    Ignore,
}

/// Only `y` / `Y` confirms. Enter is treated as the default answer ("No").
#[expect(
    clippy::unnested_or_patterns,
    reason = "one key per pattern: site/tests read the keys from these arms"
)]
pub fn confirm_key(code: KeyCode) -> ConfirmAction {
    match code {
        KeyCode::Char('y') | KeyCode::Char('Y') => ConfirmAction::Delete,
        KeyCode::Char('n')
        | KeyCode::Char('N')
        | KeyCode::Char('q')
        | KeyCode::Esc
        | KeyCode::Enter => ConfirmAction::Cancel,
        _ => ConfirmAction::Ignore,
    }
}

/// Dialog title for the given kind.
pub fn dialog_title(kind: DeleteKind) -> &'static str {
    match kind {
        DeleteKind::Normal => Tr::new("Confirm Move to Trash", "ゴミ箱へ移す確認"),
        DeleteKind::Permanent => Tr::new("Confirm Permanent Deletion", "完全に削除する確認"),
    }
    .get()
}

/// Text lines shown inside the dialog (without borders).
///
/// `max_lines` is the number of rows available inside the dialog; the name
/// list is shortened (at most [`MAX_LISTED_NAMES`] names) so that the
/// question and the "(y/N)" prompt always fit. `host` is the ssh host the
/// items are on (which has no Trash).
pub fn dialog_lines(
    items: &[PathBuf],
    kind: DeleteKind,
    host: Option<&str>,
    max_lines: usize,
) -> Vec<String> {
    let n = items.len();
    let header = match kind {
        DeleteKind::Normal => vec![tf!("Move {n} item(s) to Trash?", "{n} 件をゴミ箱へ移す?")],
        DeleteKind::Permanent => vec![
            tf!("Permanently delete {n} item(s)?", "{n} 件を完全に削除する?"),
            // From `~/.ssh/config`.
            match host.map(crate::archive::shown) {
                Some(h) => tf!(
                    "This cannot be undone (no Trash on {h}).",
                    "元に戻せない ({h} にはゴミ箱がない)。"
                ),
                None => Tr::new("This cannot be undone.", "元に戻せない。")
                    .get()
                    .to_string(),
            },
        ],
    };
    // header + blank + names + blank + prompt
    let fixed = header.len() + 3;
    let room = max_lines.saturating_sub(fixed).min(MAX_LISTED_NAMES);

    let mut names: Vec<String> = Vec::new();
    if room > 0 && n > 0 {
        if n <= room {
            names.extend(
                items
                    .iter()
                    .map(|p| format!("  {}", crate::archive::shown(&display_name(p)))),
            );
        } else {
            // Reserve one row for the "and M more" line.
            let shown = room - 1;
            names.extend(
                items
                    .iter()
                    .take(shown)
                    .map(|p| format!("  {}", crate::archive::shown(&display_name(p)))),
            );
            names.push(tf!("  ... and {} more", "  ... ほか {} 件", n - shown));
        }
    }

    let mut lines = header;
    if !names.is_empty() {
        lines.push(String::new());
        lines.extend(names);
    }
    lines.push(String::new());
    lines.push(match kind {
        DeleteKind::Normal => Tr::new(
            "Press y to move to Trash, n/Esc/Enter to cancel (y/N)",
            "y: ゴミ箱へ移す  n/Esc/Enter: やめる (y/N)",
        )
        .get()
        .to_string(),
        DeleteKind::Permanent => Tr::new(
            "Press y to delete, n/Esc/Enter to cancel (y/N)",
            "y: 削除する  n/Esc/Enter: やめる (y/N)",
        )
        .get()
        .to_string(),
    });
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_question_makes_the_host_harmless() {
        let lines = dialog_lines(
            &[PathBuf::from("/a")],
            DeleteKind::Permanent,
            Some("h\u{1b}[2Jo\u{202e}st"),
            10,
        )
        .concat();
        assert!(!lines.contains(['\u{1b}', '\u{202e}']), "{lines:?}");
        assert!(lines.contains("h?[2Jo?st"), "{lines:?}");
    }

    fn paths(n: usize) -> Vec<PathBuf> {
        (0..n).map(|i| PathBuf::from(format!("/d/f{i}"))).collect()
    }

    #[test]
    fn only_y_confirms() {
        assert_eq!(confirm_key(KeyCode::Char('y')), ConfirmAction::Delete);
        assert_eq!(confirm_key(KeyCode::Char('Y')), ConfirmAction::Delete);
        for k in [
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Char('n'),
            KeyCode::Char('N'),
            KeyCode::Char('q'),
        ] {
            assert_eq!(confirm_key(k), ConfirmAction::Cancel, "{k:?}");
        }
        assert_eq!(confirm_key(KeyCode::Char('j')), ConfirmAction::Ignore);
    }

    #[test]
    fn lists_all_names_when_few() {
        let lines = dialog_lines(&paths(3), DeleteKind::Normal, None, 100);
        assert_eq!(lines[0], "Move 3 item(s) to Trash?");
        assert!(lines.contains(&"  f0".to_string()));
        assert!(lines.contains(&"  f2".to_string()));
        assert!(!lines.iter().any(|l| l.contains("more")));
        assert!(lines.last().unwrap().contains("(y/N)"));
    }

    #[test]
    fn truncates_long_lists() {
        let lines = dialog_lines(&paths(25), DeleteKind::Normal, None, 100);
        let names: Vec<_> = lines.iter().filter(|l| l.starts_with("  f")).collect();
        assert_eq!(names.len(), MAX_LISTED_NAMES - 1);
        assert!(lines.contains(&format!("  ... and {} more", 25 - (MAX_LISTED_NAMES - 1))));
    }

    #[test]
    fn exactly_max_names_needs_no_more_line() {
        let lines = dialog_lines(&paths(MAX_LISTED_NAMES), DeleteKind::Normal, None, 100);
        assert!(!lines.iter().any(|l| l.contains("more")));
    }

    #[test]
    fn fits_small_heights() {
        for (kind, question, min_h) in [
            (DeleteKind::Permanent, "Permanently delete 25", 5),
            (DeleteKind::Normal, "Move 25 item(s) to Trash?", 4),
        ] {
            for h in 0..20 {
                let lines = dialog_lines(&paths(25), kind, None, h);
                // Question and prompt are always present.
                assert!(lines[0].starts_with(question));
                assert!(lines.last().unwrap().contains("(y/N)"));
                if h >= min_h {
                    assert!(lines.len() <= h, "{kind:?} h={h} len={}", lines.len());
                }
            }
        }
    }

    #[test]
    fn only_permanent_warns_irreversible() {
        let lines = dialog_lines(&paths(1), DeleteKind::Permanent, None, 100);
        assert_eq!(lines[0], "Permanently delete 1 item(s)?");
        assert_eq!(lines[1], "This cannot be undone.");
        let normal = dialog_lines(&paths(1), DeleteKind::Normal, None, 100);
        assert_eq!(normal[0], "Move 1 item(s) to Trash?");
        assert!(!normal.iter().any(|l| l.contains("cannot be undone")));
        assert!(normal.last().unwrap().contains("move to Trash"));
        assert_ne!(
            dialog_title(DeleteKind::Normal),
            dialog_title(DeleteKind::Permanent)
        );
    }

    #[test]
    fn remote_deletion_says_there_is_no_trash() {
        let lines = dialog_lines(&paths(1), DeleteKind::Permanent, Some("web"), 100);
        assert_eq!(lines[1], "This cannot be undone (no Trash on web).");
    }
}
