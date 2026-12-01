// kura adventure: a small kura that runs in memory.
//
// The state is a tree of folders and files, two panes and a mode, as in
// kura's `App`. `press(state, key)` turns a key into one of kura's
// commands the way src/input.rs does (keys.mjs holds the tables) and
// carries it out the way src/command.rs does, with the same status line
// texts (en / ja). Nothing here touches the page; game.mjs draws it.

import * as K from "./keys.mjs";

/** A text in both languages. */
export function tr(en, ja) {
  return { en, ja: ja === undefined ? en : ja };
}
function fmt(t, vars) {
  const f = (s) => s.replace(/\{(\w+)\}/g, (_, k) => String(vars[k]));
  return { en: f(t.en), ja: f(t.ja) };
}

// ── the tree ────────────────────────────────────────────────────────────

/**
 * Build a tree from a level's `tree`: `"name/": { ... }` is a folder,
 * `"name": text` a file (text: a string or `{ en, ja }`).
 */
export function buildTree(spec) {
  const root = { name: "~", dir: true, children: [] };
  fill(root, spec);
  return root;
}
function fill(dir, spec) {
  for (const key of Object.keys(spec)) {
    if (key.endsWith("/")) {
      const d = { name: key.slice(0, -1), dir: true, children: [] };
      fill(d, spec[key]);
      dir.children.push(d);
    } else {
      dir.children.push({ name: key, dir: false, text: spec[key] ?? "" });
    }
  }
}
function clone(node) {
  return node.dir
    ? { name: node.name, dir: true, children: node.children.map(clone) }
    : { name: node.name, dir: false, text: node.text };
}

export function nodeAt(root, path) {
  const parts = path.split("/");
  if (parts[0] !== "~") return null;
  let n = root;
  for (const p of parts.slice(1)) {
    if (!n || !n.dir) return null;
    n = n.children.find((c) => c.name === p);
  }
  return n || null;
}
export function parentOf(path) {
  const i = path.lastIndexOf("/");
  return i < 0 ? null : path.slice(0, i);
}
function baseName(path) {
  return path.slice(path.lastIndexOf("/") + 1);
}

/**
 * A folder's entries as kura lists them by default: by name in byte
 * order, folders first (`sort_entries` with `dirs_first`).
 */
export function listing(root, path) {
  const d = nodeAt(root, path);
  if (!d || !d.dir) return [];
  const byName = d.children.slice().sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
  return byName.filter((c) => c.dir).concat(byName.filter((c) => !c.dir));
}

/** The text of a file in `lang`. */
export function fileText(node, lang) {
  const t = node.text;
  if (t && typeof t === "object") return t[lang] ?? t.en;
  return t || "";
}

// ── the state ───────────────────────────────────────────────────────────

function newPane(path) {
  return { path, selected: 0, offset: 0, marked: new Set(), history: { entries: [path], index: 0 } };
}

/** The visible rows of a pane's list; game.mjs and the scrolling agree. */
export const SCREEN = { cols: 80, rows: 24 };
export function listRows(state) {
  // header + borders + status line, and the prompt row while typing.
  const prompt = state.mode.name === "search" || state.mode.name === "rename";
  return SCREEN.rows - 4 - (prompt ? 1 : 0);
}

/** A fresh game state for `level` (see levels.mjs) in `lang`. */
export function newGame(level, lang = "en") {
  const st = {
    lang,
    root: buildTree(level.tree),
    left: newPane(level.left),
    right: newPane(level.right),
    active: level.active || "left",
    mode: { name: "filer" },
    message: null,
    lastSearch: null,
    prefix: 0,
    lastG: false,
    trash: [],
    deleted: [],
    bookmarks: [],
    opened: null,
    keys: 0,
  };
  for (const side of ["left", "right"]) {
    const want = level.cursor && level.cursor[side];
    if (want) {
      const i = listing(st.root, st[side].path).findIndex((e) => e.name === want);
      if (i >= 0) st[side].selected = i;
    }
  }
  return st;
}

function pane(st) {
  return st[st.active];
}
function otherPane(st) {
  return st[st.active === "left" ? "right" : "left"];
}
function items(st, p) {
  return listing(st.root, p.path);
}
function selectedName(st, p) {
  const e = items(st, p)[p.selected];
  return e ? e.name : null;
}
function info(st, t) {
  st.message = { level: "info", text: t };
}
function error(st, t) {
  st.message = { level: "error", text: t };
}

/** How a path is shown: the whole path from home, like `~/kura/east`. */
export function shown(path) {
  return path;
}

// Keep the cursor in the list and on screen (ratatui's List scrolls the
// least it can to show the selected row).
function clampPane(st, p) {
  const n = items(st, p).length;
  if (p.selected >= n) p.selected = Math.max(0, n - 1);
  const h = listRows(st);
  if (p.selected < p.offset) p.offset = p.selected;
  if (p.selected >= p.offset + h) p.offset = p.selected - h + 1;
  if (p.offset > Math.max(0, n - h)) p.offset = Math.max(0, n - h);
}
function clampAll(st) {
  // A pane whose folder is gone (deleted, moved or renamed from the other
  // pane) goes up to the nearest folder that is still there.
  for (const p of [st.left, st.right]) {
    let path = p.path;
    while (!(nodeAt(st.root, path) || {}).dir && parentOf(path)) path = parentOf(path);
    if (path !== p.path) changeDir(st, p, path);
  }
  clampPane(st, st.left);
  clampPane(st, st.right);
}

// Open `path` in pane `p` (kura's `Pane::change_dir`): the marks go, the
// cursor goes to the top, the history records it.
function changeDir(st, p, path, record = true) {
  p.path = path;
  p.selected = 0;
  p.offset = 0;
  p.marked.clear();
  if (record) {
    const h = p.history;
    if (h.entries[h.index] !== path) {
      h.entries = h.entries.slice(0, h.index + 1);
      h.entries.push(path);
      h.index = h.entries.length - 1;
    }
  }
}
function selectName(st, p, name) {
  const i = items(st, p).findIndex((e) => e.name === name);
  if (i >= 0) p.selected = i;
}

// ── keys → commands (KeyState::translate) ──────────────────────────────

function modeTable(st, key) {
  switch (st.mode.name) {
    case "filer":
      return K.FILER[key];
    case "visual":
      return K.VISUAL[key];
    case "viewer":
      return (st.mode.diff ? K.DIFF : K.VIEWER)[key];
    case "dirs":
      return K.BOOKMARKS[key] || K.DIRS[key];
    case "search":
      if (K.SEARCH[key]) return K.SEARCH[key];
      if ([...key].length === 1) return { insert: key };
      // Any other key searches again from the cursor.
      return "SearchNext";
    case "rename":
      if (K.RENAME[key]) return K.RENAME[key];
      if ([...key].length === 1) return { insert: key };
      return undefined;
    case "confirmDelete":
      return K.CONFIRM_DELETE[key];
  }
  return undefined;
}

const TABLE_NAME = { filer: "FILER", viewer: "VIEWER" };

/**
 * Turn a key into a command: `{ cmd, count }`, `{ insert: c }`, `{ wait }`
 * (a count digit or the first `g`), `{ unused: [en, ja] }` (a kura key
 * the game leaves out) or null (no meaning here).
 */
export function translate(st, key) {
  const name = st.mode.name;
  const ctrl = key.startsWith("Ctrl-");
  const plain = ctrl ? key.slice(5) : key;
  const textInput = name === "search" || name === "rename";
  const inDialog = name === "confirmDelete";
  const qCloses = name === "viewer" || name === "dirs";
  if (key === "q" && !textInput && !inDialog && !qCloses) return { cmd: "Quit", count: 1 };
  if (!ctrl && /^[0-9]$/.test(key) && (name === "filer" || name === "viewer" || name === "dirs")) {
    st.prefix = Math.min(st.prefix * 10 + Number(key), 9999);
    return { wait: true };
  }
  const count = st.prefix > 0 ? st.prefix : 1;
  st.prefix = 0;
  if (ctrl && name === "viewer" && K.VIEWER_CTRL[plain]) {
    st.lastG = false;
    return { cmd: K.VIEWER_CTRL[plain], count };
  }
  if (ctrl && name === "filer" && K.FILER_CTRL[plain]) {
    st.lastG = false;
    return { cmd: K.FILER_CTRL[plain], count };
  }
  if (ctrl && name === "filer" && K.NOT_IN_GAME.FILER_CTRL[plain]) {
    return { unused: "Ctrl-" + plain, why: K.NOT_IN_GAME.FILER_CTRL[plain] };
  }
  if (ctrl && (name === "filer" || name === "dirs") && K.VIEWER_CTRL[plain]) {
    st.lastG = false;
    return null;
  }
  if (!textInput && (plain === "g" || plain === "G")) {
    if (plain === "G") {
      st.lastG = false;
      return { cmd: "GoBottom", count: 1 };
    }
    if (st.lastG) {
      st.lastG = false;
      return { cmd: "GoTop", count: 1 };
    }
    st.lastG = true;
    return { wait: true };
  }
  st.lastG = false;
  // Other keys with Ctrl act as typed without it.
  const c = modeTable(st, plain);
  if (c && typeof c === "object") return c;
  if (c) return { cmd: c, count };
  const skipped = K.NOT_IN_GAME[TABLE_NAME[name]];
  if (skipped && skipped[plain]) return { unused: plain, why: skipped[plain] };
  return null;
}

/**
 * Press a key. Returns true when the key did something a key in kura
 * would (it is counted for the rank), false when it meant nothing.
 */
export function press(st, key) {
  const t = translate(st, key);
  if (!t) return false;
  if (t.wait) {
    st.keys++;
    return true;
  }
  st.message = null;
  if (t.unused) {
    info(st, {
      en: `${t.unused} ${t.why[0]} in kura; not needed here`,
      ja: `${t.unused}：kura では「${t.why[1]}」キー。ここでは使いません`,
    });
    return false;
  }
  st.keys++;
  if (t.insert !== undefined) insertChar(st, t.insert);
  else apply(st, t.cmd, t.count);
  clampAll(st);
  return true;
}

// ── commands (App::apply) ───────────────────────────────────────────────

const SAME_DIR = tr("Already in the same directory", "すでに同じディレクトリ");

export function apply(st, cmd, n = 1) {
  const mode = st.mode.name;
  const filer = mode === "filer";
  switch (cmd) {
    case "MoveDown":
    case "MoveUp":
      return moveBy(st, cmd === "MoveDown" ? n : -n);
    case "PageDown":
    case "PageUp":
    case "HalfPageDown":
    case "HalfPageUp": {
      const half = cmd.startsWith("Half");
      const h = mode === "viewer" ? viewerRows(st) : listRows(st);
      const step = (half ? Math.max(1, Math.floor(h / 2)) : h) * n;
      return moveBy(st, cmd.endsWith("Down") ? step : -step);
    }
    case "GoTop":
      return moveBy(st, -1e9);
    case "GoBottom":
      return moveBy(st, 1e9);
    case "MoveLeft":
      if (!filer) return;
      return st.active === "left" ? goParent(st) : switchPane(st);
    case "MoveRight":
      if (!filer) return;
      return st.active === "left" ? switchPane(st) : goParent(st);
    case "Open":
      if (filer) return openSelected(st);
      if (mode === "dirs") return openBookmark(st);
      return;
    case "Back":
      return back(st);
    case "Quit":
      return info(st, tr("q quits kura. The storehouse is still waiting!", "q は kura を終了するキーです。蔵の整理はまだ終わっていません"));
    case "Help":
      return info(st, tr("? lists the keys in kura; here they are beside the screen", "? は kura でキーの一覧を出します。ここでは画面の横に並べてあります"));
    case "ToggleMark":
      if (!filer) return;
      return toggleMark(st);
    case "VisualStart": {
      if (!filer) return;
      const name = selectedName(st, pane(st));
      if (name === null) return;
      st.mode = { name: "visual", anchor: name };
      return updateVisual(st);
    }
    case "CopyToOther":
    case "MoveToOther":
      if (!filer) return;
      return transfer(st, cmd === "MoveToOther");
    case "SyncFromOther":
    case "SyncToOther":
      if (!filer) return;
      return syncPanes(st, cmd === "SyncToOther");
    case "Delete(Normal)":
    case "Delete(Permanent)": {
      if (!filer) return;
      const targets = targetNames(st);
      if (targets.length) st.mode = { name: "confirmDelete", items: targets, kind: cmd === "Delete(Normal)" ? "Normal" : "Permanent" };
      return;
    }
    case "ConfirmDelete":
      return confirmDelete(st);
    case "RenameStart": {
      if (!filer) return;
      const name = selectedName(st, pane(st));
      if (name !== null) st.mode = { name: "rename", original: name, buffer: name };
      return;
    }
    case "RenameCommit":
      return renameCommit(st);
    case "DeleteChar":
      return deleteChar(st);
    case "SearchStart":
      if (filer) st.mode = { name: "search", query: "" };
      return;
    case "SearchNext":
    case "SearchPrev":
      if (filer) return repeatSearch(st, cmd === "SearchNext" ? "next" : "prev");
      if (mode === "search") return searchStep(st, "next");
      return;
    case "SearchConfirm":
      if (mode !== "search") return;
      endSearch(st);
      return openSelected(st);
    case "Diff":
      if (filer) return showDiff(st);
      return;
    case "HistoryBack":
    case "HistoryForward":
      if (filer) return historyStep(st, n, cmd === "HistoryBack");
      return;
    case "ToggleBookmark":
      if (filer) return toggleBookmark(st);
      return;
    case "ToggleBookmarks":
      if (filer) return openBookmarks(st);
      if (mode === "dirs") st.mode = { name: "filer" };
      return;
    case "RemoveBookmark":
      if (mode === "dirs") return removeBookmark(st);
      return;
  }
}

function moveBy(st, d) {
  const mode = st.mode.name;
  if (mode === "filer" || mode === "visual") {
    const p = pane(st);
    const n = items(st, p).length;
    p.selected = Math.max(0, Math.min(n - 1, p.selected + d));
    if (n === 0) p.selected = 0;
    updateVisual(st);
  } else if (mode === "viewer") {
    const max = Math.max(0, st.mode.lines.length - viewerRows(st));
    st.mode.offset = Math.max(0, Math.min(max, st.mode.offset + d));
  } else if (mode === "dirs") {
    const n = st.mode.items.length;
    st.mode.selected = Math.max(0, Math.min(n - 1, st.mode.selected + d));
  }
}

export function viewerRows() {
  return SCREEN.rows - 4;
}

function switchPane(st) {
  st.active = st.active === "left" ? "right" : "left";
}

function goParent(st) {
  const p = pane(st);
  const up = parentOf(p.path);
  // The game's world ends at home, as kura stops at `/`.
  if (!up) return;
  const came = baseName(p.path);
  changeDir(st, p, up);
  selectName(st, p, came);
}

function openSelected(st) {
  const p = pane(st);
  const e = items(st, p)[p.selected];
  if (!e) return;
  const path = p.path + "/" + e.name;
  if (e.dir) {
    changeDir(st, p, path);
    return;
  }
  st.opened = path;
  st.mode = { name: "viewer", title: shown(path), path, lines: textLines(fileText(e, st.lang)), offset: 0, diff: false };
}
function textLines(text) {
  const lines = text.replace(/\n$/, "").split("\n");
  return lines.map((t) => ({ text: t, kind: "text" }));
}

function back(st) {
  const m = st.mode;
  switch (m.name) {
    case "filer":
      return;
    case "confirmDelete":
      st.mode = { name: "filer" };
      return info(st, tr("Delete cancelled", "削除をやめた"));
    case "search":
      return endSearch(st);
    case "visual":
    case "rename":
    case "viewer":
    case "dirs":
      st.mode = { name: "filer" };
      return;
  }
}

// ── marks ───────────────────────────────────────────────────────────────

function toggleMark(st) {
  const p = pane(st);
  const name = selectedName(st, p);
  if (name === null) return;
  if (p.marked.has(name)) p.marked.delete(name);
  else p.marked.add(name);
}

// Visual mode marks the range from the anchor to the cursor (kura's
// `update_visual_marks`: the marks are the range, nothing else).
function updateVisual(st) {
  if (st.mode.name !== "visual") return;
  const p = pane(st);
  const list = items(st, p);
  let a = list.findIndex((e) => e.name === st.mode.anchor);
  if (a < 0) {
    st.mode.anchor = list[p.selected] ? list[p.selected].name : null;
    a = p.selected;
  }
  const [lo, hi] = a < p.selected ? [a, p.selected] : [p.selected, a];
  p.marked = new Set(list.slice(lo, hi + 1).map((e) => e.name));
}

// The marked entries in list order, or the one under the cursor.
function targetNames(st) {
  const p = pane(st);
  const list = items(st, p);
  if (p.marked.size === 0) return list[p.selected] ? [list[p.selected].name] : [];
  return list.filter((e) => p.marked.has(e.name)).map((e) => e.name);
}

// ── c / m ───────────────────────────────────────────────────────────────

function transfer(st, moving) {
  const src = pane(st);
  const dst = otherPane(st);
  const names = targetNames(st);
  if (!names.length) return;
  if (src.path === dst.path) return info(st, tr("Source and destination are the same", "元と先が同じ"));
  const verb = moving ? tr("Move", "移動") : tr("Copy", "コピー");
  for (const name of names) {
    const from = src.path + "/" + name;
    if (dst.path === from || dst.path.startsWith(from + "/")) {
      return error(st, fmt(tr("Cannot {v} a folder into itself: {name}", "フォルダをその中へは{vj}できない: {name}"), {
        v: verb.en.toLowerCase(),
        vj: verb.ja,
        name,
      }));
    }
  }
  const dstNode = nodeAt(st.root, dst.path);
  const srcNode = nodeAt(st.root, src.path);
  if (!dstNode || !dstNode.dir || !srcNode || !srcNode.dir) return;
  const taken = names.filter((n) => dstNode.children.some((c) => c.name === n));
  if (taken.length) {
    // kura asks what to do about it (overwrite, skip, rename); the game
    // keeps it simple and stops.
    return error(st, fmt(tr("{name} is already in {to} (kura would ask what to do)", "{name} は {to} にもうある（kura ならどうするか聞く）"), {
      name: taken[0],
      to: shown(dst.path),
    }));
  }
  const keepName = selectedName(st, dst);
  for (const name of names) {
    const node = srcNode.children.find((c) => c.name === name);
    dstNode.children.push(moving ? node : clone(node));
    if (moving) srcNode.children.splice(srcNode.children.indexOf(node), 1);
  }
  src.marked.clear();
  if (keepName !== null) selectName(st, dst, keepName);
  const t = fmt(
    moving ? tr("Moved {n} item(s) to {to}", "{n} 件を {to} へ移動") : tr("Copied {n} item(s) to {to}", "{n} 件を {to} へコピー"),
    { n: names.length, to: shown(dst.path) },
  );
  info(st, t);
}

// ── < / > ───────────────────────────────────────────────────────────────

function syncPanes(st, send) {
  const cur = pane(st);
  const other = otherPane(st);
  const [from, to] = send ? [cur, other] : [other, cur];
  if (from.path === to.path) return info(st, SAME_DIR);
  const cursor = selectedName(st, from);
  changeDir(st, to, from.path);
  if (cursor !== null) selectName(st, to, cursor);
}

// ── x / X ───────────────────────────────────────────────────────────────

function confirmDelete(st) {
  if (st.mode.name !== "confirmDelete") return;
  const { items: names, kind } = st.mode;
  st.mode = { name: "filer" };
  const p = pane(st);
  const dir = nodeAt(st.root, p.path);
  for (const name of names) {
    const i = dir.children.findIndex((c) => c.name === name);
    if (i < 0) continue;
    const [node] = dir.children.splice(i, 1);
    if (kind === "Normal") st.trash.push({ node, from: p.path });
    else st.deleted.push(p.path + "/" + name);
  }
  p.marked.clear();
  info(
    st,
    fmt(kind === "Normal" ? tr("Moved {n} item(s) to Trash", "{n} 件をゴミ箱へ移動") : tr("Deleted {n} item(s)", "{n} 件を削除"), {
      n: names.length,
    }),
  );
}

// ── r ───────────────────────────────────────────────────────────────────

function insertChar(st, c) {
  const m = st.mode;
  if (m.name === "search") {
    m.query += c;
    searchStep(st, "here");
  } else if (m.name === "rename") {
    m.buffer += c;
  }
}
function deleteChar(st) {
  const m = st.mode;
  if (m.name === "search") {
    m.query = [...m.query].slice(0, -1).join("");
    searchStep(st, "here");
  } else if (m.name === "rename") {
    m.buffer = [...m.buffer].slice(0, -1).join("");
  }
}

/** Replace what is typed in the prompt (the on-screen text box). */
export function setPrompt(st, text) {
  const m = st.mode;
  if (m.name === "search") {
    m.query = text;
    searchStep(st, "here");
  } else if (m.name === "rename") {
    m.buffer = text;
  }
  clampAll(st);
}

function renameCommit(st) {
  if (st.mode.name !== "rename") return;
  const { original, buffer } = st.mode;
  st.mode = { name: "filer" };
  const p = pane(st);
  const dir = nodeAt(st.root, p.path);
  const node = dir.children.find((c) => c.name === original);
  if (!node) return;
  if (buffer === "" || buffer.includes("/") || buffer === "." || buffer === "..") {
    return error(st, fmt(tr("Invalid argument: {name}", "引数が正しくない: {name}"), { name: original }));
  }
  if (buffer !== original && dir.children.some((c) => c.name === buffer)) {
    return error(st, fmt(tr("File exists: {name}", "ファイルがすでにある: {name}"), { name: buffer }));
  }
  node.name = buffer;
  selectName(st, p, buffer);
  info(st, fmt(tr("Renamed to {name}", "{name} に名前を変更"), { name: buffer }));
}

// ── / n N ───────────────────────────────────────────────────────────────

// `find_match`: a case-insensitive substring, wrapping around the list.
export function findMatch(names, query, cursor, from) {
  if (!query || !names.length) return null;
  const q = query.toLowerCase();
  const total = names.length;
  cursor = Math.min(cursor, total - 1);
  const hit = (i) => names[i].toLowerCase().includes(q);
  for (let k = from === "here" ? 0 : 1; k <= (from === "here" ? total - 1 : total); k++) {
    const i = from === "prev" ? (cursor + total - k) % total : (cursor + k) % total;
    if (hit(i)) return i;
  }
  return null;
}
function searchStep(st, from) {
  if (st.mode.name !== "search") return;
  const p = pane(st);
  const i = findMatch(items(st, p).map((e) => e.name), st.mode.query, p.selected, from);
  if (i !== null) p.selected = i;
}
function endSearch(st) {
  if (st.mode.name === "search" && st.mode.query) st.lastSearch = st.mode.query;
  st.mode = { name: "filer" };
}
function repeatSearch(st, from) {
  if (!st.lastSearch) return info(st, tr("No previous search", "前の検索がない"));
  const p = pane(st);
  const i = findMatch(items(st, p).map((e) => e.name), st.lastSearch, p.selected, from);
  if (i === null) return info(st, fmt(tr("Pattern not found: {q}", "見つからない: {q}"), { q: st.lastSearch }));
  p.selected = i;
}

// ── D ───────────────────────────────────────────────────────────────────

function showDiff(st) {
  const a = pane(st);
  const b = otherPane(st);
  const ea = items(st, a)[a.selected];
  const eb = items(st, b)[b.selected];
  if (!ea) return info(st, tr("No file under the cursor", "カーソルの下にファイルがない"));
  if (ea.dir) return info(st, tr("Cannot diff a directory", "ディレクトリの差分は取れない"));
  if (!eb) return info(st, tr("No file under the cursor", "カーソルの下にファイルがない"));
  if (eb.dir) return info(st, tr("Cannot diff a directory", "ディレクトリの差分は取れない"));
  const pa = a.path + "/" + ea.name;
  const pb = b.path + "/" + eb.name;
  if (pa === pb) return info(st, tr("Both panes point to the same file", "左右のペインが同じファイルを指している"));
  // The left pane's file is the old one, as in kura.
  const [lp, le, rp, re] = st.active === "left" ? [pa, ea, pb, eb] : [pb, eb, pa, ea];
  const lt = fileText(le, st.lang);
  const rt = fileText(re, st.lang);
  if (lt === rt) return info(st, tr("Files are identical", "ファイルは同じ"));
  st.mode = {
    name: "viewer",
    diff: true,
    title: `diff: ${shown(lp)} <-> ${shown(rp)}`,
    lines: diffLines(lp, lt, rp, rt),
    offset: 0,
  };
}

/** A unified diff of two texts, as one hunk (what `git diff --no-index` shows for small files). */
export function diffLines(lp, lt, rp, rt) {
  const a = lt.replace(/\n$/, "").split("\n");
  const b = rt.replace(/\n$/, "").split("\n");
  // Longest common subsequence.
  const L = Array.from({ length: a.length + 1 }, () => new Array(b.length + 1).fill(0));
  for (let i = a.length - 1; i >= 0; i--)
    for (let j = b.length - 1; j >= 0; j--) L[i][j] = a[i] === b[j] ? L[i + 1][j + 1] + 1 : Math.max(L[i + 1][j], L[i][j + 1]);
  const out = [
    { text: `--- a/${lp.replace(/^~\//, "")}`, kind: "header" },
    { text: `+++ b/${rp.replace(/^~\//, "")}`, kind: "header" },
    { text: `@@ -1,${a.length} +1,${b.length} @@`, kind: "hunk" },
  ];
  let i = 0;
  let j = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      out.push({ text: " " + a[i], kind: "text" });
      i++;
      j++;
    } else if (i < a.length && (j >= b.length || L[i + 1][j] >= L[i][j + 1])) {
      // Removed lines before added ones, as git shows them.
      out.push({ text: "-" + a[i], kind: "del" });
      i++;
    } else {
      out.push({ text: "+" + b[j], kind: "add" });
      j++;
    }
  }
  return out;
}

// ── Ctrl-o / Ctrl-i ─────────────────────────────────────────────────────

function historyStep(st, n, backward) {
  const p = pane(st);
  const h = p.history;
  let i = h.index;
  let found = null;
  for (let left = n; left > 0; ) {
    if (backward) {
      if (i === 0) break;
      i--;
    } else {
      if (i + 1 >= h.entries.length) break;
      i++;
    }
    // Folders that are gone are skipped.
    const node = nodeAt(st.root, h.entries[i]);
    if (node && node.dir) {
      found = i;
      left--;
    }
  }
  if (found === null) {
    return info(st, backward ? tr("No older directory", "これより前のディレクトリがない") : tr("No newer directory", "これより後のディレクトリがない"));
  }
  h.index = found;
  changeDir(st, p, h.entries[found], false);
}

// ── b / B ───────────────────────────────────────────────────────────────

function toggleBookmark(st) {
  const here = pane(st).path;
  const i = st.bookmarks.indexOf(here);
  if (i >= 0) {
    st.bookmarks.splice(i, 1);
    return info(st, fmt(tr("Removed bookmark {label}", "お気に入りから外した: {label}"), { label: shown(here) }));
  }
  st.bookmarks.push(here);
  info(st, fmt(tr("Bookmarked {label}", "お気に入りに登録: {label}"), { label: shown(here) }));
}
function openBookmarks(st) {
  if (!st.bookmarks.length) return info(st, tr("No bookmarks (b adds the current folder)", "お気に入りがない (b で今のフォルダを登録)"));
  const here = pane(st).path;
  const at = st.bookmarks.indexOf(here);
  st.mode = { name: "dirs", items: st.bookmarks.slice(), selected: at < 0 ? 0 : at };
}
function openBookmark(st) {
  const path = st.mode.items[st.mode.selected];
  st.mode = { name: "filer" };
  const p = pane(st);
  const node = nodeAt(st.root, path);
  if (!node || !node.dir) return error(st, fmt(tr("No such file or directory: {name}", "ファイルやディレクトリがない: {name}"), { name: baseName(path) }));
  if (p.path !== path) changeDir(st, p, path);
}
function removeBookmark(st) {
  const path = st.mode.items[st.mode.selected];
  st.bookmarks = st.bookmarks.filter((b) => b !== path);
  info(st, fmt(tr("Removed bookmark {label}", "お気に入りから外した: {label}"), { label: shown(path) }));
  if (!st.bookmarks.length) {
    st.mode = { name: "filer" };
    return;
  }
  st.mode.items = st.bookmarks.slice();
  st.mode.selected = Math.min(st.mode.selected, st.mode.items.length - 1);
}

// ── the goal ────────────────────────────────────────────────────────────

/**
 * Each part of a level's goal and whether it is met: a list of
 * `{ text: {en, ja}, done }`. The level is cleared when all are done.
 */
export function goalParts(st, goal) {
  const parts = [];
  if (goal.open) {
    parts.push({
      kind: "open",
      path: goal.open,
      done: st.mode.name === "viewer" && st.mode.path === goal.open,
    });
  }
  if (goal.same) {
    const [a, b] = goal.same.map((p) => nodeAt(st.root, p));
    const ok = !!(a && b && !a.dir && !b.dir) && ["en", "ja"].every((l) => fileText(a, l) === fileText(b, l));
    parts.push({ kind: "same", paths: goal.same, done: ok });
  }
  for (const [path, want] of Object.entries(goal.dirs || {})) {
    const have = listing(st.root, path).map((e) => e.name);
    const ok = have.length === want.length && want.every((w) => have.includes(w));
    parts.push({ kind: "dir", path, want: want.slice().sort(), have, done: ok });
  }
  if (goal.trash) {
    const inTrash = st.trash.map((t) => t.node.name);
    const ok = goal.trash.every((n) => inTrash.includes(n)) && inTrash.every((n) => goal.trash.includes(n));
    parts.push({ kind: "trash", want: goal.trash, have: inTrash, done: ok });
  }
  if (goal.deleted) {
    const gone = st.deleted.map(baseName);
    const ok = goal.deleted.every((n) => gone.includes(n)) && gone.every((n) => goal.deleted.includes(n));
    parts.push({ kind: "deleted", want: goal.deleted, have: gone, done: ok });
  }
  for (const side of ["left", "right"]) {
    const at = goal[side + "At"];
    if (at) parts.push({ kind: "at", side, path: at, done: st[side].path === at });
  }
  return parts;
}
export function cleared(st, goal) {
  return goalParts(st, goal).every((p) => p.done);
}

// ── ranks ───────────────────────────────────────────────────────────────

/** Ranks by keys pressed: 0 matsu (pine), 1 take (bamboo), 2 ume (plum). */
export const RANKS = [
  { id: "matsu", mark: "松", name: tr("Pine", "松") },
  { id: "take", mark: "竹", name: tr("Bamboo", "竹") },
  { id: "ume", mark: "梅", name: tr("Plum", "梅") },
];
export function rankFor(keys, par) {
  if (keys <= par) return 0;
  if (keys <= Math.ceil(par * 1.5)) return 1;
  return 2;
}

/**
 * The keys of a level's Pine solution, in order. levels.json keeps the
 * solution as steps ({ keys, en, ja }) so that the page can show it with a
 * note on each step; the tests play exactly these keys.
 */
export function solutionKeys(level) {
  return level.solution.flatMap((s) => s.keys);
}
