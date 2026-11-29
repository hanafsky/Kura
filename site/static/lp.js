// Landing page: the gate (see the top of lp.css) and the copy button.
//
// The doors move only when motion is welcome. Where the browser has CSS
// scroll-driven animations, the CSS view timeline drives them (`gate-sda`);
// elsewhere this script reads the scroll position once per frame and sets
// the paused CSS animations' currentTime (`gate-js`), so both use the same
// keyframes. `?gate=js` forces the script path (for testing).
(function () {
  "use strict";
  var root = document.documentElement;
  var gate = document.querySelector("[data-gate]");
  var motion = window.matchMedia("(prefers-reduced-motion: reduce)");

  if (gate) {
    var stage = gate.querySelector(".gate-stage");
    var opening = gate.querySelector(".kura-opening");
    var tui = gate.querySelector(".gate-tui");
    var forceJs = /[?&]gate=js\b/.test(location.search);
    var sda = !forceJs && window.CSS && CSS.supports && CSS.supports("animation-timeline: view()");
    var anims = [];
    var ticking = false;
    var on = false;

    // kura's screen comes forward from the doorway: its starting scale is
    // a ratio of two lengths, which CSS cannot divide, so it is set here.
    var fit = function () {
      if (!on) return;
      var tw = tui.offsetWidth;
      if (tw > 0) stage.style.setProperty("--s0", ((opening.offsetWidth * 0.86) / tw).toFixed(4));
    };

    var progress = function () {
      var r = gate.getBoundingClientRect();
      var span = r.height - window.innerHeight;
      return span > 0 ? Math.min(1, Math.max(0, -r.top / span)) : 0;
    };

    var draw = function () {
      ticking = false;
      var t = progress() * 1000;
      for (var i = 0; i < anims.length; i++) anims[i].currentTime = t;
    };
    var onScroll = function () {
      if (!ticking) {
        ticking = true;
        requestAnimationFrame(draw);
      }
    };

    var start = function () {
      on = true;
      root.classList.add("gate-on", sda ? "gate-sda" : "gate-js");
      fit();
      if (!sda) {
        anims = (gate.getAnimations ? gate.getAnimations({ subtree: true }) : []).filter(function (a) {
          return a.animationName && a.animationName.indexOf("gate-") === 0;
        });
        if (!anims.length) {
          stop();
          return;
        }
        window.addEventListener("scroll", onScroll, { passive: true });
        draw();
      }
    };
    var stop = function () {
      on = false;
      window.removeEventListener("scroll", onScroll);
      anims = [];
      root.classList.remove("gate-on", "gate-sda", "gate-js");
      stage.style.removeProperty("--s0");
    };

    window.addEventListener("resize", function () {
      fit();
      if (on && !sda) onScroll();
    });
    var onMotion = function () {
      if (motion.matches) stop();
      else if (!on) start();
    };
    if (motion.addEventListener) motion.addEventListener("change", onMotion);
    else if (motion.addListener) motion.addListener(onMotion);
    if (!motion.matches) start();
  }

  // Copy button for the install command (only where the Clipboard API is).
  var btn = document.querySelector("[data-copy]");
  if (btn && navigator.clipboard && window.isSecureContext) {
    btn.hidden = false;
    btn.addEventListener("click", function () {
      var code = document.getElementById(btn.getAttribute("data-copy"));
      var label = btn.textContent;
      navigator.clipboard.writeText(code.textContent).then(function () {
        btn.textContent = btn.getAttribute("data-done");
        setTimeout(function () {
          btn.textContent = label;
        }, 1600);
      });
    });
  }
})();
