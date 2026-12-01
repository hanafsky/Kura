// Tests of kura adventure (site/static/adventure/), run in CI by
// .github/workflows/pages.yml:  node --test site/tests/
//
// 1. The game's keys match kura's: every table in keys.mjs is checked
//    against the tables of src/input.rs (and the delete confirmation of
//    src/delete_confirm.rs), both ways, and against the key reference
//    (site/content/docs/keys.md, keys.ja.md).
// 2. Every level can be cleared: its solution (the same steps the page shows
//    as the Pine solution) is played on a fresh game in both languages and
//    must clear it within the keys of the top rank.
// 3. The engine behaves like kura where the levels rely on it.
//
// No dependencies: node:test and node:assert only.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import * as K from "../static/adventure/keys.mjs";
import { newGame, press, cleared, goalParts, rankFor, findMatch, listing, solutionKeys } from "../static/adventure/engine.mjs";
import { render, textWidth } from "../static/adventure/screen.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const repo = join(here, "..", "..");
const read = (p) => readFileSync(join(repo, p), "utf8");
const inputRs = read("src/input.rs");
const confirmRs = read("src/delete_confirm.rs");
const keysMd = { en: read("site/content/docs/keys.md"), ja: read("site/content/docs/keys.ja.md") };
const { levels } = JSON.parse(read("site/static/adventure/levels.json"));

// ── kura's tables ───────────────────────────────────────────────────────

const KEYCODE = { Down: "ArrowDown", Up: "ArrowUp", Left: "ArrowLeft", Right: "ArrowRight", Esc: "Escape" };
function keyName(code, arg) {
  if (code === "Char") return arg.replace(/^'|'$/g, "").replace(/^\\(.)$/, "$1");
  if (code === "F") return "F" + arg;
  return KEYCODE[code] || code;
}
function commandName(cmd, arg) {
  // `MoveDown(1)` takes a count: the name is enough. `Delete(DeleteKind::Normal)` keeps its kind.
  if (arg && /::/.test(arg)) return `${cmd}(${arg.split("::")[1]})`;
  return cmd;
}

/** `const NAME: Bindings = &[...]` of src/input.rs as `{ key: command }`. */
function rustTable(name) {
  const m = inputRs.match(new RegExp(`const ${name}: Bindings = &\\[([\\s\\S]*?)\\];`));
  assert.ok(m, `src/input.rs has no table ${name}`);
  const table = {};
  const re = /\(KeyCode::(\w+)(?:\(([^)]*)\))?,\s*Command::(\w+)(?:\(([^)]*\)?)\))?\)/g;
  for (const e of m[1].matchAll(re)) {
    const arg = e[4] ? e[4].replace(/\)$/, "") : "";
    table[keyName(e[1], e[2])] = commandName(e[3], arg);
  }
  assert.ok(Object.keys(table).length > 0, `no keys read from ${name}`);
  return table;
}

const PAIRS = [
  ["FILER", "FILER_KEYS", "FILER"],
  ["FILER_CTRL", "FILER_CTRL_KEYS", "FILER_CTRL"],
  ["VISUAL", "VISUAL_KEYS"],
  ["VIEWER", "VIEWER_KEYS", "VIEWER"],
  ["VIEWER_CTRL", "VIEWER_CTRL_KEYS"],
  ["DIFF", "DIFF_KEYS"],
  ["DIRS", "DIRS_KEYS"],
  ["BOOKMARKS", "BOOKMARK_KEYS"],
];

for (const [game, rust, skipped] of PAIRS) {
  test(`keys.mjs ${game} matches ${rust} in src/input.rs`, () => {
    const real = rustTable(rust);
    const ours = K[game];
    const out = (skipped && K.NOT_IN_GAME[skipped]) || {};
    for (const [key, cmd] of Object.entries(ours)) {
      assert.equal(real[key], cmd, `${game}: ${key} is ${cmd} in the game but ${real[key] ?? "nothing"} in kura`);
    }
    for (const [key, cmd] of Object.entries(real)) {
      assert.ok(key in ours || key in out, `${rust}: kura's ${key} (${cmd}) is neither in the game nor in NOT_IN_GAME.${skipped ?? game}`);
    }
    for (const key of Object.keys(out)) {
      assert.ok(key in real, `NOT_IN_GAME.${skipped}: ${key} is not a key of ${rust}`);
      assert.ok(!(key in ours), `${key} is both in ${game} and in NOT_IN_GAME`);
    }
  });
}

/** The `match code { ... }` arms of a mode in `mode_command`. */
function modeArms(mode, next) {
  const m = inputRs.match(new RegExp(`Mode::${mode} \\{ \\.\\. \\} =>([\\s\\S]*?)Mode::${next}`));
  assert.ok(m, `mode_command has no arm for ${mode}`);
  return m[1];
}
test("search and rename prompts take the keys of mode_command", () => {
  const rustKey = { Escape: "Esc" };
  for (const [table, mode, next] of [
    [K.SEARCH, "Search", "Rename"],
    [K.RENAME, "Rename", "MakeDir"],
  ]) {
    const arms = modeArms(mode, next);
    for (const [key, cmd] of Object.entries(table)) {
      const arm = new RegExp(`KeyCode::${rustKey[key] || key} => (Some\\()?Command::${cmd}\\b`);
      assert.match(arms, arm, `${mode}: ${key} should be ${cmd}`);
    }
    assert.match(arms, /KeyCode::Char\(c\) => (Some\()?Command::InsertChar\(c\)/, `${mode}: characters are typed`);
  }
  // In the search any other key searches again; in the rename it is ignored.
  assert.match(modeArms("Search", "Rename"), /_ => Command::SearchNext/);
  assert.match(modeArms("Rename", "MakeDir"), /_ => None/);
});

test("the delete confirmation takes the keys of confirm_key", () => {
  const body = confirmRs.match(/pub fn confirm_key[\s\S]*?\n}/)[0];
  const arms = {};
  for (const a of body.matchAll(/((?:\s*\|?\s*KeyCode::\w+(?:\('.'\))?)+)\s*=> ConfirmAction::(\w+)/g)) {
    for (const k of a[1].matchAll(/KeyCode::(\w+)(?:\('(.)'\))?/g)) arms[keyName(k[1], k[2] || "")] = a[2];
  }
  const want = { ConfirmDelete: "Delete", Back: "Cancel" };
  for (const [key, cmd] of Object.entries(K.CONFIRM_DELETE)) {
    assert.equal(arms[key], want[cmd], `confirm: ${key}`);
  }
  for (const key of Object.keys(arms)) assert.ok(key in K.CONFIRM_DELETE, `confirm: kura's ${key} is missing`);
});

test("q, gg, G and counts are handled before the tables, as in KeyState::translate", () => {
  assert.match(inputRs, /code == KeyCode::Char\('q'\) && !text_input && !in_dialog && !q_closes/);
  assert.match(inputRs, /'g' => \{/);
  assert.match(inputRs, /'G' => \{/);
  assert.match(inputRs, /c\.is_ascii_digit\(\)/);
  assert.match(inputRs, /Command::HistoryBack\(n\) => Command::HistoryBack\(n\.saturating_mul\(count\)\)|HistoryBack/);
});

// ── the key reference ───────────────────────────────────────────────────

const DOC_KEY = { ArrowDown: "↓", ArrowUp: "↑", ArrowLeft: "←", ArrowRight: "→", Escape: "Esc" };
function section(md, heading) {
  const i = md.indexOf(`## ${heading}`);
  assert.ok(i >= 0, `no section ${heading}`);
  const j = md.indexOf("\n## ", i + 3);
  return md.slice(i, j < 0 ? undefined : j);
}
for (const lang of ["en", "ja"]) {
  test(`every key of the game's file list is in the key reference (${lang})`, () => {
    const filerHead = lang === "en" ? "File list" : "ファイル一覧";
    const everywhere = lang === "en" ? "Keys that work almost everywhere" : "ほぼどこでも効くキー";
    const list = section(keysMd[lang], filerHead) + section(keysMd[lang], everywhere);
    for (const key of Object.keys(K.FILER)) {
      const doc = DOC_KEY[key] || key;
      assert.ok(list.includes("`" + doc + "`"), `keys${lang === "ja" ? ".ja" : ""}.md (${filerHead}) does not list ${doc}`);
    }
    for (const key of Object.keys(K.FILER_CTRL)) {
      assert.ok(list.includes("`Ctrl-" + key + "`"), `keys.md does not list Ctrl-${key}`);
    }
    const digits = lang === "en" ? "`0`–`9`" : "`0`〜`9`";
    for (const k of ["`gg`", "`G`", digits, "`q`"]) assert.ok(keysMd[lang].includes(k), `keys.md does not list ${k}`);
  });
}

// ── the levels ──────────────────────────────────────────────────────────

/** Keys the game knows at all (for the keys and buttons a level lists). */
function knownKey(key) {
  if (key.startsWith("Ctrl-")) return key.slice(5) in K.FILER_CTRL || key.slice(5) in K.VIEWER_CTRL;
  const tables = [K.FILER, K.VISUAL, K.VIEWER, K.DIFF, K.DIRS, K.BOOKMARKS, K.SEARCH, K.RENAME, K.CONFIRM_DELETE];
  return tables.some((t) => key in t) || key === "q" || key === "g" || key === "G";
}
const both = (t, what) => {
  assert.ok(t && typeof t.en === "string" && t.en.trim(), `${what}: no English`);
  assert.ok(typeof t.ja === "string" && t.ja.trim(), `${what}: no Japanese`);
};

test("levels have unique ids and texts in both languages", () => {
  assert.ok(levels.length >= 6);
  assert.equal(new Set(levels.map((l) => l.id)).size, levels.length);
  for (const l of levels) {
    both(l.title, `${l.id} title`);
    both(l.task, `${l.id} task`);
    assert.ok(l.hints.length > 0, `${l.id}: no hints`);
    l.hints.forEach((h, i) => both(h, `${l.id} hint ${i + 1}`));
    for (const k of l.keys) {
      both(k, `${l.id} key ${k.key}`);
      assert.ok(knownKey(k.key), `${l.id}: the game has no key ${k.key}`);
      if (k.alt) assert.ok(knownKey(k.alt), `${l.id}: the game has no key ${k.alt}`);
    }
    for (const b of l.buttons) assert.ok(knownKey(b), `${l.id}: button ${b} is not a key of the game`);
    assert.ok(Number.isInteger(l.par) && l.par > 0, `${l.id}: par`);
    assert.ok(Array.isArray(l.solution) && l.solution.length > 0, `${l.id}: no solution`);
    l.solution.forEach((s, i) => {
      assert.ok(Array.isArray(s.keys) && s.keys.length > 0, `${l.id} step ${i + 1}: no keys`);
      for (const k of s.keys) assert.ok(knownKey(k) || /^[0-9a-z]$/.test(k), `${l.id} step ${i + 1}: ${k} is not a key of the game`);
      both(s, `${l.id} step ${i + 1}`);
    });
  }
});

for (const level of levels) {
  for (const lang of ["en", "ja"]) {
    // The keys the page shows as the Pine solution (game.mjs draws the same
    // steps of levels.json), played on a fresh game.
    test(`level ${level.id} (${lang}): the solution shown clears it within par`, () => {
      const st = newGame(level, lang);
      const solution = solutionKeys(level);
      assert.ok(!cleared(st, level.goal), "cleared before any key");
      solution.forEach((key, i) => {
        assert.ok(press(st, key), `key ${i + 1} (${key}) did nothing`);
        if (i < solution.length - 1) assert.ok(!cleared(st, level.goal), `cleared early, after key ${i + 1} (${key})`);
        for (const row of render(st, lang)) {
          const w = textWidth(row.map((r) => r[1]).join(""));
          assert.equal(w, 80, `a row ${w} cells wide after key ${i + 1} (${key})`);
        }
      });
      const left = goalParts(st, level.goal).filter((p) => !p.done);
      assert.deepEqual(left, [], "goal not reached");
      assert.ok(st.keys <= level.par, `${st.keys} keys, par ${level.par}`);
      assert.equal(rankFor(st.keys, level.par), 0);
    });
  }
}

// ── the engine ──────────────────────────────────────────────────────────

const tiny = (extra = {}) => ({
  tree: { "kura/": { "a/": { "x": "", "y": "", "z": "" }, "b/": { "w": "" }, "f.txt": "hello" } },
  left: "~/kura",
  right: "~/kura/b",
  goal: {},
  ...extra,
});
const name = (st, side) => listing(st.root, st[side].path)[st[side].selected]?.name;
const keys = (st, ks) => ks.forEach((k) => press(st, k));

test("h and l mirror each other in the two panes", () => {
  const st = newGame(tiny());
  keys(st, ["Enter"]); // into a
  assert.equal(st.left.path, "~/kura/a");
  keys(st, ["h"]); // left pane: up, the cursor on the folder it came from
  assert.equal(st.left.path, "~/kura");
  assert.equal(name(st, "left"), "a");
  keys(st, ["l"]); // left pane: cross
  assert.equal(st.active, "right");
  keys(st, ["l"]); // right pane: up
  assert.equal(st.right.path, "~/kura");
  assert.equal(name(st, "right"), "b");
  keys(st, ["h"]); // right pane: cross back
  assert.equal(st.active, "left");
});

test("counts, gg and G move like kura", () => {
  const st = newGame(tiny());
  keys(st, ["Enter", "2", "j"]);
  assert.equal(name(st, "left"), "z");
  keys(st, ["g", "g"]);
  assert.equal(name(st, "left"), "x");
  keys(st, ["G"]);
  assert.equal(name(st, "left"), "z");
  keys(st, ["9", "j"]); // stops at the end
  assert.equal(name(st, "left"), "z");
});

test("q quits kura: the game says so and stays", () => {
  const st = newGame(tiny());
  keys(st, ["q"]);
  assert.equal(st.mode.name, "filer");
  assert.match(st.message.text.en, /q quits kura/);
});

test("search is case-insensitive, wraps, and n / N repeat it", () => {
  assert.equal(findMatch(["apple", "Banana", "cherry"], "an", 0, "here"), 1);
  assert.equal(findMatch(["apple", "Banana", "cherry"], "app", 2, "here"), 0);
  assert.equal(findMatch(["ab", "cd"], "zz", 0, "here"), null);
  const st = newGame(tiny());
  keys(st, ["Enter", "/", "y", "Escape"]);
  assert.equal(st.mode.name, "filer");
  assert.equal(name(st, "left"), "y");
  keys(st, ["n"]); // the only match
  assert.equal(name(st, "left"), "y");
  keys(st, ["/", "q", "Escape", "n"]);
  assert.match(st.message.text.en, /Pattern not found: q/);
});

test("Visual marks the range only; other keys wait until Esc", () => {
  const st = newGame(tiny());
  keys(st, ["Enter", "v", "j", "j", "V", "k"]);
  assert.deepEqual([...st.left.marked].sort(), ["y", "z"]);
  keys(st, ["m"]); // swallowed
  assert.equal(listing(st.root, "~/kura/a").length, 3);
  keys(st, ["Escape"]);
  assert.equal(st.mode.name, "filer");
  assert.deepEqual([...st.left.marked].sort(), ["y", "z"]);
});

test("c / m refuse the same folder and names already there", () => {
  const st = newGame(tiny({ right: "~/kura" }));
  keys(st, ["c"]);
  assert.match(st.message.text.en, /Source and destination are the same/);
  const st2 = newGame(tiny());
  keys(st2, ["Enter", "c"]);
  assert.match(st2.message.text.en, /Copied 1 item\(s\) to ~\/kura\/b/);
  keys(st2, ["c"]);
  assert.match(st2.message.text.en, /x is already in/);
  assert.equal(st2.message.level, "error");
});

test("x asks first; n cancels, y moves to the Trash", () => {
  const st = newGame(tiny());
  keys(st, ["Enter", "x"]);
  assert.equal(st.mode.name, "confirmDelete");
  keys(st, ["n"]);
  assert.match(st.message.text.en, /Delete cancelled/);
  keys(st, ["x", "y"]);
  assert.equal(st.trash.length, 1);
  assert.match(st.message.text.en, /Moved 1 item\(s\) to Trash/);
  keys(st, ["X", "Y"]);
  assert.equal(st.deleted.length, 1);
});

test("r starts with the whole name; Enter renames, Esc cancels", () => {
  const st = newGame(tiny());
  keys(st, ["Enter", "r"]);
  assert.equal(st.mode.buffer, "x");
  keys(st, ["Backspace", "q", "ArrowLeft", "Enter"]); // arrows are ignored
  assert.equal(name(st, "left"), "q");
  keys(st, ["r", "Backspace", "y", "Enter"]);
  assert.match(st.message.text.en, /File exists: y/);
});

test("D diffs the files under both cursors, the left one first", () => {
  const level = levels.find((l) => l.id === "mirror");
  const st = newGame(level, "en");
  keys(st, ["l", "D"]); // from the right pane: still left vs right
  assert.equal(st.mode.diff, true);
  assert.match(st.mode.title, /^diff: ~\/kura\/east\/scroll\.txt <-> ~\/kura\/west\/scroll\.txt$/);
  assert.ok(st.mode.lines.some((l) => l.kind === "del" && l.text === "-sealed: 蔵"));
  const st2 = newGame(tiny());
  keys(st2, ["D"]);
  assert.match(st2.message.text.en, /Cannot diff a directory/);
});

test("Ctrl-o goes back with a count, Ctrl-i forward; b / B bookmark", () => {
  const st = newGame(tiny());
  keys(st, ["Enter", "h", "j", "Enter"]); // ~/kura → a → ~/kura → b
  assert.equal(st.left.path, "~/kura/b");
  keys(st, ["3", "Ctrl-o"]);
  assert.equal(st.left.path, "~/kura");
  keys(st, ["Ctrl-o"]);
  assert.match(st.message.text.en, /No older directory/);
  keys(st, ["Ctrl-i"]);
  assert.equal(st.left.path, "~/kura/a");
  keys(st, ["b", "h", "B"]);
  assert.equal(st.mode.name, "dirs");
  keys(st, ["Enter"]);
  assert.equal(st.left.path, "~/kura/a");
  keys(st, ["B", "d"]);
  assert.equal(st.bookmarks.length, 0);
});

test("< and > open one pane's folder in the other, the focus stays", () => {
  const st = newGame(tiny());
  keys(st, [">"]);
  assert.equal(st.right.path, "~/kura");
  assert.equal(st.active, "left");
  keys(st, [">"]);
  assert.match(st.message.text.en, /Already in the same directory/);
  keys(st, ["Enter", "<"]);
  assert.equal(st.left.path, "~/kura");
});

test("a pane whose folder is deleted or renamed from the other pane goes up", () => {
  const level = levels.find((l) => l.id === "find");
  const st = newGame(level, "en");
  keys(st, ["l", "Enter", "h", "x", "y"]); // the right pane is in cellar; delete it on the left
  assert.equal(st.right.path, "~/kura");
  keys(st, ["c"]); // used to throw
  assert.match(st.message.text.en, /Source and destination are the same/);
  const st2 = newGame(level, "en");
  keys(st2, ["l", "Enter", "h", "r", "Backspace", "Enter"]); // rename cellar to cella
  assert.equal(st2.right.path, "~/kura");
  keys(st2, ["c", "m"]);
});

test("keys kura has but the game leaves out say so and are not counted", () => {
  const st = newGame(tiny());
  assert.equal(press(st, "P"), false);
  assert.match(st.message.text.en, /^P previews/);
  assert.equal(st.keys, 0);
});

test("ranks: par or less is the top one", () => {
  assert.equal(rankFor(6, 6), 0);
  assert.equal(rankFor(9, 6), 1);
  assert.equal(rankFor(10, 6), 2);
});
