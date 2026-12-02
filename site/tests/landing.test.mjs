// The landing page and the look of the site: run in CI by
// .github/workflows/pages.yml (node --test site/tests/).
//
// - The English and Japanese landing pages have the same texts (`extra`
//   keys) and the same features, and the template uses only texts that are
//   there.
// - The videos are not loaded with the page: preload="none", a poster, no
//   autoplay.
// - Nothing moves with prefers-reduced-motion: every CSS animation of the
//   site is inside `@media (prefers-reduced-motion: no-preference)`, and the
//   doors of the hero are not drawn outside it.
// - The site loads only its own files: no CDN, web font or analytics.
// - Only ways to install that exist are shown, and the version is kura's.
//   The ways and the OS tabs: install-os.test.mjs.
// - The colours of both themes (night, day) have enough contrast (WCAG AA).
//
// No dependencies: node:test and node:assert only.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const site = join(here, "..");
const read = (...p) => readFileSync(join(site, ...p), "utf8");

const index = read("templates", "index.html");
const components = read("templates", "components.html");
const pages = { en: read("content", "_index.md"), ja: read("content", "_index.ja.md") };

/** The keys of `[extra]` in the front matter of a landing page. */
function extraKeys(md) {
  const front = md.split("+++")[1];
  const extra = front.slice(front.indexOf("[extra]"));
  // values that span lines ('''…''' and """…""") hold no keys of their own
  const flat = extra.replace(/'''[\s\S]*?'''/g, "''").replace(/"""[\s\S]*?"""/g, '""');
  return [...flat.matchAll(/^([a-z0-9_]+) = /gm)].map((m) => m[1]).sort();
}

const featureIds = (md) => [...md.matchAll(/\{% <feature id="([^"]+)"/g)].map((m) => m[1]);

test("English and Japanese landing pages have the same texts", () => {
  const en = extraKeys(pages.en);
  assert.ok(en.length > 20, "the texts were found");
  assert.deepEqual(extraKeys(pages.ja), en);
  for (const [lang, md] of Object.entries(pages)) {
    for (const m of md.matchAll(/^([a-z0-9_]+) = ""$/gm)) {
      // one text may be empty: what stands before the circled word
      assert.equal(m[1], "h1_b_pre", `${lang}: ${m[1]} is empty`);
    }
  }
});

test("the red-pen ring of the headline is switched by the page", () => {
  // English circles "red pen" by hand; Japanese sets 朱 in vermilion, no ring
  assert.match(pages.en, /^h1_pen_ring = true$/m);
  assert.match(pages.ja, /^h1_pen_ring = false$/m);
  assert.match(pages.ja, /^h1_pen = "朱"$/m);
  assert.match(index, /\{% if x\.h1_pen_ring %\}<span class="pen">[\s\S]*?\{% else %\}<span class="shu">/);
  assert.match(read("static", "lp.css"), /\.shu\s*\{\s*color:\s*var\(--accent\)/);
});

test("the heading of the guard section breaks where the Japanese text says", () => {
  assert.match(pages.ja, /^guard_title = "案はエージェント、\\n判はあなた。\\n押したあとでも戻せる。"$/m);
  assert.match(index, /x\.guard_title \| split\(pat="\n"\) %\}<span class="h2-line">/);
  assert.match(read("static", "lp.css"), /\.h2-line\s*\{\s*display:\s*block/);
});

test("no trademarked name for the red pen", () => {
  for (const f of [...files("content", [".md"]), ...files("templates", [".html"])]) {
    assert.doesNotMatch(read(f), /赤ペン先生/, f);
  }
});

test("English and Japanese landing pages show the same features", () => {
  assert.ok(featureIds(pages.en).length > 0);
  assert.deepEqual(featureIds(pages.ja), featureIds(pages.en));
});

test("the template uses only texts that both pages have", () => {
  const used = new Set([...index.matchAll(/\bx\.([a-z0-9_]+)/g)].map((m) => m[1]));
  used.add("tagline"); // section.extra.tagline, in the title
  assert.ok(used.size > 20);
  const keys = new Set(extraKeys(pages.en));
  for (const k of used) assert.ok(keys.has(k), `no text ${k}`);
  for (const k of keys) assert.ok(used.has(k), `${k} is used nowhere`);
});

test("the Japanese page links to the Japanese docs", () => {
  for (const m of pages.ja.matchAll(/\(@\/([^)#]+)/g)) assert.ok(m[1].endsWith(".ja.md"), m[1]);
  for (const m of pages.en.matchAll(/\(@\/([^)#]+)/g)) assert.ok(!m[1].endsWith(".ja.md"), m[1]);
});

test("videos are loaded only when played", () => {
  const videos = [...components.matchAll(/<video\b[^>]*>/g)].map((m) => m[0]);
  assert.ok(videos.length >= 2);
  for (const v of videos) {
    assert.match(v, /preload="none"/, v);
    assert.match(v, /poster=/, v);
    assert.doesNotMatch(v, /autoplay/, v);
  }
  // the landing page shows its videos through that component, never by itself
  assert.doesNotMatch(index, /<video\b/);
  assert.ok([...index.matchAll(/<reel name="([a-z-]+)"/g)].length >= 2);
  for (const m of index.matchAll(/<reel name="([a-z-]+)"/g)) {
    for (const ext of ["jpg", "mp4", "webm", "json"]) {
      assert.ok(statSync(join(site, "static", "clips", "real", `${m[1]}.${ext}`)).size > 0, `${m[1]}.${ext}`);
    }
  }
  // the poster of the hero is small enough to come with the page
  assert.ok(statSync(join(site, "static", "clips", "real", "red-pen.jpg")).size < 120 * 1024);
});

/** The top-level blocks of a style sheet, as [prelude, body]. */
function blocks(css) {
  const out = [];
  const text = css.replace(/\/\*[\s\S]*?\*\//g, "");
  let depth = 0;
  let start = 0;
  let open = 0;
  for (let i = 0; i < text.length; i++) {
    if (text[i] === "{") {
      if (depth === 0) open = i;
      depth++;
    } else if (text[i] === "}") {
      depth--;
      if (depth === 0) {
        out.push([text.slice(start, open).trim(), text.slice(open + 1, i)]);
        start = i + 1;
      }
    }
  }
  assert.equal(depth, 0, "braces match");
  return out;
}

const sheets = ["style.css", "lp.css", join("adventure", "adventure.css")];

test("nothing is animated with prefers-reduced-motion", () => {
  let animated = 0;
  for (const name of sheets) {
    for (const [prelude, body] of blocks(read("static", name))) {
      const moves = /\banimation(-name)?\s*:|@keyframes/.test(body) || prelude.startsWith("@keyframes");
      if (!moves) continue;
      animated++;
      assert.match(prelude, /^@media \(prefers-reduced-motion: no-preference\)$/, `${name}: ${prelude}`);
    }
  }
  assert.ok(animated > 0, "the check saw the animations");
});

test("the doors of the hero are drawn only where they open", () => {
  const top = blocks(read("static", "lp.css"));
  const doors = top.filter(([p]) => p === ".doors");
  assert.equal(doors.length, 1);
  assert.match(doors[0][1], /display:\s*none/);
  const motion = top.filter(([p]) => p === "@media (prefers-reduced-motion: no-preference)").map(([, b]) => b).join("\n");
  assert.match(motion, /\.doors\s*\{\s*display:\s*block/);
  // once, on load: no scroll-driven gate, nothing that loops in the hero
  assert.doesNotMatch(read("static", "lp.css"), /animation-timeline|infinite|460vh/);
  assert.doesNotMatch(read("static", "lp.js"), /scroll|getAnimations/);
});

/** Every file under `dir` (relative to site/) with one of the extensions. */
function files(dir, exts) {
  const out = [];
  for (const name of readdirSync(join(site, dir))) {
    const p = join(dir, name);
    if (statSync(join(site, p)).isDirectory()) out.push(...files(p, exts));
    else if (exts.some((e) => p.endsWith(e))) out.push(p);
  }
  return out;
}

test("the site loads only its own files", () => {
  for (const f of files("templates", [".html"])) {
    const html = read(f);
    for (const m of html.matchAll(/<(script|link|img|video|source|iframe)\b[^>]*>/g)) {
      assert.doesNotMatch(m[0], /(src|href|poster)="(https?:)?\/\//, `${f}: ${m[0]}`);
    }
  }
  for (const f of files("static", [".css"])) {
    const css = read(f);
    assert.doesNotMatch(css, /@import|@font-face/, f);
    assert.doesNotMatch(css, /url\(\s*["']?(https?:)?\/\//, f);
  }
  for (const f of files("static", [".js", ".mjs"])) {
    assert.doesNotMatch(read(f), /["'`]https?:\/\/(?!www\.w3\.org\/)/, f);
  }
});

test("only ways to install that exist are shown", () => {
  const shown = index + components + pages.en + pages.ja;
  // the ways of components.html (install_ways), each once
  for (const cmd of [
    "brew install hanafsky/tap/kura",
    "curl -fsSL https://hanafsky.com/Kura/install.sh | sh",
    "sh install.sh --file kura-x86_64-unknown-linux-musl.tar.gz",
    "cargo binstall --git https://github.com/hanafsky/Kura kura",
    "cargo install --git https://github.com/hanafsky/Kura",
  ]) {
    assert.ok(components.includes(cmd), cmd);
  }
  assert.match(index, /herdr plugin install hanafsky\/Kura/);
  assert.match(index, /\{\{ <install_ways lang=\{lang\} \/> \}\}/);
  // Homebrew only through the tap; binstall only from git (the crate
  // named kura on crates.io is another project)
  assert.doesNotMatch(shown, /brew install kura\b|cargo binstall kura\b|cargo install kura\b/);
  // no package managers kura is not in
  assert.doesNotMatch(shown, /\bapt(-get)? install\b|\bnpm i(nstall)?\b|\bpacman\b|\bwinget\b/i);
});

test("the site serves install.sh from the root of the repository", () => {
  const pagesYml = readFileSync(join(site, "..", ".github", "workflows", "pages.yml"), "utf8");
  assert.match(pagesYml, /cp install\.sh site\/static\/install\.sh/);
  // a change of the script deploys the site
  assert.equal([...pagesYml.matchAll(/^      - "install\.sh"$/gm)].length, 2);
  assert.ok(statSync(join(site, "..", "install.sh")).size > 0);
});

test("the site shows kura's version", () => {
  const cargo = readFileSync(join(site, "..", "Cargo.toml"), "utf8").match(/^version = "([^"]+)"/m)[1];
  const shown = read("config.toml").match(/^version = "([^"]+)"/m)[1];
  assert.equal(shown, cargo);
});

/** WCAG relative luminance of #rrggbb. */
function luminance(hex) {
  const c = [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255).map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}
function contrast(a, b) {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

test("both themes have enough contrast", () => {
  const css = read("static", "style.css").replace(/\/\*[\s\S]*?\*\//g, "");
  const tokens = (block) => Object.fromEntries([...block.matchAll(/--([a-z0-9-]+):\s*(#[0-9a-f]{6})\b/g)].map((m) => [m[1], m[2]]));
  const night = tokens(css.slice(css.indexOf(":root {"), css.indexOf("@media (prefers-color-scheme: light)")));
  const dayStart = css.indexOf("@media (prefers-color-scheme: light)");
  const day = { ...night, ...tokens(css.slice(dayStart, css.indexOf("*, *::before", dayStart))) };
  assert.notEqual(day.plaster, night.plaster, "two themes were read");
  // night is sumi ink, not black: the terminals (sumi) are darker than the ground
  assert.ok(luminance(night.plaster) > luminance(night.sumi) * 3, "the night ground is lighter than the terminal");
  assert.ok(luminance(night["plaster-2"]) > luminance(night.plaster));
  for (const [name, t] of [["night", night], ["day", day]]) {
    const need = (fg, bg, min) => {
      const c = contrast(t[fg], t[bg]);
      assert.ok(c >= min, `${name}: ${fg} on ${bg} is ${c.toFixed(2)}, needs ${min}`);
    };
    need("ink", "plaster", 7);
    need("ink", "plaster-2", 7);
    need("ink-2", "plaster", 4.5);
    need("ink-2", "plaster-2", 4.5);
    need("accent", "plaster", 4.5); // links on hover, the kanji
    need("accent", "plaster-2", 4.5);
    need("accent-ink", "accent", 4.5); // the button
    need("sumi-ink", "sumi", 7);
    need("cursor-ink", "cursor-bg", 7);
    need("line", "plaster", 3); // borders of buttons and fields
    need("focus", "plaster", 3);
  }
});
