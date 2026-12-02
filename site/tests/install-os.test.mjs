// The ways to install kura and the OS tabs: run in CI by
// .github/workflows/pages.yml (node --test site/tests/).
//
// - detectOs reads the OS from navigator alone (pure; phones are not known).
// - Without JavaScript every way is in the HTML, in the order for macOS, and
//   the tabs are hidden; the commands are in the HTML, not in the script.
// - With it (static/install-os.mjs on a small stand-in for the DOM), the
//   tabs follow the WAI-ARIA tabs pattern and put the ways in the order for
//   the OS; the hero shows the first way for the OS.
// - The script reads nothing it could send: no network, cookies or storage.
//
// No dependencies: node:test and node:assert only.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

import { detectOs, orderFor, setup, WAYS, SYSTEMS } from "../static/install-os.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const site = join(here, "..");
const read = (...p) => readFileSync(join(site, ...p), "utf8");

const components = read("templates", "components.html");
const ways = components.slice(components.indexOf("{% component install_ways"), components.indexOf("{% endcomponent install_ways %}"));
const index = read("templates", "index.html");
const script = read("static", "install-os.mjs");
const config = read("config.toml");

// ── detectOs ────────────────────────────────────────────────────────────

const UA = {
  mac: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
  win: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
  linux: "Mozilla/5.0 (X11; Linux x86_64; rv:132.0) Gecko/20100101 Firefox/132.0",
  android: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36",
  iphone: "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1",
  cros: "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36",
};

test("detectOs: userAgentData first", () => {
  assert.equal(detectOs({ userAgentData: { platform: "macOS" }, platform: "MacIntel", userAgent: UA.mac }), "macos");
  assert.equal(detectOs({ userAgentData: { platform: "Windows" }, platform: "Win32", userAgent: UA.win }), "windows");
  assert.equal(detectOs({ userAgentData: { platform: "Linux" }, platform: "Linux x86_64", userAgent: UA.linux }), "linux");
  assert.equal(detectOs({ userAgentData: { platform: "Chrome OS" }, platform: "Linux x86_64", userAgent: UA.cros }), "linux");
  // an empty hint falls back to the rest
  assert.equal(detectOs({ userAgentData: { platform: "" }, platform: "Win32", userAgent: UA.win }), "windows");
});

test("detectOs: without userAgentData (Safari, Firefox)", () => {
  assert.equal(detectOs({ platform: "MacIntel", userAgent: UA.mac }), "macos");
  assert.equal(detectOs({ platform: "Win32", userAgent: UA.win }), "windows");
  assert.equal(detectOs({ platform: "Linux x86_64", userAgent: UA.linux }), "linux");
  assert.equal(detectOs({ platform: "Linux aarch64", userAgent: "" }), "linux");
  assert.equal(detectOs({ platform: "", userAgent: UA.linux }), "linux");
  assert.equal(detectOs({ platform: "", userAgent: UA.mac }), "macos");
  assert.equal(detectOs({ platform: "", userAgent: UA.cros }), "linux");
});

test("detectOs: phones, tablets and nothing are not known", () => {
  // Android says Linux in navigator.platform
  assert.equal(detectOs({ platform: "Linux armv8l", userAgent: UA.android }), null);
  assert.equal(detectOs({ userAgentData: { platform: "Android" }, platform: "Linux armv8l", userAgent: UA.android }), null);
  assert.equal(detectOs({ platform: "iPhone", userAgent: UA.iphone }), null);
  assert.equal(detectOs({ platform: "", userAgent: "" }), null);
  assert.equal(detectOs({}), null);
  assert.equal(detectOs(undefined), null);
  assert.equal(detectOs({ platform: "SunOS", userAgent: "Mozilla/5.0 (X; SunOS)" }), null);
});

test("orderFor: every way once; Linux and WSL2 start with the script", () => {
  assert.deepEqual(orderFor("macos"), ["brew", "script", "offline", "binstall", "cargo"]);
  assert.deepEqual(orderFor(null), WAYS);
  assert.deepEqual(orderFor("plan9"), WAYS);
  assert.deepEqual(orderFor("linux").slice(0, 3), ["script", "brew", "offline"]);
  assert.equal(orderFor("windows")[0], "script");
  for (const os of SYSTEMS) assert.deepEqual([...orderFor(os)].sort(), [...WAYS].sort(), os);
  // a copy: callers cannot change the table
  orderFor("macos").reverse();
  assert.equal(orderFor("macos")[0], "brew");
});

// ── the HTML, without JavaScript ───────────────────────────────────────

test("without JavaScript every way is there, in the order for macOS", () => {
  const order = [...ways.matchAll(/data-way="([a-z]+)"/g)].map((m) => m[1]);
  assert.deepEqual(order, WAYS);
  assert.match(ways, /data-ways-tabs hidden>/, "the tabs need the script");
  // native Windows is not supported: said without JavaScript too
  assert.match(ways, /data-ways-wsl>/);
  // the hero: Homebrew in the HTML, the script for Linux and WSL2
  assert.match(index, /<code id="hero-cmd" data-cmd-macos="brew install hanafsky\/tap\/kura" data-cmd-linux="curl -fsSL https:\/\/hanafsky\.com\/Kura\/install\.sh \| sh" data-cmd-windows="curl -fsSL https:\/\/hanafsky\.com\/Kura\/install\.sh \| sh">brew install hanafsky\/tap\/kura<\/code>/);
  assert.match(index, /data-copy="hero-cmd"/);
});

test("the tabs are marked up as tabs", () => {
  const tabs = [...ways.matchAll(/<button type="button" role="tab"[^>]*>/g)].map((m) => m[0]);
  assert.deepEqual(tabs.map((t) => t.match(/data-os="([a-z]+)"/)[1]), SYSTEMS);
  for (const [i, t] of tabs.entries()) {
    assert.match(t, /aria-controls="ways-panel"/);
    assert.match(t, new RegExp(`aria-selected="${i === 0}"`));
    if (i > 0) assert.match(t, /tabindex="-1"/);
    assert.match(t, /id="ways-tab-[a-z]+"/);
  }
  assert.match(ways, /role="tablist" aria-label="\{\{ trans\(key='ways_tabs', lang=lang\) \}\}"/);
  assert.match(ways, /id="ways-panel" data-ways-panel/);
  assert.match(ways, />Windows \(WSL2\)</);
});

test("each command can be copied, and ids are unique on a page", () => {
  const ids = [...ways.matchAll(/ id="([a-z-]+)"/g), ...index.matchAll(/ id="([a-z-]+)"/g)].map((m) => m[1]);
  assert.equal(new Set(ids).size, ids.length, ids.join(" "));
  for (const m of ways.matchAll(/<code id="(way-[a-z]+-cmd)">/g)) assert.match(ways, new RegExp(`data-copy="${m[1]}"`));
});

test("the ways link to the section on company servers, in both languages", () => {
  assert.match(ways, /<a href="\{\{ install \}\}#company-servers">/);
  assert.match(ways, /<a href="\{\{ install \}\}#install-script">/);
  for (const f of ["install.md", "install.ja.md"]) {
    const md = read("content", "docs", f);
    assert.match(md, /^## .+ \{#company-servers\}$/m, f);
    assert.match(md, /^## .+ \{#install-script\}$/m, f);
    assert.match(md, /^## .+ \{#offline\}$/m, f);
    assert.match(md, new RegExp(`\\{\\{ <install_ways lang="${f.includes(".ja.") ? "ja" : "en"}" /> \\}\\}`), f);
    // sudo, proxy, offline, static linking and images
    for (const word of ["sudo", "https_proxy", "--file", "musl", "Kitty"]) assert.ok(md.includes(word), `${f}: ${word}`);
  }
});

test("both languages have every text of the ways", () => {
  const keys = [...new Set([...ways.matchAll(/trans\(key="([a-z_]+)"/g)].map((m) => m[1]))].filter((k) => k.startsWith("way"));
  assert.ok(keys.length > 10);
  const en = config.slice(config.indexOf("[translations]"), config.indexOf("[languages.ja.translations]"));
  const ja = config.slice(config.indexOf("[languages.ja.translations]"));
  for (const k of keys) {
    assert.match(en, new RegExp(`^${k} = "`, "m"), `en ${k}`);
    assert.match(ja, new RegExp(`^${k} = "`, "m"), `ja ${k}`);
  }
});

test("the pages that show the ways load the script", () => {
  assert.match(index, /<script type="module" src="\{\{ get_url\(path='install-os\.mjs', cachebust=true\) \}\}"><\/script>/);
  const doc = read("templates", "doc.html");
  assert.match(doc, /\{%- if "data-ways" in page\.content %\}[\s\S]*install-os\.mjs[\s\S]*\{%- endif %\}/);
});

test("the script sends and stores nothing", () => {
  const code = script.replace(/\/\/.*$/gm, "");
  assert.doesNotMatch(code, /fetch\(|XMLHttpRequest|sendBeacon|document\.cookie|localStorage|sessionStorage|indexedDB|new Image|https?:/);
});

// ── the script, on a stand-in for the DOM ──────────────────────────────

class El {
  constructor(attrs = {}, children = []) {
    this.attrs = { ...attrs };
    this.children = children;
    this.parent = null;
    this.hidden = "hidden" in attrs;
    this.tabIndex = attrs.tabindex === "-1" ? -1 : 0;
    this.textContent = attrs.text || "";
    this.id = attrs.id || "";
    this.listeners = {};
    for (const c of children) c.parent = this;
  }
  getAttribute(k) {
    return k in this.attrs ? this.attrs[k] : null;
  }
  setAttribute(k, v) {
    this.attrs[k] = String(v);
  }
  appendChild(c) {
    if (c.parent) c.parent.children = c.parent.children.filter((x) => x !== c);
    c.parent = this;
    this.children.push(c);
  }
  addEventListener(type, fn) {
    (this.listeners[type] ||= []).push(fn);
  }
  dispatch(type, e = {}) {
    for (const fn of this.listeners[type] || []) fn({ preventDefault() {}, ...e });
  }
  focus() {
    El.focused = this;
  }
  *all() {
    for (const c of this.children) {
      yield c;
      yield* c.all();
    }
  }
  matches(sel) {
    const m = sel.match(/^\[([a-z-]+)(?:="([^"]*)")?\]$/);
    return m && m[1] in this.attrs && (m[2] === undefined || this.attrs[m[1]] === m[2]);
  }
  querySelectorAll(sel) {
    return [...this.all()].filter((e) => e.matches(sel));
  }
  querySelector(sel) {
    return this.querySelectorAll(sel)[0] || null;
  }
}

function page() {
  const tabs = SYSTEMS.map(
    (os, i) => new El({ role: "tab", id: `ways-tab-${os}`, "data-os": os, "aria-selected": String(i === 0), ...(i ? { tabindex: "-1" } : {}) }),
  );
  const items = WAYS.map((w) => new El({ "data-way": w }));
  const list = new El({ "data-ways-list": "" }, items);
  const wsl = new El({ "data-ways-wsl": "" });
  const panel = new El({ id: "ways-panel", "data-ways-panel": "" }, [wsl, list]);
  const tablist = new El({ "data-ways-tabs": "", hidden: "" }, tabs);
  const ways = new El({ "data-ways": "" }, [tablist, panel]);
  const hero = new El({
    id: "hero-cmd",
    text: "brew install hanafsky/tap/kura",
    "data-cmd-macos": "brew install hanafsky/tap/kura",
    "data-cmd-linux": "curl … | sh",
    "data-cmd-windows": "curl … | sh",
  });
  const heroFor = new El({ id: "hero-for", text: "any", "data-for-macos": "mac", "data-for-linux": "linux", "data-for-windows": "wsl" });
  const root = new El({}, [hero, heroFor, ways]);
  const doc = {
    getElementById: (id) => [...root.all()].find((e) => e.id === id) || null,
    querySelector: (sel) => root.querySelector(sel),
  };
  const order = () => list.children.map((c) => c.getAttribute("data-way"));
  const selected = () => tabs.filter((t) => t.getAttribute("aria-selected") === "true").map((t) => t.getAttribute("data-os"));
  return { doc, tabs, tablist, panel, wsl, hero, heroFor, order, selected };
}

test("on Linux: the Linux tab, the script first, in the hero too", () => {
  const p = page();
  setup(p.doc, { platform: "Linux x86_64", userAgent: UA.linux });
  assert.equal(p.tablist.hidden, false);
  assert.equal(p.panel.getAttribute("role"), "tabpanel");
  assert.equal(p.panel.getAttribute("aria-labelledby"), "ways-tab-linux");
  assert.deepEqual(p.selected(), ["linux"]);
  assert.deepEqual(p.tabs.map((t) => t.tabIndex), [-1, 0, -1]);
  assert.deepEqual(p.order(), orderFor("linux"));
  assert.equal(p.hero.textContent, "curl … | sh");
  assert.equal(p.heroFor.textContent, "linux");
  assert.equal(p.wsl.hidden, true);
});

test("on Windows: WSL2 is said, the script first", () => {
  const p = page();
  setup(p.doc, { userAgentData: { platform: "Windows" }, platform: "Win32", userAgent: UA.win });
  assert.deepEqual(p.selected(), ["windows"]);
  assert.equal(p.wsl.hidden, false);
  assert.deepEqual(p.order(), orderFor("windows"));
  assert.equal(p.heroFor.textContent, "wsl");
});

test("not known: the macOS order, and the hero keeps the HTML", () => {
  const p = page();
  setup(p.doc, { platform: "Linux armv8l", userAgent: UA.android });
  assert.deepEqual(p.selected(), ["macos"]);
  assert.deepEqual(p.order(), WAYS);
  assert.equal(p.hero.textContent, "brew install hanafsky/tap/kura");
  assert.equal(p.heroFor.textContent, "any");
  assert.equal(p.wsl.hidden, true, "the macOS tab");
});

test("the tabs work with the mouse and the keyboard", () => {
  const p = page();
  setup(p.doc, { platform: "MacIntel", userAgent: UA.mac });
  assert.deepEqual(p.selected(), ["macos"]);
  p.tabs[2].dispatch("click");
  assert.deepEqual(p.selected(), ["windows"]);
  assert.equal(p.hero.textContent, "curl … | sh");
  p.tabs[2].dispatch("keydown", { key: "ArrowRight" }); // wraps around
  assert.deepEqual(p.selected(), ["macos"]);
  assert.equal(El.focused, p.tabs[0]);
  assert.equal(p.hero.textContent, "brew install hanafsky/tap/kura");
  p.tabs[0].dispatch("keydown", { key: "ArrowLeft" });
  assert.deepEqual(p.selected(), ["windows"]);
  p.tabs[2].dispatch("keydown", { key: "Home" });
  assert.deepEqual(p.selected(), ["macos"]);
  p.tabs[0].dispatch("keydown", { key: "End" });
  assert.deepEqual(p.selected(), ["windows"]);
  p.tabs[2].dispatch("keydown", { key: "a" }); // other keys do nothing
  assert.deepEqual(p.selected(), ["windows"]);
  assert.deepEqual(p.order(), orderFor("windows"));
});
