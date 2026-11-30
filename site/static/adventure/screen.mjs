// kura's screen as rows of styled text, laid out like src/ui.rs: the
// title row, two framed panes (or the viewer), the prompt row while
// typing and the status line. game.mjs turns the rows into HTML the way
// the landing page's player.js does (one box per double-width character,
// so the columns stay aligned whatever the font).

import { SCREEN, listing } from "./engine.mjs";

/** Display width of a character: 2 for East Asian wide ones. */
export function charWidth(ch) {
  const c = ch.codePointAt(0);
  if (c < 0x1100) return 1;
  if (
    (c <= 0x115f) ||
    (c >= 0x2e80 && c <= 0xa4cf && c !== 0x303f) ||
    (c >= 0xac00 && c <= 0xd7a3) ||
    (c >= 0xf900 && c <= 0xfaff) ||
    (c >= 0xfe30 && c <= 0xfe4f) ||
    (c >= 0xff00 && c <= 0xff60) ||
    (c >= 0xffe0 && c <= 0xffe6) ||
    (c >= 0x1f300 && c <= 0x1faff) ||
    (c >= 0x20000 && c <= 0x3fffd)
  )
    return 2;
  return 1;
}
export function textWidth(s) {
  let w = 0;
  for (const ch of s) w += charWidth(ch);
  return w;
}

class Canvas {
  constructor(w, h) {
    this.w = w;
    this.h = h;
    this.cells = Array.from({ length: h }, () => Array.from({ length: w }, () => ({ c: " ", s: "d" })));
  }
  /** Write `text` from column `x`; returns the column after it. */
  put(x, y, text, s = "d", maxX = this.w) {
    if (y < 0 || y >= this.h) return x;
    for (const ch of text) {
      const cw = charWidth(ch);
      if (x + cw > maxX) break;
      // A wide character cut by what is written over it leaves a blank.
      if (this.cells[y][x] === null && x > 0) this.cells[y][x - 1] = { c: " ", s: this.cells[y][x - 1]?.s || "d" };
      this.cells[y][x] = { c: ch, s };
      if (cw === 2) this.cells[y][x + 1] = null;
      else if (x + 1 < this.w && this.cells[y][x + 1] === null) this.cells[y][x + 1] = { c: " ", s };
      x += cw;
    }
    return x;
  }
  fill(x, y, n, s = "d", ch = " ") {
    for (let i = 0; i < n; i++) this.put(x + i, y, ch, s);
  }
  style(x, y, n, s) {
    for (let i = x; i < x + n && i < this.w; i++) if (this.cells[y][i]) this.cells[y][i].s = s;
  }
  /** Rows of runs: `[style, text]`. */
  rows() {
    return this.cells.map((row) => {
      const runs = [];
      for (const cell of row) {
        if (!cell) continue;
        const last = runs[runs.length - 1];
        if (last && last[0] === cell.s) last[1] += cell.c;
        else runs.push([cell.s, cell.c]);
      }
      return runs;
    });
  }
}

function box(cv, x, y, w, h, title, titleStyle, border = "d", right = "", footer = "") {
  cv.put(x, y, "┌", border);
  cv.fill(x + 1, y, w - 2, border, "─");
  cv.put(x + w - 1, y, "┐", border);
  for (let r = 1; r < h - 1; r++) {
    cv.put(x, y + r, "│", border);
    cv.fill(x + 1, y + r, w - 2, "d");
    cv.put(x + w - 1, y + r, "│", border);
  }
  cv.put(x, y + h - 1, "└", border);
  cv.fill(x + 1, y + h - 1, w - 2, border, "─");
  cv.put(x + w - 1, y + h - 1, "┘", border);
  if (right) cv.put(x + w - 1 - textWidth(right), y, right, titleStyle);
  if (title) cv.put(x + 1, y, title, titleStyle, x + w - 1);
  if (footer && textWidth(footer) <= w - 2) cv.put(x + w - 1 - textWidth(footer), y + h - 1, footer, border);
}

const T = (lang, t) => (t && typeof t === "object" ? t[lang] ?? t.en : t);

function drawPane(cv, st, side, x, y, w, h) {
  const p = st[side];
  const active = st.active === side;
  const ts = active ? "ta" : "ti";
  box(cv, x, y, w, h, ` ${p.path} `, ts, "d", " name ↑ ");
  const list = listing(st.root, p.path);
  const rows = h - 2;
  for (let r = 0; r < rows; r++) {
    const i = p.offset + r;
    const e = list[i];
    if (!e) break;
    const cursor = i === p.selected;
    const yy = y + 1 + r;
    const marker = p.marked.has(e.name) ? "*" : " ";
    let cx = x + 1;
    const end = x + w - 1;
    cx = cv.put(cx, yy, cursor ? ">> " : "   ", cursor ? "cur" : "d", end);
    cx = cv.put(cx, yy, marker + " ", cursor ? "cur" : marker === "*" ? "mk" : "d", end);
    const ns = e.dir ? (cursor ? "cdir" : "dir") : cursor ? "cur" : "d";
    cx = cv.put(cx, yy, e.name, ns, end);
    if (cursor) cv.fill(cx, yy, end - cx, "cur");
  }
}

function drawViewer(cv, st, y, h) {
  const m = st.mode;
  box(cv, 0, y, SCREEN.cols, h, m.title, "d");
  const rows = h - 2;
  const style = { text: "d", header: "b", hunk: "hunk", add: "add", del: "del" };
  for (let r = 0; r < rows; r++) {
    const line = m.lines[m.offset + r];
    if (!line) break;
    cv.put(1, y + 1 + r, line.text, style[line.kind] || "d", SCREEN.cols - 1);
  }
}

function centered(w, h) {
  return { x: Math.floor((SCREEN.cols - w) / 2), y: Math.floor((SCREEN.rows - h) / 2) };
}

const DELETE = {
  Normal: {
    title: { en: "Confirm Move to Trash", ja: "ゴミ箱へ移す確認" },
    head: (n) => ({ en: [`Move ${n} item(s) to Trash?`], ja: [`${n} 件をゴミ箱へ移す?`] }),
    prompt: { en: "Press y to move to Trash, n/Esc/Enter to cancel (y/N)", ja: "y: ゴミ箱へ移す  n/Esc/Enter: やめる (y/N)" },
  },
  Permanent: {
    title: { en: "Confirm Permanent Deletion", ja: "完全に削除する確認" },
    head: (n) => ({ en: [`Permanently delete ${n} item(s)?`, "This cannot be undone."], ja: [`${n} 件を完全に削除する?`, "元に戻せない。"] }),
    prompt: { en: "Press y to delete, n/Esc/Enter to cancel (y/N)", ja: "y: 削除する  n/Esc/Enter: やめる (y/N)" },
  },
};

function drawConfirm(cv, st, lang) {
  const m = st.mode;
  const d = DELETE[m.kind];
  const lines = d.head(m.items.length)[lang].slice();
  lines.push("");
  const shown = m.items.slice(0, 5).map((n) => "  " + n);
  if (m.items.length > 5) shown.push(lang === "ja" ? `  ... ほか ${m.items.length - 5} 件` : `  ... and ${m.items.length - 5} more`);
  lines.push(...shown, "", T(lang, d.prompt));
  const w = Math.min(SCREEN.cols - 4, Math.max(...lines.map(textWidth), textWidth(T(lang, d.title))) + 4);
  const h = lines.length + 2;
  const { x, y } = centered(w, h);
  box(cv, x, y, w, h, T(lang, d.title), "yb", "yb");
  lines.forEach((l, i) => cv.put(x + 2, y + 1 + i, l, "d", x + w - 1));
}

function drawBookmarks(cv, st, lang) {
  const m = st.mode;
  const here = st[st.active].path;
  const w = 56;
  const h = Math.min(m.items.length + 2, 12);
  const { x, y } = centered(w, h);
  const footer = lang === "ja" ? " Enter: 開く  d: 外す  B/q/Esc: 閉じる " : " Enter: open  d: remove  B/q/Esc: close ";
  box(cv, x, y, w, h, lang === "ja" ? " お気に入り " : " Bookmarks ", "ta", "yb", "", footer);
  m.items.forEach((path, i) => {
    if (i >= h - 2) return;
    const yy = y + 1 + i;
    const sel = i === m.selected;
    let cx = cv.put(x + 1, yy, sel ? ">> " : "   ", sel ? "cur" : "d");
    cx = cv.put(cx, yy, path === here ? "* " : "  ", sel ? "cur" : "d");
    cx = cv.put(cx, yy, path, sel ? "cdir" : "dir", x + w - 1);
    if (sel) cv.fill(cx, yy, x + w - 1 - cx, "cur");
  });
}

/** The screen of `st` in `lang`: rows of `[style, text]` runs. */
export function render(st, lang = st.lang) {
  const cv = new Canvas(SCREEN.cols, SCREEN.rows);
  const head = "蔵 kura";
  const hx = Math.floor((SCREEN.cols - textWidth(head)) / 2);
  cv.put(hx, 0, "蔵", "hm");
  cv.put(hx + 3, 0, "kura", "b");
  const prompt = st.mode.name === "search" || st.mode.name === "rename";
  const contentH = SCREEN.rows - 2 - (prompt ? 1 : 0);
  if (st.mode.name === "viewer") {
    drawViewer(cv, st, 1, contentH);
  } else {
    const half = SCREEN.cols / 2;
    drawPane(cv, st, "left", 0, 1, half, contentH);
    drawPane(cv, st, "right", half, 1, half, contentH);
  }
  if (prompt) {
    const m = st.mode;
    const text = m.name === "search" ? "/" + m.query : lang === "ja" ? `名前を変更: ${m.original} -> ${m.buffer}` : `rename: ${m.original} -> ${m.buffer}`;
    const end = cv.put(0, SCREEN.rows - 2, text, "d");
    if (end < SCREEN.cols) cv.put(end, SCREEN.rows - 2, " ", "cur");
  }
  if (st.mode.name === "confirmDelete") drawConfirm(cv, st, lang);
  if (st.mode.name === "dirs") drawBookmarks(cv, st, lang);
  // The status line: the message on the left, `N selected  i/n` on the right.
  const y = SCREEN.rows - 1;
  const p = st[st.active];
  const n = listing(st.root, p.path).length;
  let info = n === 0 ? "0/0" : `${p.selected + 1}/${n}`;
  if (p.marked.size) info = (lang === "ja" ? `${p.marked.size} 件選択  ` : `${p.marked.size} selected  `) + info;
  const ix = SCREEN.cols - textWidth(info);
  if (st.message) cv.put(0, y, T(lang, st.message.text), st.message.level === "error" ? "err" : "inf", ix - 1);
  cv.put(ix, y, info, "dim");
  return cv.rows();
}


