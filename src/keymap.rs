//! Key map overrides from the config file (`[keys.<mode>]`) and the names
//! they use: the action names ([`ACTIONS`]), the mode names
//! ([`KeyMode`]) and the key notation ([`Key`]).
//!
//! The default bindings stay in [`crate::input`]; a [`Keymap`] only holds
//! what the config file changes and is looked up before them.

use crossterm::event::KeyCode;
use std::collections::HashMap;

use crate::command::Command;
use crate::compare::CompareBy;
use crate::delete_confirm::DeleteKind;
use crate::history::DirListKind;
use crate::i18n::Tr;
use crate::mode::Mode;

/// Every action a key can be bound to: name (snake_case of the
/// [`Command`] variant), command and a one-line description.
///
/// Dialog and text input commands (typing a character, answering the
/// delete or paste dialog, ...) are not here: those keys cannot be changed.
pub const ACTIONS: &[(&str, Command, Tr)] = &[
    ("quit", Command::Quit, Tr::new("Quit kura", "kura を終了")),
    (
        "move_down",
        Command::MoveDown(1),
        Tr::new("Move down", "下へ移動"),
    ),
    (
        "move_up",
        Command::MoveUp(1),
        Tr::new("Move up", "上へ移動"),
    ),
    (
        "page_down",
        Command::PageDown(1),
        Tr::new("Page down", "1 画面下へ"),
    ),
    (
        "page_up",
        Command::PageUp(1),
        Tr::new("Page up", "1 画面上へ"),
    ),
    (
        "half_page_down",
        Command::HalfPageDown(1),
        Tr::new("Half page down", "半画面下へ"),
    ),
    (
        "half_page_up",
        Command::HalfPageUp(1),
        Tr::new("Half page up", "半画面上へ"),
    ),
    ("go_top", Command::GoTop, Tr::new("Go to the top", "先頭へ")),
    (
        "go_bottom",
        Command::GoBottom,
        Tr::new("Go to the bottom", "末尾へ"),
    ),
    (
        "move_left",
        Command::MoveLeft,
        Tr::new("Left pane / parent directory", "左ペイン／親フォルダへ"),
    ),
    (
        "move_right",
        Command::MoveRight,
        Tr::new("Right pane / parent directory", "右ペイン／親フォルダへ"),
    ),
    ("open", Command::Open, Tr::new("Open", "開く")),
    (
        "open_external",
        Command::OpenExternal,
        Tr::new("Open with the default app", "既定のアプリで開く"),
    ),
    (
        "open_editor",
        Command::OpenEditor,
        Tr::new("Open in the editor", "エディタで開く"),
    ),
    (
        "play_video",
        Command::PlayVideo,
        Tr::new(
            "Play the video in the terminal with mpv (q to come back)",
            "動画を端末の中で mpv で再生（q で戻る）",
        ),
    ),
    (
        "toggle_mark",
        Command::ToggleMark,
        Tr::new("Mark / unmark", "マーク／解除"),
    ),
    (
        "mark_pattern",
        Command::MarkPattern,
        Tr::new(
            "Mark files by pattern (folders: end it with /)",
            "パターンでファイルに印を付ける（末尾に / でフォルダ）",
        ),
    ),
    (
        "unmark_pattern",
        Command::UnmarkPattern,
        Tr::new(
            "Unmark files by pattern (folders: end it with /)",
            "パターンでファイルの印を外す（末尾に / でフォルダ）",
        ),
    ),
    (
        "invert_marks",
        Command::InvertMarks,
        Tr::new("Invert the marks", "印を反転"),
    ),
    (
        "compare_dirs",
        Command::CompareDirs,
        Tr::new(
            "Compare the two folders and mark the differences",
            "左右のフォルダを比べて違うものに印を付ける",
        ),
    ),
    (
        "compare_names",
        Command::Compare(CompareBy::Name),
        Tr::new(
            "Compare the two folders by name",
            "左右のフォルダを名前で比べる",
        ),
    ),
    (
        "compare_times",
        Command::Compare(CompareBy::Time),
        Tr::new(
            "Compare the two folders by modified time",
            "左右のフォルダを更新日時で比べる",
        ),
    ),
    (
        "compare_sizes",
        Command::Compare(CompareBy::Size),
        Tr::new(
            "Compare the two folders by size",
            "左右のフォルダを大きさで比べる",
        ),
    ),
    (
        "compare_contents",
        Command::Compare(CompareBy::Contents),
        Tr::new(
            "Compare the two folders by contents",
            "左右のフォルダを中身で比べる",
        ),
    ),
    (
        "mask",
        Command::Mask,
        Tr::new(
            "Show only names matching a pattern",
            "パターンに合う名前だけ表示",
        ),
    ),
    (
        "visual_start",
        Command::VisualStart,
        Tr::new("Select a range", "範囲選択"),
    ),
    (
        "yank",
        Command::Yank,
        Tr::new("Copy to the clipboard", "クリップボードにコピー"),
    ),
    (
        "paste",
        Command::Paste,
        Tr::new("Paste the clipboard here", "ここに貼り付け"),
    ),
    (
        "copy_to_other",
        Command::CopyToOther,
        Tr::new("Copy to the other pane", "反対のペインへコピー"),
    ),
    (
        "move_to_other",
        Command::MoveToOther,
        Tr::new("Move to the other pane", "反対のペインへ移動"),
    ),
    (
        "sync_from_other",
        Command::SyncFromOther,
        Tr::new(
            "Open the other pane's folder here",
            "反対のペインのフォルダをここで開く",
        ),
    ),
    (
        "sync_to_other",
        Command::SyncToOther,
        Tr::new(
            "Open this folder in the other pane",
            "このフォルダを反対のペインで開く",
        ),
    ),
    (
        "copy_at_paths",
        Command::CopyAtPaths,
        Tr::new(
            "Send @paths to an agent / Claude Code (/ide) / clipboard",
            "@path をエージェント／Claude Code（/ide）／クリップボードへ",
        ),
    ),
    (
        "copy_files",
        Command::CopyFiles,
        Tr::new(
            "Copy as files to the clipboard (to paste in Finder, Slack...)",
            "ファイルとしてクリップボードへ（Finder や Slack などに貼る）",
        ),
    ),
    (
        "copy_names",
        Command::CopyNames,
        Tr::new(
            "Copy the names or paths to the clipboard as text",
            "名前やパスを文字としてクリップボードへ",
        ),
    ),
    (
        "delete",
        Command::Delete(DeleteKind::Normal),
        Tr::new("Move to the Trash", "ゴミ箱へ"),
    ),
    (
        "delete_permanent",
        Command::Delete(DeleteKind::Permanent),
        Tr::new("Delete permanently", "完全に削除"),
    ),
    (
        "rename_start",
        Command::RenameStart,
        Tr::new("Rename", "名前を変更"),
    ),
    (
        "bulk_rename",
        Command::BulkRename,
        Tr::new(
            "Rename the marked entries (or all) in the editor",
            "印を付けた項目 (無ければ全部) の名前をエディタで変える",
        ),
    ),
    (
        "search_start",
        Command::SearchStart,
        Tr::new("Search", "検索"),
    ),
    (
        "search_next",
        Command::SearchNext,
        Tr::new("Next match", "次の一致"),
    ),
    (
        "search_prev",
        Command::SearchPrev,
        Tr::new("Previous match", "前の一致"),
    ),
    (
        "sort_menu",
        Command::SortMenu,
        Tr::new("Sort menu", "ソートメニュー"),
    ),
    (
        "toggle_git_filter",
        Command::ToggleGitFilter,
        Tr::new("Show only git changes", "git の変更だけ表示"),
    ),
    (
        "toggle_hidden",
        Command::ToggleHidden,
        Tr::new(
            "Hidden files: show all / hide / back",
            "隠しファイル: すべて表示／隠す／戻す",
        ),
    ),
    (
        "toggle_ignored",
        Command::ToggleIgnored,
        Tr::new(
            "Show / hide git-ignored files",
            "git に無視されるファイルの表示／非表示",
        ),
    ),
    (
        "toggle_columns",
        Command::ToggleColumns,
        Tr::new("Size and date columns", "サイズと日時の列"),
    ),
    (
        "count_sizes",
        Command::CountSizes,
        Tr::new(
            "Add up the size of the folder (or the marked folders)",
            "フォルダ（印があれば印の付いたフォルダ）の中身の合計を計算",
        ),
    ),
    ("diff", Command::Diff, Tr::new("Diff", "差分")),
    (
        "toggle_text_preview",
        Command::ToggleTextPreview,
        Tr::new(
            "Preview in the other pane (an archive: its contents)",
            "反対のペインにプレビュー（圧縮ファイルは中身の一覧）",
        ),
    ),
    (
        "toggle_markdown",
        Command::ToggleMarkdown,
        Tr::new(
            "Markdown: rendered / source; HTML: image / text",
            "Markdown: 整形表示／元のテキスト、HTML: 画像／テキスト",
        ),
    ),
    ("refresh", Command::Refresh, Tr::new("Reload", "読み直す")),
    (
        "toggle_agent_changes",
        Command::ToggleAgentChanges,
        Tr::new("Files the agent changed", "エージェントが変更したファイル"),
    ),
    (
        "toggle_my_changes",
        Command::ToggleMyChanges,
        Tr::new(
            "What I did to files (the log for AI)",
            "自分がファイルにしたこと (AI 向けの記録)",
        ),
    ),
    (
        "toggle_private",
        Command::TogglePrivate,
        Tr::new(
            "Private mode: stop / start logging what I do",
            "プライベートモード: 操作の記録を止める／戻す",
        ),
    ),
    (
        "toggle_worktrees",
        Command::ToggleWorktrees,
        Tr::new("Git worktrees", "git の worktree"),
    ),
    (
        "toggle_hosts",
        Command::ToggleHosts,
        Tr::new("ssh hosts", "ssh の接続先"),
    ),
    (
        "history_back",
        Command::HistoryBack(1),
        Tr::new("Back in the history", "履歴を戻る"),
    ),
    (
        "history_forward",
        Command::HistoryForward(1),
        Tr::new("Forward in the history", "履歴を進む"),
    ),
    (
        "toggle_history",
        Command::ToggleHistory,
        Tr::new("Folder history", "フォルダの履歴"),
    ),
    (
        "toggle_bookmark",
        Command::ToggleBookmark,
        Tr::new(
            "Bookmark this folder / remove",
            "このフォルダをお気に入りに登録／解除",
        ),
    ),
    (
        "toggle_bookmarks",
        Command::ToggleBookmarks,
        Tr::new("Bookmarks", "お気に入り"),
    ),
    (
        "zoxide",
        Command::Zoxide,
        Tr::new(
            "Folders zoxide knows (type to narrow down)",
            "zoxide が覚えているフォルダ (文字を打って絞り込む)",
        ),
    ),
    (
        "find",
        Command::Find,
        Tr::new(
            "Find files by name under this folder (type to narrow down)",
            "このフォルダ以下のファイルを名前で探す (文字を打って絞り込む)",
        ),
    ),
    (
        "remove_bookmark",
        Command::RemoveBookmark,
        Tr::new("Remove the bookmark", "お気に入りから消す"),
    ),
    (
        "make_dir_start",
        Command::MakeDirStart,
        Tr::new("New folder", "フォルダを作る"),
    ),
    (
        "undo",
        Command::Undo,
        Tr::new(
            "Undo the last file operation",
            "直前のファイル操作を取り消す",
        ),
    ),
    (
        "command_menu",
        Command::CommandMenu,
        Tr::new("External commands", "外部コマンド"),
    ),
    (
        "reload_config",
        Command::ReloadConfig,
        Tr::new("Read the config file again", "設定ファイルを読み直す"),
    ),
    (
        "sort_confirm",
        Command::SortConfirm,
        Tr::new("Sort by this", "この順でソート"),
    ),
    (
        "sort_reverse",
        Command::SortReverse,
        Tr::new("Reverse the order", "逆順"),
    ),
    (
        "annotate",
        Command::Annotate,
        Tr::new(
            "Red pen: mark up the image and send it to the agent",
            "赤ペン: 画像に書き込んでエージェントに送る",
        ),
    ),
    (
        "toggle_fullscreen",
        Command::ToggleFullscreen,
        Tr::new(
            "Preview over the whole screen / in the other pane",
            "プレビューを全画面／反対のペインで見る",
        ),
    ),
    (
        "rotate_right",
        Command::RotateRight,
        Tr::new(
            "Turn the image 90° clockwise (the file is not changed)",
            "画像を右に 90° 回して見る（ファイルは変えない）",
        ),
    ),
    (
        "rotate_left",
        Command::RotateLeft,
        Tr::new(
            "Turn the image 90° counterclockwise (the file is not changed)",
            "画像を左に 90° 回して見る（ファイルは変えない）",
        ),
    ),
    (
        "zoom_in",
        Command::ZoomIn,
        Tr::new(
            "Zoom the image in (made again with more pixels)",
            "画像を拡大する（細かく作り直す）",
        ),
    ),
    (
        "zoom_out",
        Command::ZoomOut,
        Tr::new("Zoom the image out", "画像を縮小する"),
    ),
    (
        "zoom_reset",
        Command::ZoomReset,
        Tr::new("Show the whole image again", "画像の全体に戻す"),
    ),
    (
        "pan_left",
        Command::PanLeft,
        Tr::new("Move the zoomed view left", "拡大した表示を左へ動かす"),
    ),
    (
        "pan_down",
        Command::PanDown,
        Tr::new("Move the zoomed view down", "拡大した表示を下へ動かす"),
    ),
    (
        "pan_up",
        Command::PanUp,
        Tr::new("Move the zoomed view up", "拡大した表示を上へ動かす"),
    ),
    (
        "pan_right",
        Command::PanRight,
        Tr::new("Move the zoomed view right", "拡大した表示を右へ動かす"),
    ),
    (
        "narrow_pane",
        Command::NarrowPane,
        Tr::new("Make this pane narrower", "このペインを狭める"),
    ),
    (
        "widen_pane",
        Command::WidenPane,
        Tr::new("Make this pane wider", "このペインを広げる"),
    ),
    (
        "equal_panes",
        Command::EqualPanes,
        Tr::new("Make both panes equally wide", "左右のペインを同じ幅に戻す"),
    ),
    (
        "cancel_task",
        Command::CancelTask,
        Tr::new(
            "Cancel the task running in the background (folder size, copy, move, delete, Trash, compare)",
            "バックグラウンドの作業（フォルダの合計・コピー・移動・削除・ゴミ箱・比較）を止める",
        ),
    ),
    (
        "back",
        Command::Back,
        Tr::new("Close / back", "閉じる／戻る"),
    ),
    ("help", Command::Help, Tr::new("Key help", "キーの一覧")),
];

/// The actions of [`ACTIONS`] an AI may ask for (`kura msg do <action>`):
/// moving the cursor, switching panes, moving between folders (each folder
/// checked by the AI guard), marks, the preview, sorting, what is shown,
/// and `copy_to_other` (`c`, every source and the destination checked).
///
/// Actions that delete, rename, move or overwrite files, paste, quit,
/// reload the config, open files in other programs, run commands or hand
/// paths to an agent are not here: whatever is not listed is refused.
pub const AI_ACTIONS: &[&str] = &[
    "move_down",
    "move_up",
    "page_down",
    "page_up",
    "half_page_down",
    "half_page_up",
    "go_top",
    "go_bottom",
    "move_left",
    "move_right",
    "sync_from_other",
    "sync_to_other",
    "history_back",
    "history_forward",
    "toggle_mark",
    "invert_marks",
    "compare_names",
    "compare_times",
    "compare_sizes",
    "toggle_text_preview",
    "toggle_markdown",
    "sort_menu",
    "sort_confirm",
    "sort_reverse",
    "toggle_git_filter",
    "toggle_hidden",
    "toggle_ignored",
    "toggle_columns",
    "refresh",
    "copy_to_other",
    "back",
];

/// The action `name` if an AI may ask for it ([`AI_ACTIONS`]).
pub fn ai_action(name: &str) -> Option<&'static (&'static str, Command, Tr)> {
    AI_ACTIONS
        .contains(&name)
        .then(|| action_by_name(name))
        .flatten()
}

/// The value that removes a key's binding.
pub const UNBIND: &str = "none";

/// Name of an action, if it is in [`ACTIONS`] (counts are ignored).
pub fn action_name(cmd: &Command) -> Option<&'static str> {
    let cmd = cmd.clone().with_count(0);
    ACTIONS
        .iter()
        .find(|(_, c, _)| c.clone().with_count(0) == cmd)
        .map(|(name, _, _)| *name)
}

/// The action with this name.
pub fn action_by_name(name: &str) -> Option<&'static (&'static str, Command, Tr)> {
    ACTIONS.iter().find(|(n, _, _)| *n == name)
}

/// The modes whose keys can be changed (`[keys.<name>]`). Dialogs, text
/// input and the key help keep their keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyMode {
    Filer,
    Visual,
    Viewer,
    Diff,
    Preview,
    Changes,
    MyChanges,
    Worktrees,
    Hosts,
    History,
    Bookmarks,
    Commands,
    Sort,
    Compare,
}

impl KeyMode {
    pub const ALL: [KeyMode; 14] = [
        KeyMode::Filer,
        KeyMode::Visual,
        KeyMode::Viewer,
        KeyMode::Diff,
        KeyMode::Preview,
        KeyMode::Changes,
        KeyMode::MyChanges,
        KeyMode::Worktrees,
        KeyMode::Hosts,
        KeyMode::History,
        KeyMode::Bookmarks,
        KeyMode::Commands,
        KeyMode::Sort,
        KeyMode::Compare,
    ];

    /// Name in the config file (`[keys.<name>]`).
    pub fn name(self) -> &'static str {
        match self {
            KeyMode::Filer => "filer",
            KeyMode::Visual => "visual",
            KeyMode::Viewer => "viewer",
            KeyMode::Diff => "diff",
            KeyMode::Preview => "preview",
            KeyMode::Changes => "changes",
            KeyMode::MyChanges => "my_changes",
            KeyMode::Worktrees => "worktrees",
            KeyMode::Hosts => "hosts",
            KeyMode::History => "history",
            KeyMode::Bookmarks => "bookmarks",
            KeyMode::Commands => "commands",
            KeyMode::Sort => "sort",
            KeyMode::Compare => "compare",
        }
    }

    pub fn from_name(name: &str) -> Option<KeyMode> {
        KeyMode::ALL.into_iter().find(|m| m.name() == name)
    }

    /// Title of the key help (in English, as the agent guide and the
    /// schema use it).
    pub fn title(self) -> &'static str {
        self.title_tr().en
    }

    /// [`KeyMode::title`] in both languages, for the screen.
    pub fn title_tr(self) -> Tr {
        match self {
            KeyMode::Filer => Tr::new("file list", "ファイル一覧"),
            KeyMode::Visual => Tr::new("range selection", "範囲選択"),
            KeyMode::Viewer => Tr::new("text viewer", "テキストビューア"),
            KeyMode::Diff => Tr::new("diff viewer", "差分ビューア"),
            KeyMode::Preview => Tr::new("preview", "プレビュー"),
            KeyMode::Changes => Tr::new("agent changes", "エージェントの変更"),
            KeyMode::MyChanges => Tr::new("my changes", "自分の操作"),
            KeyMode::Worktrees => Tr::new("worktrees", "worktree"),
            KeyMode::Hosts => Tr::new("ssh hosts", "ssh の接続先"),
            KeyMode::History => Tr::new("folder history", "フォルダの履歴"),
            KeyMode::Bookmarks => Tr::new("bookmarks", "お気に入り"),
            KeyMode::Commands => Tr::new("external commands", "外部コマンド"),
            KeyMode::Sort => Tr::new("sort menu", "ソートメニュー"),
            KeyMode::Compare => Tr::new("compare menu", "比較メニュー"),
        }
    }

    /// The mode whose keys apply in `mode`, if they can be changed.
    pub fn of(mode: &Mode) -> Option<KeyMode> {
        Some(match mode {
            Mode::Filer => KeyMode::Filer,
            Mode::Visual { .. } => KeyMode::Visual,
            Mode::Viewer { diff: true, .. } => KeyMode::Diff,
            Mode::Viewer { .. } => KeyMode::Viewer,
            Mode::Preview => KeyMode::Preview,
            Mode::Changes { .. } => KeyMode::Changes,
            Mode::MyChanges { .. } => KeyMode::MyChanges,
            Mode::Worktrees { .. } => KeyMode::Worktrees,
            Mode::Hosts { .. } => KeyMode::Hosts,
            Mode::Dirs {
                kind: DirListKind::History,
                ..
            } => KeyMode::History,
            Mode::Dirs {
                kind: DirListKind::Bookmarks,
                ..
            } => KeyMode::Bookmarks,
            Mode::Sort { .. } => KeyMode::Sort,
            Mode::Compare { .. } => KeyMode::Compare,
            Mode::Commands { .. } => KeyMode::Commands,
            Mode::ConfirmDelete { .. }
            | Mode::PasteConflict { .. }
            | Mode::ConfirmTransfer { .. }
            | Mode::Drop { .. }
            | Mode::CopyNames { .. }
            | Mode::ConfirmQuit { .. }
            | Mode::ConfirmReload { .. }
            | Mode::SendTarget { .. }
            | Mode::Plan
            | Mode::Annotate { .. }
            | Mode::ConfirmUndo { .. }
            | Mode::ConfirmBulkRename { .. }
            | Mode::AskEdit
            | Mode::Search { .. }
            | Mode::Rename { .. }
            | Mode::MakeDir { .. }
            | Mode::Pattern { .. }
            // Typing narrows these lists down: their keys are fixed.
            | Mode::Dirs {
                kind: DirListKind::Zoxide | DirListKind::Find,
                ..
            }
            | Mode::Help { .. } => return None,
        })
    }
}

/// A key as written in the config file: `"a"`, `"A"`, `"ctrl-o"`, `"F5"`,
/// `"enter"`, `"<"`, ... Modifiers other than Ctrl are not part of a key
/// (an upper-case letter is just that letter).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub code: KeyCode,
    pub ctrl: bool,
}

/// Names of the keys that are not a single character.
pub const NAMED_KEYS: &[(&str, KeyCode)] = &[
    ("enter", KeyCode::Enter),
    ("esc", KeyCode::Esc),
    ("tab", KeyCode::Tab),
    ("backtab", KeyCode::BackTab),
    ("backspace", KeyCode::Backspace),
    ("space", KeyCode::Char(' ')),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("pageup", KeyCode::PageUp),
    ("pagedown", KeyCode::PageDown),
    ("insert", KeyCode::Insert),
    ("delete", KeyCode::Delete),
];

impl Key {
    pub fn plain(code: KeyCode) -> Self {
        Key { code, ctrl: false }
    }

    #[cfg(test)]
    pub fn ctrl(code: KeyCode) -> Self {
        Key { code, ctrl: true }
    }

    /// Read the config notation. Names (`enter`, `ctrl-`, `F5`, ...) are
    /// case-insensitive; a single character is taken as written.
    pub fn parse(s: &str) -> Result<Key, crate::i18n::Text> {
        let invalid = || crate::i18n::tt!("unknown key \"{s}\"", "知らないキー \"{s}\"");
        let lower = s.to_ascii_lowercase();
        let (ctrl, rest) = match lower
            .strip_prefix("ctrl-")
            .or_else(|| lower.strip_prefix("ctrl+"))
        {
            // Keep the case of a single character after the prefix.
            Some(r) if !r.is_empty() => (true, &s[s.len() - r.len()..]),
            _ => (false, s),
        };
        let mut chars = rest.chars();
        let code = match (chars.next(), chars.next()) {
            (Some(c), None) if !c.is_control() => {
                // Ctrl with a letter arrives as the lower-case letter.
                KeyCode::Char(if ctrl { c.to_ascii_lowercase() } else { c })
            }
            _ => {
                let name = rest.to_ascii_lowercase();
                if let Some((_, code)) = NAMED_KEYS.iter().find(|(n, _)| *n == name) {
                    *code
                } else if let Some(n) = name
                    .strip_prefix('f')
                    .and_then(|n| n.parse::<u8>().ok())
                    .filter(|n| (1..=12).contains(n))
                {
                    KeyCode::F(n)
                } else {
                    return Err(invalid());
                }
            }
        };
        Ok(Key { code, ctrl })
    }

    /// The config notation, as [`Key::parse`] reads it.
    pub fn label(&self) -> String {
        let base = match self.code {
            KeyCode::Char(' ') => "space".to_string(),
            KeyCode::Char(c) => c.to_string(),
            KeyCode::F(n) => format!("F{n}"),
            code => NAMED_KEYS
                .iter()
                .find(|(_, c)| *c == code)
                .map_or_else(|| format!("{code:?}"), |(n, _)| n.to_string()),
        };
        if self.ctrl {
            format!("ctrl-{base}")
        } else {
            base
        }
    }
}

/// The keys the config file changes, per mode: a command, or `None` for a
/// key whose binding was removed (`"none"`). Empty by default (and always
/// in tests): every key keeps its default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keymap {
    modes: HashMap<KeyMode, Vec<(Key, Option<Command>)>>,
}

impl Keymap {
    /// Bind `key` in `mode` (`None` removes its binding). A later binding
    /// of the same key replaces an earlier one.
    pub fn bind(&mut self, mode: KeyMode, key: Key, cmd: Option<Command>) {
        let keys = self.modes.entry(mode).or_default();
        keys.retain(|(k, _)| *k != key);
        keys.push((key, cmd));
    }

    /// What the config file says about `key` in `mode`: `None` when it
    /// does not mention it, `Some(None)` when the key was unbound.
    #[expect(clippy::option_option, reason = "three answers, see above")]
    pub fn lookup(&self, mode: KeyMode, key: Key) -> Option<Option<Command>> {
        self.modes
            .get(&mode)?
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, cmd)| cmd.clone())
    }

    /// The changed keys of `mode`, in the order they were bound.
    pub fn overrides(&self, mode: KeyMode) -> &[(Key, Option<Command>)] {
        self.modes.get(&mode).map_or(&[], Vec::as_slice)
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.modes.values().all(Vec::is_empty)
    }
}

/// The actions that do something in `mode`: those its default keys give,
/// plus `quit` and `help`. Only these can be bound there.
pub fn mode_actions(mode: KeyMode) -> Vec<&'static str> {
    let mut names: Vec<&'static str> = crate::input::default_bindings(mode)
        .iter()
        .filter_map(|(_, cmd)| action_name(cmd))
        .chain(["quit", "help"])
        .collect();
    if crate::input::has_gg(mode) {
        names.push("go_top");
    }
    let mut seen = std::collections::HashSet::new();
    names.retain(|n| seen.insert(*n));
    names.sort_by_key(|n| ACTIONS.iter().position(|(a, _, _)| a == n));
    names
}

/// One row of the key help: the keys, the action name and its description.
#[derive(Clone, Debug, PartialEq)]
pub struct HelpRow {
    pub keys: String,
    pub action: &'static str,
    /// What it does (for an external command, its name).
    pub description: String,
}

/// Keys and their commands.
type Bindings = Vec<(Key, Command)>;

/// The keys in effect in `mode` with `keymap` applied: the default keys
/// the config does not change, and the config's keys (in the order they
/// were bound). `gg` and the count prefix are not keys of their own.
fn bindings(mode: KeyMode, keymap: &Keymap) -> (Bindings, Bindings) {
    let kept = crate::input::default_bindings(mode)
        .into_iter()
        .filter(|(k, _)| keymap.lookup(mode, *k).is_none())
        .collect();
    let added = keymap
        .overrides(mode)
        .iter()
        .filter_map(|(k, cmd)| cmd.clone().map(|c| (*k, c)))
        .collect();
    (kept, added)
}

/// Whether `a` and `b` are the same action (counts are ignored).
fn same_action(a: &Command, b: &Command) -> bool {
    a.clone().with_count(0) == b.clone().with_count(0)
}

/// The keys of the action `name` in `mode` with `keymap` applied, in the
/// order of [`bindings`].
pub fn keys_for(mode: KeyMode, keymap: &Keymap, name: &str) -> Vec<Key> {
    let Some((_, cmd, _)) = action_by_name(name) else {
        return Vec::new();
    };
    let (kept, added) = bindings(mode, keymap);
    kept.into_iter()
        .chain(added)
        .filter(|(_, c)| same_action(c, cmd))
        .map(|(k, _)| k)
        .collect()
}

/// The keys in effect in `mode` with `keymap` applied, one row per action
/// (in [`ACTIONS`] order), for the key help (`?`).
pub fn help_rows(mode: KeyMode, keymap: &Keymap) -> Vec<HelpRow> {
    let overridden = |key: Key| keymap.lookup(mode, key).is_some();
    let label = |(k, cmd): (Key, Command)| (k.label(), cmd);
    let (kept, added) = bindings(mode, keymap);
    // Default keys the config does not change, `gg`, then the config's keys.
    let mut keys: Vec<(String, Command)> = kept.into_iter().map(label).collect();
    if crate::input::has_gg(mode) && !overridden(Key::plain(KeyCode::Char('g'))) {
        keys.push(("gg".into(), Command::GoTop));
    }
    keys.extend(added.into_iter().map(label));
    let mut rows: Vec<HelpRow> = Vec::new();
    for (name, cmd, description) in ACTIONS {
        let bound: Vec<&str> = keys
            .iter()
            .filter(|(_, c)| same_action(c, cmd))
            .map(|(k, _)| k.as_str())
            .collect();
        if !bound.is_empty() {
            rows.push(HelpRow {
                keys: bound.join(" "),
                action: name,
                description: description.get().to_string(),
            });
        }
    }
    if crate::input::has_count(mode) {
        let digits_kept = ('0'..='9').all(|c| !overridden(Key::plain(KeyCode::Char(c))));
        if digits_kept {
            rows.push(HelpRow {
                keys: "1-9".into(),
                action: "",
                description: Tr::new("Repeat the next key (5j)", "次のキーを繰り返す（5j）")
                    .get()
                    .into(),
            });
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// snake_case of a `Command`'s variant name (from its `Debug` form).
    fn snake(cmd: &Command) -> String {
        let debug = format!("{cmd:?}");
        let variant = debug.split('(').next().unwrap();
        let mut out = String::new();
        for (i, c) in variant.chars().enumerate() {
            if c.is_ascii_uppercase() {
                if i > 0 {
                    out.push('_');
                }
                out.push(c.to_ascii_lowercase());
            } else {
                out.push(c);
            }
        }
        out
    }

    #[test]
    fn action_names_are_the_snake_case_of_the_command() {
        for (name, cmd, _) in ACTIONS {
            let expected = match cmd {
                Command::Delete(DeleteKind::Permanent) => "delete_permanent".to_string(),
                Command::Compare(by) => match by {
                    CompareBy::Name => "compare_names",
                    CompareBy::Time => "compare_times",
                    CompareBy::Size => "compare_sizes",
                    CompareBy::Contents => "compare_contents",
                }
                .to_string(),
                _ => snake(cmd),
            };
            assert_eq!(*name, expected);
        }
    }

    #[test]
    fn action_names_are_unique() {
        let mut names: Vec<&str> = ACTIONS.iter().map(|(n, _, _)| *n).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ACTIONS.len());
        assert!(action_by_name(UNBIND).is_none());
    }

    #[test]
    fn every_default_key_has_an_action_name() {
        for mode in KeyMode::ALL {
            for (key, cmd) in crate::input::default_bindings(mode) {
                assert!(
                    action_name(&cmd).is_some(),
                    "{}: {} -> {cmd:?}",
                    mode.name(),
                    key.label()
                );
            }
        }
    }

    #[test]
    fn action_name_ignores_the_count() {
        assert_eq!(action_name(&Command::MoveDown(5)), Some("move_down"));
        assert_eq!(
            action_name(&Command::Delete(DeleteKind::Permanent)),
            Some("delete_permanent")
        );
        assert_eq!(action_name(&Command::InsertChar('a')), None);
    }

    #[test]
    fn ai_actions_are_actions_and_nothing_harmful() {
        for name in AI_ACTIONS {
            assert!(ai_action(name).is_some(), "{name}");
        }
        let mut names = AI_ACTIONS.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), AI_ACTIONS.len());
        for name in [
            "quit",
            "delete",
            "delete_permanent",
            "rename_start",
            "move_to_other",
            "paste",
            "yank",
            "reload_config",
            "copy_at_paths",
            "copy_files",
            "copy_names",
            "open",
            "open_editor",
            "open_external",
            "play_video",
            "make_dir_start",
            "undo",
            "command_menu",
            "remove_bookmark",
            "toggle_bookmark",
            "visual_start",
            "search_start",
            "toggle_hosts",
        ] {
            assert!(action_by_name(name).is_some(), "{name}");
            assert!(ai_action(name).is_none(), "{name}");
        }
        // Dialog answers and text input are not actions at all.
        for name in [
            "confirm_delete",
            "confirm_transfer",
            "confirm_reload",
            "confirm_quit",
            "resolve_paste",
            "send_confirm",
            "rename_commit",
            "make_dir_commit",
            "insert_char",
            "run_external",
            "reveal",
            "change_dir",
        ] {
            assert!(ai_action(name).is_none(), "{name}");
        }
    }

    #[test]
    fn mode_names_round_trip() {
        for mode in KeyMode::ALL {
            assert_eq!(KeyMode::from_name(mode.name()), Some(mode));
        }
        assert_eq!(KeyMode::from_name("dialog"), None);
    }

    #[test]
    fn key_notation() {
        let ch = |c| KeyCode::Char(c);
        assert_eq!(Key::parse("a"), Ok(Key::plain(ch('a'))));
        assert_eq!(Key::parse("A"), Ok(Key::plain(ch('A'))));
        assert_eq!(Key::parse("<"), Ok(Key::plain(ch('<'))));
        assert_eq!(Key::parse("?"), Ok(Key::plain(ch('?'))));
        assert_eq!(Key::parse("ctrl-o"), Ok(Key::ctrl(ch('o'))));
        assert_eq!(Key::parse("Ctrl-O"), Ok(Key::ctrl(ch('o'))));
        assert_eq!(Key::parse("ctrl+d"), Ok(Key::ctrl(ch('d'))));
        assert_eq!(Key::parse("ctrl--"), Ok(Key::ctrl(ch('-'))));
        assert_eq!(Key::parse("-"), Ok(Key::plain(ch('-'))));
        assert_eq!(Key::parse("+"), Ok(Key::plain(ch('+'))));
        assert_eq!(Key::parse("*"), Ok(Key::plain(ch('*'))));
        assert_eq!(Key::parse("|"), Ok(Key::plain(ch('|'))));
        assert_eq!(Key::parse("="), Ok(Key::plain(ch('='))));
        assert_eq!(Key::parse("F5"), Ok(Key::plain(KeyCode::F(5))));
        assert_eq!(Key::parse("f12"), Ok(Key::plain(KeyCode::F(12))));
        assert_eq!(Key::parse("enter"), Ok(Key::plain(KeyCode::Enter)));
        assert_eq!(Key::parse("Esc"), Ok(Key::plain(KeyCode::Esc)));
        assert_eq!(Key::parse("pagedown"), Ok(Key::plain(KeyCode::PageDown)));
        assert_eq!(Key::parse("space"), Ok(Key::plain(ch(' '))));
        assert_eq!(Key::parse("tab"), Ok(Key::plain(KeyCode::Tab)));
        for bad in ["", "ctrl-", "f13", "F0", "abc", "shift-a", "\n"] {
            assert!(Key::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn key_labels_parse_back() {
        let keys = [
            Key::plain(KeyCode::Char('a')),
            Key::plain(KeyCode::Char('A')),
            Key::plain(KeyCode::Char(' ')),
            Key::ctrl(KeyCode::Char('o')),
            Key::plain(KeyCode::F(5)),
            Key::plain(KeyCode::PageDown),
            Key::plain(KeyCode::Enter),
            Key::plain(KeyCode::BackTab),
        ];
        for key in keys {
            assert_eq!(Key::parse(&key.label()), Ok(key), "{}", key.label());
        }
        for mode in KeyMode::ALL {
            for (key, _) in crate::input::default_bindings(mode) {
                assert_eq!(Key::parse(&key.label()), Ok(key), "{}", key.label());
            }
        }
    }

    #[test]
    fn keymap_bind_replaces_and_unbinds() {
        let mut km = Keymap::default();
        assert!(km.is_empty());
        let c = Key::plain(KeyCode::Char('c'));
        km.bind(KeyMode::Filer, c, Some(Command::Quit));
        km.bind(KeyMode::Filer, c, Some(Command::Yank));
        assert_eq!(km.lookup(KeyMode::Filer, c), Some(Some(Command::Yank)));
        assert_eq!(km.lookup(KeyMode::Viewer, c), None);
        km.bind(KeyMode::Filer, c, None);
        assert_eq!(km.lookup(KeyMode::Filer, c), Some(None));
        assert_eq!(km.overrides(KeyMode::Filer).len(), 1);
    }

    #[test]
    fn mode_actions_follow_the_default_keys() {
        let filer = mode_actions(KeyMode::Filer);
        for name in ["copy_to_other", "quit", "help", "go_top", "history_back"] {
            assert!(filer.contains(&name), "{name}");
        }
        assert!(!filer.contains(&"sort_confirm"));
        let viewer = mode_actions(KeyMode::Viewer);
        assert!(viewer.contains(&"half_page_down"));
        assert!(viewer.contains(&"toggle_markdown"));
        assert!(!viewer.contains(&"paste"));
        let diff = mode_actions(KeyMode::Diff);
        assert!(diff.contains(&"half_page_down"));
        assert!(!diff.contains(&"toggle_markdown"));
        let bookmarks = mode_actions(KeyMode::Bookmarks);
        assert!(bookmarks.contains(&"remove_bookmark"));
        assert!(!mode_actions(KeyMode::History).contains(&"remove_bookmark"));
        let sort = mode_actions(KeyMode::Sort);
        assert!(sort.contains(&"sort_reverse"));
        assert!(!sort.contains(&"go_top"));
    }

    #[test]
    fn help_rows_show_the_default_keys() {
        let rows = help_rows(KeyMode::Filer, &Keymap::default());
        let row = |action: &str| rows.iter().find(|r| r.action == action).cloned();
        assert_eq!(row("copy_to_other").unwrap().keys, "c F5");
        assert_eq!(row("go_top").unwrap().keys, "home gg");
        assert_eq!(row("quit").unwrap().keys, "q");
        assert_eq!(row("help").unwrap().keys, "?");
        assert_eq!(row("history_back").unwrap().keys, "ctrl-o");
        assert!(rows.iter().any(|r| r.keys == "1-9"));
        assert!(row("sort_confirm").is_none());
        assert!(row("rotate_right").is_none());

        let rows = help_rows(KeyMode::Preview, &Keymap::default());
        let row = |action: &str| rows.iter().find(|r| r.action == action).cloned();
        assert_eq!(row("rotate_right").unwrap().keys, "r");
        assert_eq!(row("rotate_left").unwrap().keys, "R");
        assert_eq!(row("zoom_in").unwrap().keys, "+");
        assert_eq!(row("zoom_out").unwrap().keys, "-");
        assert_eq!(row("zoom_reset").unwrap().keys, "=");
        assert_eq!(row("pan_left").unwrap().keys, "H");
        assert_eq!(row("pan_right").unwrap().keys, "L");
    }

    #[test]
    fn help_rows_apply_the_overrides() {
        let mut km = Keymap::default();
        let key = |s| Key::parse(s).unwrap();
        km.bind(KeyMode::Filer, key("c"), None);
        km.bind(KeyMode::Filer, key("Q"), Some(Command::Quit));
        km.bind(KeyMode::Filer, key("q"), Some(Command::Yank));
        km.bind(KeyMode::Filer, key("g"), Some(Command::Refresh));
        km.bind(KeyMode::Filer, key("5"), Some(Command::Paste));
        let rows = help_rows(KeyMode::Filer, &km);
        let row = |action: &str| rows.iter().find(|r| r.action == action).cloned();
        assert_eq!(row("copy_to_other").unwrap().keys, "F5");
        assert_eq!(row("quit").unwrap().keys, "Q");
        assert_eq!(row("yank").unwrap().keys, "y q");
        assert_eq!(row("go_top").unwrap().keys, "home");
        assert_eq!(row("refresh").unwrap().keys, "R g");
        assert!(!rows.iter().any(|r| r.keys == "1-9"));
        // Other modes keep their keys.
        let viewer = help_rows(KeyMode::Viewer, &km);
        assert!(viewer
            .iter()
            .any(|r| r.action == "go_top" && r.keys == "home gg"));
    }
}
