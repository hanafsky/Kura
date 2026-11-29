// Landing page: turn the file list and its previews into kura's split.
// Without this script every preview is shown, one after another, and the
// list is a list of in-page links.
(function () {
  "use strict";
  var split = document.querySelector("[data-split]");
  if (!split) return;
  var list = split.querySelector("[data-files]");
  var links = Array.prototype.slice.call(list.querySelectorAll("[data-row]"));
  var panels = links.map(function (a) {
    return document.getElementById(a.getAttribute("data-row"));
  });
  var pos = document.querySelector("[data-pos]");
  var hint = split.querySelector("[data-hint]");
  var current = 0;

  split.classList.add("is-split");
  if (hint) hint.hidden = false;
  list.setAttribute("role", "tablist");
  list.setAttribute("aria-orientation", "vertical");
  links.forEach(function (a, i) {
    a.parentNode.setAttribute("role", "presentation");
    a.setAttribute("role", "tab");
    a.id = "tab-" + a.getAttribute("data-row");
    a.setAttribute("aria-controls", panels[i].id);
    panels[i].setAttribute("role", "tabpanel");
    panels[i].setAttribute("aria-labelledby", a.id);
    panels[i].setAttribute("tabindex", "0");
  });

  function select(i, focus) {
    current = (i + links.length) % links.length;
    links.forEach(function (a, j) {
      var on = j === current;
      a.setAttribute("aria-selected", on ? "true" : "false");
      a.tabIndex = on ? 0 : -1;
      a.querySelector(".cur").textContent = on ? ">>" : "";
      panels[j].hidden = !on;
    });
    if (pos) pos.textContent = current + 1 + "/" + links.length;
    if (focus) links[current].focus();
  }

  links.forEach(function (a, i) {
    a.addEventListener("click", function (e) {
      e.preventDefault();
      select(i, true);
      if (history.replaceState) history.replaceState(null, "", "#" + panels[i].id);
    });
  });

  // j / k and the arrow keys, like kura. On the list they always work; on
  // the rest of the page only when nothing else wants the key.
  document.addEventListener("keydown", function (e) {
    if (e.altKey || e.ctrlKey || e.metaKey) return;
    var t = e.target;
    var onList = list.contains(t);
    var free = t === document.body || t === document.documentElement || t.id === "main";
    if (!onList && !free) return;
    var k = e.key;
    var next = { j: 1, ArrowDown: 1, k: -1, ArrowUp: -1 }[k];
    if (next) {
      e.preventDefault();
      select(current + next, onList);
    } else if (onList && k === "Home") {
      e.preventDefault();
      select(0, true);
    } else if (onList && k === "End") {
      e.preventDefault();
      select(links.length - 1, true);
    } else if (onList && k === "Enter") {
      e.preventDefault();
      panels[current].focus();
    }
  });

  var start = links.findIndex(function (a) {
    return "#" + a.getAttribute("data-row") === location.hash;
  });
  select(start < 0 ? 0 : start, false);

  // Copy button for the install command (only where the Clipboard API is).
  var btn = document.querySelector("[data-copy]");
  if (btn && navigator.clipboard && window.isSecureContext) {
    btn.hidden = false;
    btn.addEventListener("click", function () {
      var code = document.getElementById(btn.getAttribute("data-copy"));
      var label = btn.textContent;
      navigator.clipboard.writeText(code.textContent).then(function () {
        btn.textContent = btn.getAttribute("data-done");
        setTimeout(function () { btn.textContent = label; }, 1600);
      });
    });
  }
})();
