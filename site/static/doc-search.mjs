// The docs search: the box above the list of pages in the docs
// (templates/docs-frame.html).
//
// The index is one JSON file per language (templates/search-index.html, at
// /search-index/ and /ja/search-index/): the pages of the docs in that
// language, each with its text and its headings marked. It is fetched the
// first time the box is used, from this site only; nothing is sent, stored
// or counted. Without this script the box stays hidden.
//
// Matching is by substring, so Japanese needs no word splitting. The query
// and the text are folded the same way: NFKC (full-width ｅｓｃ is esc,
// half-width ｶﾞ is ガ) and lower case. Every word of the query must be in
// the part (AND). Results are parts of pages: the text before the first
// heading, and each h2 / h3, linked to its anchor.
//
// The functions down to keyAction are pure: site/tests/doc-search.test.mjs
// runs them.

/** How a heading is marked in the index text: a line `⟦2 id⟧Title`. */
const HEADING = /^⟦([23]) ([^⟧\s]+)⟧(.*)$/;

const ENTITIES = { amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " " };

/** Decodes the HTML entities that are left in the index text. */
export function decodeEntities(s) {
  return s.replace(/&(#x[0-9a-f]+|#[0-9]+|[a-z]+);/gi, (m, e) => {
    if (e[0] === "#") {
      const n = e[1] === "x" || e[1] === "X" ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10);
      return Number.isFinite(n) && n > 0 && n <= 0x10ffff ? String.fromCodePoint(n) : m;
    }
    const c = ENTITIES[e.toLowerCase()];
    return c === undefined ? m : c;
  });
}

// One character and the marks that go with it (a combining mark, or the
// half-width sound marks ﾞ ﾟ, which NFKC joins to the kana before them).
const CLUSTER = /[^\p{M}ﾞﾟ][\p{M}ﾞﾟ]*|[\p{M}ﾞﾟ]+/gsu;

/** Folds a query or a text for matching: NFKC, then lower case. */
export function foldText(s) {
  return s.normalize("NFKC").toLowerCase();
}

/**
 * Folds `s` and keeps where each folded character came from: `map[i]` is
 * the index in `s` of the cluster that gave the folded character `i`, and
 * `map[text.length]` is `s.length`. A match at [i, j) in `text` is
 * [map[i], map[j]) in `s`.
 */
export function fold(s) {
  let text = "";
  const map = [];
  for (const m of s.matchAll(CLUSTER)) {
    const f = foldText(m[0]);
    for (let k = 0; k < f.length; k++) map.push(m.index);
    text += f;
  }
  map.push(s.length);
  return { text, map };
}

/** The words of a query, folded; empty when there is nothing to look for. */
export function queryTerms(q) {
  const seen = new Set();
  for (const w of foldText(q).split(/\s+/)) if (w) seen.add(w);
  // a word inside a longer one adds nothing
  const words = [...seen];
  return words.filter((w) => !words.some((o) => o !== w && o.includes(w)));
}

/**
 * Splits the index into the parts that are searched: for each page the
 * text before its first heading (titled with the page) and each heading
 * with the text up to the next one.
 */
export function parseIndex(index) {
  const parts = [];
  for (const page of index.pages || []) {
    let cur = { page: page.title, url: page.url, heading: null, id: null, level: 1, lines: [] };
    const flush = () => {
      const body = decodeEntities(cur.lines.join(" ")).replace(/\s+/g, " ").trim();
      if (cur.heading !== null || body) {
        parts.push({
          page: cur.page,
          url: cur.id ? page.url + "#" + cur.id : page.url,
          heading: cur.heading,
          id: cur.id,
          level: cur.level,
          body,
        });
      }
    };
    for (const line of String(page.text || "").split("\n")) {
      const h = HEADING.exec(line);
      if (h) {
        flush();
        cur = {
          page: page.title,
          url: page.url,
          heading: decodeEntities(h[3]).trim(),
          id: h[2],
          level: Number(h[1]),
          lines: [],
        };
      } else {
        cur.lines.push(line);
      }
    }
    flush();
  }
  parts.forEach((p, i) => {
    p.order = i;
    p.foldedTitle = foldText(p.heading === null ? p.page : p.heading);
    p.foldedPage = foldText(p.page);
    p.folded = fold(p.body);
  });
  return parts;
}

const WORD = /[\p{L}\p{N}_]/u;

/** How many times `needle` is in `hay` (up to `max`), and how many of
 *  of those start a word (after a space, a sign or the start). */
function count(hay, needle, max) {
  let n = 0;
  let starts = 0;
  for (let i = hay.indexOf(needle); i !== -1 && n < max; i = hay.indexOf(needle, i + needle.length)) {
    n++;
    if (i === 0 || !WORD.test(hay[i - 1]) || !WORD.test(needle[0])) starts++;
  }
  return n + starts;
}

/**
 * The parts that hold every word of the query, best first: a word in the
 * heading counts most, then in the page's title, then each time it is in
 * the text (up to 5; twice where it starts a word, so `esc` finds Esc
 * before description). The whole query in a row, or as the heading, adds
 * more. Ties keep the order of the docs.
 */
export function search(parts, query, limit = 50) {
  const terms = queryTerms(query);
  if (!terms.length) return [];
  const phrase = foldText(query).trim().replace(/\s+/g, " ");
  const hits = [];
  for (const p of parts) {
    let score = 0;
    let ok = true;
    for (const t of terms) {
      const inTitle = p.foldedTitle.includes(t);
      const inBody = count(p.folded.text, t, 5);
      if (!inTitle && !inBody) {
        ok = false;
        break;
      }
      score += (inTitle ? 10 : 0) + (p.heading !== null && p.foldedPage.includes(t) ? 2 : 0) + inBody;
    }
    if (!ok) continue;
    if (p.foldedTitle === phrase) score += 20;
    else if (p.foldedTitle.startsWith(phrase)) score += 8;
    if (terms.length > 1 && (p.foldedTitle.includes(phrase) || p.folded.text.includes(phrase))) score += 5;
    hits.push({ part: p, score });
  }
  hits.sort((a, b) => b.score - a.score || a.part.order - b.part.order);
  return hits.slice(0, limit);
}

/**
 * Cuts `text` into segments `{ text, mark }`, marking each place a term is
 * found (matched folded, marked in the text as written).
 */
export function highlight(text, terms, folded = fold(text)) {
  const ranges = [];
  for (const t of terms) {
    for (let i = folded.text.indexOf(t); i !== -1; i = folded.text.indexOf(t, i + t.length)) {
      ranges.push([folded.map[i], folded.map[i + t.length]]);
    }
  }
  ranges.sort((a, b) => a[0] - b[0] || b[1] - a[1]);
  const merged = [];
  for (const r of ranges) {
    const last = merged[merged.length - 1];
    if (last && r[0] <= last[1]) last[1] = Math.max(last[1], r[1]);
    else merged.push(r.slice());
  }
  const out = [];
  let at = 0;
  for (const [a, b] of merged) {
    if (a > at) out.push({ text: text.slice(at, a), mark: false });
    out.push({ text: text.slice(a, b), mark: true });
    at = b;
  }
  if (at < text.length) out.push({ text: text.slice(at), mark: false });
  return out;
}

/**
 * A short piece of a part's text around the first place a term is found
 * (`radius` characters before it, about twice as many after), with the
 * terms marked; the start of the text when the terms are only in the
 * heading. `…` shows that the text goes on.
 */
export function excerpt(part, terms, radius = 40) {
  const body = part.body;
  const f = part.folded || fold(body);
  let first = -1;
  for (const t of terms) {
    const i = f.text.indexOf(t);
    if (i !== -1 && (first === -1 || i < first)) first = i;
  }
  let start = first === -1 ? 0 : Math.max(0, f.map[first] - radius);
  let end = Math.min(body.length, start + radius * 3);
  // start and end on a space when one is near, so English words stay whole
  if (start > 0) {
    const sp = body.indexOf(" ", start);
    if (sp !== -1 && sp - start < 12 && sp < f.map[first]) start = sp + 1;
  }
  if (end < body.length) {
    const sp = body.lastIndexOf(" ", end);
    if (sp > start && end - sp < 12) end = sp;
  }
  // never cut a surrogate pair in two
  if (/[\uDC00-\uDFFF]/.test(body[start] || "")) start--;
  if (/[\uDC00-\uDFFF]/.test(body[end] || "")) end++;
  const piece = body.slice(start, end);
  const segs = highlight(piece, terms);
  if (start > 0) segs.unshift({ text: "…", mark: false });
  if (end < body.length) segs.push({ text: "…", mark: false });
  return segs;
}

/**
 * What a key in the search box does: "next", "prev", "open", "escape", or
 * null (the box takes it as typing). Keys pressed while an input method is
 * composing are left to it.
 */
export function keyAction(e) {
  if (e.isComposing || e.keyCode === 229) return null;
  if (e.altKey || e.metaKey) return null;
  if (e.ctrlKey) {
    if (e.key === "n" || e.key === "N") return "next";
    if (e.key === "p" || e.key === "P") return "prev";
    return null;
  }
  if (e.key === "ArrowDown") return "next";
  if (e.key === "ArrowUp") return "prev";
  if (e.key === "Enter") return "open";
  if (e.key === "Escape" || e.key === "Esc") return "escape";
  return null;
}

/** Whether `/` pressed on the page should move to the search box: not
 *  while typing in a field or with a modifier. */
export function wantsSearchKey(e, target) {
  if (e.key !== "/" || e.ctrlKey || e.metaKey || e.altKey || e.isComposing) return false;
  if (e.defaultPrevented) return false;
  const t = target;
  if (!t) return true;
  if (t.isContentEditable) return false;
  const tag = (t.tagName || "").toLowerCase();
  if (tag === "textarea" || tag === "select") return false;
  if (tag === "input") {
    const type = (t.type || "text").toLowerCase();
    return ["button", "checkbox", "radio", "range", "submit", "reset", "color", "file", "image"].includes(type);
  }
  return true;
}

/** The text that says how many results there are. */
export function countText(n, one, many) {
  return (n === 1 ? one : many).replace("{n}", String(n));
}

// ── on the page ──────────────────────────────────────────────────────

/**
 * Wires the box in `root` ([data-search]). `load(url)` gets the index as a
 * parsed object; `go(url)` opens a result.
 */
export function setup(root, doc, { load, go }) {
  const input = root.querySelector("[data-search-input]");
  const list = root.querySelector("[data-search-results]");
  const status = root.querySelector("[data-search-status]");
  if (!input || !list || !status) return null;
  const say = (k) => root.getAttribute("data-" + k) || "";

  let parts = null;
  let loading = null;
  let results = [];
  let active = -1;

  function ensure() {
    if (!loading) {
      status.textContent = say("loading");
      loading = Promise.resolve()
        .then(() => load(root.getAttribute("data-index")))
        .then((index) => {
          parts = parseIndex(index);
          return parts;
        })
        .catch(() => {
          loading = null;
          status.textContent = say("error");
          return null;
        });
    }
    return loading;
  }

  function setActive(i) {
    active = i;
    const opts = list.children;
    for (let k = 0; k < opts.length; k++) opts[k].setAttribute("aria-selected", k === i ? "true" : "false");
    if (i >= 0 && opts[i]) {
      input.setAttribute("aria-activedescendant", opts[i].id);
      if (opts[i].scrollIntoView) opts[i].scrollIntoView({ block: "nearest" });
    } else {
      input.removeAttribute("aria-activedescendant");
    }
  }

  function show(open) {
    const on = open && results.length > 0;
    list.hidden = !on;
    input.setAttribute("aria-expanded", on ? "true" : "false");
  }

  function append(el, segs) {
    for (const s of segs) {
      if (s.mark) {
        const m = doc.createElement("mark");
        m.textContent = s.text;
        el.appendChild(m);
      } else {
        el.appendChild(doc.createTextNode(s.text));
      }
    }
  }

  function render() {
    const q = input.value;
    const terms = queryTerms(q);
    results = parts && terms.length ? search(parts, q) : [];
    while (list.firstChild) list.removeChild(list.firstChild);
    results.forEach((r, i) => {
      const li = doc.createElement("li");
      li.id = "doc-search-" + i;
      li.setAttribute("role", "option");
      li.setAttribute("aria-selected", "false");
      li.className = "ds-hit";
      const where = doc.createElement("span");
      where.className = "ds-where";
      const page = doc.createElement("span");
      page.className = "ds-page";
      append(page, highlight(r.part.page, terms));
      where.appendChild(page);
      if (r.part.heading !== null) {
        const sep = doc.createElement("span");
        sep.className = "ds-sep";
        sep.textContent = " › ";
        where.appendChild(sep);
        const h = doc.createElement("span");
        h.className = "ds-head";
        append(h, highlight(r.part.heading, terms));
        where.appendChild(h);
      }
      li.appendChild(where);
      // read as "page › heading: text"
      li.appendChild(doc.createTextNode(" "));
      const snip = doc.createElement("span");
      snip.className = "ds-snip";
      append(snip, excerpt(r.part, terms));
      li.appendChild(snip);
      // keep the focus in the box; the click opens the result
      li.addEventListener("mousedown", (e) => e.preventDefault());
      li.addEventListener("click", () => open(i));
      list.appendChild(li);
    });
    if (!terms.length) status.textContent = "";
    else if (!parts) status.textContent = say("loading");
    else if (!results.length) status.textContent = say("none");
    else status.textContent = countText(results.length, say("one"), say("many"));
    show(true);
    setActive(results.length ? 0 : -1);
  }

  function open(i) {
    const r = results[i];
    if (!r) return;
    show(false);
    go(r.part.url);
  }

  function clear() {
    input.value = "";
    render();
  }

  input.addEventListener("focus", () => {
    ensure().then(() => {
      if (input.value) render();
    });
  });
  input.addEventListener("pointerdown", () => ensure());
  input.addEventListener("input", () => {
    if (parts) render();
    else ensure().then(() => render());
  });
  input.addEventListener("keydown", (e) => {
    const act = keyAction(e);
    if (!act) return;
    if (act === "escape") {
      e.preventDefault();
      if (input.value) clear();
      else input.blur();
      return;
    }
    if (act === "open") {
      e.preventDefault();
      if (active >= 0) open(active);
      return;
    }
    if (!results.length) return;
    e.preventDefault();
    if (list.hidden) show(true);
    const n = results.length;
    setActive(act === "next" ? (active + 1) % n : (active - 1 + n) % n);
  });
  input.addEventListener("blur", () => show(false));

  doc.addEventListener("keydown", (e) => {
    if (!wantsSearchKey(e, e.target)) return;
    e.preventDefault();
    input.focus();
    if (input.select) input.select();
  });

  root.hidden = false;
  return { input, list, status, ensure, render };
}

if (typeof document !== "undefined" && typeof window !== "undefined") {
  const root = document.querySelector("[data-search]");
  if (root && typeof fetch === "function") {
    setup(root, document, {
      load: (url) =>
        fetch(url, { credentials: "omit" }).then((r) => {
          if (!r.ok) throw new Error(String(r.status));
          return r.json();
        }),
      go: (url) => {
        const to = new URL(url, window.location.href);
        const here = window.location;
        if (to.pathname === here.pathname && to.hash) {
          if (here.hash === to.hash) {
            const el = document.getElementById(decodeURIComponent(to.hash.slice(1)));
            if (el) el.scrollIntoView();
          } else {
            here.hash = to.hash;
          }
        } else {
          here.href = to.href;
        }
      },
    });
  }
}
