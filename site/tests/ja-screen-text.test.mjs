// The Japanese docs quote the Japanese screen: run in CI by
// .github/workflows/pages.yml:  node --test site/tests/
//
// Every screen text in two languages (`Tr::new("en", "ja")`, `tf!(..)`,
// `tt!(..)` in src/) is turned into a pattern, its values (`{n}`, `{}`)
// matching anything. A quote in site/content/docs/*.ja.md or README_ja.md
// (a code span or 「…」) that is a whole English screen text is a mistake:
// the Japanese screen shows the Japanese one. The English one may stand
// beside it as "（英語の画面では `...`）" (or "…。英語の画面では `...`）" at the
// end of a parenthesis).
//
// Texts that stay English on the Japanese screen (OS and ssh errors,
// what `kura msg` answers, `kura config check`) are not pairs with a
// Japanese side, so they are not caught.
//
// No dependencies: node:test and node:assert only.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join, relative } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "..", "..");
const read = (p) => readFileSync(join(repo, p), "utf8");

/** The .rs files under `dir` (relative to the repo). */
function rustFiles(dir) {
  const out = [];
  for (const name of readdirSync(join(repo, dir))) {
    const p = join(dir, name);
    if (statSync(join(repo, p)).isDirectory()) out.push(...rustFiles(p));
    else if (p.endsWith(".rs")) out.push(p);
  }
  return out;
}

/** The Rust string literal at the start of `s` (after blanks and a comma), unescaped, and the rest. */
function literal(s) {
  const m = /^[\s,]*"/.exec(s);
  if (!m) return null;
  let out = "";
  for (let i = m[0].length; i < s.length; i++) {
    const c = s[i];
    if (c === "\\") {
      const n = s[++i];
      if (n === "\n") {
        // A line continuation: the next line's leading blanks are dropped.
        while (/\s/.test(s[i + 1])) i++;
      } else {
        out += { n: "\n", t: "\t", r: "\r" }[n] ?? n;
      }
    } else if (c === '"') {
      return [out, s.slice(i + 1)];
    } else {
      out += c;
    }
  }
  return null;
}

/** Every (en, ja) screen text of src/, tests left out. */
function screenTexts() {
  const pairs = [];
  for (const file of rustFiles("src")) {
    let code = read(file);
    const t = code.indexOf("\n#[cfg(test)]\nmod tests");
    if (t >= 0) code = code.slice(0, t);
    for (const start of ["Tr::new(", "tf!(", "tt!("]) {
      for (let at = code.indexOf(start); at >= 0; at = code.indexOf(start, at + 1)) {
        const en = literal(code.slice(at + start.length));
        if (!en) continue;
        const ja = literal(en[1]);
        if (!ja) continue;
        pairs.push({ en: en[0].trim(), ja: ja[0].trim(), file });
      }
    }
  }
  return pairs;
}

/** A format string as a whole-text pattern: values match anything. */
function pattern(format) {
  const parts = format.replaceAll("{{", "\u0001").replaceAll("}}", "\u0002").split(/\{[^}]*\}/);
  const esc = (s) =>
    s
      .replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
      .replaceAll("\u0001", "\\{")
      .replaceAll("\u0002", "\\}");
  return new RegExp("^" + parts.map(esc).join(".+?") + "$", "s");
}

/** The fixed words of a format string (its values left out). */
const fixed = (format) => format.replace(/\{[^}]*\}/g, "").trim();

/**
 * Texts worth looking for: a lone word (`done`, `preview`, `off`) is also a
 * name the docs use (a JSON field, a setting, a mode), and a bare frame
 * (`{name}: {en}`) matches anything.
 */
const quotable = ({ en, ja }) => {
  const words = fixed(en);
  const lone = !/[\s()[\]:…?]/.test(words) && !/\{[^}]*\}/.test(en);
  return en !== ja && /[A-Za-z]{4}/.test(words) && !lone;
};

/** The texts to look for, the longest first (the most telling match). */
const candidates = () =>
  texts
    .filter(quotable)
    .map((t) => ({ ...t, re: pattern(t.en) }))
    .sort((a, b) => fixed(b.en).length - fixed(a.en).length);

const DOCS_DIR = "site/content/docs";
const docs = [
  ...readdirSync(join(repo, DOCS_DIR))
    .filter((n) => n.endsWith(".ja.md"))
    .map((n) => join(DOCS_DIR, n)),
  "README_ja.md",
];

/**
 * Quotes that are English on purpose, with why: kura msg replies are
 * English (they go to a program), even where the same words are a screen
 * text too.
 */
const ENGLISH_ON_PURPOSE = [
  // troubleshooting: the `kura msg` section lists its replies.
  ["site/content/docs/troubleshooting.ja.md", "Cannot reveal: finish the current prompt first"],
  ["site/content/docs/troubleshooting.ja.md", "AI guard refused do …: not an operation AI may use"],
];

/** The quotes of a Markdown text: code spans and 「…」, outside code blocks. */
function quotes(text) {
  const out = [];
  let fence = null;
  text.split("\n").forEach((line, i) => {
    const f = /^\s*(`{3,}|~{3,})/.exec(line);
    if (f) {
      if (!fence) fence = f[1];
      else if (f[1][0] === fence[0] && f[1].length >= fence.length) fence = null;
      return;
    }
    if (fence) return;
    // "英語の画面では `...`" up to the closing "）" names the English
    // screen on purpose.
    const plain = line.replace(/英語の画面では[^）]*）/g, "");
    for (const m of plain.matchAll(/(`+)([^`]|[^`][\s\S]*?[^`])\1(?!`)/g)) {
      out.push({ line: i + 1, quote: m[2].trim() });
    }
    for (const m of plain.matchAll(/「([^」]+)」/g)) {
      out.push({ line: i + 1, quote: m[1].trim() });
    }
  });
  return out;
}

const texts = screenTexts();

test("the screen texts are found in src/", () => {
  assert.ok(texts.length > 300, `only ${texts.length} texts found`);
  assert.ok(texts.some((t) => t.en === "(gone)" && t.ja === "(消えた)"));
  assert.ok(texts.some((t) => t.en.startsWith("Undo: {}") && t.ja.startsWith("取り消す: {}")));
});

test("the patterns match what the screen shows", () => {
  const all = candidates();
  const find = (q) => all.find((t) => t.re.test(q));
  assert.equal(find("Moved 3 item(s) to ~/proj/docs")?.ja, "{n} 件を {to} へ{verb}{skipped}");
  assert.equal(find("File watching disabled: …")?.ja, "ファイルの監視を止めた: {e}");
  assert.equal(find("Copying 3/10 big.iso 12.3/80.0 MiB  Esc: cancel")?.ja, "コピー中 {item}/{items} {name} {size}  Esc: 止める");
  assert.equal(find("Undo: Moved 3 item(s) to ~/docs? (y/n)")?.ja, "取り消す: {}{lost}? (y/n)");
  assert.equal(find("Bookmarked ~/foo")?.ja, "お気に入りに登録: {label}");
  assert.equal(find("done"), undefined);
  assert.equal(find("preview"), undefined);
});

test("the Japanese docs quote the Japanese screen", () => {
  const all = candidates();
  const wrong = [];
  for (const doc of docs) {
    for (const { line, quote } of quotes(read(doc))) {
      if (ENGLISH_ON_PURPOSE.some(([f, q]) => f === doc && q === quote)) continue;
      const hit = all.find((t) => t.re.test(quote));
      if (hit) {
        wrong.push(`${doc}:${line}: \`${quote}\` is \`${hit.ja}\` on the Japanese screen (${relative(repo, join(repo, hit.file))})`);
      }
    }
  }
  assert.deepEqual(wrong, []);
});
