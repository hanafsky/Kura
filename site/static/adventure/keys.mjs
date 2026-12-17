// The keys of kura adventure, written the way src/input.rs writes kura's:
// one table per mode, key -> the name of kura's `Command`.
//
// site/tests/adventure.test.mjs reads src/input.rs and checks every entry
// here against kura's own tables (and every kura key of these modes is
// either here or in NOT_IN_GAME), so the game cannot drift from kura.
//
// Key names are the browser's `KeyboardEvent.key`; `Ctrl-x` is a key with
// Control. A count (`4j`), `gg`, `G` and `q` are handled before the tables,
// as in kura's `KeyState::translate`.

/// File list (FILER_KEYS).
export const FILER = {
  j: "MoveDown",
  ArrowDown: "MoveDown",
  k: "MoveUp",
  ArrowUp: "MoveUp",
  h: "MoveLeft",
  ArrowLeft: "MoveLeft",
  l: "MoveRight",
  ArrowRight: "MoveRight",
  Home: "GoTop",
  End: "GoBottom",
  PageDown: "PageDown",
  PageUp: "PageUp",
  Enter: "Open",
  v: "ToggleMark",
  V: "VisualStart",
  c: "CopyToOther",
  F5: "CopyToOther",
  m: "MoveToOther",
  F6: "MoveToOther",
  "<": "SyncFromOther",
  ">": "SyncToOther",
  x: "Delete(Normal)",
  X: "Delete(Permanent)",
  r: "RenameStart",
  "/": "SearchStart",
  n: "SearchNext",
  N: "SearchPrev",
  D: "Diff",
  b: "ToggleBookmark",
  B: "ToggleBookmarks",
  "?": "Help",
};

/// `Ctrl` + key in the file list (FILER_CTRL_KEYS).
export const FILER_CTRL = {
  o: "HistoryBack",
  i: "HistoryForward",
};

/// Visual (range) selection (VISUAL_KEYS).
export const VISUAL = {
  j: "MoveDown",
  ArrowDown: "MoveDown",
  k: "MoveUp",
  ArrowUp: "MoveUp",
  V: "Back",
  Escape: "Back",
  "?": "Help",
};

/// Text viewer (VIEWER_KEYS).
export const VIEWER = {
  j: "MoveDown",
  ArrowDown: "MoveDown",
  k: "MoveUp",
  ArrowUp: "MoveUp",
  Home: "GoTop",
  End: "GoBottom",
  PageDown: "PageDown",
  PageUp: "PageUp",
  Enter: "Back",
  Escape: "Back",
  q: "Back",
  "?": "Help",
};

/// `Ctrl` + key in the text and diff viewers (VIEWER_CTRL_KEYS).
export const VIEWER_CTRL = {
  f: "PageDown",
  b: "PageUp",
  d: "HalfPageDown",
  u: "HalfPageUp",
};

/// Diff viewer (DIFF_KEYS).
export const DIFF = {
  j: "MoveDown",
  ArrowDown: "MoveDown",
  k: "MoveUp",
  ArrowUp: "MoveUp",
  Home: "GoTop",
  End: "GoBottom",
  PageDown: "PageDown",
  PageUp: "PageUp",
  Enter: "Back",
  Escape: "Back",
  q: "Back",
  "?": "Help",
};

/// Bookmark list (BOOKMARK_KEYS, then DIRS_KEYS).
export const BOOKMARKS = {
  B: "ToggleBookmarks",
  d: "RemoveBookmark",
};
export const DIRS = {
  j: "MoveDown",
  ArrowDown: "MoveDown",
  k: "MoveUp",
  ArrowUp: "MoveUp",
  Home: "GoTop",
  End: "GoBottom",
  Enter: "Open",
  Escape: "Back",
  q: "Back",
  "?": "Help",
};

/// Search (`/`) and rename (`r`) prompts: the `match` arms of
/// `mode_command`. Characters are typed; in the search any other key
/// searches again from the cursor, in the rename it is ignored.
export const SEARCH = {
  Backspace: "DeleteChar",
  Enter: "SearchConfirm",
  Escape: "Back",
};
export const RENAME = {
  Backspace: "DeleteChar",
  Enter: "RenameCommit",
  Escape: "Back",
};

/// Delete confirmation (`confirm_key` in src/delete_confirm.rs).
export const CONFIRM_DELETE = {
  y: "ConfirmDelete",
  Y: "ConfirmDelete",
  n: "Back",
  N: "Back",
  q: "Back",
  Escape: "Back",
  Enter: "Back",
};

/// kura keys of these modes that the game leaves out, and why (shown in
/// the status line when one is pressed).
export const NOT_IN_GAME = {
  FILER: {
    o: ["opens the file with the default app", "既定のアプリで開く"],
    e: ["opens the file in your editor", "エディタで開く"],
    w: ["plays the video in the terminal with mpv", "動画を端末の中で mpv で再生する"],
    E: ["renames the marked files in your editor", "印を付けたものの名前をエディタでまとめて変える"],
    y: ["copies to kura's clipboard (p pastes)", "kura のクリップボードへコピーする"],
    p: ["pastes kura's clipboard", "クリップボードから貼り付ける"],
    Escape: ["cancels the copy running in the background", "バックグラウンドのコピーを止める"],
    P: ["previews the file beside the list", "一覧の隣でプレビューする"],
    T: ["switches a Markdown preview to source, an HTML one to text", "Markdown をソース表示に、HTML をテキストに切り替える"],
    Y: ["sends @path to a coding agent", "エージェントに @path を送る"],
    C: ["copies to the system clipboard as files", "ファイルとしてシステムのクリップボードへコピーする"],
    t: ["copies names or paths to the system clipboard as text", "名前やパスを文字としてシステムのクリップボードへコピーする"],
    s: ["opens the sort menu", "並び替えのメニューを出す"],
    M: ["shows git changes only", "git の変更だけを表示する"],
    ".": ["toggles hidden files", "隠しファイルの表示を切り替える"],
    i: ["toggles files ignored by git", "無視されたファイルの表示を切り替える"],
    L: ["toggles the size and date columns", "サイズと日時の列を切り替える"],
    I: ["adds up the size of the folder", "フォルダの中身の合計を計算する"],
    R: ["reloads both panes", "両方のペインを読み直す"],
    A: ["lists the files an agent changed", "エージェントの変更を一覧にする"],
    W: ["lists the git worktrees", "git の worktree を一覧にする"],
    S: ["lists the ssh hosts", "ssh の接続先を一覧にする"],
    F: ["makes a new folder", "新しいフォルダを作る"],
    u: ["undoes the last file operation", "直前のファイル操作を取り消す"],
    H: ["lists this pane's folder history", "このペインの履歴を一覧にする"],
    z: ["lists the folders zoxide knows", "zoxide が覚えているフォルダを一覧にする"],
    f: ["finds files by name under this folder", "このフォルダ以下のファイルを名前で探す"],
    ":": ["lists the external commands", "外部コマンドを一覧にする"],
    "+": ["marks the names matching a pattern", "パターンに合う名前に印を付ける"],
    "-": ["unmarks the names matching a pattern", "パターンに合う名前の印を外す"],
    "*": ["inverts the marks", "印を反転する"],
    "|": ["shows only the names matching a pattern", "パターンに合う名前だけを表示する"],
    "=": ["compares the two folders and marks what differs", "左右のフォルダを比べて違うものに印を付ける"],
    "{": ["makes this pane narrower", "このペインを狭める"],
    "}": ["makes this pane wider", "このペインを広げる"],
    _: ["makes both panes equally wide", "左右のペインを同じ幅に戻す"],
    // A browser moves the focus with Tab; taking it would trap the keyboard.
    Tab: ["goes forward (same as Ctrl-i; Tab moves the focus in a browser)", "進む（Ctrl-i と同じ）"],
  },
  FILER_CTRL: {
    r: ["reads the config file again", "設定ファイルを読み直す"],
  },
  VIEWER: {
    m: ["switches Markdown between rendered and source", "Markdown の表示を切り替える"],
  },
};

/// Keys a level may list as "keys to use", with how to show them.
export const LABELS = {
  ArrowDown: "↓",
  ArrowUp: "↑",
  ArrowLeft: "←",
  ArrowRight: "→",
  Escape: "Esc",
};
