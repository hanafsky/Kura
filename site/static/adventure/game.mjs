// kura adventure on the page (templates/adventure.html): draws the screen
// of engine.mjs, takes keys from the keyboard (while the screen has the
// focus) and from the buttons under it, and keeps the progress in
// localStorage. Nothing is sent anywhere.
//
// Without JavaScript the page still lists every level with its task and
// keys (written out by the template from levels.json).

import { newGame, press, setPrompt, cleared, goalParts, rankFor, listing, solutionKeys, RANKS, SCREEN } from "./engine.mjs";
import { render } from "./screen.mjs";
import { LABELS } from "./keys.mjs";

const root = document.querySelector("[data-adventure]");
if (root) start(root);

// Texts of the page around the screen.
const UI = {
  level: { en: "Level", ja: "面" },
  keysUsed: { en: "Keys", ja: "手数" },
  par: { en: "best", ja: "目標" },
  done: { en: "done", ja: "達成" },
  todo: { en: "not yet", ja: "未達成" },
  open: { en: "Read {path}", ja: "{path} を読む" },
  dir: { en: "{path} holds:", ja: "{path} の中身：" },
  same: { en: "{a} and {b} are the same", ja: "{a} と {b} の中身が同じ" },
  trash: { en: "In the Trash:", ja: "ゴミ箱の中：" },
  deleted: { en: "Deleted for good:", ja: "完全に消したもの：" },
  at: { en: "The {side} pane is in {path}", ja: "{side}のペインで {path} を開いている" },
  left: { en: "left", ja: "左" },
  right: { en: "right", ja: "右" },
  clear: { en: "Cleared!", ja: "クリア！" },
  clearKeys: { en: "{n} keys (best {par}): {rank}", ja: "{n} 手（目標 {par} 手）：{rank}" },
  rankWord: { en: "rank", ja: "段位" },
  next: { en: "Next level", ja: "次の面へ" },
  retry: { en: "Try again", ja: "もう一度" },
  last: { en: "That was the last level. The kura is in order: now try the real one.", ja: "これが最後の面でした。蔵はすっかり片付きました。次は本物の kura で試してみてください。" },
  ime: { en: "Turn the IME (Japanese input) off: kura's keys are letters.", ja: "日本語入力をオフにしてください。kura のキーは英字です。" },
  focus: { en: "Click here or press Tab to play", ja: "ここをクリックするか、Tab で移ると遊べます" },
  cursorOn: { en: "{pane} pane, {path}: {name}", ja: "{pane}のペイン {path}: {name}" },
  empty: { en: "(empty)", ja: "（空）" },
  best: { en: "best: {rank}", ja: "最高の段位：{rank}" },
  typed: { en: "Type here", ja: "ここに入力" },
  solution: { en: "The Pine way: {n} keys", ja: "松の手順（{n} 手）" },
  peeked: { en: "answer seen", ja: "答えを見た" },
};

function T(lang, t, vars = {}) {
  const s = typeof t === "string" ? t : t[lang] ?? t.en;
  return s.replace(/\{(\w+)\}/g, (_, k) => String(vars[k]));
}
function esc(s) {
  return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
}
function keyLabel(k) {
  return LABELS[k] || k;
}

// ── progress (this browser only) ────────────────────────────────────────

const STORE = "kura-adventure";
function loadProgress() {
  try {
    return JSON.parse(localStorage.getItem(STORE)) || {};
  } catch {
    return {};
  }
}
function saveProgress(p) {
  try {
    localStorage.setItem(STORE, JSON.stringify(p));
  } catch {
    /* private mode and the like: the game still works */
  }
}

// ── the screen ──────────────────────────────────────────────────────────

function runHtml([style, text]) {
  let inner = "";
  let ascii = "";
  for (const ch of text) {
    if (ch.charCodeAt(0) < 128) {
      ascii += ch;
      continue;
    }
    inner += esc(ascii);
    ascii = "";
    const wide = /[ᄀ-ᅟ⺀-꓏가-힣豈-﫿︰-﹏＀-｠￠-￦]/.test(ch);
    inner += `<span class="${wide ? "w" : "n"}">${esc(ch)}</span>`;
  }
  inner += esc(ascii);
  return `<span class="s-${style}">${inner}</span>`;
}

async function start(root) {
  const lang = root.getAttribute("data-lang") === "ja" ? "ja" : "en";
  let data;
  try {
    const r = await fetch(root.getAttribute("data-src"));
    if (!r.ok) throw new Error(String(r.status));
    data = await r.json();
  } catch {
    return; // the lists of the levels stay as they are
  }
  const levels = data.levels;
  const $ = (sel) => root.querySelector(sel);
  const stage = $("[data-stage]");
  const screenBox = $("[data-screen-box]");
  const term = $("[data-screen]");
  const titleEl = $("[data-title]");
  const taskEl = $("[data-task]");
  const goalEl = $("[data-goal]");
  const keysEl = $("[data-keys]");
  const hintsEl = $("[data-hints]");
  const countEl = $("[data-count]");
  const padEl = $("[data-pad]");
  const inputEl = $("[data-input]");
  const liveEl = $("[data-live]");
  const noteEl = $("[data-note]");
  const clearEl = $("[data-clear]");
  const answerEl = $("[data-answer]");
  const answerBody = $("[data-answer-body]");
  const levelLinks = Array.from(root.querySelectorAll("[data-level]"));
  const coarse = window.matchMedia("(pointer: coarse)");

  let progress = loadProgress();
  let index = 0;
  let level;
  let st;
  let done = false;
  // The answer was opened before the level was cleared (this try only). The
  // rank stays as it is; the cleared box says so beside it.
  let peeked = false;
  const rowsEl = [];
  for (let y = 0; y < SCREEN.rows; y++) {
    const d = document.createElement("div");
    term.appendChild(d);
    rowsEl.push(d);
  }
  stage.hidden = false;
  root.classList.add("has-game");

  // ── drawing ──

  function drawScreen() {
    const rows = render(st, lang);
    rows.forEach((runs, y) => {
      const h = runs.map(runHtml).join("");
      if (rowsEl[y].__h !== h) {
        rowsEl[y].innerHTML = h;
        rowsEl[y].__h = h;
      }
    });
  }

  function drawGoal() {
    const parts = goalParts(st, level.goal);
    goalEl.innerHTML = parts
      .map((p) => {
        let text;
        let list = "";
        if (p.kind === "open") text = T(lang, UI.open, { path: p.path });
        else if (p.kind === "same") text = T(lang, UI.same, { a: p.paths[0], b: p.paths[1] });
        else if (p.kind === "at") text = T(lang, UI.at, { side: T(lang, UI[p.side]), path: p.path });
        else {
          text = p.kind === "dir" ? T(lang, UI.dir, { path: p.path }) : T(lang, UI[p.kind]);
          list =
            '<ul class="adv-names">' +
            p.want
              .map((n) => {
                const ok = p.have.includes(n);
                return `<li class="${ok ? "ok" : ""}"><span aria-hidden="true">${ok ? "✓" : "·"}</span> ${esc(n)}<span class="sr-only"> (${T(lang, ok ? UI.done : UI.todo)})</span></li>`;
              })
              .join("") +
            "</ul>";
        }
        const mark = p.done ? "✓" : "○";
        return `<li class="${p.done ? "ok" : ""}"><span class="adv-mark" aria-hidden="true">${mark}</span> ${esc(text)}<span class="sr-only"> (${T(lang, p.done ? UI.done : UI.todo)})</span>${list}</li>`;
      })
      .join("");
  }

  function drawCount() {
    const r = rankFor(st.keys, level.par);
    countEl.innerHTML =
      `${T(lang, UI.keysUsed)} <strong>${st.keys}</strong> · ${T(lang, UI.par)} ${level.par} ` +
      `<span class="adv-rank" title="${esc(T(lang, RANKS[r].name))}">${RANKS[r].mark}</span>`;
  }

  function promptInput() {
    const typing = st.mode.name === "search" || st.mode.name === "rename";
    const show = typing && coarse.matches;
    if (show && inputEl.hidden) {
      inputEl.hidden = false;
      inputEl.value = st.mode.name === "search" ? st.mode.query : st.mode.buffer;
      inputEl.focus();
    } else if (!show && !inputEl.hidden) {
      inputEl.hidden = true;
    }
  }

  function announce() {
    let text = "";
    if (st.message) text = T(lang, st.message.text);
    else if (st.mode.name === "filer" || st.mode.name === "visual") {
      const side = st.active;
      const p = st[side];
      const items = listing(st.root, p.path).map((e) => e.name);
      text = T(lang, UI.cursorOn, { pane: T(lang, UI[side]), path: p.path, name: items[p.selected] ?? T(lang, UI.empty) });
      if (p.marked.has(items[p.selected])) text += " *";
    } else if (st.mode.name === "viewer") {
      text = st.mode.title;
    } else if (st.mode.name === "search") {
      text = "/" + st.mode.query;
    } else if (st.mode.name === "rename") {
      text = st.mode.buffer;
    } else if (st.mode.name === "confirmDelete") {
      text = st.mode.items.join(", ") + " (y/N)";
    } else if (st.mode.name === "dirs") {
      text = st.mode.items[st.mode.selected];
    }
    liveEl.textContent = text;
  }
  function draw() {
    drawScreen();
    drawGoal();
    drawCount();
    promptInput();
  }

  // The Pine solution: the steps of levels.json, the keys the tests play.
  function solutionHtml() {
    const steps = level.solution
      .map((s) => {
        const keys = s.keys.map((k) => `<kbd>${esc(keyLabel(k))}</kbd>`).join("");
        return `<li><span class="adv-sol-keys">${keys}</span> <span class="adv-sol-what">${esc(T(lang, s))}</span></li>`;
      })
      .join("");
    return `<p class="adv-sol-head">${esc(T(lang, UI.solution, { n: solutionKeys(level).length }))}</p><ol class="adv-sol">${steps}</ol>`;
  }

  // ── levels ──

  function load(i, focus) {
    index = Math.max(0, Math.min(levels.length - 1, i));
    level = levels[index];
    st = newGame(level, lang);
    done = false;
    peeked = false;
    clearEl.hidden = true;
    if (answerEl) {
      answerEl.open = false;
      answerBody.innerHTML = solutionHtml();
    }
    noteEl.textContent = "";
    titleEl.textContent = `${T(lang, UI.level)} ${index + 1}. ${T(lang, level.title)}`;
    taskEl.textContent = T(lang, level.task);
    keysEl.innerHTML = level.keys
      .map((k) => {
        const keys = `<kbd>${esc(keyLabel(k.key))}</kbd>` + (k.alt ? ` / <kbd>${esc(keyLabel(k.alt))}</kbd>` : "");
        return `<li><span class="adv-k">${keys}</span> <span>${esc(T(lang, k))}</span></li>`;
      })
      .join("");
    hintsEl.innerHTML = level.hints.map((h) => `<li>${esc(T(lang, h))}</li>`).join("");
    const buttons = ["ArrowLeft", "ArrowDown", "ArrowUp", "ArrowRight", "Enter", "Escape"].concat(level.buttons.filter((b) => b !== "Enter" && b !== "Escape"));
    padEl.innerHTML = buttons
      .map((b) => `<button type="button" class="adv-btn${b.startsWith("Arrow") ? " adv-arrow" : ""}" data-key="${esc(b)}">${esc(keyLabel(b))}</button>`)
      .join("");
    levelLinks.forEach((a, j) => {
      if (j === index) a.setAttribute("aria-current", "true");
      else a.removeAttribute("aria-current");
    });
    drawProgress();
    draw();
    announce();
    if (focus) screenBox.focus();
  }

  function drawProgress() {
    levelLinks.forEach((a) => {
      const id = a.getAttribute("data-level");
      const mark = a.querySelector("[data-best]");
      const best = progress[id];
      if (!mark) return;
      if (best && RANKS[best.rank]) {
        mark.textContent = RANKS[best.rank].mark;
        mark.title = T(lang, UI.best, { rank: T(lang, RANKS[best.rank].name) });
        mark.setAttribute("aria-label", mark.title);
      } else {
        mark.textContent = "";
        mark.removeAttribute("title");
        mark.removeAttribute("aria-label");
      }
    });
  }

  function onCleared() {
    done = true;
    const r = rankFor(st.keys, level.par);
    const prev = progress[level.id];
    if (!prev || r < prev.rank || (r === prev.rank && st.keys < prev.keys)) {
      progress[level.id] = { rank: r, keys: st.keys };
      saveProgress(progress);
    }
    drawProgress();
    const last = index === levels.length - 1;
    clearEl.innerHTML =
      `<p class="adv-clear-title"><span class="adv-clear-mark" aria-hidden="true">${RANKS[r].mark}</span> ${esc(T(lang, UI.clear))}</p>` +
      `<p>${esc(T(lang, UI.clearKeys, { n: st.keys, par: level.par, rank: `${T(lang, UI.rankWord)} ${T(lang, RANKS[r].name)}` }))}` +
      (peeked ? ` <small class="adv-peeked">${esc(T(lang, UI.peeked))}</small>` : "") +
      `</p>` +
      (last ? `<p>${esc(T(lang, UI.last))}</p>` : "") +
      `<p class="adv-clear-act">` +
      (last ? "" : `<button type="button" class="btn" data-act="next">${esc(T(lang, UI.next))} →</button> `) +
      `<button type="button" class="btn btn-ghost" data-act="retry">${esc(T(lang, UI.retry))}</button></p>` +
      // The steps last: they can be long, and the buttons (which take the
      // focus) stay next to the rank on a small screen.
      `<div class="adv-clear-sol">${solutionHtml()}</div>`;
    clearEl.hidden = false;
    liveEl.textContent =
      `${T(lang, UI.clear)} ${T(lang, UI.clearKeys, { n: st.keys, par: level.par, rank: T(lang, RANKS[r].name) })}` +
      (peeked ? ` (${T(lang, UI.peeked)})` : "");
    const first = clearEl.querySelector("button");
    if (first) first.focus();
  }

  // ── keys ──

  function key(k) {
    if (done) return false;
    const did = press(st, k);
    draw();
    announce();
    if (cleared(st, level.goal)) onCleared();
    return did;
  }

  // The keys of the browser that become a key of the game. Tab is left to
  // the browser (it moves the focus), and so is anything with Alt or Cmd.
  const NAMED = new Set(["ArrowDown", "ArrowUp", "ArrowLeft", "ArrowRight", "Enter", "Escape", "Backspace", "Home", "End", "PageDown", "PageUp", "F5", "F6"]);
  const CTRL = new Set(["o", "i", "f", "b", "d", "u"]);
  function fromEvent(e) {
    if (e.altKey || e.metaKey) return null;
    let k = e.key === "Esc" ? "Escape" : e.key;
    if (e.ctrlKey) {
      const c = k.length === 1 ? k.toLowerCase() : "";
      return CTRL.has(c) ? "Ctrl-" + c : null;
    }
    if (NAMED.has(k)) return k;
    if ([...k].length === 1) return k;
    return null;
  }

  screenBox.addEventListener("keydown", (e) => {
    // Only the screen itself: the buttons of the "cleared" box inside it keep their keys.
    if (e.target !== screenBox) return;
    if (e.isComposing || e.keyCode === 229) {
      noteEl.textContent = T(lang, UI.ime);
      return;
    }
    const k = fromEvent(e);
    if (!k) return;
    e.preventDefault();
    noteEl.textContent = "";
    // A non-ASCII letter while not typing a name: the IME is on.
    if (k.charCodeAt(0) > 127 && st.mode.name !== "search" && st.mode.name !== "rename") {
      noteEl.textContent = T(lang, UI.ime);
      return;
    }
    key(k);
  });

  padEl.addEventListener("click", (e) => {
    const b = e.target.closest("[data-key]");
    if (!b) return;
    key(b.getAttribute("data-key"));
  });

  // The text box for the search and rename prompts on touch screens.
  inputEl.placeholder = T(lang, UI.typed);
  inputEl.addEventListener("input", () => {
    if (done) return;
    setPrompt(st, inputEl.value);
    st.keys++;
    draw();
    announce();
  });
  inputEl.addEventListener("keydown", (e) => {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === "Enter" || e.key === "Escape") {
      e.preventDefault();
      key(e.key);
      if (inputEl.hidden) screenBox.focus();
    }
  });

  if (answerEl)
    answerEl.addEventListener("toggle", () => {
      if (answerEl.open && !done) peeked = true;
    });

  clearEl.addEventListener("click", (e) => {
    const b = e.target.closest("[data-act]");
    if (!b) return;
    const act = b.getAttribute("data-act");
    if (act === "next") go(index + 1);
    else load(index, true);
  });

  function go(i) {
    load(i, true);
    if (history.replaceState) history.replaceState(null, "", "#level-" + levels[index].id);
  }
  root.querySelector('[data-act="restart"]').addEventListener("click", () => load(index, true));
  root.querySelector('[data-act="prev"]').addEventListener("click", () => go(index - 1));
  root.querySelector('[data-act="next"]').addEventListener("click", () => go(index + 1));
  root.querySelector('[data-act="reset"]').addEventListener("click", () => {
    progress = {};
    saveProgress(progress);
    drawProgress();
  });
  levelLinks.forEach((a, j) =>
    a.addEventListener("click", (e) => {
      e.preventDefault();
      go(j);
      stage.scrollIntoView({ block: "start", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
    }),
  );

  // Fit the 80-column screen to the width there is (as player.js does).
  const zoomOk = window.CSS && CSS.supports && CSS.supports("zoom", "2");
  function fit() {
    term.style.setProperty("--fit", "1");
    term.style.transform = "";
    screenBox.style.height = "";
    const natural = term.offsetWidth;
    const pad = parseFloat(getComputedStyle(screenBox).paddingLeft) * 2;
    const room = screenBox.clientWidth - pad;
    if (!natural || room <= 0) return;
    const k = Math.min(1.25, room / natural);
    if (zoomOk) term.style.setProperty("--fit", k.toFixed(4));
    else {
      term.style.transformOrigin = "0 0";
      term.style.transform = `scale(${k})`;
      screenBox.style.height = term.offsetHeight * k + pad + "px";
    }
  }
  window.addEventListener("resize", fit);

  const fromHash = levels.findIndex((l) => "#level-" + l.id === location.hash);
  load(fromHash < 0 ? firstUnsolved() : fromHash, false);
  window.addEventListener("hashchange", () => {
    const i = levels.findIndex((l) => "#level-" + l.id === location.hash);
    if (i >= 0 && i !== index) load(i, true);
  });
  fit();
  screenBox.setAttribute("data-focus-hint", T(lang, UI.focus));

  function firstUnsolved() {
    const i = levels.findIndex((l) => !progress[l.id]);
    return i < 0 ? 0 : i;
  }
}
