// The kura clips of the docs: run in CI by .github/workflows/pages.yml
// (node --test site/tests/).
//
// - Every recording in site/static/clips/*.json (site/tools/clips.py) can be
//   played by static/clip.js: steps in time order, rows inside the screen,
//   styles that exist, and its MP4 / WebM there when it says so.
// - Every `clip` a docs page names is a recording or one of the videos
//   recorded on a real screen (site/tools/real-video.py, TITLES), and the
//   English and Japanese pages show the same clips with their own lang.
// - A real-screen video that is there comes with all its files, and the
//   videos site/tools/real-record.py records are among those names.
//
// No dependencies: node:test and node:assert only.

import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const site = join(here, "..");
const clipsDir = join(site, "static", "clips");
const docsDir = join(site, "content", "docs");

const recordings = existsSync(clipsDir)
  ? readdirSync(clipsDir).filter((f) => f.endsWith(".json")).map((f) => f.slice(0, -5))
  : [];

/** The names in TITLES of site/tools/real-video.py. */
function realNames() {
  const py = readFileSync(join(site, "tools", "real-video.py"), "utf8");
  const block = py.slice(py.indexOf("TITLES = {"), py.indexOf("\n}\n", py.indexOf("TITLES = {")));
  return [...block.matchAll(/^\s+"([a-z0-9-]+)": \{/gm)].map((m) => m[1]);
}

/** The clips a page names, as [name, lang]. */
function clipsOf(file) {
  const md = readFileSync(join(docsDir, file), "utf8");
  return [...md.matchAll(/\{\{ <clip name="([^"]+)" lang="([^"]+)"[^>]*\/> \}\}/g)].map((m) => [m[1], m[2]]);
}

test("there are recordings", () => {
  assert.ok(recordings.length > 0);
});

for (const name of recordings) {
  test(`recording ${name} can be played`, () => {
    const d = JSON.parse(readFileSync(join(clipsDir, `${name}.json`), "utf8"));
    assert.equal(d.id, name);
    assert.ok(d.title.en && d.title.ja, "titles in both languages");
    assert.equal(d.start.length, d.rows);
    const style = (run) => assert.ok(Number.isInteger(run[0]) && run[0] < d.styles.length, `style ${run[0]}`);
    const width = (runs) => runs.reduce((n, r) => n + r[1].length * (r[2] ? 2 : 1), 0);
    for (const row of d.start) {
      row.forEach(style);
      assert.equal(width(row), d.cols);
    }
    let t = 0;
    for (const st of d.steps) {
      assert.ok(st.t >= t, "steps in time order");
      assert.equal(st.t, t || st.t, "each step starts where the last one ended");
      t = st.t + st.ms;
      assert.ok(typeof st.en === "string" && typeof st.ja === "string");
      assert.equal(!st.en, !st.ja, `both languages or neither: ${st.en} / ${st.ja}`);
      for (const [y, runs] of Object.entries(st.rows)) {
        assert.ok(+y >= 0 && +y < d.rows, `row ${y}`);
        runs.forEach(style);
        assert.equal(width(runs), d.cols, `row ${y} is ${d.cols} columns`);
      }
    }
    assert.ok(d.duration >= t, "the clip lasts past its last step");
    assert.ok(d.duration <= 40000, "a short clip (at most 40 s)");
    assert.ok(Array.isArray(d.script) && d.script.length > 0);
    if (d.video) {
      for (const ext of ["mp4", "webm"]) assert.ok(existsSync(join(clipsDir, `${name}.${ext}`)), `${name}.${ext}`);
    }
    const size = readFileSync(join(clipsDir, `${name}.json`)).length;
    assert.ok(size < 300 * 1024, `${name}.json is ${size} bytes`);
  });
}

test("the docs name only clips that exist or are recorded by hand", () => {
  const known = new Set([...recordings, ...realNames()]);
  for (const f of readdirSync(docsDir).filter((f) => f.endsWith(".md"))) {
    for (const [name] of clipsOf(f)) assert.ok(known.has(name), `${f}: no clip ${name}`);
  }
});

test("English and Japanese pages show the same clips, each in its language", () => {
  for (const f of readdirSync(docsDir).filter((f) => f.endsWith(".md") && !f.endsWith(".ja.md"))) {
    const ja = f.replace(/\.md$/, ".ja.md");
    const en = clipsOf(f);
    const jaClips = existsSync(join(docsDir, ja)) ? clipsOf(ja) : [];
    assert.deepEqual(jaClips.map((c) => c[0]), en.map((c) => c[0]), `${f} / ${ja}`);
    for (const [, lang] of en) assert.equal(lang, "en", f);
    for (const [, lang] of jaClips) assert.equal(lang, "ja", ja);
  }
});

test("every recording is shown somewhere", () => {
  const used = new Set();
  for (const f of readdirSync(docsDir).filter((f) => f.endsWith(".md"))) {
    for (const [name] of clipsOf(f)) used.add(name);
  }
  for (const name of recordings) assert.ok(used.has(name), `${name} is on no page`);
});

test("the videos real-record.py records are names the docs know", () => {
  const py = readFileSync(join(site, "tools", "real-record.py"), "utf8");
  const start = py.indexOf("VIDEOS = {");
  const block = py.slice(start, py.indexOf("\n}\n", start));
  const names = [...block.matchAll(/^    "([a-z0-9-]+)": \{/gm)].map((m) => m[1]);
  assert.ok(names.length > 0);
  for (const name of names) assert.ok(realNames().includes(name), `${name} is not in TITLES of real-video.py`);
});

test("a video recorded by hand has all its files", () => {
  const dir = join(clipsDir, "real");
  if (!existsSync(dir)) return;
  for (const f of readdirSync(dir).filter((f) => f.endsWith(".json"))) {
    const name = f.slice(0, -5);
    assert.ok(realNames().includes(name), `${name} is not in TITLES`);
    for (const ext of ["mp4", "webm", "jpg"]) assert.ok(existsSync(join(dir, `${name}.${ext}`)), `${name}.${ext}`);
    const meta = JSON.parse(readFileSync(join(dir, f), "utf8"));
    assert.ok(meta.width > 0 && meta.height > 0 && meta.title.en && meta.title.ja);
  }
});
