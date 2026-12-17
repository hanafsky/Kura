//! The key hints at the bottom of the lists and the previews, made from
//! the keys in effect ([`crate::keymap::keys_for`], the same source as the
//! key help `?`), so that keys changed in the config file show there too.
//!
//! Each hint names the actions it is about and the keys the default hint
//! shows for them. A key the config moves elsewhere drops out; when none of
//! them is left, the action's first key from the config is shown instead
//! (else its first remaining default key), and an action with no key at
//! all is left out (with the hint, if it was the hint's only action).

use crossterm::event::KeyCode;

use crate::history::DirListKind;
use crate::i18n::Tr;
use crate::keymap::{keys_for, Key, KeyMode, Keymap};

/// What a hint says the keys do.
enum Text {
    /// One text for all its actions (`H/q/Esc: close`).
    Shared(Tr),
    /// One text per action, joined like the keys (`j/k: next/prev`).
    Each(&'static [Tr]),
}

/// One hint: its actions, each with the keys the default hint shows.
struct Hint {
    actions: &'static [(&'static str, &'static [Key])],
    text: Text,
}

const fn ch(c: char) -> Key {
    Key {
        code: KeyCode::Char(c),
        ctrl: false,
    }
}

const ENTER: Key = Key {
    code: KeyCode::Enter,
    ctrl: false,
};
const ESC: Key = Key {
    code: KeyCode::Esc,
    ctrl: false,
};

/// `Enter: <text>`
const fn open(text: Tr) -> Hint {
    Hint {
        actions: &[("open", &[ENTER])],
        text: Text::Shared(text),
    }
}

/// `<key>/q/Esc: close` for a list that `toggle` opened.
const fn close(toggle: &'static [(&'static str, &'static [Key])]) -> Hint {
    Hint {
        actions: toggle,
        text: Text::Shared(Tr::new("close", "閉じる")),
    }
}

const BACK: (&str, &[Key]) = ("back", &[ch('q'), ESC]);

const TAB: Key = Key {
    code: KeyCode::Tab,
    ctrl: false,
};

/// How a key is written in a hint: as in the config, with the named keys
/// capitalized (`Enter`, `Esc`, `Space`, `PageDown`).
fn label(key: Key) -> String {
    match key.code {
        _ if key.ctrl => key.label(),
        KeyCode::Char(' ') => "Space".into(),
        KeyCode::Char(_) | KeyCode::F(_) => key.label(),
        KeyCode::PageUp => "PageUp".into(),
        KeyCode::PageDown => "PageDown".into(),
        KeyCode::BackTab => "BackTab".into(),
        _ => {
            let name = key.label();
            let mut chars = name.chars();
            match chars.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + chars.as_str(),
                None => name,
            }
        }
    }
}

/// The keys shown for `action`: those of `shown` still bound to it, else
/// its first key from the config file (where it was moved to), else its
/// first remaining default key, else none.
fn keys(mode: KeyMode, keymap: &Keymap, action: &str, shown: &[Key]) -> Vec<Key> {
    let bound = keys_for(mode, keymap, action);
    let kept: Vec<Key> = shown
        .iter()
        .filter(|k| bound.contains(k))
        .copied()
        .collect();
    if !kept.is_empty() {
        return kept;
    }
    let from_config = bound.iter().find(|k| keymap.lookup(mode, **k).is_some());
    from_config.or(bound.first()).copied().into_iter().collect()
}

/// The key of `action` in the file list for a status line message, chosen
/// like a hint's key (`shown` is the one the default message names), or
/// `None` when the action has no key there.
pub fn filer_key(keymap: &Keymap, action: &str, shown: char) -> Option<String> {
    let keys = keys(KeyMode::Filer, keymap, action, &[ch(shown)]);
    keys.first().map(|k| label(*k))
}

/// `keys: text`, or `None` when none of its actions has a key.
fn render(mode: KeyMode, keymap: &Keymap, hint: &Hint) -> Option<String> {
    let mut keys_out = Vec::new();
    let mut texts = Vec::new();
    for (i, (action, shown)) in hint.actions.iter().enumerate() {
        let keys = keys(mode, keymap, action, shown);
        if keys.is_empty() {
            continue;
        }
        keys_out.extend(keys.into_iter().map(label));
        if let Text::Each(each) = hint.text {
            texts.push(each[i].get());
        }
    }
    if keys_out.is_empty() {
        return None;
    }
    let text = match hint.text {
        Text::Shared(t) => t.get().to_string(),
        Text::Each(_) => texts.join("/"),
    };
    Some(format!("{}: {text}", keys_out.join("/")))
}

/// The hints of `mode` joined by `sep`; empty when none is left.
fn line(mode: KeyMode, keymap: &Keymap, hints: &[&Hint], sep: &str) -> String {
    hints
        .iter()
        .filter_map(|h| render(mode, keymap, h))
        .collect::<Vec<_>>()
        .join(sep)
}

/// A line for the bottom border of a list: ` hints ` (empty: nothing).
fn framed(mode: KeyMode, keymap: &Keymap, hints: &[&Hint]) -> String {
    let line = line(mode, keymap, hints, "  ");
    if line.is_empty() {
        line
    } else {
        format!(" {line} ")
    }
}

/// The full-screen image / video / document preview; `pages` for a
/// document with more than one page, `video` for a video (`w` plays it).
#[cfg(test)]
pub fn preview(keymap: &Keymap, pages: bool, fullscreen: bool, video: bool) -> String {
    preview_of(keymap, pages, fullscreen, video, true)
}

/// [`preview`] of a file `on_disk` or not (inside an archive, #204: no
/// `o` and `w`, which need one).
pub fn preview_of(
    keymap: &Keymap,
    pages: bool,
    fullscreen: bool,
    video: bool,
    on_disk: bool,
) -> String {
    const MOVE: Hint = Hint {
        actions: &[("move_down", &[ch('j')]), ("move_up", &[ch('k')])],
        text: Text::Each(&[Tr::new("next", "次"), Tr::new("prev", "前")]),
    };
    const PAGE: Hint = Hint {
        actions: &[("page_down", &[ch(']')]), ("page_up", &[ch('[')])],
        text: Text::Shared(Tr::new("page", "ページ")),
    };
    const CLOSE: Hint = Hint {
        actions: &[("back", &[ENTER, ESC, ch('q')])],
        text: Text::Shared(Tr::new("close preview", "プレビューを閉じる")),
    };
    const OPEN: Hint = Hint {
        actions: &[("open_external", &[ch('o')])],
        text: Text::Shared(Tr::new("open in default app", "既定のアプリで開く")),
    };
    const PEN: Hint = Hint {
        actions: &[("annotate", &[ch('a')])],
        text: Text::Shared(Tr::new("red pen", "赤ペン")),
    };
    const FULL: Hint = Hint {
        actions: &[("toggle_fullscreen", &[ch('f')])],
        text: Text::Shared(Tr::new("full screen", "全画面")),
    };
    const HALF: Hint = Hint {
        actions: &[("toggle_fullscreen", &[ch('f')])],
        text: Text::Shared(Tr::new("half screen", "半分に戻す")),
    };
    const PLAY: Hint = Hint {
        actions: &[("play_video", &[ch('w')])],
        text: Text::Shared(Tr::new("play", "再生")),
    };
    let size = if fullscreen { &HALF } else { &FULL };
    let mut hints: Vec<&Hint> = if pages {
        vec![&MOVE, &PAGE, &CLOSE, size, &PEN]
    } else if video && on_disk {
        vec![&MOVE, &CLOSE, &PLAY, size, &PEN]
    } else {
        vec![&MOVE, &CLOSE, size, &PEN]
    };
    if on_disk {
        hints.push(&OPEN);
    }
    line(KeyMode::Preview, keymap, &hints, "   ")
}

/// The preview in the other pane (`P` in the file list).
pub fn pane_preview(keymap: &Keymap) -> String {
    const CLOSE: Hint = Hint {
        actions: &[("toggle_text_preview", &[ch('P')])],
        text: Text::Shared(Tr::new("close preview", "プレビューを閉じる")),
    };
    framed(KeyMode::Filer, keymap, &[&CLOSE])
}

/// The agent changes list (`A`); `send` when `Y` sends to an agent
/// (inside the TUI herdr) rather than copying.
pub fn changes(keymap: &Keymap, send: bool) -> String {
    const GO: Hint = open(Tr::new("go to file", "ファイルへ"));
    const EDIT: Hint = Hint {
        actions: &[("open_editor", &[ch('e')])],
        text: Text::Shared(Tr::new("edit", "編集")),
    };
    const SEND: Hint = Hint {
        actions: &[("copy_at_paths", &[ch('Y')])],
        text: Text::Shared(Tr::new("send @path", "@path を送る")),
    };
    const COPY: Hint = Hint {
        actions: &[("copy_at_paths", &[ch('Y')])],
        text: Text::Shared(Tr::new("copy @path", "@path をコピー")),
    };
    const MINE: Hint = Hint {
        actions: &[("toggle_my_changes", &[TAB])],
        text: Text::Shared(Tr::new("mine", "自分の操作")),
    };
    const CLOSE: Hint = close(&[("toggle_agent_changes", &[ch('A')]), BACK]);
    let y = if send { &SEND } else { &COPY };
    framed(KeyMode::Changes, keymap, &[&GO, &EDIT, y, &MINE, &CLOSE])
}

/// The list of what the user did (`Tab` in the agent changes list).
pub fn my_changes(keymap: &Keymap) -> String {
    const GO: Hint = open(Tr::new("go to file", "ファイルへ"));
    const PRIVATE: Hint = Hint {
        actions: &[("toggle_private", &[ch('p')])],
        text: Text::Shared(Tr::new("private mode", "プライベートモード")),
    };
    const AGENT: Hint = Hint {
        actions: &[("toggle_my_changes", &[TAB])],
        text: Text::Shared(Tr::new("agent's", "エージェントの変更")),
    };
    const CLOSE: Hint = close(&[BACK]);
    framed(KeyMode::MyChanges, keymap, &[&GO, &PRIVATE, &AGENT, &CLOSE])
}

/// The worktree list (`W`).
pub fn worktrees(keymap: &Keymap) -> String {
    const OPEN: Hint = open(Tr::new("open", "開く"));
    const RELOAD: Hint = Hint {
        actions: &[("refresh", &[ch('R')])],
        text: Text::Shared(Tr::new("reload", "読み直す")),
    };
    const CLOSE: Hint = close(&[("toggle_worktrees", &[ch('W')]), BACK]);
    framed(KeyMode::Worktrees, keymap, &[&OPEN, &RELOAD, &CLOSE])
}

/// The ssh host list (`S`).
pub fn hosts(keymap: &Keymap) -> String {
    const OPEN: Hint = open(Tr::new("open", "開く"));
    const CLOSE: Hint = close(&[("toggle_hosts", &[ch('S')]), BACK]);
    framed(KeyMode::Hosts, keymap, &[&OPEN, &CLOSE])
}

/// The folder history (`H`), the bookmarks (`B`), the zoxide list (`z`)
/// or the files found (`f`).
pub fn dirs(keymap: &Keymap, kind: DirListKind) -> String {
    const OPEN: Hint = open(Tr::new("open", "開く"));
    const REMOVE: Hint = Hint {
        actions: &[("remove_bookmark", &[ch('d')])],
        text: Text::Shared(Tr::new("remove", "消す")),
    };
    const HISTORY: Hint = close(&[("toggle_history", &[ch('H')]), BACK]);
    const BOOKMARKS: Hint = close(&[("toggle_bookmarks", &[ch('B')]), BACK]);
    match kind {
        DirListKind::History => framed(KeyMode::History, keymap, &[&OPEN, &HISTORY]),
        DirListKind::Bookmarks => framed(KeyMode::Bookmarks, keymap, &[&OPEN, &REMOVE, &BOOKMARKS]),
        // Its keys cannot be changed (see `crate::input::zoxide_key`).
        DirListKind::Zoxide => Tr::new(
            " type: narrow down  ↑/↓/Ctrl-n/Ctrl-p: move  Enter: open  Esc: close ",
            " 文字: 絞り込む  ↑/↓/Ctrl-n/Ctrl-p: 移動  Enter: 開く  Esc: 閉じる ",
        )
        .get()
        .to_string(),
        // Likewise (see `crate::input::find_key`).
        DirListKind::Find => Tr::new(
            " type: narrow down  ↑/↓/Ctrl-n/Ctrl-p: move  Enter: go to it  Ctrl-r: search again  Esc: close ",
            " 文字: 絞り込む  ↑/↓/Ctrl-n/Ctrl-p: 移動  Enter: そこへ移る  Ctrl-r: 探し直す  Esc: 閉じる ",
        )
        .get()
        .to_string(),
    }
}

/// The external command menu (`:`).
pub fn commands(keymap: &Keymap) -> String {
    const RUN: Hint = open(Tr::new("run", "実行"));
    const CLOSE: Hint = close(&[("command_menu", &[ch(':')]), BACK]);
    framed(KeyMode::Commands, keymap, &[&RUN, &CLOSE])
}

/// The compare menu (`=`).
pub fn compare(keymap: &Keymap) -> String {
    const MARK: Hint = open(Tr::new("compare", "比べる"));
    const CLOSE: Hint = close(&[("compare_dirs", &[ch('=')]), BACK]);
    framed(KeyMode::Compare, keymap, &[&MARK, &CLOSE])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;

    fn keymap(mode: KeyMode, binds: &[(&str, &str)]) -> Keymap {
        let mut km = Keymap::default();
        for (key, action) in binds {
            let cmd = crate::keymap::action_by_name(action).map(|(_, c, _)| c.clone());
            assert!(cmd.is_some() || *action == "none", "{action}");
            km.bind(mode, Key::parse(key).unwrap(), cmd);
        }
        km
    }

    #[test]
    fn the_defaults_give_the_same_hints_as_before() {
        let km = Keymap::default();
        assert_eq!(
            preview(&km, false, false, false),
            "j/k: next/prev   Enter/Esc/q: close preview   f: full screen   a: red pen   o: open in default app"
        );
        assert_eq!(
            preview(&km, false, false, true),
            "j/k: next/prev   Enter/Esc/q: close preview   w: play   f: full screen   a: red pen   o: open in default app"
        );
        assert_eq!(
            preview(&km, true, false, false),
            "j/k: next/prev   ]/[: page   Enter/Esc/q: close preview   f: full screen   a: red pen   o: open in default app"
        );
        // Inside an archive: no `o`, no `w`.
        let inside = preview_of(&km, false, false, true, false);
        assert!(
            !inside.contains("o: ") && !inside.contains("w: "),
            "{inside}"
        );
        assert!(inside.contains("a: red pen"), "{inside}");
        assert!(preview(&km, false, true, false)
            .contains("close preview   f: half screen   a: red pen   o: "));
        assert_eq!(pane_preview(&km), " P: close preview ");
        assert_eq!(
            changes(&km, true),
            " Enter: go to file  e: edit  Y: send @path  Tab: mine  A/q/Esc: close "
        );
        assert_eq!(
            changes(&km, false),
            " Enter: go to file  e: edit  Y: copy @path  Tab: mine  A/q/Esc: close "
        );
        assert_eq!(
            my_changes(&km),
            " Enter: go to file  p: private mode  Tab: agent's  q/Esc: close "
        );
        assert_eq!(worktrees(&km), " Enter: open  R: reload  W/q/Esc: close ");
        assert_eq!(hosts(&km), " Enter: open  S/q/Esc: close ");
        assert_eq!(
            dirs(&km, DirListKind::History),
            " Enter: open  H/q/Esc: close "
        );
        assert_eq!(
            dirs(&km, DirListKind::Bookmarks),
            " Enter: open  d: remove  B/q/Esc: close "
        );
        assert_eq!(commands(&km), " Enter: run  :/q/Esc: close ");
        assert_eq!(compare(&km), " Enter: compare  =/q/Esc: close ");
    }

    #[test]
    fn an_unbound_action_drops_out() {
        let km = keymap(KeyMode::Preview, &[("o", "none")]);
        assert_eq!(
            preview(&km, false, false, false),
            "j/k: next/prev   Enter/Esc/q: close preview   f: full screen   a: red pen"
        );
        // One key of a hint goes, the others stay.
        let km = keymap(KeyMode::Preview, &[("q", "none")]);
        assert_eq!(
            preview(&km, false, false, false),
            "j/k: next/prev   Enter/Esc: close preview   f: full screen   a: red pen   o: open in default app"
        );
        // An action with no key at all leaves its part of the hint.
        let km = keymap(KeyMode::Preview, &[("k", "none"), ("up", "none")]);
        assert!(preview(&km, false, false, false).starts_with("j: next   Enter"));
        // A key bound to another action is not this action's key any more.
        let km = keymap(KeyMode::Worktrees, &[("W", "refresh")]);
        assert_eq!(worktrees(&km), " Enter: open  R: reload  q/Esc: close ");
    }

    #[test]
    fn a_moved_action_shows_its_new_key() {
        let km = keymap(
            KeyMode::Bookmarks,
            &[("B", "none"), ("x", "toggle_bookmarks")],
        );
        assert_eq!(
            dirs(&km, DirListKind::Bookmarks),
            " Enter: open  d: remove  x/q/Esc: close "
        );
        let km = keymap(
            KeyMode::Filer,
            &[("P", "none"), ("ctrl-p", "toggle_text_preview")],
        );
        assert_eq!(pane_preview(&km), " ctrl-p: close preview ");
        let km = keymap(
            KeyMode::Changes,
            &[("Y", "none"), ("space", "copy_at_paths")],
        );
        assert!(changes(&km, false).contains("  Space: copy @path  "));
        // Other modes keep their hints.
        assert_eq!(
            dirs(&km, DirListKind::Bookmarks),
            " Enter: open  d: remove  B/q/Esc: close "
        );
    }

    #[test]
    fn without_the_shown_keys_the_first_key_in_effect_is_used() {
        // `back` keeps no key of the hint: its first remaining key shows.
        let km = keymap(
            KeyMode::Preview,
            &[
                ("enter", "none"),
                ("esc", "none"),
                ("q", "none"),
                ("x", "back"),
                ("z", "back"),
            ],
        );
        assert_eq!(
            preview(&km, false, false, false),
            "j/k: next/prev   x: close preview   f: full screen   a: red pen   o: open in default app"
        );
        // `j` gone: the next key of `move_down` (down) is shown.
        let km = keymap(KeyMode::Preview, &[("j", "none")]);
        assert!(preview(&km, false, false, false).starts_with("Down/k: next/prev"));
        // ... unless it was moved: then its new key, before the defaults
        // the hint does not show.
        let km = keymap(KeyMode::Preview, &[("j", "none"), ("J", "move_down")]);
        assert!(preview(&km, false, false, false).starts_with("J/k: next/prev"));
        let km = keymap(KeyMode::Preview, &[("]", "none"), ("n", "page_down")]);
        assert!(preview(&km, true, false, false).contains("   n/[: page   "));
        // A key added next to a shown one is not shown.
        let km = keymap(KeyMode::Hosts, &[("x", "toggle_hosts")]);
        assert_eq!(hosts(&km), " Enter: open  S/q/Esc: close ");
    }

    #[test]
    fn nothing_left_gives_an_empty_hint() {
        let km = keymap(KeyMode::Filer, &[("P", "none")]);
        assert_eq!(pane_preview(&km), "");
        let mut km = Keymap::default();
        for key in ["enter", "R", "W", "q", "esc"] {
            km.bind(KeyMode::Worktrees, Key::parse(key).unwrap(), None);
        }
        assert_eq!(worktrees(&km), "");
        km.bind(
            KeyMode::Worktrees,
            Key::parse("o").unwrap(),
            Some(Command::Open),
        );
        assert_eq!(worktrees(&km), " o: open ");
    }

    #[test]
    fn filer_keys_for_messages() {
        let km = Keymap::default();
        assert_eq!(filer_key(&km, "undo", 'u').as_deref(), Some("u"));
        let km = keymap(KeyMode::Filer, &[("u", "none"), ("U", "undo")]);
        assert_eq!(filer_key(&km, "undo", 'u').as_deref(), Some("U"));
        let km = keymap(KeyMode::Filer, &[("b", "none")]);
        assert_eq!(filer_key(&km, "toggle_bookmark", 'b'), None);
    }

    #[test]
    fn key_labels_in_hints() {
        let key = |s| label(Key::parse(s).unwrap());
        assert_eq!(key("enter"), "Enter");
        assert_eq!(key("esc"), "Esc");
        assert_eq!(key("space"), "Space");
        assert_eq!(key("pagedown"), "PageDown");
        assert_eq!(key("down"), "Down");
        assert_eq!(key("F5"), "F5");
        assert_eq!(key("q"), "q");
        assert_eq!(key("Q"), "Q");
        assert_eq!(key("ctrl-o"), "ctrl-o");
    }
}
