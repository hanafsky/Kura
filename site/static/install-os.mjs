// The ways to install kura in the order for the reader's OS
// (templates/components.html, `install_ways`; the hero of the landing page).
//
// The OS is read in the browser only, from navigator: nothing is sent,
// stored or counted. Without this script, or when the OS is not known, the
// page shows every way in the order for macOS, which is the order of the
// HTML. The commands are in the HTML; this only orders, shows and hides.
//
// detectOs and orderFor are pure: site/tests/install-os.test.mjs runs them.

/** Every way, in the order of the HTML (and for macOS). */
export const WAYS = ["brew", "script", "offline", "binstall", "cargo"];

const ORDER = {
  macos: WAYS,
  linux: ["script", "brew", "offline", "binstall", "cargo"],
  // inside WSL2, the Linux build
  windows: ["script", "brew", "binstall", "cargo", "offline"],
};

export const SYSTEMS = Object.keys(ORDER);

function kind(s) {
  if (!s) return null;
  if (/android|iphone|ipad|ipod|\bios\b/i.test(s)) return "mobile";
  if (/\bcros\b|chrome ?os|chromium ?os/i.test(s)) return "linux"; // Linux on a Chromebook
  if (/mac/i.test(s)) return "macos";
  if (/^win|windows/i.test(s)) return "windows";
  if (/linux|x11|bsd/i.test(s)) return "linux";
  return null;
}

/**
 * "macos", "linux", "windows", or null when not known (phones and tablets
 * included: they are not where kura runs).
 * `nav` is navigator, or anything with its userAgentData / platform /
 * userAgent.
 */
export function detectOs(nav) {
  if (!nav) return null;
  const hint = nav.userAgentData && nav.userAgentData.platform;
  const sources = [hint, nav.platform, nav.userAgent].map((s) => (typeof s === "string" ? s : ""));
  // Android says "Linux" in navigator.platform: any sign of a phone wins.
  if (sources.some((s) => kind(s) === "mobile")) return null;
  for (const s of sources) {
    const k = kind(s);
    if (k) return k;
  }
  return null;
}

/** The ways in the order for `os` (every way, macOS's order, when unknown). */
export function orderFor(os) {
  return (ORDER[os] || WAYS).slice();
}

/** Wire the tabs and the hero command of `doc` for `nav`'s OS. */
export function setup(doc, nav) {
  const os = detectOs(nav);
  const hero = doc.getElementById("hero-cmd");
  const heroFor = doc.getElementById("hero-for");
  const ways = doc.querySelector("[data-ways]");

  function showHero(sys) {
    if (!hero) return;
    const cmd = hero.getAttribute("data-cmd-" + sys);
    if (cmd) hero.textContent = cmd;
    const label = heroFor && heroFor.getAttribute("data-for-" + sys);
    if (label) heroFor.textContent = label;
  }

  if (os) showHero(os);
  if (!ways) return;

  const tablist = ways.querySelector("[data-ways-tabs]");
  const tabs = Array.prototype.slice.call(ways.querySelectorAll('[role="tab"]'));
  const panel = ways.querySelector("[data-ways-panel]");
  const list = ways.querySelector("[data-ways-list]");
  const wsl = ways.querySelector("[data-ways-wsl]");
  const items = {};
  Array.prototype.forEach.call(list.querySelectorAll("[data-way]"), (li) => {
    items[li.getAttribute("data-way")] = li;
  });

  // `hero`: the hero follows the tab the reader picked (not the default
  // tab of an unknown OS, where it keeps the HTML's command).
  function select(sys, focus, hero) {
    tabs.forEach((tab) => {
      const on = tab.getAttribute("data-os") === sys;
      tab.setAttribute("aria-selected", on ? "true" : "false");
      tab.tabIndex = on ? 0 : -1;
      if (on) {
        panel.setAttribute("aria-labelledby", tab.id);
        if (focus) tab.focus();
      }
    });
    orderFor(sys).forEach((id) => {
      if (items[id]) list.appendChild(items[id]);
    });
    if (wsl) wsl.hidden = sys !== "windows";
    if (hero) showHero(sys);
  }

  tablist.hidden = false;
  panel.setAttribute("role", "tabpanel");
  panel.tabIndex = 0;
  tabs.forEach((tab, i) => {
    tab.addEventListener("click", () => select(tab.getAttribute("data-os"), false, true));
    tab.addEventListener("keydown", (e) => {
      let j = null;
      if (e.key === "ArrowRight") j = (i + 1) % tabs.length;
      else if (e.key === "ArrowLeft") j = (i - 1 + tabs.length) % tabs.length;
      else if (e.key === "Home") j = 0;
      else if (e.key === "End") j = tabs.length - 1;
      if (j === null) return;
      e.preventDefault();
      select(tabs[j].getAttribute("data-os"), true, true);
    });
  });
  select(os || "macos", false, false);
}

if (typeof document !== "undefined" && typeof navigator !== "undefined") {
  setup(document, navigator);
}
