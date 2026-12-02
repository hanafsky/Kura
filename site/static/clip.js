// Docs pages: plays the kura clips recorded by site/tools/clips.py
// (static/clips/<id>.json), one player per [data-clip] figure written by
// the `clip` component (templates/components.html).
//
// A clip is a start screen and steps; a step has the time it starts (ms),
// the key that was typed (or null for what the script did itself), what it
// did (en / ja) and the rows of the screen that changed. The key is shown
// as a key cap in the corner of the screen, what it did under the screen.
// The clip plays while it is on screen and loops; never by itself with
// prefers-reduced-motion. Without JavaScript the figure keeps its list of
// keys and the links to the MP4 / WebM.
(function () {
  "use strict";
  var boxes = document.querySelectorAll("[data-clip]");
  if (!boxes.length || !window.fetch || !window.requestAnimationFrame) return;
  var reduced = window.matchMedia("(prefers-reduced-motion: reduce)");

  // The terminal palette of site/tools/capture.py.
  var PALETTE = {
    black: "#16140f", red: "#e0675b", green: "#9cc57a", brown: "#e3b85e", yellow: "#e3b85e",
    blue: "#7fa7d9", magenta: "#c99ad6", cyan: "#78c3bd", white: "#d9d4c8",
    brightblack: "#6e685c", brightred: "#f08a7e", brightgreen: "#b6dc93", brightbrown: "#f0cd7f",
    brightyellow: "#f0cd7f", brightblue: "#a2c2ea", brightmagenta: "#ddb6e8", brightcyan: "#9ad8d2",
    brightwhite: "#fbf8f1",
  };
  var FG = "#e6e1d6", BG = "#16140f";
  var CAP_MS = 1600; // how long a key cap stays

  function color(c, dflt) {
    if (c === "default") return dflt;
    if (c === "rdefault_fg") return FG;
    if (c === "rdefault_bg") return BG;
    if (PALETTE[c]) return PALETTE[c];
    if (/^[0-9a-f]{6}$/i.test(c)) return "#" + c;
    return dflt;
  }
  function esc(s) {
    return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
  }
  function fmt(ms) {
    var s = Math.floor(ms / 1000);
    return Math.floor(s / 60) + ":" + ("0" + (s % 60)).slice(-2);
  }

  function Player(box) {
    this.box = box;
    this.lang = box.getAttribute("data-lang") === "ja" ? "ja" : "en";
    this.screenBox = box.querySelector("[data-screen-box]");
    this.term = box.querySelector("[data-screen]");
    this.capEl = box.querySelector("[data-cap]");
    this.whatEl = box.querySelector("[data-what]");
    this.seek = box.querySelector("[data-seek]");
    this.timeEl = box.querySelector("[data-time]");
    this.playBtn = box.querySelector('[data-act="play"]');
    this.rowsEl = [];
    this.at = -1; // steps shown: -1 none yet, 0 the start screen, k after step k
    this.pos = 0; // ms
    this.playing = false;
    this.userPaused = false;
    this.raf = 0;
  }

  Player.prototype.load = function () {
    var self = this;
    return fetch(this.box.getAttribute("data-src"))
      .then(function (r) {
        if (!r.ok) throw new Error(r.status);
        return r.json();
      })
      .then(function (d) {
        self.data = d;
        self.setup();
        self.wire();
      });
  };

  Player.prototype.setup = function () {
    var d = this.data;
    this.css = d.styles.map(function (s) {
      var css = "color:" + color(s[0], FG) + ";background:" + color(s[1], BG);
      if (s[2]) css += ";font-weight:700";
      if (s[3]) css += ";font-style:italic";
      if (s[4]) css += ";text-decoration:underline";
      return css;
    });
    this.term.textContent = "";
    for (var y = 0; y < d.rows; y++) {
      var div = document.createElement("div");
      this.term.appendChild(div);
      this.rowsEl.push(div);
    }
    this.seek.max = String(d.duration);
    this.box.querySelector("[data-stage]").hidden = false;
    this.box.classList.add("has-player");
    this.show(0);
    this.fit(); // after the first screen: an empty one has no width
    this.setPlaying(false);
  };

  Player.prototype.runHtml = function (run) {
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
    return '<span style="' + this.css[run[0]] + '">' + inner + "</span>";
  };

  // The number of steps that have started at `ms`.
  Player.prototype.stepsAt = function (ms) {
    var steps = this.data.steps, n = 0;
    while (n < steps.length && steps[n].t <= ms) n++;
    return n;
  };

  Player.prototype.drawScreen = function (n) {
    var d = this.data;
    var rows = d.start.slice();
    for (var k = 0; k < n; k++) {
      var changed = d.steps[k].rows;
      for (var y in changed) rows[+y] = changed[y];
    }
    for (var r = 0; r < rows.length; r++) {
      var h = "";
      for (var i = 0; i < rows[r].length; i++) h += this.runHtml(rows[r][i]);
      if (this.rowsEl[r].__h !== h) {
        this.rowsEl[r].innerHTML = h;
        this.rowsEl[r].__h = h;
      }
    }
  };

  // Show the clip at `ms`.
  Player.prototype.show = function (ms) {
    var d = this.data;
    this.pos = Math.max(0, Math.min(ms, d.duration));
    var n = this.stepsAt(this.pos);
    if (n !== this.at) {
      this.drawScreen(n);
      this.at = n;
      var st = n > 0 ? d.steps[n - 1] : null;
      var what = st ? st[this.lang] : "";
      this.whatEl.textContent = st && (st.key || what) ? (st.key ? st.key + "  " : "") + what : "";
      this.capEl.textContent = st && st.key ? st.key : "";
    }
    var st2 = n > 0 ? d.steps[n - 1] : null;
    var capOn = !!(st2 && st2.key && this.pos - st2.t < CAP_MS);
    this.capEl.classList.toggle("on", capOn);
    this.seek.value = String(Math.round(this.pos));
    this.seek.setAttribute("aria-valuetext", fmt(this.pos) + " / " + fmt(d.duration));
    this.timeEl.textContent = fmt(this.pos) + " / " + fmt(d.duration);
  };

  Player.prototype.frame = function (now) {
    if (!this.playing) return;
    var self = this;
    var ms = this.base + (now - this.t0);
    if (ms >= this.data.duration) {
      // Loop: the last screen is held by the clip's own end time.
      this.base = 0;
      this.t0 = now;
      ms = 0;
    }
    this.show(ms);
    this.raf = requestAnimationFrame(function (t) { self.frame(t); });
  };

  Player.prototype.setPlaying = function (on) {
    var self = this;
    this.playing = on;
    cancelAnimationFrame(this.raf);
    this.playBtn.textContent = on ? "❚❚" : "▶";
    this.playBtn.setAttribute("aria-label", this.box.getAttribute(on ? "data-pause" : "data-play"));
    if (on) {
      if (this.pos >= this.data.duration) this.pos = 0;
      this.base = this.pos;
      this.raf = requestAnimationFrame(function (t) {
        self.t0 = t;
        self.frame(t);
      });
    }
  };

  Player.prototype.toggle = function () {
    this.userPaused = this.playing;
    this.setPlaying(!this.playing);
  };

  // Jump to the start of the next / previous step and pause.
  Player.prototype.step = function (dir) {
    this.userPaused = true;
    this.setPlaying(false);
    var steps = this.data.steps;
    var n = this.stepsAt(this.pos);
    if (dir > 0) {
      this.show(n < steps.length ? steps[n].t : this.data.duration);
    } else {
      // Back to the start of the step on screen, or of the one before.
      var k = n - 1;
      if (k >= 0 && this.pos - steps[k].t < 300) k--;
      this.show(k >= 0 ? steps[k].t : 0);
    }
  };

  Player.prototype.fit = function () {
    var term = this.term, sb = this.screenBox;
    term.style.setProperty("--fit", "1");
    var natural = term.offsetWidth;
    var pad = parseFloat(getComputedStyle(sb).paddingLeft) * 2;
    var room = sb.clientWidth - pad;
    if (!natural || room <= 0) return;
    term.style.setProperty("--fit", Math.min(1.4, room / natural).toFixed(4));
  };

  Player.prototype.wire = function () {
    var self = this;
    this.playBtn.addEventListener("click", function () { self.toggle(); });
    this.box.querySelector('[data-act="prev"]').addEventListener("click", function () { self.step(-1); });
    this.box.querySelector('[data-act="next"]').addEventListener("click", function () { self.step(1); });
    this.seek.addEventListener("input", function () {
      self.userPaused = true;
      self.setPlaying(false);
      self.show(+self.seek.value);
    });
    this.screenBox.addEventListener("click", function () { self.toggle(); });
    this.box.addEventListener("keydown", function (e) {
      if (e.altKey || e.ctrlKey || e.metaKey) return;
      var t = e.target, k = e.key;
      if (t === self.seek && (k === "ArrowLeft" || k === "ArrowRight" || k === "Home" || k === "End")) return;
      var native = t.tagName === "BUTTON" || t.tagName === "A";
      if ((k === " " && !native) || k === "k") {
        e.preventDefault();
        self.toggle();
      } else if (k === "ArrowRight" || k === "l") {
        e.preventDefault();
        self.step(1);
      } else if (k === "ArrowLeft" || k === "h") {
        e.preventDefault();
        self.step(-1);
      }
    });
    window.addEventListener("resize", function () { self.fit(); });
    reduced.addEventListener && reduced.addEventListener("change", function () {
      if (reduced.matches) self.setPlaying(false);
    });
    // Play while on screen, unless paused by hand or motion is unwelcome.
    if ("IntersectionObserver" in window) {
      new IntersectionObserver(function (es) {
        var visible = es[es.length - 1].isIntersecting;
        if (!visible) {
          if (self.playing) self.setPlaying(false);
        } else if (!self.userPaused && !reduced.matches && !self.playing) {
          self.setPlaying(true);
        }
      }, { threshold: 0.6 }).observe(this.screenBox);
    }
  };

  Array.prototype.forEach.call(boxes, function (box) {
    new Player(box).load().catch(function () {
      /* the list of keys and the video links stay as they are */
    });
  });
})();
