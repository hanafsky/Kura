// The docs search (static/doc-search.mjs, templates/docs-frame.html,
// templates/search-index.html): run in CI by .github/workflows/pages.yml
// (node --test site/tests/).
//
// - Matching is by substring on text folded with NFKC and lower case, so
//   Japanese needs no word splitting, English ignores case and ｅｓｃ is esc.
// - Each h2 / h3 with an id is a result of its own, linked to its anchor.
// - The marks in the excerpt fall on the text as written, also where NFKC
//   changes the length (ｶﾞ is one character folded, two as written).
// - Keys: / to the box (not while typing elsewhere), ↓ ↑ Ctrl-n Ctrl-p,
//   Enter, Esc; nothing is taken from an input method that is composing.
// - Without JavaScript the box stays hidden; the index is fetched from this
//   site only, the first time the box is used.
//
// No dependencies: node:test and node:assert only.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import {
  decodeEntities,
  fold,
  foldText,
  queryTerms,
  parseIndex,
  search,
  highlight,
  excerpt,
  keyAction,
  wantsSearchKey,
  countText,
  setup,
} from "../static/doc-search.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const site = join(here, "..");
const read = (...p) => readFileSync(join(site, ...p), "utf8");

// An index as templates/search-index.html writes it.
const INDEX_JA = {
  lang: "ja",
  pages: [
    {
      title: "キー一覧",
      url: "https://example.org/ja/docs/keys/",
      text: [
        "kura のキーの一覧です。",
        "⟦2 file-list⟧ファイル一覧",
        "d 選んだものをゴミ箱へ（確認あり）",
        "Esc / q やめる",
        "⟦2 drop⟧ドラッグ＆ドロップ",
        "Finder などからファイルを落とすと、端末がそのパスを貼り付けます。",
        "⟦3 remote⟧接続先で",
        "ssh の接続先のペインならアップロードになります。",
      ].join("\n"),
    },
    {
      title: "ssh の接続先",
      url: "https://example.org/ja/docs/ssh/",
      text: ["⟦2 connecting⟧接続する", "ファイル一覧で S を押すと、~/.ssh/config の Host が並びます。"].join("\n"),
    },
  ],
};

const INDEX_EN = {
  lang: "en",
  pages: [
    {
      title: "Key reference",
      url: "https://example.org/docs/keys/",
      text: [
        "Every key of kura.",
        "⟦2 file-list⟧File list",
        "d Delete: move to the Trash (asks first)",
        "Esc / q Cancel",
        "⟦2 drop⟧Drag and drop",
        "Drop files on kura&#x27;s window &amp; the terminal pastes their paths &lt;here&gt;.",
      ].join("\n"),
    },
    {
      title: "Troubleshooting",
      url: "https://example.org/docs/troubleshooting/",
      text: ["⟦2 keys⟧Keys do nothing", "Press ESC twice when a key seems lost."].join("\n"),
    },
  ],
};

const ja = parseIndex(INDEX_JA);
const en = parseIndex(INDEX_EN);
const urls = (hits) => hits.map((h) => h.part.url);
const plain = (segs) => segs.map((s) => s.text).join("");
const marked = (segs) => segs.filter((s) => s.mark).map((s) => s.text);

// ── folding ─────────────────────────────────────────────────────────────

test("entities left by the template are decoded", () => {
  assert.equal(decodeEntities("a &amp; b &lt;c&gt; &quot;d&quot; kura&#x27;s &#39;e&#39; &nbsp;"), "a & b <c> \"d\" kura's 'e'  ");
  assert.equal(decodeEntities("&unknown; &#0; &"), "&unknown; &#0; &");
});

test("NFKC and lower case: full-width, half-width kana, case", () => {
  assert.equal(foldText("ＥＳＣ"), "esc");
  assert.equal(foldText("ｅｓｃ"), "esc");
  assert.equal(foldText("ｶﾞﾒﾝ"), "ガメン");
  assert.equal(foldText("（Ctrl-N）"), "(ctrl-n)");
});

test("fold keeps where each folded character came from", () => {
  const s = "aｶﾞbＥ";
  const f = fold(s);
  assert.equal(f.text, "aガbe");
  // ｶﾞ (two characters) folds to ガ (one)
  assert.deepEqual(f.map, [0, 1, 3, 4, 5]);
  // a ligature folds to two characters, both from the same place
  const g = fold("ﬁle");
  assert.equal(g.text, "file");
  assert.deepEqual(g.map, [0, 0, 1, 2, 3]);
});

test("query words: folded, split on spaces (also full-width), duplicates out", () => {
  assert.deepEqual(queryTerms("  ゴミ箱　ESC  "), ["ゴミ箱", "esc"]);
  assert.deepEqual(queryTerms("esc esc"), ["esc"]);
  // a word inside another adds nothing
  assert.deepEqual(queryTerms("drop dropped"), ["dropped"]);
  assert.deepEqual(queryTerms("   "), []);
});

// ── the index ───────────────────────────────────────────────────────────

test("the index is split at each marked heading, linked to its anchor", () => {
  assert.deepEqual(
    ja.map((p) => [p.url, p.heading, p.level]),
    [
      ["https://example.org/ja/docs/keys/", null, 1],
      ["https://example.org/ja/docs/keys/#file-list", "ファイル一覧", 2],
      ["https://example.org/ja/docs/keys/#drop", "ドラッグ＆ドロップ", 2],
      ["https://example.org/ja/docs/keys/#remote", "接続先で", 3],
      ["https://example.org/ja/docs/ssh/#connecting", "接続する", 2],
    ],
  );
  // the lines of a part are joined, entities decoded
  assert.equal(en[2].body, "Drop files on kura's window & the terminal pastes their paths <here>.");
  // a page without text before its first heading has no part for it
  assert.equal(ja.filter((p) => p.page === "ssh の接続先").length, 1);
});

test("the template marks headings the way the script reads them", () => {
  const tpl = read("templates", "search-index.html");
  assert.match(tpl, /<h\(\[23\]\) id="\(\[\^"\]\+\)"/);
  assert.ok(tpl.includes("⟦${1} ${2}⟧"), "marker ⟦level id⟧");
  assert.match(tpl, /get_section\(path="docs\/_index\.md", lang=lang\)/);
  for (const f of ["search-index.md", "search-index.ja.md"]) {
    const md = read("content", f);
    assert.match(md, /template = "search-index\.html"/, f);
  }
  // not in the sitemap
  assert.match(read("templates", "sitemap.xml"), /"\/search-index\/" not in sitemap_entry\.permalink/);
});

// ── matching ────────────────────────────────────────────────────────────

test("Japanese is found by substring, without word splitting", () => {
  assert.deepEqual(urls(search(ja, "ゴミ箱")), ["https://example.org/ja/docs/keys/#file-list"]);
  assert.deepEqual(urls(search(ja, "ドロップ")), ["https://example.org/ja/docs/keys/#drop"]);
  // only parts that hold the word: the title of a page lifts its parts but
  // does not make a part match (ssh の接続先 › 接続する has no 接続先)
  assert.deepEqual(urls(search(ja, "接続先")), ["https://example.org/ja/docs/keys/#remote"]);
  // in two headings: the one whose page's title has it too comes first
  assert.deepEqual(urls(search(ja, "接続")), [
    "https://example.org/ja/docs/ssh/#connecting",
    "https://example.org/ja/docs/keys/#remote",
  ]);
  // part of a word
  assert.deepEqual(urls(search(ja, "アップロ")), ["https://example.org/ja/docs/keys/#remote"]);
});

test("English ignores case; full-width letters are found too", () => {
  for (const q of ["esc", "ESC", "Esc", "ｅｓｃ", "ＥＳＣ"]) {
    assert.deepEqual(urls(search(en, q)), ["https://example.org/docs/keys/#file-list", "https://example.org/docs/troubleshooting/#keys"], q);
  }
  assert.deepEqual(urls(search(ja, "esc")), ["https://example.org/ja/docs/keys/#file-list"]);
});

test("every word must be there; the page's title counts for its first part", () => {
  assert.deepEqual(urls(search(en, "trash esc")), ["https://example.org/docs/keys/#file-list"]);
  assert.deepEqual(urls(search(en, "trash paths")), []);
  assert.deepEqual(urls(search(en, "key reference")), ["https://example.org/docs/keys/"]);
  // a heading that is the query comes first
  assert.equal(urls(search(en, "drag and drop"))[0], "https://example.org/docs/keys/#drop");
});

test("a word found at its start comes before one found inside a word", () => {
  const parts = parseIndex({
    pages: [
      { title: "A", url: "a", text: "⟦2 one⟧One\nthe description of it" },
      { title: "B", url: "b", text: "⟦2 two⟧Two\npress Esc to stop" },
    ],
  });
  assert.deepEqual(urls(search(parts, "esc")), ["b#two", "a#one"]);
});

test("nothing found, nothing asked", () => {
  assert.deepEqual(search(ja, "存在しない語"), []);
  assert.deepEqual(search(en, "zzz"), []);
  assert.deepEqual(search(en, ""), []);
  assert.deepEqual(search(en, "   "), []);
});

test("results are capped", () => {
  const many = parseIndex({ pages: [{ title: "P", url: "u", text: Array.from({ length: 80 }, (_, i) => `⟦2 h${i}⟧H${i}\nword`).join("\n") }] });
  assert.equal(search(many, "word").length, 50);
  assert.equal(search(many, "word", 5).length, 5);
  // ties keep the order of the docs
  assert.deepEqual(search(many, "word", 3).map((h) => h.part.id), ["h0", "h1", "h2"]);
});

// ── marks and excerpts ──────────────────────────────────────────────────

test("marks fall on the text as written, also where NFKC changes the length", () => {
  const t = "ｶﾞﾒﾝで Ｅｓｃ を押す（ESC）";
  const segs = highlight(t, queryTerms("ガメン esc"));
  assert.equal(plain(segs), t);
  assert.deepEqual(marked(segs), ["ｶﾞﾒﾝ", "Ｅｓｃ", "ESC"]);
  // overlapping words make one mark
  assert.deepEqual(marked(highlight("abcdef", ["bcd", "cde"])), ["bcde"]);
  assert.deepEqual(highlight("none here", ["zz"]), [{ text: "none here", mark: false }]);
});

test("the excerpt is cut around the first match, with … where the text goes on", () => {
  const body = "Lorem ipsum dolor sit amet ".repeat(6) + "the Trash is here " + "consectetur adipiscing elit ".repeat(6);
  const part = { body, folded: fold(body) };
  const segs = excerpt(part, ["trash"], 30);
  assert.equal(segs[0].text, "…");
  assert.equal(segs[segs.length - 1].text, "…");
  assert.deepEqual(marked(segs), ["Trash"]);
  const text = plain(segs);
  assert.ok(text.length < 110, text);
  // English words stay whole at both ends
  assert.match(text, /^…[A-Za-z]+ /);
  assert.match(text, / [A-Za-z]+…$/);
  // a short text is shown whole, without …
  const short = { body: "Esc / q Cancel" };
  assert.deepEqual(excerpt(short, ["esc"]), [
    { text: "Esc", mark: true },
    { text: " / q Cancel", mark: false },
  ]);
  // only in the heading: the start of the text, unmarked
  assert.deepEqual(marked(excerpt({ body: "nothing to mark" }, ["zz"])), []);
});

test("the excerpt of Japanese text marks the match", () => {
  const p = ja.find((x) => x.id === "file-list");
  const segs = excerpt(p, queryTerms("ゴミ箱"));
  assert.deepEqual(marked(segs), ["ゴミ箱"]);
  assert.equal(plain(segs), p.body);
});

test("the count of results", () => {
  assert.equal(countText(1, "1 result", "{n} results"), "1 result");
  assert.equal(countText(12, "1 result", "{n} results"), "12 results");
  assert.equal(countText(3, "1 件", "{n} 件"), "3 件");
});

// ── keys ────────────────────────────────────────────────────────────────

test("keys in the box", () => {
  assert.equal(keyAction({ key: "ArrowDown" }), "next");
  assert.equal(keyAction({ key: "ArrowUp" }), "prev");
  assert.equal(keyAction({ key: "n", ctrlKey: true }), "next");
  assert.equal(keyAction({ key: "p", ctrlKey: true }), "prev");
  assert.equal(keyAction({ key: "Enter" }), "open");
  assert.equal(keyAction({ key: "Escape" }), "escape");
  assert.equal(keyAction({ key: "n" }), null);
  assert.equal(keyAction({ key: "a", ctrlKey: true }), null);
  assert.equal(keyAction({ key: "ArrowDown", metaKey: true }), null);
  // an input method that is composing keeps its keys (Safari: keyCode 229)
  assert.equal(keyAction({ key: "Enter", isComposing: true }), null);
  assert.equal(keyAction({ key: "Enter", keyCode: 229 }), null);
  assert.equal(keyAction({ key: "ArrowDown", isComposing: true }), null);
  assert.equal(keyAction({ key: "Escape", isComposing: true }), null);
});

test("/ moves to the box, unless typing somewhere else", () => {
  const slash = { key: "/" };
  assert.equal(wantsSearchKey(slash, { tagName: "BODY" }), true);
  assert.equal(wantsSearchKey(slash, { tagName: "A" }), true);
  assert.equal(wantsSearchKey(slash, null), true);
  assert.equal(wantsSearchKey(slash, { tagName: "BUTTON" }), true);
  assert.equal(wantsSearchKey(slash, { tagName: "INPUT", type: "checkbox" }), true);
  assert.equal(wantsSearchKey(slash, { tagName: "INPUT", type: "search" }), false);
  assert.equal(wantsSearchKey(slash, { tagName: "INPUT", type: "text" }), false);
  assert.equal(wantsSearchKey(slash, { tagName: "INPUT" }), false);
  assert.equal(wantsSearchKey(slash, { tagName: "TEXTAREA" }), false);
  assert.equal(wantsSearchKey(slash, { tagName: "SELECT" }), false);
  assert.equal(wantsSearchKey(slash, { tagName: "DIV", isContentEditable: true }), false);
  assert.equal(wantsSearchKey({ key: "/", ctrlKey: true }, null), false);
  assert.equal(wantsSearchKey({ key: "/", metaKey: true }, null), false);
  assert.equal(wantsSearchKey({ key: "/", isComposing: true }, null), false);
  assert.equal(wantsSearchKey({ key: "/", defaultPrevented: true }, null), false);
  assert.equal(wantsSearchKey({ key: "?" }, null), false);
});

// ── the page ────────────────────────────────────────────────────────────

const frame = read("templates", "docs-frame.html");
const script = read("static", "doc-search.mjs");
const config = read("config.toml");

test("the box is hidden without JavaScript, labelled, a combobox", () => {
  const box = frame.slice(frame.indexOf('<div class="doc-search"'), frame.indexOf("</nav>"));
  assert.match(box, /role="search"/);
  assert.match(box, /data-search hidden/);
  assert.match(box, /<label class="ds-label" for="doc-search-q">/);
  assert.match(box, /id="doc-search-q" type="search"/);
  assert.match(box, /role="combobox" aria-autocomplete="list" aria-expanded="false" aria-controls="doc-search-results"/);
  assert.match(box, /role="listbox"/);
  assert.match(box, /role="status"/);
  assert.match(box, /data-index="\{\{ get_url\(path='@\/search-index\.md', lang=lang\) \}\}"/);
  assert.match(frame, /<script type="module" src="\{\{ get_url\(path='doc-search\.mjs', cachebust=true\) \}\}"><\/script>/);
  // the box is in the left pane, above the list of pages
  assert.ok(frame.indexOf('class="doc-search"') < frame.indexOf('<ol class="files">'));
  // [hidden] wins over the box's display
  assert.match(read("static", "style.css"), /\.doc-search\[hidden\][^{]*\{ display: none; \}/);
});

test("every word of the box is in both languages", () => {
  const keys = ["search_label", "search_placeholder", "search_hint", "search_results", "search_loading", "search_none", "search_one", "search_many", "search_error"];
  const jaAt = config.indexOf("[languages.ja.translations]");
  const enPart = config.slice(config.indexOf("[translations]"), jaAt);
  const jaPart = config.slice(jaAt);
  for (const k of keys) {
    assert.match(enPart, new RegExp(`^${k} = "`, "m"), k);
    assert.match(jaPart, new RegExp(`^${k} = "`, "m"), k);
    assert.ok(frame.includes(`'${k}'`) || frame.includes(`"${k}"`), `${k} in docs-frame.html`);
  }
  assert.match(enPart, /^search_many = ".*\{n\}/m);
  assert.match(jaPart, /^search_many = ".*\{n\}/m);
});

test("the script loads nothing but the index, and nothing from elsewhere", () => {
  const code = script.replace(/\/\/.*$/gm, "");
  assert.doesNotMatch(code, /XMLHttpRequest|sendBeacon|document\.cookie|localStorage|sessionStorage|indexedDB|new Image|https?:/);
  assert.equal(code.match(/fetch\(/g).length, 1);
  assert.ok(existsSync(join(site, "content", "search-index.md")));
  assert.ok(existsSync(join(site, "content", "search-index.ja.md")));
});

// A small stand-in for the DOM, enough for setup().
class El {
  constructor(tag, attrs = {}) {
    this.tagName = tag.toUpperCase();
    this.attrs = { ...attrs };
    this.children = [];
    this.parent = null;
    this.hidden = "hidden" in attrs;
    this.value = "";
    this.id = attrs.id || "";
    this.className = "";
    this.listeners = {};
    this._text = "";
  }
  get textContent() {
    return this._text + this.children.map((c) => c.textContent).join("");
  }
  set textContent(v) {
    this.children = [];
    this._text = String(v);
  }
  get firstChild() {
    return this.children[0] || null;
  }
  getAttribute(k) {
    return k in this.attrs ? this.attrs[k] : null;
  }
  setAttribute(k, v) {
    this.attrs[k] = String(v);
  }
  removeAttribute(k) {
    delete this.attrs[k];
  }
  appendChild(c) {
    c.parent = this;
    this.children.push(c);
    return c;
  }
  removeChild(c) {
    this.children = this.children.filter((x) => x !== c);
  }
  addEventListener(type, fn) {
    (this.listeners[type] ||= []).push(fn);
  }
  dispatch(type, e = {}) {
    const ev = { defaultPrevented: false, target: this, preventDefault() { this.defaultPrevented = true; }, ...e };
    for (const fn of this.listeners[type] || []) fn(ev);
    return ev;
  }
  focus() {
    Doc.focused = this;
    this.dispatch("focus");
  }
  blur() {
    if (Doc.focused === this) Doc.focused = null;
    this.dispatch("blur");
  }
  select() {}
  *all() {
    for (const c of this.children) {
      yield c;
      yield* c.all();
    }
  }
  querySelector(sel) {
    const k = sel.replace(/^\[|\]$/g, "");
    return [...this.all()].find((e) => k in e.attrs) || null;
  }
}
const Doc = {
  focused: null,
  listeners: {},
  createElement: (t) => new El(t),
  createTextNode: (t) => {
    const n = new El("#text");
    n._text = t;
    return n;
  },
  addEventListener(type, fn) {
    (this.listeners[type] ||= []).push(fn);
  },
  keydown(e) {
    const ev = { defaultPrevented: false, preventDefault() { this.defaultPrevented = true; }, ...e };
    for (const fn of this.listeners.keydown || []) fn(ev);
    return ev;
  },
};

function box() {
  const root = new El("div", { "data-search": "", hidden: "", "data-index": "/ja/search-index/", "data-loading": "…", "data-none": "なし", "data-one": "1 件", "data-many": "{n} 件", "data-error": "エラー" });
  const input = root.appendChild(new El("input", { "data-search-input": "", type: "search" }));
  input.type = "search";
  const list = root.appendChild(new El("ul", { "data-search-results": "", hidden: "" }));
  const status = root.appendChild(new El("p", { "data-search-status": "" }));
  Doc.listeners = {};
  Doc.focused = null;
  const loads = [];
  const went = [];
  setup(root, Doc, {
    load: (url) => {
      loads.push(url);
      return INDEX_JA;
    },
    go: (url) => went.push(url),
  });
  return { root, input, list, status, loads, went };
}
const tick = () => new Promise((r) => setTimeout(r, 0));
const type = async (input, v) => {
  input.value = v;
  input.dispatch("input");
  await tick();
};
const key = (input, k, more = {}) => input.dispatch("keydown", { key: k, ...more });

test("the box: shown by the script, the index fetched once, on first use", async () => {
  const b = box();
  assert.equal(b.root.hidden, false);
  assert.deepEqual(b.loads, []);
  b.input.focus();
  await tick();
  b.input.focus();
  await tick();
  assert.deepEqual(b.loads, ["/ja/search-index/"]);
});

test("the box: results, ↓ ↑ Ctrl-n Ctrl-p, Enter opens the chosen one", async () => {
  const b = box();
  b.input.focus();
  await type(b.input, "接続");
  assert.equal(b.list.hidden, false);
  assert.equal(b.input.getAttribute("aria-expanded"), "true");
  assert.equal(b.list.children.length, 2);
  assert.equal(b.status.textContent, "2 件");
  assert.equal(b.list.children[0].getAttribute("role"), "option");
  assert.equal(b.input.getAttribute("aria-activedescendant"), "doc-search-0");
  assert.equal(b.list.children[0].getAttribute("aria-selected"), "true");
  assert.match(b.list.children[0].textContent, /^ssh の接続先 › 接続する ファイル一覧で S/);
  key(b.input, "ArrowDown");
  assert.equal(b.input.getAttribute("aria-activedescendant"), "doc-search-1");
  key(b.input, "n", { ctrlKey: true });
  assert.equal(b.input.getAttribute("aria-activedescendant"), "doc-search-0");
  key(b.input, "p", { ctrlKey: true });
  assert.equal(b.input.getAttribute("aria-activedescendant"), "doc-search-1");
  key(b.input, "ArrowUp");
  assert.equal(b.input.getAttribute("aria-activedescendant"), "doc-search-0");
  // Enter while composing is the input method's
  const composing = key(b.input, "Enter", { isComposing: true });
  assert.equal(composing.defaultPrevented, false);
  assert.deepEqual(b.went, []);
  key(b.input, "Enter");
  assert.deepEqual(b.went, ["https://example.org/ja/docs/ssh/#connecting"]);
  assert.equal(b.list.hidden, true);
  // a click opens a result too
  await type(b.input, "ゴミ箱");
  b.list.children[0].dispatch("click");
  assert.equal(b.went[1], "https://example.org/ja/docs/keys/#file-list");
});

test("the box: no results, Esc clears, then leaves", async () => {
  const b = box();
  b.input.focus();
  await type(b.input, "存在しない");
  assert.equal(b.list.children.length, 0);
  assert.equal(b.list.hidden, true);
  assert.equal(b.status.textContent, "なし");
  assert.equal(b.input.getAttribute("aria-activedescendant"), null);
  key(b.input, "Enter");
  assert.deepEqual(b.went, []);
  key(b.input, "Escape");
  assert.equal(b.input.value, "");
  assert.equal(b.status.textContent, "");
  assert.equal(Doc.focused, b.input);
  key(b.input, "Escape");
  assert.equal(Doc.focused, null);
});

test("the box: / on the page moves to it, not while typing in it", async () => {
  const b = box();
  const ev = Doc.keydown({ key: "/", target: { tagName: "BODY" } });
  assert.equal(ev.defaultPrevented, true);
  assert.equal(Doc.focused, b.input);
  const again = Doc.keydown({ key: "/", target: b.input });
  assert.equal(again.defaultPrevented, false);
});

test("the box: an index that cannot be loaded says so, and is tried again", async () => {
  const root = new El("div", { "data-search": "", hidden: "", "data-index": "/x/", "data-error": "エラー", "data-loading": "…" });
  const input = root.appendChild(new El("input", { "data-search-input": "" }));
  root.appendChild(new El("ul", { "data-search-results": "", hidden: "" }));
  const status = root.appendChild(new El("p", { "data-search-status": "" }));
  let n = 0;
  setup(root, Doc, {
    load: () => {
      n++;
      throw new Error("offline");
    },
    go: () => {},
  });
  input.focus();
  await tick();
  assert.equal(status.textContent, "エラー");
  input.focus();
  await tick();
  assert.equal(n, 2);
});
