// Landing page: the videos and the copy buttons.
//
// The doors of the storehouse open by CSS alone (see the top of lp.css), so
// nothing here moves anything.
//
// - A video recorded on a real screen (`data-reel`) is not loaded with the
//   page (preload="none"): only its poster is. Here it gets one large play
//   button instead of the browser's controls; the first press brings the
//   controls back and plays, which is when the video is fetched.
// - A copy button (`data-copy="<id>"`) copies the text of that element. It
//   is shown only where the Clipboard API can be used.
(function () {
  "use strict";

  Array.prototype.forEach.call(document.querySelectorAll("[data-reel]"), function (video) {
    var btn = video.parentNode.querySelector("[data-reel-play]");
    if (!btn) return;
    video.controls = false;
    btn.hidden = false;
    var start = function () {
      btn.hidden = true;
      video.controls = true;
      var p = video.play();
      if (p && p.catch) p.catch(function () {});
      video.focus();
    };
    btn.addEventListener("click", start);
    // the poster is the button too
    video.addEventListener("click", function () {
      if (!btn.hidden) start();
    });
  });

  if (navigator.clipboard && window.isSecureContext) {
    Array.prototype.forEach.call(document.querySelectorAll("[data-copy]"), function (btn) {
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
    });
  }
})();
