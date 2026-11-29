// Landing page: plays back the kura sessions recorded by
// site/tools/record.py (static/demo/kura-demo.json).
//
// A chapter is a start screen and a list of steps; a step is the key that
// was typed, what it did (en / ja), how long its screen is held, and the
// rows of the screen that changed. The screen is a <pre> of rows of spans,
// one span per run of cells with the same colors; double-width and other
// non-ASCII characters get a box of their own so the columns stay aligned
// whatever the fallback font. Without JavaScript the chapters and their keys
// are still on the page as lists (templates/index.html).
(function () {
  "use strict";
  var box = document.querySelector("[data-player]");
  if (!box || !window.fetch) return;

  var lang = box.getAttribute("data-lang") === "ja" ? "ja" : "en";
  var reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
  var stageEl = box.querySelector("[data-stage]");
  var screenBox = box.querySelector("[data-screen-box]");
  var term = box.querySelector("[data-screen]");
  var keysEl = box.querySelector("[data-keys]");
  var caption = box.querySelector("[data-caption]");
  var progress = box.querySelector("[data-progress]");
  var playBtn = box.querySelector('[data-act="play"]');
  var chapterLinks = Array.prototype.slice.call(box.querySelectorAll("[data-chapter]"));
  var scripts = Array.prototype.slice.call(box.querySelectorAll("[data-script]"));

  // The terminal palette of site/tools/capture.py.
  var PALETTE = {
    black: "#16140f", red: "#e0675b", green: "#9cc57a", brown: "#e3b85e", yellow: "#e3b85e",
    blue: "#7fa7d9", magenta: "#c99ad6", cyan: "#78c3bd", white: "#d9d4c8",
    brightblack: "#6e685c", brightred: "#f08a7e", brightgreen: "#b6dc93", brightbrown: "#f0cd7f",
    brightyellow: "#f0cd7f", brightblue: "#a2c2ea", brightmagenta: "#ddb6e8", brightcyan: "#9ad8d2",
    brightwhite: "#fbf8f1",
  };
  function color(c, which) {
    if (c === "default") return "var(--t-default_" + which + ")";
    if (c === "rdefault_fg") return "var(--t-default_fg)";
    if (c === "rdefault_bg") return "var(--t-default_bg)";
    if (PALETTE[c]) return PALETTE[c];
    if (/^[0-9a-f]{6}$/i.test(c)) return "#" + c;
    return "var(--t-default_" + which + ")";
  }

  var data, rowsEl = [];
  var ch = 0; // chapter
  var at = 0; // 0: the start screen; k: after step k
  var playing = false;
  var userPaused = false;
  var visible = false;
  var timer = 0;

  function esc(s) {
    return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }
  function runHtml(run) {
    var text = run[1];
    var inner = "";
    if (run[2]) {
      for (var i = 0; i < text.length; i++) inner += '<span class="w">' + esc(text[i]) + "</span>";
    } else {
      var ascii = "";
      for (var j = 0; j < text.length; j++) {
        var c = text[j];
        if (c.charCodeAt(0) < 128) {
          ascii += c;
        } else {
          inner += esc(ascii) + '<span class="n">' + esc(c) + "</span>";
          ascii = "";
        }
      }
      inner += esc(ascii);
    }
    return '<span class="s' + run[0] + '">' + inner + "</span>";
  }
  function rowHtml(runs) {
    var h = "";
    for (var i = 0; i < runs.length; i++) h += runHtml(runs[i]);
    return h;
  }

  function setup() {
    var css = ".term [class^=s]{display:inline-block;height:20px;vertical-align:top}";
    data.styles.forEach(function (s, i) {
      css += ".term .s" + i + "{color:" + color(s[0], "fg") + ";background:" + color(s[1], "bg");
      if (s[2]) css += ";font-weight:700";
      if (s[3]) css += ";font-style:italic";
      if (s[4]) css += ";text-decoration:underline";
      css += "}";
    });
    var style = document.createElement("style");
    style.textContent = css;
    document.head.appendChild(style);
    for (var y = 0; y < data.rows; y++) {
      var d = document.createElement("div");
      term.appendChild(d);
      rowsEl.push(d);
    }
    stageEl.hidden = false;
    box.classList.add("has-player");
    screenBox.tabIndex = 0;
  }

  // Fit the 100-column screen to the width there is.
  var zoomOk = window.CSS && CSS.supports && CSS.supports("zoom", "2");
  function fit() {
    term.style.setProperty("--fit", "1");
    term.style.transform = "";
    screenBox.style.height = "";
    var natural = term.offsetWidth;
    var room = screenBox.clientWidth - parseFloat(getComputedStyle(screenBox).paddingLeft) * 2;
    if (!natural || room <= 0) return;
    var k = Math.min(1.6, room / natural);
    if (zoomOk) {
      term.style.setProperty("--fit", k.toFixed(4));
    } else {
      term.style.transformOrigin = "0 0";
      term.style.transform = "scale(" + k + ")";
      screenBox.style.height = term.offsetHeight * k + parseFloat(getComputedStyle(screenBox).paddingTop) * 2 + "px";
    }
  }

  function chapter() {
    return data.chapters[ch];
  }

  // Draw the screen after `n` steps of the current chapter.
  function show(n) {
    var c = chapter();
    var rows = c.start.slice();
    for (var k = 0; k < n; k++) {
      var changed = c.steps[k].rows;
      for (var y in changed) rows[+y] = changed[y];
    }
    for (var r = 0; r < rows.length; r++) {
      var h = rowHtml(rows[r]);
      if (rowsEl[r].__h !== h) {
        rowsEl[r].innerHTML = h;
        rowsEl[r].__h = h;
      }
    }
    at = n;
    drawKeys();
    progress.style.transform = "scaleX(" + (c.steps.length ? n / c.steps.length : 0) + ")";
    scripts.forEach(function (s, i) {
      s.hidden = i !== ch;
      if (i !== ch) return;
      Array.prototype.forEach.call(s.querySelectorAll("[data-step]"), function (li) {
        li.classList.toggle("is-now", +li.getAttribute("data-step") === n - 1);
      });
    });
  }

  function drawKeys() {
    var steps = chapter().steps;
    var html = '<div class="demo-caps">';
    for (var k = Math.max(0, at - 3); k < at; k++) {
      var age = at - 1 - k;
      html += '<kbd class="cap' + (age === 0 ? " new" : age === 1 ? " old" : " old2") + '">' + esc(steps[k].key) + "</kbd>";
    }
    html += "</div>";
    var what = at > 0 ? steps[at - 1][lang] : "";
    html += '<p class="what">' + esc(what) + "</p>";
    keysEl.innerHTML = html;
    caption.textContent = at > 0 && what ? steps[at - 1].key + ": " + what : "";
  }

  function hold() {
    if (at === 0) return 1000;
    return chapter().steps[at - 1].ms;
  }
  function tick() {
    clearTimeout(timer);
    if (!playing) return;
    timer = setTimeout(function () {
      if (at < chapter().steps.length) {
        show(at + 1);
      } else {
        selectChapter((ch + 1) % data.chapters.length);
      }
      tick();
    }, hold());
  }
  function setPlaying(on) {
    playing = on;
    playBtn.textContent = on ? "❚❚" : "▶";
    playBtn.setAttribute("aria-label", box.getAttribute(on ? "data-pause" : "data-play"));
    tick();
  }

  function selectChapter(i) {
    ch = (i + data.chapters.length) % data.chapters.length;
    chapterLinks.forEach(function (a, j) {
      if (j === ch) a.setAttribute("aria-current", "true");
      else a.removeAttribute("aria-current");
    });
    show(0);
  }

  function step(d) {
    setPlaying(false);
    userPaused = true;
    var n = at + d;
    if (n < 0) {
      selectChapter(ch - 1);
      show(chapter().steps.length);
    } else if (n > chapter().steps.length) {
      selectChapter(ch + 1);
    } else {
      show(n);
    }
  }

  function toggle() {
    userPaused = playing;
    setPlaying(!playing);
  }

  function wire() {
    box.querySelector('[data-act="play"]').addEventListener("click", toggle);
    box.querySelector('[data-act="prev"]').addEventListener("click", function () { step(-1); });
    box.querySelector('[data-act="next"]').addEventListener("click", function () { step(1); });
    box.querySelector('[data-act="restart"]').addEventListener("click", function () {
      show(0);
      if (playing) tick();
    });
    chapterLinks.forEach(function (a, i) {
      a.addEventListener("click", function (e) {
        e.preventDefault();
        selectChapter(i);
        userPaused = false;
        setPlaying(!reduced.matches || playing);
        if (history.replaceState) history.replaceState(null, "", a.getAttribute("href"));
      });
    });
    box.addEventListener("keydown", function (e) {
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      var t = e.target;
      var native = t.tagName === "BUTTON" || t.tagName === "A";
      var k = e.key;
      if ((k === " " || k === "k") && !(native && k === " ")) {
        e.preventDefault();
        toggle();
      } else if (k === "ArrowRight" || k === "l") {
        e.preventDefault();
        step(1);
      } else if (k === "ArrowLeft" || k === "h") {
        e.preventDefault();
        step(-1);
      } else if (/^[1-9]$/.test(k) && +k <= data.chapters.length) {
        e.preventDefault();
        selectChapter(+k - 1);
        userPaused = false;
        setPlaying(!reduced.matches || playing);
      }
    });
    window.addEventListener("resize", fit);
    // Play while on screen (unless paused by hand or motion is unwelcome).
    if ("IntersectionObserver" in window) {
      new IntersectionObserver(function (es) {
        visible = es[es.length - 1].isIntersecting;
        if (!visible) setPlaying(false);
        else if (!userPaused && !reduced.matches && !playing) setPlaying(true);
      }, { threshold: 0.45 }).observe(screenBox);
    }
  }

  fetch(box.getAttribute("data-src"))
    .then(function (r) {
      if (!r.ok) throw new Error(r.status);
      return r.json();
    })
    .then(function (d) {
      data = d;
      setup();
      var start = chapterLinks.findIndex(function (a) {
        return a.getAttribute("href") === location.hash;
      });
      selectChapter(start < 0 ? 0 : start);
      fit();
      // A link to a chapter shows the player, not the list of its keys.
      if (start >= 0) screenBox.scrollIntoView({ block: "center" });
      wire();
      setPlaying(false);
    })
    .catch(function () {
      /* the lists of keys stay as they are */
    });
})();
