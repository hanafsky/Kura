//! HTML previews (#211): an HTML file drawn as images by the Chrome,
//! Chromium or Edge already on the machine (kura ships no browser), shown
//! and marked up with the red pen like a PDF page ([`crate::document`]).
//!
//! - **Finding a browser** ([`find_browser`]): on macOS the apps in
//!   `/Applications` and `~/Applications` (Google Chrome, Chromium,
//!   Microsoft Edge), then on every system `google-chrome`, `chromium`,
//!   `chromium-browser`, `microsoft-edge`, … on `PATH` (in WSL, a browser
//!   on the Linux side; Edge or Chrome of Windows is not used: a Windows
//!   program started from WSL cannot be handed the DevTools pipe on fd 3 /
//!   4, and stopping it from Linux is not sure).
//! - **Drawing** ([`browser_args`]): `--headless=new` driven over the
//!   DevTools protocol on a pipe (`--remote-debugging-pipe`, fd 3 / 4:
//!   no port is opened, see [`crate::cdp`]), its view set to
//!   `[preview] html_size` (1920x1080 by default), with a fresh profile
//!   (`--user-data-dir`, only its owner may enter, removed afterwards) and
//!   **no network**: a request to anywhere but kura's server fails at
//!   once (paused over the DevTools protocol and failed, [`crate::cdp`]);
//!   past that, every request goes to a proxy address that closes every
//!   connection ([`DeadProxy`]; loopback included), host names do not
//!   resolve, and WebRTC sends UDP only
//!   through the proxy (a preference of the profile, [`write_preferences`]:
//!   the command-line flag alone does not do it). The page is opened from
//!   kura's own server ([`crate::html_serve`], the one address the proxy
//!   lets through), which hands out only the page's folder, under a
//!   random path sent over the pipe (never on the command line); over
//!   http a page cannot load `file://` at all. Scripts run, as slide
//!   frameworks need them, for [`VIRTUAL_TIME_MS`] of the page's own
//!   (virtual) time.
//! - **Pages** ([`Drawer::render`]): a page is cut into screens: scrolled
//!   a screen at a time and drawn each time ([`screen_count`], at most
//!   [`MAX_SCREENS`], in one run of the browser), so `100vh` stays a
//!   screen and what appears on scrolling is there. A reveal.js deck (told
//!   by its DOM after the scripts ran, [`deck_of`]) has a page per slide,
//!   drawn at `#/h/v` with every fragment shown; a Marp deck one per slide
//!   too: the bespoke template at
//!   `?f=…#n` (every fragment shown, its controls hidden), the bare one
//!   scrolled to the slide. Each slide is a run of the browser. kura's
//!   scripts run in a world of their own in the page (the page's scripts
//!   cannot change what they call), and read where the page is scrolled
//!   to from the browser; a dialog is dismissed at once.
//! - **`[preview] html_renderer`** replaces the browser with a command
//!   writing a PNG at `{out}`; an image taller than the page size is cut
//!   into pages of that height ([`split_pages`]).
//! - **Limits**: each run of the browser may take [`HTML_TIMEOUT`] to load
//!   and draw (the screens of a long page are cut where the time ran out);
//!   it runs in a process group of its own, killed with everything it started when
//!   it ends, times out, the preview no longer wants it (the cursor moved,
//!   `Esc`) or kura ends ([`crate::cleanup`]: `q`, SIGHUP, SIGTERM, a
//!   panic). The preview draws one HTML file at a time (the
//!   conversion lane of [`crate::preview`]).
//!
//! Results are kept in the session's cache directory, keyed by the file's
//! path, time and size and by the renderer and page size, like documents.

use std::{
    collections::hash_map::DefaultHasher,
    ffi::{OsStr, OsString},
    fs,
    hash::{Hash, Hasher},
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use image::DynamicImage;
use serde_json::json;

use crate::cdp::Cdp;
use crate::document::{self, Rendered};
use crate::i18n::{tf, Tr};

/// Longest one run of the browser (or of `[preview] html_renderer`) may
/// take.
pub const HTML_TIMEOUT: Duration = Duration::from_secs(15);

/// Page size when `[preview] html_size` is not set: a 16:9 screen.
pub const DEFAULT_SIZE: (u32, u32) = (1920, 1080);

/// Smallest and largest edge `[preview] html_size` accepts.
pub const SIZE_MIN: u32 = 100;
pub const SIZE_MAX: u32 = 8192;

/// Most pages (slides) an HTML file is shown with.
pub const MAX_PAGES: usize = 500;

/// Most screens a long page is cut into.
pub const MAX_SCREENS: usize = 50;

/// Virtual time the browser lets pass (timers, animations, a slide
/// framework setting itself up) before it draws. Virtual: it does not
/// take as long.
pub const VIRTUAL_TIME_MS: u32 = 3000;

/// Virtual time let pass after each scroll (images loaded lazily, effects
/// shown on scrolling).
const STEP_TIME_MS: u32 = 1000;

/// Fragment index past any slide's last: reveal.js shows them all.
const ALL_FRAGMENTS: u32 = 9999;

/// Placeholders of `[preview] html_renderer`.
pub const PATH_VAR: &str = "{path}";
pub const URL_VAR: &str = "{url}";
pub const OUT_VAR: &str = "{out}";
pub const WIDTH_VAR: &str = "{width}";
pub const HEIGHT_VAR: &str = "{height}";

/// Whether `path` is an HTML file, by extension (case-insensitive).
pub fn is_html(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| matches!(e.to_lowercase().as_str(), "html" | "htm" | "xhtml"))
}

/// `WIDTHxHEIGHT` in pixels, each from [`SIZE_MIN`] to [`SIZE_MAX`].
pub fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.trim().split_once(['x', 'X'])?;
    let (w, h) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    let ok = |n: u32| (SIZE_MIN..=SIZE_MAX).contains(&n);
    (ok(w) && ok(h)).then_some((w, h))
}

/// A browser that can draw HTML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Browser {
    pub program: PathBuf,
}

/// macOS apps: the folder name of the app and of its program.
const MAC_APPS: &[&str] = &["Google Chrome", "Chromium", "Microsoft Edge"];

/// Programs looked up on `PATH`, in this order.
const PATH_NAMES: &[&str] = &[
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "microsoft-edge",
    "microsoft-edge-stable",
];

/// Where to look for a browser.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// A `PATH` value.
    pub path_var: Option<OsString>,
    /// Folders holding macOS apps (`/Applications`, `~/Applications`).
    pub mac_app_dirs: Vec<PathBuf>,
}

/// The first browser found in `places`: a macOS app, then a program on
/// `PATH`.
pub fn find_browser(places: &Places) -> Option<Browser> {
    let mac = places.mac_app_dirs.iter().flat_map(|dir| {
        MAC_APPS
            .iter()
            .map(move |app| dir.join(format!("{app}.app/Contents/MacOS/{app}")))
    });
    let linux = PATH_NAMES
        .iter()
        .filter_map(|name| document::find_program(name, places.path_var.as_deref(), &[]));
    mac.filter(|p| document::is_executable(p))
        .chain(linux)
        .map(|program| Browser { program })
        .next()
}

/// The places of this machine.
fn places() -> Places {
    let mut mac_app_dirs = Vec::new();
    if cfg!(target_os = "macos") {
        mac_app_dirs.push(PathBuf::from("/Applications"));
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            mac_app_dirs.push(PathBuf::from(home).join("Applications"));
        }
    }
    // In WSL only a browser on the Linux side is looked for, not Windows'
    // Edge / Chrome (see the module's notes).
    Places {
        path_var: std::env::var_os("PATH"),
        mac_app_dirs,
    }
}

/// The browser of this machine (looked up by [`document::Tools::detect`]).
pub fn detect() -> Option<Browser> {
    find_browser(&places())
}

/// How HTML files are drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Renderer {
    Browser(Browser),
    /// `[preview] html_renderer`, split into words.
    Custom(Vec<String>),
}

/// The renderer `settings` ask for: none when `[preview] html = false`,
/// `[preview] html_renderer` when set, else `browser`.
pub fn choose_renderer(
    settings: &crate::config::Settings,
    browser: Option<&Browser>,
) -> Option<Renderer> {
    if !settings.preview_html() {
        return None;
    }
    match settings.html_renderer() {
        Some(words) => Some(Renderer::Custom(words)),
        None => browser.cloned().map(Renderer::Browser),
    }
}

/// The renderer of the config file in use with the browser of `tools`.
pub fn renderer(tools: &document::Tools) -> Option<Renderer> {
    choose_renderer(crate::config::settings(), tools.browser.as_ref())
}

#[cfg(test)]
thread_local! {
    /// The browser [`machine_browser`] gives on this thread instead of the
    /// one found ([`TestBrowser`]).
    #[expect(clippy::option_option, reason = "not set / no browser / a browser")]
    static TEST_BROWSER: std::cell::RefCell<Option<Option<Browser>>> =
        const { std::cell::RefCell::new(None) };
}

/// Makes this thread's [`machine_browser`] give a stand-in until dropped.
#[cfg(test)]
pub struct TestBrowser;

#[cfg(test)]
impl TestBrowser {
    pub fn set(browser: Option<Browser>) -> Self {
        TEST_BROWSER.with(|t| *t.borrow_mut() = Some(browser));
        TestBrowser
    }
}

#[cfg(test)]
impl Drop for TestBrowser {
    fn drop(&mut self) {
        TEST_BROWSER.with(|t| *t.borrow_mut() = None);
    }
}

/// The browser of this machine ([`document::Tools::get`]). In tests,
/// none unless [`TestBrowser`] gives one: tests never start the real
/// browser by chance (only the ignored `real_browser` ones do).
pub fn machine_browser() -> Option<Browser> {
    #[cfg(test)]
    return TEST_BROWSER.with(|t| t.borrow().clone()).flatten();
    #[cfg(not(test))]
    document::Tools::get().browser.clone()
}

/// Whether `path` is an HTML file this machine draws as images (with the
/// config file in use).
pub fn previewable(path: &Path) -> bool {
    is_html(path)
        && choose_renderer(crate::config::settings(), machine_browser().as_ref()).is_some()
}

/// Said when an HTML file is shown as text for want of a browser (the
/// config file did not turn HTML images off).
pub fn missing_browser_note() -> Option<Tr> {
    let settings = crate::config::settings();
    let wanted = settings.preview_html() && settings.html_renderer().is_none();
    (wanted && machine_browser().is_none()).then(|| missing_browser_text(in_wsl()))
}

/// What [`missing_browser_note`] says: in WSL, where to install a browser,
/// since one on Windows is not used.
pub fn missing_browser_text(wsl: bool) -> Tr {
    if wsl {
        Tr::new(
            "HTML is shown as text: install Chrome inside WSL (Linux side)",
            "HTML はテキストで表示する：WSL の中（Linux 側）に Chrome を入れる",
        )
    } else {
        Tr::new(
            "No Chrome / Chromium / Edge found: HTML is shown as text",
            "Chrome・Chromium・Edge が見つからないので HTML はテキストで表示する",
        )
    }
}

/// Whether kura runs in WSL. In tests, never: what they see does not
/// depend on the machine running them.
fn in_wsl() -> bool {
    #[cfg(test)]
    return false;
    #[cfg(not(test))]
    {
        let distro = std::env::var("WSL_DISTRO_NAME").ok();
        let osrelease = fs::read_to_string("/proc/sys/kernel/osrelease").ok();
        crate::media::is_wsl(distro.as_deref(), osrelease.as_deref())
    }
}

/// The browser's arguments to start with an empty page in a window of
/// `size` with the profile `profile`, driven over the DevTools pipe (fd 3
/// / 4; no port), without the network but for kura's server on `port` of
/// 127.0.0.1 ([`crate::html_serve`]): every other request goes to the
/// proxy `dead_proxy`, an address that closes every connection. The page's
/// URL is sent over the pipe, not given here.
pub fn browser_args(
    profile: &OsStr,
    size: (u32, u32),
    port: u16,
    dead_proxy: &str,
) -> Vec<OsString> {
    let mut user_data_dir = OsString::from("--user-data-dir=");
    user_data_dir.push(profile);
    let mut args: Vec<OsString> = vec!["--headless=new".into(), user_data_dir];
    args.extend(
        [
            // DevTools on fd 3 / 4 only: never `--remote-debugging-port`.
            "--remote-debugging-pipe",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-component-update",
            "--disable-sync",
            "--disable-extensions",
            "--disable-default-apps",
            // macOS: no keychain prompt for a profile of its own.
            "--use-mock-keychain",
            "--password-store=basic",
            // No network: a proxy that refuses connections (below), for
            // loopback addresses too (but kura's server); no names
            // resolve; WebRTC only through the proxy (this flag is not
            // enough: see `write_preferences`).
            "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--mute-audio",
            // No crash reports (nor the Crashpad folder of the user's
            // Chrome).
            "--disable-crash-reporter",
            "--disable-breakpad",
            "--hide-scrollbars",
            "--force-device-scale-factor=1",
        ]
        .map(OsString::from),
    );
    args.push(format!("--proxy-server={dead_proxy}").into());
    args.push(format!("--proxy-bypass-list=<-loopback>;127.0.0.1:{port}").into());
    args.push(format!("--window-size={},{}", size.0, size.1).into());
    args.push("about:blank".into());
    args
}

/// `[preview] html_renderer`'s words with the placeholders filled in:
/// `{path}`, `{url}`, `{out}` (the PNG to write), `{width}`, `{height}`.
/// The path is added at the end when neither `{path}` nor `{url}` is
/// there. Errors when there is no `{out}`.
pub fn custom_args(
    words: &[String],
    path: &Path,
    url: &str,
    out: &Path,
    size: (u32, u32),
) -> Result<(String, Vec<OsString>), String> {
    let Some((program, rest)) = words.split_first() else {
        return Err("[preview] html_renderer is empty".to_string());
    };
    if !rest.iter().any(|w| w.contains(OUT_VAR)) {
        return Err(tf!(
            "[preview] html_renderer has no {OUT_VAR} (the PNG to write)",
            "[preview] html_renderer に {OUT_VAR} (書き出す PNG) がない"
        ));
    }
    let path_text = path.to_string_lossy();
    let out_text = out.to_string_lossy();
    let (w, h) = (size.0.to_string(), size.1.to_string());
    let mut args: Vec<OsString> = rest
        .iter()
        .map(|word| match word.as_str() {
            // Whole words keep paths that are not UTF-8.
            PATH_VAR => path.as_os_str().to_os_string(),
            OUT_VAR => out.as_os_str().to_os_string(),
            _ => word
                .replace(PATH_VAR, &path_text)
                .replace(URL_VAR, url)
                .replace(OUT_VAR, &out_text)
                .replace(WIDTH_VAR, &w)
                .replace(HEIGHT_VAR, &h)
                .into(),
        })
        .collect();
    if !rest
        .iter()
        .any(|w| w.contains(PATH_VAR) || w.contains(URL_VAR))
    {
        args.push(path.as_os_str().to_os_string());
    }
    Ok((program.clone(), args))
}

/// A deck told by [`SURVEY`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Deck {
    /// reveal.js: its slides as `(horizontal, vertical)` indices.
    Reveal(Vec<(usize, usize)>),
    /// Marp: its template and number of slides.
    Marp(Marp, usize),
}

/// The deck the page's answer to [`SURVEY`] tells, after its scripts
/// ran: a reveal.js deck when its `.reveal .slides` holds sections (each
/// a slide, or a stack of the sections in it), else a Marp deck when it
/// has `<svg data-marpit-svg>` slides (bespoke when the template's script
/// marked it). At most [`MAX_PAGES`] slides; what the page says is not
/// trusted further. None for a page.
pub fn deck_of(answer: &serde_json::Value) -> Option<Deck> {
    let count = |v: &serde_json::Value| {
        v.as_u64()
            .map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX))
    };
    let stacks = answer["reveal"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut slides = Vec::new();
    'stacks: for (h, stack) in stacks.iter().enumerate() {
        for v in 0..count(stack).max(1) {
            if slides.len() >= MAX_PAGES {
                break 'stacks;
            }
            slides.push((h, v));
        }
    }
    if !slides.is_empty() {
        return Some(Deck::Reveal(slides));
    }
    let n = count(&answer["marp"]).min(MAX_PAGES);
    if n == 0 {
        return None;
    }
    let kind = if answer["bespoke"] == serde_json::Value::Bool(true) {
        Marp::Bespoke
    } else {
        Marp::Bare
    };
    Some(Deck::Marp(kind, n))
}

/// The URL fragment showing slide `(h, v)` with every fragment.
pub fn slide_fragment((h, v): (usize, usize)) -> String {
    format!("#/{h}/{v}/{ALL_FRAGMENTS}")
}

/// The template of a Marp deck (made by marp-cli).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Marp {
    /// `--template bespoke` (the default): a slide at a time, `#n`.
    Bespoke,
    /// `--template bare`: the slides one under another, a screen each.
    Bare,
}

/// What follows the page's URL to show slide `page` (0-based) of a
/// bespoke Marp deck with every fragment: its `f` query and its number.
/// A new query loads the page again (a new hash alone would show the
/// slide's first fragment only).
pub fn marp_fragment(page: usize) -> String {
    format!("?f={ALL_FRAGMENTS}#{}", page + 1)
}

/// The screens of `view` pixels a page `height` pixels tall is cut into,
/// at most [`MAX_SCREENS`], and whether that left some out. A page
/// hardly taller than a screen is one (as in [`split_pages`]).
pub fn screen_count(height: u64, view: u32) -> (usize, bool) {
    let view = u64::from(view.max(1));
    if height.saturating_mul(20) <= view * 21 {
        return (1, false);
    }
    let n = usize::try_from(height.div_ceil(view)).unwrap_or(usize::MAX);
    (n.min(MAX_SCREENS), n > MAX_SCREENS)
}

/// Rows at the top of a screen scrolled to `got` instead of `want` (the
/// end of the page) that the screen before showed already. None when the
/// page did not scroll that far down at all (nothing new to show). Past
/// `want` (the page moved itself on: kura turns scroll snapping off, so
/// only its scripts do that) it is drawn from there, leaving out what
/// lies between.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a finite position at least 0: `as` saturates"
)]
pub fn overlap(want: u64, got: f64, view: u32) -> Option<u32> {
    let got = if got.is_finite() {
        got.max(0.0).round() as u64
    } else {
        0
    };
    let rows = want.saturating_sub(got);
    u32::try_from(rows).ok().filter(|&rows| rows < view)
}

/// Cut `img`, drawn `size.0` wide pages of `size`, into pages: as tall as
/// `size` asks at the image's width (the last one shorter), at most
/// [`MAX_PAGES`]. An image hardly taller than a page stays whole.
pub fn split_pages(img: &DynamicImage, size: (u32, u32)) -> Vec<DynamicImage> {
    let page = (u64::from(img.width()) * u64::from(size.1) / u64::from(size.0).max(1)).max(1);
    let page = u32::try_from(page).unwrap_or(u32::MAX);
    // 5% over: a page with a pixel row too many is not two pages.
    if u64::from(img.height()) * 20 <= u64::from(page) * 21 {
        return vec![img.clone()];
    }
    (0..img.height())
        .step_by(page as usize)
        .take(MAX_PAGES)
        .map(|y| img.crop_imm(0, y, img.width(), page.min(img.height() - y)))
        .collect()
}

/// How long the screens of a page cut short for want of time are kept:
/// shown again from the start after that, they are drawn again.
const CUT_BY_TIME_KEPT: Duration = Duration::from_secs(30);

/// Forget the screens drawn under `dir` when they were cut short for
/// want of time a while ago (another try may draw them all).
fn forget_cut_by_time(dir: &Path) {
    let by_time = fs::read_to_string(dir.join("cut.txt")).is_ok_and(|t| t.starts_with("time"));
    let old = fs::metadata(dir.join("pages.txt"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age >= CUT_BY_TIME_KEPT);
    if by_time && old {
        let _ = fs::remove_file(dir.join("pages.txt"));
        let _ = fs::remove_file(dir.join("cut.txt"));
    }
}

/// How the pages of a drawn HTML file were made (`layout.txt`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layout {
    /// The screens of a page, all drawn at once.
    Screens,
    /// reveal.js slides (`slides.txt`), drawn one at a time.
    Reveal,
    /// Marp slides, drawn one at a time.
    Marp(Marp),
}

impl Layout {
    fn name(self) -> &'static str {
        match self {
            Layout::Screens => "screens",
            Layout::Reveal => "reveal",
            Layout::Marp(Marp::Bespoke) => "marp-bespoke",
            Layout::Marp(Marp::Bare) => "marp-bare",
        }
    }

    fn read(dir: &Path) -> Option<Layout> {
        let text = fs::read_to_string(dir.join("layout.txt")).ok()?;
        [
            Layout::Screens,
            Layout::Reveal,
            Layout::Marp(Marp::Bespoke),
            Layout::Marp(Marp::Bare),
        ]
        .into_iter()
        .find(|l| l.name() == text.trim())
    }

    fn write(self, dir: &Path) -> io::Result<()> {
        fs::write(dir.join("layout.txt"), self.name())
    }
}

/// The page size of the config file in use (`[preview] html_size`).
pub fn page_size() -> (u32, u32) {
    crate::config::settings().html_size()
}

/// Cache directory name of `path` drawn by `renderer` at `size`.
fn cache_key(path: &Path, meta: &fs::Metadata, renderer: &Renderer, size: (u32, u32)) -> String {
    let mut h = DefaultHasher::new();
    document::cache_key(path, meta.modified().ok(), meta.len()).hash(&mut h);
    renderer.hash_into(&mut h);
    size.hash(&mut h);
    format!("html-{:016x}", h.finish())
}

impl Renderer {
    fn hash_into(&self, h: &mut DefaultHasher) {
        match self {
            Renderer::Browser(b) => (0u8, &b.program).hash(h),
            Renderer::Custom(words) => (1u8, words).hash(h),
        }
    }
}

/// Whether page `page` of `path` still has to be drawn (no image of it
/// under `cache` yet).
pub fn needs_render(path: &Path, page: usize, cache: &Path, tools: &document::Tools) -> bool {
    let Some(renderer) = renderer(tools) else {
        return false;
    };
    let Ok(meta) = fs::metadata(path) else {
        return true;
    };
    let dir = cache.join(cache_key(path, &meta, &renderer, page_size()));
    !dir.join(page_name(page)).exists()
}

fn page_name(page: usize) -> String {
    format!("page-{}.png", page + 1)
}

/// Draws HTML files into page images under a cache directory.
pub struct Drawer<'a> {
    pub renderer: &'a Renderer,
    /// Session cache directory (must exist).
    pub cache: &'a Path,
    pub size: (u32, u32),
    pub timeout: Duration,
    /// Stop: the preview no longer wants the page.
    pub cancelled: &'a dyn Fn() -> bool,
    /// Files the AI guard denies: not handed to the browser.
    pub denied: crate::html_serve::Denied,
}

impl Drawer<'_> {
    /// Page `page` (0-based) of `path`, drawn now or earlier. Slow (a
    /// browser): call it off the UI thread.
    pub fn render(&self, path: &Path, page: usize) -> io::Result<Rendered> {
        let meta = fs::metadata(path)?;
        let dir = self
            .cache
            .join(cache_key(path, &meta, self.renderer, self.size));
        // Not `create_dir_all`: once the session cache is removed (kura
        // exiting), late workers must not create it again.
        match fs::create_dir(&dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        if page == 0 {
            forget_cut_by_time(&dir);
        }
        let pages = self.pages(path, &dir)?;
        if page >= pages {
            return Err(io::Error::other(format!("No page {}", page + 1)));
        }
        let png = dir.join(page_name(page));
        if !png.exists() {
            // Only a slide is drawn alone: the screens of a page are all
            // drawn by `pages`, and one missing is not drawn as another.
            let (Renderer::Browser(browser), Some(Layout::Reveal | Layout::Marp(_))) =
                (self.renderer, Layout::read(&dir))
            else {
                return Err(io::Error::other(format!("No page {}", page + 1)));
            };
            let image = self.slide(browser, &dir, path, page)?;
            let part = dir.join(format!("page-{}.part.png", page + 1));
            fs::write(&part, image)?;
            fs::rename(&part, &png)?;
        }
        Ok(Rendered {
            image: image::open(&png).map_err(io::Error::other)?,
            pages,
            first_page_only: false,
        })
    }

    /// Whether the screens of `path` were cut short ([`MAX_SCREENS`], or
    /// the time ran out): the info line says so.
    pub fn cut(&self, path: &Path) -> bool {
        fs::metadata(path).is_ok_and(|meta| {
            let key = cache_key(path, &meta, self.renderer, self.size);
            self.cache.join(key).join("cut.txt").exists()
        })
    }

    /// The number of pages, found on the first call: the slides of a
    /// reveal.js or Marp deck, else the screens of the page (all drawn
    /// then); with `[preview] html_renderer`, what its image is cut into
    /// (all pages are made then). Written last: an interrupted call leaves
    /// none.
    fn pages(&self, path: &Path, dir: &Path) -> io::Result<usize> {
        let saved = dir.join("pages.txt");
        if let Some(n) = fs::read_to_string(&saved)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return Ok(n);
        }
        let n = match self.renderer {
            Renderer::Browser(browser) => self.survey(browser, path, dir)?,
            Renderer::Custom(words) => self.custom(words, path, dir)?,
        };
        fs::write(&saved, n.to_string())?;
        Ok(n)
    }

    /// Load `path`: a deck's slides are counted (and drawn later, one at a
    /// time), a page's screens drawn.
    fn survey(&self, browser: &Browser, path: &Path, dir: &Path) -> io::Result<usize> {
        self.session(browser, dir, path, |tab| {
            tab.open("")?;
            match deck_of(&tab.eval(SURVEY)?) {
                Some(Deck::Reveal(slides)) => {
                    let lines: Vec<String> =
                        slides.iter().map(|(h, v)| format!("{h} {v}")).collect();
                    fs::write(dir.join("slides.txt"), lines.join("\n"))?;
                    Layout::Reveal.write(dir)?;
                    Ok(slides.len())
                }
                Some(Deck::Marp(kind, n)) => {
                    Layout::Marp(kind).write(dir)?;
                    Ok(n)
                }
                None => {
                    let n = self.screens(tab, dir)?;
                    Layout::Screens.write(dir)?;
                    Ok(n)
                }
            }
        })
    }

    /// Draw the screens of the page loaded in `tab`, scrolling down a
    /// screen at a time, into `page-N.png`: at most [`MAX_SCREENS`], and
    /// those drawn when the run's time ([`Drawer::timeout`]) runs out.
    /// `cut.txt` tells when some were left out, and why. On another error
    /// nothing is left.
    fn screens(&self, tab: &mut Tab, dir: &Path) -> io::Result<usize> {
        let part = |i: usize| dir.join(format!("page-{}.part.png", i + 1));
        let mut drawn = 0;
        let result = (|| {
            let view = self.size.1;
            // Scrolled to exactly where kura asks.
            tab.eval(UNSNAP)?;
            let (n, mut cut) = screen_count(tab.content_height()?, view);
            let mut why = "limit";
            for i in 0..n {
                let shot = if i == 0 {
                    tab.capture().map(Some)
                } else {
                    tab.screen(i as u64 * u64::from(view), view)
                };
                match shot {
                    Ok(Some(image)) => {
                        fs::write(part(i), image)?;
                        drawn += 1;
                    }
                    // The page ends sooner than it said.
                    Ok(None) => break,
                    Err(e) if e.kind() == io::ErrorKind::TimedOut && drawn > 0 => {
                        (cut, why) = (true, "time");
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok((cut, why))
        })();
        let (cut, why) = match result {
            Ok(done) => done,
            Err(e) => {
                for i in 0..=drawn {
                    let _ = fs::remove_file(part(i));
                }
                return Err(e);
            }
        };
        for i in 0..drawn {
            fs::rename(part(i), dir.join(page_name(i)))?;
        }
        let marker = dir.join("cut.txt");
        if cut {
            fs::write(&marker, format!("{why} {drawn}"))?;
        } else {
            let _ = fs::remove_file(&marker);
        }
        Ok(drawn)
    }

    /// Slide `page` of the deck `path` (its layout read under `dir`), as a
    /// PNG.
    fn slide(
        &self,
        browser: &Browser,
        dir: &Path,
        path: &Path,
        page: usize,
    ) -> io::Result<Vec<u8>> {
        let missing = || io::Error::other(format!("No page {}", page + 1));
        let layout = Layout::read(dir).ok_or_else(missing)?;
        self.session(browser, dir, path, |tab| {
            match layout {
                Layout::Reveal => {
                    let slide = read_slides(dir).get(page).copied().ok_or_else(missing)?;
                    tab.open(&slide_fragment(slide))?;
                }
                Layout::Marp(Marp::Bespoke) => {
                    tab.open(&marp_fragment(page))?;
                    tab.eval(HIDE_MARP_CONTROLS)?;
                }
                Layout::Marp(Marp::Bare) => {
                    tab.open("")?;
                    if tab.eval(&marp_scroll(page))? != json!(true) {
                        return Err(missing());
                    }
                    tab.settle(STEP_TIME_MS, Some(STEP_REAL_TIME))?;
                }
                Layout::Screens => return Err(missing()),
            }
            tab.capture()
        })
    }

    /// Run the browser with a fresh profile (removed afterwards) and do
    /// `work` with its page, which `path` is opened in from kura's server
    /// for this run only: the browser sees the page's folder and nothing
    /// else. The browser is killed with everything it started when done,
    /// within the run's time.
    fn session<T>(
        &self,
        browser: &Browser,
        dir: &Path,
        path: &Path,
        work: impl FnOnce(&mut Tab) -> io::Result<T>,
    ) -> io::Result<T> {
        if (self.cancelled)() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Browser: cancelled",
            ));
        }
        let deadline = Instant::now() + self.timeout;
        let server = crate::html_serve::Server::start(path, std::sync::Arc::clone(&self.denied))?;
        let profile = document::fresh_dir(dir, "profile")?;
        let _removed_if_killed = crate::cleanup::remove_on_kill(&profile);
        let result = (|| {
            prepare_profile(&profile)?;
            let proxy = DeadProxy::start()?;
            let args = browser_args(profile.as_os_str(), self.size, server.port(), &proxy.addr);
            let (mut running, to_browser, from_browser) =
                launch(&browser.program, &args, &profile)?;
            let allow = format!("http://127.0.0.1:{}/", server.port());
            let out = self.drive(
                to_browser,
                from_browser,
                deadline,
                server.url(),
                allow,
                work,
            );
            // Stopped before its stderr is read: it is complete then.
            let said = running.stop(deadline);
            out.map_err(|e| with_stderr(e, &said))
        })();
        drop(server);
        let _ = fs::remove_dir_all(&profile);
        result
    }

    /// Attach to the page of a browser just started (writing to
    /// `to_browser`, reading from `from_browser`), set its view, let it
    /// fetch nothing but what starts with `allow` (kura's server) and do
    /// `work` with `url` to open, by `deadline`.
    fn drive<T>(
        &self,
        to_browser: io::PipeWriter,
        from_browser: io::PipeReader,
        deadline: Instant,
        url: String,
        allow: String,
        work: impl FnOnce(&mut Tab) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut cdp = Cdp::new(
            to_browser,
            from_browser,
            deadline,
            self.cancelled,
            "Browser",
        )?;
        cdp.allow = allow;
        let mut tab = Tab {
            cdp,
            url,
            world: None,
        };
        tab.cdp.attach_page()?;
        // Requests elsewhere fail at once (the proxy is the last guard,
        // and on some systems makes them wait), dialogs are dismissed
        // (see `Cdp`).
        tab.cdp.call(
            "Fetch.enable",
            json!({ "patterns": [{ "urlPattern": "*" }] }),
        )?;
        tab.cdp.call("Page.enable", json!({}))?;
        tab.cdp.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": self.size.0,
                "height": self.size.1,
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
        )?;
        work(&mut tab)
    }

    /// Run `[preview] html_renderer` and cut its image into pages.
    fn custom(&self, words: &[String], path: &Path, dir: &Path) -> io::Result<usize> {
        let out = dir.join("full.png");
        let _ = fs::remove_file(&out);
        let url = document::file_url(&absolute(path));
        let (program, args) =
            custom_args(words, path, &url, &out, self.size).map_err(io::Error::other)?;
        let mut cmd = Command::new(&program);
        cmd.args(args);
        document::run_with(cmd, self.timeout, &program, self.cancelled, Some(dir))?;
        let img = image::open(&out)
            .map_err(|e| io::Error::other(format!("{program}: no image at {{out}} ({e})")))?;
        let pages = split_pages(&img, self.size);
        for (i, page) in pages.iter().enumerate() {
            page.save(dir.join(page_name(i)))
                .map_err(io::Error::other)?;
        }
        let _ = fs::remove_file(&out);
        Ok(pages.len())
    }
}

/// Make the fresh profile `profile` only its owner may enter, with the
/// settings the command line cannot give.
fn prepare_profile(profile: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(profile, fs::Permissions::from_mode(0o700))?;
    };
    write_preferences(profile)
}

/// Hides the controls of a bespoke Marp deck (and its progress bar).
const HIDE_MARP_CONTROLS: &str = "(() => { const s = document.createElement('style'); \
     s.textContent = '.bespoke-marp-osc, .bespoke-progress-parent { display: none !important } \
     .bespoke-marp-parent { top: 0 !important }'; \
     (document.head || document.documentElement).appendChild(s); })()";

/// Turns scroll snapping and smooth scrolling off: the page goes where
/// kura scrolls it, at once.
const UNSNAP: &str = "(() => { const s = document.createElement('style'); \
     s.textContent = 'html, body { scroll-snap-type: none !important; scroll-behavior: auto !important }'; \
     (document.head || document.documentElement).appendChild(s); })()";

/// Asks the page what deck it is ([`deck_of`]).
const SURVEY: &str = "(() => { \
     const max = 500; \
     const sections = e => Array.from(e.children).filter(c => c.localName === 'section'); \
     const slides = document.querySelector('.reveal .slides'); \
     const reveal = slides ? sections(slides).slice(0, max).map(s => sections(s).length) : null; \
     const marp = document.querySelectorAll('svg[data-marpit-svg]').length; \
     const bespoke = !!(document.body && document.body.hasAttribute('data-bespoke-view')) \
       || !!document.querySelector('.bespoke-marp-parent'); \
     return { reveal, marp, bespoke }; })()";

/// Scrolls the page down to `y` at once.
fn scroll_script(y: u64) -> String {
    format!("window.scrollTo({{top: {y}, left: 0, behavior: 'instant'}})")
}

/// Scrolls to slide `page` of a bare Marp deck (its body scrolls, not the
/// window); false when there is no such slide.
fn marp_scroll(page: usize) -> String {
    format!(
        "(() => {{ const s = document.querySelectorAll('svg[data-marpit-svg]')[{page}]; \
         if (!s) return false; s.scrollIntoView({{block: 'start', behavior: 'instant'}}); return true; }})()"
    )
}

/// Longest real time a step (a scroll, a slide) waits for the page's
/// virtual time to pass: a request that never ends cannot hold the rest.
const STEP_REAL_TIME: Duration = Duration::from_secs(2);

/// The page of a browser run by [`Drawer::session`].
struct Tab<'a> {
    cdp: Cdp<'a>,
    /// The page's URL on kura's server.
    url: String,
    /// kura's own world in the page ([`Tab::open`]): its scripts run
    /// there, where the page's scripts cannot change what they call.
    world: Option<i64>,
}

impl Tab<'_> {
    /// Load the page (`suffix` after its URL: a query, a fragment) and let
    /// [`VIRTUAL_TIME_MS`] of its time pass.
    fn open(&mut self, suffix: &str) -> io::Result<()> {
        // The page's time starts with the loading.
        self.cdp
            .call("Emulation.setVirtualTimePolicy", json!({"policy": "pause"}))?;
        let url = format!("{}{suffix}", self.url);
        let nav = self.cdp.call("Page.navigate", json!({ "url": url }))?;
        if let Some(e) = nav["errorText"].as_str() {
            return Err(io::Error::other(format!("Browser: {e}")));
        }
        self.settle(VIRTUAL_TIME_MS, None)?;
        let world = self.cdp.call(
            "Page.createIsolatedWorld",
            json!({ "frameId": nav["frameId"], "worldName": "kura" }),
        )?;
        self.world = Some(
            world["executionContextId"]
                .as_i64()
                .ok_or_else(|| io::Error::other("Browser: no world for kura"))?,
        );
        Ok(())
    }

    /// The value of `expression` run in kura's world of the page.
    fn eval(&mut self, expression: &str) -> io::Result<serde_json::Value> {
        self.cdp.evaluate(expression, self.world)
    }

    /// Let `ms` of the page's (virtual) time pass (sooner than that while
    /// nothing is loading; not waiting longer than `real` when given),
    /// then let it run on: a page whose time is paused answers no more
    /// scripts.
    fn settle(&mut self, ms: u32, real: Option<Duration>) -> io::Result<()> {
        // Not the end of a time an earlier wait gave up on.
        self.cdp.forget("Emulation.virtualTimeBudgetExpired");
        self.cdp.call(
            "Emulation.setVirtualTimePolicy",
            json!({"policy": "pauseIfNetworkFetchesPending", "budget": ms}),
        )?;
        let until = real.map_or(self.cdp.deadline, |r| Instant::now() + r);
        self.cdp
            .wait_event_until("Emulation.virtualTimeBudgetExpired", until)?;
        self.cdp.call(
            "Emulation.setVirtualTimePolicy",
            json!({"policy": "advance"}),
        )?;
        Ok(())
    }

    /// The height of the page's content, in pixels (by the browser, not by
    /// the page's scripts).
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a finite height above 0: `as` saturates"
    )]
    fn content_height(&mut self) -> io::Result<u64> {
        let m = self.cdp.call("Page.getLayoutMetrics", json!({}))?;
        let size = if m["cssContentSize"].is_object() {
            &m["cssContentSize"]
        } else {
            &m["contentSize"]
        };
        let h = size["height"].as_f64().unwrap_or(0.0);
        Ok(if h.is_finite() && h > 0.0 {
            h.ceil() as u64
        } else {
            0
        })
    }

    /// Where the window is scrolled to (by the browser, not by the page's
    /// scripts).
    fn scrolled(&mut self) -> io::Result<f64> {
        let m = self.cdp.call("Page.getLayoutMetrics", json!({}))?;
        let viewport = if m["cssVisualViewport"].is_object() {
            &m["cssVisualViewport"]
        } else {
            &m["visualViewport"]
        };
        Ok(viewport["pageY"].as_f64().unwrap_or(0.0))
    }

    /// What the window shows, as a PNG.
    fn capture(&mut self) -> io::Result<Vec<u8>> {
        let shot = self
            .cdp
            .call("Page.captureScreenshot", json!({"format": "png"}))?;
        shot["data"]
            .as_str()
            .and_then(crate::cdp::base64_decode)
            .ok_or_else(|| io::Error::other("The browser made no image"))
    }

    /// The screen from `want` down, `view` pixels tall: scrolled there
    /// and drawn, without the rows the screen before showed (at the end
    /// of the page). None when the page does not go down that far.
    fn screen(&mut self, want: u64, view: u32) -> io::Result<Option<Vec<u8>>> {
        self.eval(&scroll_script(want))?;
        self.settle(STEP_TIME_MS, Some(STEP_REAL_TIME))?;
        // Read again: the page may have moved it.
        let got = self.scrolled()?;
        let Some(rows) = overlap(want, got, view) else {
            return Ok(None);
        };
        let png = self.capture()?;
        if rows == 0 {
            return Ok(Some(png));
        }
        // Cutting a large image takes time too.
        if Instant::now() >= self.cdp.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Browser took too long",
            ));
        }
        let img = image::load_from_memory(&png).map_err(io::Error::other)?;
        if rows >= img.height() {
            return Ok(None);
        }
        let rest = img.crop_imm(0, rows, img.width(), img.height() - rows);
        let mut out = Vec::new();
        rest.write_to(&mut io::Cursor::new(&mut out), image::ImageFormat::Png)
            .map_err(io::Error::other)?;
        Ok(Some(out))
    }
}

/// Most of the browser's stderr kept; the rest is read and dropped (a
/// full pipe would stop the browser).
const STDERR_KEPT: u64 = 64 << 10;

/// Longest line of the browser's stderr shown, in characters.
const STDERR_LINE: usize = 200;

/// The first line of the browser's stderr worth showing: not blank,
/// control and direction characters made `?`, cut at [`STDERR_LINE`].
pub fn stderr_line(said: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(said);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = crate::archive::shown(line);
    if line.chars().count() <= STDERR_LINE {
        return Some(line);
    }
    let mut cut: String = line.chars().take(STDERR_LINE).collect();
    cut.push('…');
    Some(cut)
}

/// `e` with the browser's own word for it when the browser ended (it
/// failed to start, or crashed).
fn with_stderr(e: io::Error, said: &[u8]) -> io::Error {
    let ended = matches!(
        e.kind(),
        io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
    );
    match stderr_line(said) {
        Some(line) if ended => io::Error::new(e.kind(), format!("Browser: {line}")),
        _ => e,
    }
}

/// Read `pipe` to its end on a thread of its own, keeping the first
/// [`STDERR_KEPT`] bytes (sent when it ends).
fn drain(pipe: impl Read + Send + 'static) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("browser-stderr".into())
        .spawn(move || {
            let mut pipe = pipe;
            let mut kept = Vec::new();
            let _ = (&mut pipe).take(STDERR_KEPT).read_to_end(&mut kept);
            let _ = io::copy(&mut pipe, &mut io::sink());
            let _ = tx.send(kept);
        });
    let _ = spawned;
    rx
}

/// A browser started by [`launch`]: killed with its process group when
/// stopped or dropped.
struct Running {
    child: std::process::Child,
    pgid: i32,
    _registered: Option<crate::cleanup::Registered>,
    /// What it writes to stderr ([`drain`]).
    stderr: Option<std::sync::mpsc::Receiver<Vec<u8>>>,
    stopped: bool,
}

impl Running {
    /// Kill it with everything it started, and give what it wrote to
    /// stderr (not waiting long for a helper that may still hold it).
    /// Kill it and give what it wrote to stderr, waiting for that until
    /// `deadline` at most (and 2 seconds: a helper may still hold it).
    fn stop(&mut self, deadline: Instant) -> Vec<u8> {
        self.kill();
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_secs(2));
        self.stderr
            .take()
            .and_then(|rx| rx.recv_timeout(wait).ok())
            .unwrap_or_default()
    }

    fn kill(&mut self) {
        if !std::mem::replace(&mut self.stopped, true) {
            crate::cleanup::kill_group(self.pgid);
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Start `program` with `args` in a process group of its own, registered
/// as working in `profile` ([`crate::cleanup`]), its fd 3 reading what
/// kura writes to the returned writer and its fd 4 writing what kura
/// reads from the returned reader (`--remote-debugging-pipe`). kura's
/// ends close on exec: no other program kura runs gets them. (On Linux
/// they are made so; on macOS, which has no `pipe2`, the flag is set just
/// after: a program another thread of kura starts in that moment could
/// get them, as it could any descriptor made so.)
#[cfg(unix)]
fn launch(
    program: &Path,
    args: &[OsString],
    profile: &Path,
) -> io::Result<(Running, io::PipeWriter, io::PipeReader)> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let (commands_in, commands) = io::pipe()?;
    let (replies, replies_out) = io::pipe()?;
    let (read, write) = (commands_in.as_raw_fd(), replies_out.as_raw_fd());
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .process_group(0);
    // SAFETY: `hand_pipes` makes only async-signal-safe calls (fcntl,
    // dup2) on descriptors that stay open until the spawn returns.
    unsafe { cmd.pre_exec(move || hand_pipes(read, write)) };
    let mut child = cmd
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("Browser: {e}")))?;
    let stderr = child.stderr.take().map(drain);
    // The browser's ends: kura keeps none (the pipes end with it).
    drop((commands_in, replies_out));
    let pgid = i32::try_from(child.id()).unwrap_or(0);
    let registered = crate::cleanup::register(pgid, profile);
    let cancelled = registered.is_none();
    let running = Running {
        child,
        pgid,
        _registered: registered,
        stderr,
        stopped: false,
    };
    if cancelled {
        // kura is ending: killed already.
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Browser: cancelled",
        ));
    }
    Ok((running, commands, replies))
}

#[cfg(not(unix))]
fn launch(
    _program: &Path,
    _args: &[OsString],
    _profile: &Path,
) -> io::Result<(Running, io::PipeWriter, io::PipeReader)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Drawing HTML needs a Unix system",
    ))
}

/// In the browser's process, before it runs: `read` becomes fd 3 and
/// `write` fd 4, both kept on exec. Each is copied above fd 9 first (the
/// copies close on exec), as either may be fd 3 or 4 itself.
#[cfg(unix)]
fn hand_pipes(read: i32, write: i32) -> io::Result<()> {
    let high = |fd: i32| {
        // SAFETY: fcntl(2) duplicating a descriptor that is open.
        let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10) };
        if copy < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(copy)
        }
    };
    let (read, write) = (high(read)?, high(write)?);
    for (from, to) in [(read, 3), (write, 4)] {
        // SAFETY: dup2(2) on open descriptors; the copy is kept on exec.
        if unsafe { libc::dup2(from, to) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// The profile's preferences: WebRTC may send UDP only through the proxy
/// (Chrome 158 ignores `--force-webrtc-ip-handling-policy`: a page's STUN
/// requests reached the local network without this).
pub fn write_preferences(profile: &Path) -> io::Result<()> {
    let default = profile.join("Default");
    fs::create_dir_all(&default)?;
    fs::write(
        default.join("Preferences"),
        r#"{"webrtc":{"ip_handling_policy":"disable_non_proxied_udp","multiple_routes_enabled":false,"nonproxied_udp_enabled":false}}"#,
    )
}

/// A proxy address that takes every connection and closes it at once
/// (a port bound but not listening is not refused on every system: macOS
/// lets the connection wait for seconds), held while this lives so that
/// no other process can take the port.
struct DeadProxy {
    addr: String,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl DeadProxy {
    fn start() -> io::Result<DeadProxy> {
        use std::sync::atomic::{AtomicBool, Ordering};
        // Closed on exec (Rust's sockets are): no program kura runs gets it.
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?.to_string();
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let stopped = std::sync::Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("dead-proxy".into())
            .spawn(move || {
                while !stopped.load(Ordering::Relaxed) {
                    match listener.accept() {
                        // Closed unread: the request fails.
                        Ok((conn, _)) => drop(conn),
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            })?;
        Ok(DeadProxy {
            addr,
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for DeadProxy {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn read_slides(dir: &Path) -> Vec<(usize, usize)> {
    fs::read_to_string(dir.join("slides.txt"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (h, v) = l.split_once(' ')?;
            Some((h.parse().ok()?, v.parse().ok()?))
        })
        .collect()
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Said under an HTML file copied out of an ssh host or an archive: the
/// files next to it are not there.
pub const COPIED_NOTE: Tr = Tr::new(
    "Drawn from a copy: CSS, scripts and images next to it are missing",
    "コピーから描いた: 隣にある CSS・スクリプト・画像は無いので見た目が崩れることがある",
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::tests::write_script;
    use std::sync::Arc;

    #[test]
    fn tells_html_files() {
        for name in ["a.html", "A.HTM", "x/y.Html", "a.xhtml"] {
            assert!(is_html(Path::new(name)), "{name}");
        }
        for name in ["a.txt", "html", ".html", "a.html~", "a.md", "a.shtml"] {
            assert!(!is_html(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn parses_page_sizes() {
        assert_eq!(parse_size("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_size(" 1280 X 720 "), Some((1280, 720)));
        assert_eq!(parse_size("1920"), None);
        assert_eq!(parse_size("99x1080"), None);
        assert_eq!(parse_size("1920x9000"), None);
        assert_eq!(parse_size("ax b"), None);
    }

    fn exe(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_script(path, "exit 0");
    }

    #[test]
    fn in_wsl_the_missing_browser_note_says_to_install_one_on_the_linux_side() {
        let wsl = missing_browser_text(true);
        let elsewhere = missing_browser_text(false);
        assert_ne!(wsl, elsewhere);
        // Both say the HTML is shown as text.
        assert!(wsl.en.contains("HTML is shown as text"), "{}", wsl.en);
        assert!(wsl.ja.contains("テキストで表示"), "{}", wsl.ja);
        // In WSL: install one inside WSL, on the Linux side (not Windows').
        assert!(wsl.en.contains("inside WSL (Linux side)"), "{}", wsl.en);
        assert!(wsl.ja.contains("WSL の中（Linux 側）"), "{}", wsl.ja);
        // Short enough that the advice is not cut off in a narrow status
        // line (80 columns, with the position on its right).
        assert!(wsl.en.chars().count() <= 64, "{}", wsl.en);
        // Elsewhere nothing about WSL.
        assert!(!elsewhere.en.contains("WSL") && !elsewhere.en.contains("Linux"));
        assert!(!elsewhere.ja.contains("WSL") && !elsewhere.ja.contains("Linux"));
    }

    #[cfg(unix)]
    #[test]
    fn finds_a_mac_app_then_path() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("Applications");
        let bin = dir.path().join("bin");
        let none = Places::default();
        assert_eq!(find_browser(&none), None);

        let places = Places {
            path_var: Some(bin.clone().into_os_string()),
            mac_app_dirs: vec![apps.clone()],
        };
        assert_eq!(find_browser(&places), None);

        let chromium = bin.join("chromium");
        exe(&chromium);
        assert_eq!(
            find_browser(&places),
            Some(Browser {
                program: chromium.clone(),
            })
        );
        // google-chrome comes before chromium on PATH.
        let chrome = bin.join("google-chrome");
        exe(&chrome);
        assert_eq!(find_browser(&places).unwrap().program, chrome);

        // An app wins; Edge alone is found too.
        let edge = apps.join("Microsoft Edge.app/Contents/MacOS/Microsoft Edge");
        exe(&edge);
        assert_eq!(find_browser(&places).unwrap().program, edge);
        let mac_chrome = apps.join("Google Chrome.app/Contents/MacOS/Google Chrome");
        exe(&mac_chrome);
        assert_eq!(find_browser(&places).unwrap().program, mac_chrome);

        // An app folder without the program is not a browser.
        let other = dir.path().join("Other");
        fs::create_dir_all(other.join("Chromium.app/Contents/MacOS")).unwrap();
        let only_other = Places {
            mac_app_dirs: vec![other],
            ..Places::default()
        };
        assert_eq!(find_browser(&only_other), None);
    }

    #[test]
    fn the_browser_runs_without_network_with_its_own_profile_and_a_pipe() {
        let args = browser_args(
            OsStr::new("/c/profile"),
            (1920, 1080),
            4321,
            "127.0.0.1:5678",
        );
        let args: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        for want in [
            "--headless=new",
            "--user-data-dir=/c/profile",
            "--remote-debugging-pipe",
            "--proxy-server=127.0.0.1:5678",
            "--disable-crash-reporter",
            "--proxy-bypass-list=<-loopback>;127.0.0.1:4321",
            "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--disable-background-networking",
            "--window-size=1920,1080",
        ] {
            assert!(args.iter().any(|a| a == want), "{want} missing: {args:?}");
        }
        // The page's URL (and its secret path) goes over the pipe.
        assert_eq!(args.last().unwrap(), "about:blank");
        for no in [
            "allow-file-access",
            "remote-debugging-port",
            "--screenshot",
            "http",
        ] {
            assert!(!args.iter().any(|a| a.contains(no)), "{no}: {args:?}");
        }
    }

    #[test]
    fn the_profile_keeps_webrtc_behind_the_proxy() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        fs::create_dir(&profile).unwrap();
        prepare_profile(&profile).unwrap();
        let prefs = fs::read_to_string(profile.join("Default/Preferences")).unwrap();
        let prefs: serde_json::Value = serde_json::from_str(&prefs).unwrap();
        assert_eq!(
            prefs["webrtc"]["ip_handling_policy"],
            "disable_non_proxied_udp"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&profile).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    /// The proxy closes every connection at once (a port bound but not
    /// listening made macOS wait for seconds), and keeps its port.
    #[test]
    fn the_proxy_closes_connections_at_once() {
        use std::io::Write;
        let proxy = DeadProxy::start().unwrap();
        let start = Instant::now();
        let mut conn = std::net::TcpStream::connect(&proxy.addr).unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = conn.write_all(b"GET http://example.com/ HTTP/1.1\r\n\r\n");
        let mut buf = [0u8; 16];
        // Closed: nothing comes back.
        assert!(matches!(conn.read(&mut buf), Ok(0) | Err(_)));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
        // Nobody else can listen there meanwhile.
        assert!(std::net::TcpListener::bind(&proxy.addr).is_err());
        let addr = proxy.addr.clone();
        drop(proxy);
        let start = Instant::now();
        let refused =
            std::net::TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_secs(1));
        // Gone with it (refused, or not answered).
        assert!(refused.is_err() || start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn custom_renderers_get_the_placeholders() {
        let words: Vec<String> = ["shot", "--size={width}x{height}", "-o", "{out}", "{url}"]
            .map(String::from)
            .to_vec();
        let (program, args) = custom_args(
            &words,
            Path::new("/d/a b.html"),
            "file:///d/a%20b.html",
            Path::new("/c/full.png"),
            (1280, 720),
        )
        .unwrap();
        assert_eq!(program, "shot");
        assert_eq!(
            args,
            [
                "--size=1280x720",
                "-o",
                "/c/full.png",
                "file:///d/a%20b.html"
            ]
            .map(OsString::from)
        );
        // No {path} / {url}: the path goes at the end.
        let words: Vec<String> = ["shot", "{out}"].map(String::from).to_vec();
        let (_, args) = custom_args(
            &words,
            Path::new("/d/a.html"),
            "u",
            Path::new("/o.png"),
            (1, 1),
        )
        .unwrap();
        assert_eq!(args, ["/o.png", "/d/a.html"].map(OsString::from));
        // Without {out} nothing can be shown.
        let words: Vec<String> = ["shot", "{path}"].map(String::from).to_vec();
        let err = custom_args(&words, Path::new("/a"), "u", Path::new("/o"), (1, 1));
        assert!(err.unwrap_err().contains("{out}"));
    }

    #[test]
    fn tells_reveal_and_marp_decks_by_the_page_answer() {
        // reveal.js: a slide, a stack of two, a slide.
        assert_eq!(
            deck_of(&json!({"reveal": [0, 2, 0], "marp": 0, "bespoke": false})),
            Some(Deck::Reveal(vec![(0, 0), (1, 0), (1, 1), (2, 0)]))
        );
        assert_eq!(slide_fragment((1, 1)), "#/1/1/9999");
        // An empty `.reveal .slides` is no deck; Marp comes next.
        assert_eq!(
            deck_of(&json!({"reveal": [], "marp": 3, "bespoke": true})),
            Some(Deck::Marp(Marp::Bespoke, 3))
        );
        assert_eq!(
            deck_of(&json!({"reveal": null, "marp": 2, "bespoke": false})),
            Some(Deck::Marp(Marp::Bare, 2))
        );
        assert_eq!(
            deck_of(&json!({"reveal": null, "marp": 0, "bespoke": true})),
            None
        );
        // What a page says is kept in bounds.
        assert_eq!(deck_of(&json!("nonsense")), None);
        assert_eq!(
            deck_of(&json!({"reveal": ["x", -1, 1.5], "marp": 0})),
            Some(Deck::Reveal(vec![(0, 0), (1, 0), (2, 0)]))
        );
        let Some(Deck::Reveal(many)) = deck_of(&json!({"reveal": [1_000_000_000u64, 3]})) else {
            panic!("a deck");
        };
        assert_eq!(many.len(), MAX_PAGES);
        assert_eq!(
            deck_of(&json!({"marp": 1_000_000_000u64, "bespoke": "yes"})),
            Some(Deck::Marp(Marp::Bare, MAX_PAGES))
        );
        assert_eq!(marp_fragment(0), "?f=9999#1");
        assert_eq!(marp_fragment(11), "?f=9999#12");
    }

    #[test]
    fn tall_images_are_cut_into_pages() {
        let img = DynamicImage::new_rgb8(192, 108 * 2 + 50);
        let pages = split_pages(&img, (1920, 1080));
        let heights: Vec<u32> = pages.iter().map(image::DynamicImage::height).collect();
        assert_eq!(heights, [108, 108, 50]);
        assert!(pages.iter().all(|p| p.width() == 192));
        // A page and a few rows more stays one page.
        let img = DynamicImage::new_rgb8(192, 110);
        assert_eq!(split_pages(&img, (1920, 1080)).len(), 1);
        let img = DynamicImage::new_rgb8(10, 10_000);
        assert_eq!(split_pages(&img, (100, 1)).len(), MAX_PAGES);
    }

    #[test]
    fn long_pages_are_cut_into_screens() {
        assert_eq!(screen_count(0, 1080), (1, false));
        assert_eq!(screen_count(1080, 1080), (1, false));
        // 5% over: still one screen.
        assert_eq!(screen_count(1134, 1080), (1, false));
        assert_eq!(screen_count(1135, 1080), (2, false));
        assert_eq!(screen_count(2700, 1080), (3, false));
        assert_eq!(screen_count(1080 * 50, 1080), (50, false));
        assert_eq!(screen_count(1080 * 50 + 1, 1080), (MAX_SCREENS, true));
        assert_eq!(screen_count(u64::MAX, 1080), (MAX_SCREENS, true));
        assert_eq!(screen_count(10, 0), (10, false));
        // The last screen stops at the end of the page: the rows the one
        // before showed are cut off.
        assert_eq!(overlap(1080, 1080.0, 1080), Some(0));
        assert_eq!(overlap(2160, 1620.0, 1080), Some(540));
        assert_eq!(overlap(2160, 1619.6, 1080), Some(540));
        assert_eq!(overlap(2160, 2170.0, 1080), Some(0));
        // Moved on past it by the page itself: drawn from there.
        assert_eq!(overlap(1080, 1200.0, 1080), Some(0));
        // Not scrolled at all (its body scrolls, not the window).
        assert_eq!(overlap(1080, 0.0, 1080), None);
        assert_eq!(overlap(1080, f64::NAN, 1080), None);
    }

    fn renderer_for(program: &Path) -> Renderer {
        Renderer::Browser(Browser {
            program: program.to_path_buf(),
        })
    }

    /// The bytes as standard base64.
    fn base64(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for group in bytes.chunks(3) {
            let n = group
                .iter()
                .enumerate()
                .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
            for i in 0..=group.len() {
                out.push(DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char);
            }
            for _ in group.len()..3 {
                out.push('=');
            }
        }
        out
    }

    #[test]
    fn base64_round_trips() {
        for text in [&b""[..], b"a", b"ab", b"abc", b"abcd", &[0, 255, 128, 7, 9]] {
            assert_eq!(crate::cdp::base64_decode(&base64(text)).unwrap(), text);
        }
    }

    /// Run by the script of [`fake_browser`] as the browser: this test
    /// binary speaking the DevTools protocol on fd 3 / 4 like Chrome, as
    /// `KURA_FAKE_CDP` (a JSON file) says: `log` (what it was asked),
    /// `deck` (the page's answer to [`SURVEY`]), `height` (of the page),
    /// `shot_ms` (time each screenshot takes). Loading the page asks for
    /// it and for a picture on the web, and opens an `alert()`. Each
    /// screenshot is as large as the view; its rows are shaded by their
    /// place on the page (green = the row's y modulo 256).
    #[cfg(unix)]
    #[test]
    #[ignore = "the stand-in browser of fake_browser, not a test of its own"]
    fn fake_cdp_browser() {
        use std::io::Write;
        use std::os::fd::FromRawFd;
        let Some(spec) = std::env::var_os("KURA_FAKE_CDP") else {
            return;
        };
        // Descriptors it got from kura: 3 and 4, and no others.
        let mut notes = Vec::new();
        for fd in 3..256 {
            // SAFETY: F_GETFD only reads the descriptor's flags.
            let open = unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0;
            match (fd, open) {
                (3 | 4, false) => notes.push(format!("missing fd {fd}")),
                (3 | 4, true) => {}
                (_, true) => {
                    let target = fs::read_link(format!("/proc/self/fd/{fd}"))
                        .map(|t| t.display().to_string())
                        .unwrap_or_default();
                    notes.push(format!("leaked fd {fd} {target}"));
                }
                _ => {}
            }
        }
        let spec: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(spec).unwrap()).unwrap();
        let mut log = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(spec["log"].as_str().unwrap())
            .unwrap();
        for note in notes {
            writeln!(log, "{note}").unwrap();
        }
        // SAFETY: fd 3 and 4 are the pipes kura handed over, owned here.
        let (mut input, mut out) = unsafe { (fs::File::from_raw_fd(3), fs::File::from_raw_fd(4)) };
        let height = spec["height"].as_f64().unwrap_or(0.0);
        let (mut w, mut h, mut scroll) = (800u32, 600u32, 0f64);
        let number = |text: &str, after: &str| -> f64 {
            let rest = &text[text.find(after).unwrap() + after.len()..];
            let digits: String = rest
                .trim_start()
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse().unwrap()
        };
        let mut framer = crate::cdp::Framer::new(1 << 20);
        let mut chunk = [0u8; 4096];
        loop {
            let n = match input.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => n,
            };
            for msg in framer.push(&chunk[..n]).unwrap() {
                let msg: serde_json::Value = serde_json::from_slice(&msg).unwrap();
                let params = &msg["params"];
                let mut events: Vec<serde_json::Value> = Vec::new();
                let result = match msg["method"].as_str().unwrap() {
                    "Target.getTargets" => {
                        json!({"targetInfos": [{"type": "page", "targetId": "P"}]})
                    }
                    "Target.attachToTarget" => json!({"sessionId": "S"}),
                    "Emulation.setDeviceMetricsOverride" => {
                        w = params["width"].as_u64().unwrap() as u32;
                        h = params["height"].as_u64().unwrap() as u32;
                        writeln!(log, "view {w}x{h}").unwrap();
                        json!({})
                    }
                    "Emulation.setVirtualTimePolicy" => {
                        if params.get("budget").is_some() {
                            events.push(json!({"method": "Emulation.virtualTimeBudgetExpired"}));
                        }
                        json!({})
                    }
                    "Page.enable" => json!({}),
                    "Fetch.enable" => {
                        writeln!(log, "fetch on").unwrap();
                        json!({})
                    }
                    "Fetch.continueRequest" | "Fetch.failRequest" => {
                        let how = &msg["method"].as_str().unwrap()[6..];
                        writeln!(log, "{how} {}", params["requestId"].as_str().unwrap()).unwrap();
                        json!({})
                    }
                    "Page.handleJavaScriptDialog" => {
                        writeln!(log, "dialog dismissed").unwrap();
                        json!({})
                    }
                    "Page.navigate" => {
                        scroll = 0.0;
                        let url = params["url"].as_str().unwrap();
                        writeln!(log, "navigate {url}").unwrap();
                        for (id, url) in [("page", url), ("web", "https://example.com/a.png")] {
                            events.push(json!({"method": "Fetch.requestPaused", "params":
                                {"requestId": id, "request": {"url": url}}}));
                        }
                        events.push(json!({"method": "Page.javascriptDialogOpening",
                            "params": {"type": "alert", "message": "hi"}}));
                        json!({"frameId": "F"})
                    }
                    "Page.createIsolatedWorld" => {
                        assert_eq!(params["frameId"], "F");
                        json!({"executionContextId": 7})
                    }
                    "Page.getLayoutMetrics" => json!({
                        "cssContentSize": {"x": 0, "y": 0, "width": w, "height": height},
                        "cssVisualViewport": {"pageX": 0, "pageY": scroll},
                    }),
                    "Page.captureScreenshot" => {
                        let ms = spec["shot_ms"].as_u64().unwrap_or(0);
                        std::thread::sleep(Duration::from_millis(ms));
                        let img = image::RgbImage::from_fn(w, h, |_, y| {
                            image::Rgb([0, ((scroll as u32 + y) % 256) as u8, 0])
                        });
                        let mut png = Vec::new();
                        DynamicImage::ImageRgb8(img)
                            .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
                            .unwrap();
                        writeln!(log, "shot at {scroll}").unwrap();
                        json!({"data": base64(&png)})
                    }
                    "Runtime.evaluate" => {
                        let expr = params["expression"].as_str().unwrap();
                        if params["contextId"] != 7 {
                            writeln!(log, "outside the world: {expr}").unwrap();
                        }
                        let value = if expr.contains("scrollIntoView") {
                            let slide = number(expr, "')[");
                            writeln!(log, "slide {slide}").unwrap();
                            json!(true)
                        } else if expr == SURVEY {
                            spec["deck"].clone()
                        } else if expr.contains("scrollTo") {
                            let want = number(expr, "top:");
                            scroll = want.min((height - f64::from(h)).max(0.0));
                            serde_json::Value::Null
                        } else {
                            writeln!(log, "script").unwrap();
                            serde_json::Value::Null
                        };
                        json!({"result": {"value": value}})
                    }
                    other => panic!("unexpected {other}"),
                };
                // Events before the reply, as Chrome may send them.
                let mut reply = String::new();
                for event in events {
                    reply.push_str(&event.to_string());
                    reply.push('\0');
                }
                reply.push_str(&json!({"id": msg["id"], "result": result}).to_string());
                reply.push('\0');
                if out.write_all(reply.as_bytes()).is_err() {
                    return;
                }
            }
        }
    }

    /// A stand-in browser: a script logging its arguments to `dir/log`
    /// and running [`fake_cdp_browser`] with `deck` (null: a page) and a
    /// page `height` tall.
    #[cfg(unix)]
    fn fake_browser(dir: &Path, deck: serde_json::Value, height: u32) -> PathBuf {
        slow_fake_browser(dir, deck, height, 0)
    }

    /// [`fake_browser`] taking `shot_ms` for each screenshot.
    #[cfg(unix)]
    fn slow_fake_browser(
        dir: &Path,
        deck: serde_json::Value,
        height: u32,
        shot_ms: u64,
    ) -> PathBuf {
        noisy_fake_browser(dir, deck, height, shot_ms, "")
    }

    /// [`slow_fake_browser`] running the shell command `before` first.
    #[cfg(unix)]
    fn noisy_fake_browser(
        dir: &Path,
        deck: serde_json::Value,
        height: u32,
        shot_ms: u64,
        before: &str,
    ) -> PathBuf {
        let script = dir.join("chrome");
        let log = dir.join("log");
        let spec = dir.join("spec.json");
        fs::write(
            &spec,
            json!({"log": log, "deck": deck, "height": height, "shot_ms": shot_ms}).to_string(),
        )
        .unwrap();
        let exe = std::env::current_exe().unwrap();
        write_script(
            &script,
            &format!(
                r#"echo "args $*" >> '{log}'
{before}
KURA_FAKE_CDP='{spec}' exec '{exe}' --exact html::tests::fake_cdp_browser --ignored --nocapture --test-threads=1"#,
                log = log.display(),
                spec = spec.display(),
                exe = exe.display(),
            ),
        );
        script
    }

    #[cfg(unix)]
    fn drawer_for<'a>(renderer: &'a Renderer, cache: &'a Path, size: (u32, u32)) -> Drawer<'a> {
        Drawer {
            renderer,
            cache,
            size,
            timeout: HTML_TIMEOUT,
            cancelled: &|| false,
            denied: Arc::new(|_: &Path| false),
        }
    }

    #[cfg(unix)]
    fn log_of(dir: &Path) -> String {
        fs::read_to_string(dir.join("log")).unwrap()
    }

    #[cfg(unix)]
    fn the_key(cache: &Path) -> PathBuf {
        fs::read_dir(cache).unwrap().next().unwrap().unwrap().path()
    }

    #[cfg(unix)]
    #[test]
    fn draws_a_page_once_over_the_pipe_and_removes_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let browser = fake_browser(dir.path(), json!(null), 1080);
        let page = dir.path().join("my page.html");
        fs::write(&page, "<h1>hi</h1>").unwrap();
        let renderer = renderer_for(&browser);
        // What this test process got already and passes to every program
        // it runs (cargo's jobserver pipes), before kura made anything.
        let inherited: Vec<i32> = (3..256)
            .filter(|&fd| {
                // SAFETY: F_GETFD only reads the descriptor's flags.
                let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
                flags >= 0 && flags & libc::FD_CLOEXEC == 0
            })
            .collect();
        // The size `needs_render` looks for.
        let drawer = drawer_for(&renderer, &cache, DEFAULT_SIZE);
        let r = drawer.render(&page, 0).unwrap();
        assert_eq!(
            (r.pages, r.image.width(), r.image.height()),
            (1, 1920, 1080)
        );
        assert!(!drawer.cut(&page));
        assert!(drawer.render(&page, 1).is_err());
        // Drawn from the cache the second time.
        drawer.render(&page, 0).unwrap();
        let log = log_of(dir.path());
        assert_eq!(log.matches("args ").count(), 1, "{log}");
        // Its fds 3 and 4 are the pipes, and nothing else of kura's (the
        // server, the proxy's port) reached it.
        assert!(!log.contains("missing fd"), "{log}");
        for line in log.lines() {
            if let Some(rest) = line.strip_prefix("leaked fd ") {
                let fd: i32 = rest.split(' ').next().unwrap().parse().unwrap();
                assert!(inherited.contains(&fd), "{log}");
            }
        }
        assert!(log.contains("view 1920x1080"), "{log}");
        // Only kura's server is reached; the web fails at once; a dialog
        // is dismissed; kura's scripts run in its own world.
        assert!(log.contains("fetch on"), "{log}");
        assert!(log.contains("continueRequest page"), "{log}");
        assert!(log.contains("failRequest web"), "{log}");
        assert!(!log.contains("continueRequest web"), "{log}");
        assert!(log.contains("dialog dismissed"), "{log}");
        assert!(!log.contains("outside the world"), "{log}");
        // The command line has no URL; the server's secret path goes over
        // the pipe.
        let args = log.lines().find(|l| l.starts_with("args ")).unwrap();
        assert!(!args.contains("http://"), "{args}");
        assert!(args.contains("--remote-debugging-pipe"), "{args}");
        assert!(args.ends_with(" about:blank"), "{args}");
        let target = log
            .lines()
            .find_map(|l| l.strip_prefix("navigate "))
            .unwrap();
        let rest = target.strip_prefix("http://127.0.0.1:").unwrap();
        let token = rest.split('/').nth(1).unwrap();
        assert_eq!(token.len(), 32, "{target}");
        assert!(target.ends_with("/my%20page.html"), "{target}");
        let key = the_key(&cache);
        assert!(!key.join("profile").exists());
        assert!(!needs_render(
            &page,
            0,
            &cache,
            &document::Tools {
                browser: Some(Browser {
                    program: browser.clone(),
                }),
                ..document::Tools::default()
            }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_long_page_is_drawn_a_screen_at_a_time_in_one_run() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        // Two screens and a half.
        let browser = fake_browser(dir.path(), json!(null), 225);
        let page = dir.path().join("long.html");
        fs::write(&page, "<p>long</p>").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = drawer_for(&renderer, &cache, (160, 90));
        let first = drawer.render(&page, 0).unwrap();
        assert_eq!(first.pages, 3);
        // Each page starts where the one before ended: the last one,
        // scrolled to the end of the page, is cut to what is new.
        let rows: Vec<(u32, u8)> = (0..3)
            .map(|p| {
                let img = drawer.render(&page, p).unwrap().image.to_rgb8();
                (img.height(), img.get_pixel(5, 0)[1])
            })
            .collect();
        assert_eq!(rows, [(90, 0), (90, 90), (45, 180)]);
        let log = log_of(dir.path());
        assert_eq!(log.matches("args ").count(), 1, "one run: {log}");
        assert_eq!(log.matches("shot at").count(), 3, "{log}");
        assert!(log.contains("shot at 135"), "{log}");
        assert!(!drawer.cut(&page));
        let key = the_key(&cache);
        assert_eq!(
            fs::read_to_string(key.join("layout.txt")).unwrap(),
            "screens"
        );
        assert!(!fs::read_dir(&key).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".part.")));
    }

    #[cfg(unix)]
    #[test]
    fn a_very_long_page_stops_at_the_screen_limit() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let browser = fake_browser(dir.path(), json!(null), 100 * 120);
        let page = dir.path().join("endless.html");
        fs::write(&page, "x").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = drawer_for(&renderer, &cache, (100, 100));
        let r = drawer.render(&page, MAX_SCREENS - 1).unwrap();
        assert_eq!(r.pages, MAX_SCREENS);
        assert!(drawer.cut(&page));
        let cut = fs::read_to_string(the_key(&cache).join("cut.txt")).unwrap();
        assert_eq!(cut, format!("limit {MAX_SCREENS}"));
        assert!(drawer.render(&page, MAX_SCREENS).is_err());
        assert_eq!(log_of(dir.path()).matches("shot at").count(), MAX_SCREENS);
    }

    /// The screens drawn when the run's time is up are kept, and said to
    /// be cut short; the browser is stopped.
    #[cfg(unix)]
    #[test]
    fn a_slow_long_page_keeps_the_screens_drawn_in_time() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        // 45 screens of 120 ms: 5.4 seconds, cut at 4. A screen is drawn
        // once the browser has started: it may take nearly 4 seconds to
        // start (a loaded machine) and still draw one.
        let browser = slow_fake_browser(dir.path(), json!(null), 100 * 45, 120);
        let page = dir.path().join("slow.html");
        fs::write(&page, "x").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = Drawer {
            timeout: Duration::from_secs(4),
            ..drawer_for(&renderer, &cache, (100, 100))
        };
        let start = Instant::now();
        let r = drawer.render(&page, 0).unwrap();
        assert!(start.elapsed() < Duration::from_secs(9));
        assert!((1..45).contains(&r.pages), "{}", r.pages);
        assert!(drawer.cut(&page));
        let key = the_key(&cache);
        let pngs = fs::read_dir(&key)
            .unwrap()
            .filter(|e| {
                let name = e.as_ref().unwrap().file_name();
                let name = name.to_string_lossy();
                name.starts_with("page-") && name.ends_with(".png") && !name.contains(".part.")
            })
            .count();
        assert_eq!(pngs, r.pages);
        assert_eq!(
            fs::read_to_string(key.join("pages.txt")).unwrap(),
            r.pages.to_string()
        );
        assert!(!key.join("profile").exists());
        assert!(drawer.render(&page, r.pages).is_err());
        assert!(fs::read_to_string(key.join("cut.txt"))
            .unwrap()
            .starts_with("time"));
        // Kept a while, then drawn again when shown from the start.
        drawer.render(&page, 0).unwrap();
        assert_eq!(log_of(dir.path()).matches("args ").count(), 1);
        let old = std::time::SystemTime::now() - CUT_BY_TIME_KEPT * 2;
        fs::File::options()
            .write(true)
            .open(key.join("pages.txt"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        // Only the count of runs matters from here: the browser no
        // longer waits on each screen.
        let spec = dir.path().join("spec.json");
        let mut s: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&spec).unwrap()).unwrap();
        s["shot_ms"] = json!(0);
        fs::write(&spec, s.to_string()).unwrap();
        drawer.render(&page, 1).unwrap();
        assert_eq!(
            log_of(dir.path()).matches("args ").count(),
            1,
            "not from page 2"
        );
        drawer.render(&page, 0).unwrap();
        assert_eq!(log_of(dir.path()).matches("args ").count(), 2);
    }

    /// Stopped while drawing the screens of a page: no screen is left
    /// half done, nor said to be drawn.
    #[cfg(unix)]
    #[test]
    fn a_page_stopped_while_drawing_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let browser = slow_fake_browser(dir.path(), json!(null), 100 * 20, 300);
        let page = dir.path().join("slow.html");
        fs::write(&page, "x").unwrap();
        let renderer = renderer_for(&browser);
        let log = dir.path().join("log");
        let cancelled =
            || fs::read_to_string(&log).is_ok_and(|l| l.matches("shot at").count() >= 2);
        let drawer = Drawer {
            cancelled: &cancelled,
            ..drawer_for(&renderer, &cache, (100, 100))
        };
        let err = drawer.render(&page, 0).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted, "{err}");
        let left: Vec<String> = fs::read_dir(the_key(&cache))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn the_first_line_of_stderr_is_shown_harmless_and_short() {
        assert_eq!(stderr_line(b""), None);
        assert_eq!(stderr_line(b"\n  \n"), None);
        assert_eq!(
            stderr_line(b"\n  Missing X server\nmore\n").as_deref(),
            Some("Missing X server")
        );
        assert_eq!(
            stderr_line("\x1b[31mbad\x07 \u{202e}txt".as_bytes()).as_deref(),
            Some("?[31mbad? ?txt")
        );
        let long = stderr_line("é".repeat(500).as_bytes()).unwrap();
        assert_eq!(long.chars().count(), STDERR_LINE + 1);
        assert!(long.ends_with('…'));
        assert_eq!(stderr_line(&[0xff, b'a']).as_deref(), Some("\u{fffd}a"));
    }

    /// A browser that cannot start says why, as before the pipe.
    #[cfg(unix)]
    #[test]
    fn a_browser_failing_to_start_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let browser = dir.path().join("chrome");
        write_script(
            &browser,
            r"printf '\n\033[31mMissing X server or $DISPLAY\n[ERROR:ozone] more\n' >&2
exit 1",
        );
        let page = dir.path().join("a.html");
        fs::write(&page, "x").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = drawer_for(&renderer, &cache, (100, 100));
        let err = drawer.render(&page, 0).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Browser: ?[31mMissing X server or $DISPLAY",
            "{err}"
        );
        assert!(!the_key(&cache).join("profile").exists());
    }

    /// A browser writing much to stderr is not stopped by a full pipe.
    #[cfg(unix)]
    #[test]
    fn a_chatty_browser_still_draws() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let browser = noisy_fake_browser(
            dir.path(),
            json!(null),
            100,
            0,
            "head -c 1048576 /dev/zero | tr '\\0' x >&2",
        );
        let page = dir.path().join("a.html");
        fs::write(&page, "x").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = Drawer {
            timeout: Duration::from_secs(10),
            ..drawer_for(&renderer, &cache, (100, 100))
        };
        assert_eq!(drawer.render(&page, 0).unwrap().pages, 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_screen_is_not_drawn_as_another() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let browser = fake_browser(dir.path(), json!(null), 200);
        let page = dir.path().join("long.html");
        fs::write(&page, "x").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = drawer_for(&renderer, &cache, (100, 100));
        assert_eq!(drawer.render(&page, 0).unwrap().pages, 2);
        fs::remove_file(the_key(&cache).join("page-2.png")).unwrap();
        assert!(drawer.render(&page, 1).is_err());
        assert_eq!(log_of(dir.path()).matches("args ").count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_reveal_deck_has_a_page_per_slide() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        // A slide, and a stack of two.
        let browser = fake_browser(dir.path(), json!({"reveal": [0, 2], "marp": 0}), 720);
        let deck = dir.path().join("deck.html");
        fs::write(&deck, r#"<script src="reveal.js"></script>"#).unwrap();
        let renderer = renderer_for(&browser);
        let drawer = drawer_for(&renderer, &cache, (128, 72));
        assert_eq!(drawer.render(&deck, 2).unwrap().pages, 3);
        let log = log_of(dir.path());
        let navigated: Vec<&str> = log
            .lines()
            .filter_map(|l| l.strip_prefix("navigate "))
            .collect();
        assert_eq!(navigated.len(), 2, "{log}");
        assert!(navigated[0].ends_with("deck.html"), "{log}");
        assert!(navigated[1].ends_with("deck.html#/1/1/9999"), "{log}");
        assert!(log.contains("view 128x72"));
        assert_eq!(log.matches("args ").count(), 2, "{log}");
    }

    #[cfg(unix)]
    #[test]
    fn a_bespoke_marp_deck_has_a_page_per_slide_with_its_fragments() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let browser = fake_browser(dir.path(), json!({"marp": 2, "bespoke": true}), 72);
        let deck = dir.path().join("slides.html");
        fs::write(&deck, r"<style>div.marpit > svg {}</style>").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = drawer_for(&renderer, &cache, (128, 72));
        assert_eq!(drawer.render(&deck, 1).unwrap().pages, 2);
        let log = log_of(dir.path());
        let last = log
            .lines()
            .rev()
            .find_map(|l| l.strip_prefix("navigate "))
            .unwrap();
        assert!(last.ends_with("slides.html?f=9999#2"), "{log}");
        // The controls are hidden before it is drawn.
        let rest = &log[log.rfind("navigate ").unwrap()..];
        assert!(
            rest.find("script").unwrap() < rest.find("shot at").unwrap(),
            "{log}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_bare_marp_deck_is_scrolled_to_each_slide() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let browser = fake_browser(dir.path(), json!({"marp": 3, "bespoke": false}), 72);
        let deck = dir.path().join("bare.html");
        fs::write(&deck, r"<style>div.marpit > svg {}</style>").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = drawer_for(&renderer, &cache, (128, 72));
        assert_eq!(drawer.render(&deck, 2).unwrap().pages, 3);
        let log = log_of(dir.path());
        assert!(log.contains("slide 2"), "{log}");
        assert!(log.trim_end().ends_with("shot at 0"), "{log}");
    }

    #[cfg(unix)]
    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// Cancelling stops the browser and what it started.
    #[cfg(unix)]
    #[test]
    fn cancelling_kills_the_browser_and_its_helpers() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let pids = dir.path().join("pids");
        let browser = dir.path().join("chrome");
        write_script(
            &browser,
            &format!(
                "sleep 30 &\necho $! >> '{pids}'\necho $$ >> '{pids}'\nwait",
                pids = pids.display()
            ),
        );
        let page = dir.path().join("a.html");
        fs::write(&page, "x").unwrap();
        let renderer = renderer_for(&browser);
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let cancelled = move || flag.load(Ordering::Relaxed);
        let watcher = {
            let (pids, stop) = (pids.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                let start = std::time::Instant::now();
                while fs::read_to_string(&pids).map_or(0, |s| s.lines().count()) < 2 {
                    assert!(start.elapsed().as_secs() < 10, "the browser did not start");
                    std::thread::sleep(Duration::from_millis(10));
                }
                stop.store(true, Ordering::Relaxed);
            })
        };
        let drawer = Drawer {
            renderer: &renderer,
            cache: &cache,
            size: DEFAULT_SIZE,
            timeout: Duration::from_secs(20),
            cancelled: &cancelled,
            denied: Arc::new(|_: &Path| false),
        };
        let start = std::time::Instant::now();
        let err = drawer.render(&page, 0).unwrap_err();
        watcher.join().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted, "{err}");
        assert!(start.elapsed() < Duration::from_secs(10));
        let pids: Vec<i32> = fs::read_to_string(&pids)
            .unwrap()
            .lines()
            .map(|l| l.trim().parse().unwrap())
            .collect();
        // Killed processes are reaped by their parent or init: give them a moment.
        let start = std::time::Instant::now();
        while pids.iter().any(|&p| alive(p)) && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        for pid in pids {
            assert!(!alive(pid), "process {pid} is still running");
        }
        let key = fs::read_dir(&cache)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(!key.join("profile").exists(), "the profile is removed");
    }

    #[cfg(unix)]
    #[test]
    fn a_browser_that_hangs_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let browser = dir.path().join("chrome");
        write_script(&browser, "sleep 30");
        let page = dir.path().join("a.html");
        fs::write(&page, "x").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = Drawer {
            renderer: &renderer,
            cache: &cache,
            size: DEFAULT_SIZE,
            timeout: Duration::from_millis(300),
            cancelled: &|| false,
            denied: Arc::new(|_: &Path| false),
        };
        let err = drawer.render(&page, 0).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn a_custom_renderer_image_is_cut_into_pages() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let tall = dir.path().join("tall.png");
        DynamicImage::new_rgb8(160, 250).save(&tall).unwrap();
        let shot = dir.path().join("shot");
        write_script(&shot, &format!("cp '{}' \"$2\"", tall.display()));
        let page = dir.path().join("long.html");
        fs::write(&page, "x").unwrap();
        let renderer = Renderer::Custom(
            [shot.to_string_lossy().as_ref(), "{path}", "{out}"]
                .map(String::from)
                .to_vec(),
        );
        let drawer = Drawer {
            renderer: &renderer,
            cache: &cache,
            size: (160, 90),
            timeout: HTML_TIMEOUT,
            cancelled: &|| false,
            denied: Arc::new(|_: &Path| false),
        };
        let first = drawer.render(&page, 0).unwrap();
        assert_eq!((first.pages, first.image.height()), (3, 90));
        assert_eq!(drawer.render(&page, 2).unwrap().image.height(), 70);
    }

    /// A reveal.js deck drawn by the browser of this machine, a page per
    /// slide: `KURA_TEST_REVEAL=<reveal.js dist folder> cargo test --
    /// --ignored real_browser`.
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_draws_reveal_slides() {
        let (Some(browser), Some(dist)) = (detect(), std::env::var_os("KURA_TEST_REVEAL")) else {
            eprintln!("skipped: no browser or KURA_TEST_REVEAL");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        // In the deck's folder: the browser sees nothing outside it.
        let copied = std::process::Command::new("cp")
            .arg("-R")
            .arg(&dist)
            .arg(dir.path().join("dist"))
            .status()
            .unwrap();
        assert!(copied.success());
        let dist = "dist";
        let deck = dir.path().join("deck.html");
        fs::write(
            &deck,
            format!(
                r#"<link rel=stylesheet href="{dist}/reveal.css"><div class="reveal"><div class="slides">
<section style="background:rgb(255,0,0)" data-background-color="rgb(255,0,0)"><h1>One</h1></section>
<section><section data-background-color="rgb(0,255,0)">2a</section><section data-background-color="rgb(0,0,255)">2b<p class="fragment">f</p></section></section>
</div></div><script src="{dist}/reveal.js"></script><script>Reveal.initialize();</script>"#
            ),
        )
        .unwrap();
        let renderer = Renderer::Browser(browser);
        let drawer = Drawer {
            renderer: &renderer,
            cache: &cache,
            size: (800, 450),
            timeout: HTML_TIMEOUT,
            cancelled: &|| false,
            denied: Arc::new(|_: &Path| false),
        };
        let colours: Vec<[u8; 3]> = (0..3)
            .map(|page| {
                let r = drawer.render(&deck, page).unwrap();
                assert_eq!(r.pages, 3);
                r.image.to_rgb8().get_pixel(5, 5).0
            })
            .collect();
        assert_eq!(colours, [[255, 0, 0], [0, 255, 0], [0, 0, 255]]);
    }

    /// A drawer of the browser of this machine at `size`.
    fn real_drawer<'a>(renderer: &'a Renderer, cache: &'a Path, size: (u32, u32)) -> Drawer<'a> {
        Drawer {
            renderer,
            cache,
            size,
            timeout: HTML_TIMEOUT,
            cancelled: &|| false,
            denied: Arc::new(|_: &Path| false),
        }
    }

    /// A long page drawn by the browser of this machine is cut into
    /// screens: `100vh` stays a screen, what appears on scrolling is there,
    /// the last screen holds what is left. A page of 60 screens stops at
    /// [`MAX_SCREENS`]. `cargo test -- --ignored real_browser`.
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_cuts_a_long_page_into_screens() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let page = dir.path().join("long.html");
        fs::write(
            &page,
            r"<style>body{margin:0}.hero{height:100vh;background:rgb(255,0,0)}
.b{height:450px;background:rgb(0,255,0)}
.c{height:225px;background:rgb(0,0,255);opacity:0;transition:opacity .3s}.c.in{opacity:1}</style>
<div class=hero></div><div class=b></div><div class=c></div>
<script>new IntersectionObserver(es=>es.forEach(e=>{if(e.isIntersecting)e.target.classList.add('in')})).observe(document.querySelector('.c'))</script>",
        )
        .unwrap();
        let renderer = Renderer::Browser(browser);
        let drawer = real_drawer(&renderer, &cache, (800, 450));
        let start = Instant::now();
        let first = drawer.render(&page, 0).unwrap();
        eprintln!("3 screens of 800x450: {:?}", start.elapsed());
        assert_eq!(first.pages, 3);
        let img = first.image.to_rgb8();
        assert_eq!((img.width(), img.height()), (800, 450));
        assert_eq!(img.get_pixel(400, 0).0, [255, 0, 0]);
        assert_eq!(img.get_pixel(400, 449).0, [255, 0, 0], "100vh is a screen");
        let second = drawer.render(&page, 1).unwrap().image.to_rgb8();
        assert_eq!(second.get_pixel(400, 0).0, [0, 255, 0]);
        assert_eq!(second.get_pixel(400, 449).0, [0, 255, 0]);
        let last = drawer.render(&page, 2).unwrap().image.to_rgb8();
        assert_eq!(last.height(), 225);
        assert_eq!(
            last.get_pixel(400, 100).0,
            [0, 0, 255],
            "shown on scrolling"
        );
        assert!(!drawer.cut(&page));

        let endless = dir.path().join("endless.html");
        fs::write(
            &endless,
            "<style>body{margin:0;height:6480vh;background:linear-gradient(red,blue)}</style>",
        )
        .unwrap();
        let drawer = real_drawer(&renderer, &cache, (1920, 1080));
        let start = Instant::now();
        let r = drawer.render(&endless, 0).unwrap();
        eprintln!("{} screens of 1920x1080: {:?}", r.pages, start.elapsed());
        assert!(start.elapsed() < HTML_TIMEOUT);
        assert_eq!(r.pages, MAX_SCREENS);
        assert!(drawer.cut(&endless));
    }

    /// A Marp deck drawn by the browser of this machine, a page per slide:
    /// the bare template as marp-cli writes it, and a stand-in of the
    /// bespoke one (its DOM, `#n` and `?f=`; marp-cli is not here).
    /// `KURA_TEST_MARP=<a deck made by marp-cli>` draws that one too.
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_draws_marp_slides() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let slide = |colour: &str, inner: &str| {
            format!(
                r#"<svg data-marpit-svg="" viewBox="0 0 1280 720"><foreignObject width="1280" height="720"><section style="width:1280px;height:720px;margin:0;background:{colour}">{inner}</section></foreignObject></svg>"#
            )
        };
        let fragment = r#"<p data-marpit-fragment="1" style="margin:0;width:200px;height:200px;background:rgb(0,0,255)">f</p>"#;
        let slides = [
            slide("rgb(255,0,0)", ""),
            slide("rgb(0,255,0)", fragment),
            slide("rgb(255,0,255)", ""),
        ]
        .concat();
        // marp-cli's bare template (src/templates/bare/bare.scss).
        let bare = dir.path().join("bare.html");
        fs::write(
            &bare,
            format!(
                r#"<!DOCTYPE html><html><head><meta charset="UTF-8"><style media="screen">html,body{{background:#000;height:100%;margin:0;overflow:auto;scroll-snap-type:y mandatory}}body>svg{{display:block;height:100%;scroll-snap-align:center center;width:100%}}</style><style>div.marpit>svg>foreignObject>section{{display:block}}</style></head><body>{slides}</body></html>"#
            ),
        )
        .unwrap();
        // The bespoke template: its controls, `#n` (from 1) and `?f=n`
        // (fragments shown), as src/templates/bespoke/*.ts do.
        let bespoke = dir.path().join("bespoke.html");
        fs::write(
            &bespoke,
            format!(
                r#"<!DOCTYPE html><html><head><meta charset="UTF-8"><style>
html,body{{height:100%;margin:0}}body{{background:#000;overflow:hidden}}
.bespoke-marp-parent{{position:absolute;inset:0}}
.bespoke-marp-parent>.bespoke-marp-osc{{position:absolute;left:0;bottom:0;width:100%;height:60px;background:rgb(255,255,0);z-index:1}}
svg.bespoke-marp-slide{{position:absolute;top:0;left:0;width:100%;height:100%;opacity:0}}
svg.bespoke-marp-slide.bespoke-marp-active{{opacity:1}}
[data-bespoke-marp-fragment=inactive]{{visibility:hidden}}
div.marpit{{}}</style></head><body><div id=":$p"><div class="bespoke-marp-osc"></div>{slides}</div>
<script>
document.body.dataset.bespokeView = '';
const parent = document.getElementById(':$p');
parent.classList.add('bespoke-marp-parent');
const slides = [...parent.querySelectorAll(':scope > svg')];
slides.forEach(s => s.classList.add('bespoke-marp-slide'));
setTimeout(() => {{
  const n = (parseInt(location.hash.slice(1), 10) || 1) - 1;
  const f = parseInt(new URLSearchParams(location.search).get('f') || '0', 10);
  slides.forEach((s, i) => s.classList.toggle('bespoke-marp-active', i === n));
  [...slides[n].querySelectorAll('[data-marpit-fragment]')].forEach((e, i) =>
    e.setAttribute('data-bespoke-marp-fragment', i < f ? 'active' : 'inactive'));
}}, 0);
</script></body></html>"#
            ),
        )
        .unwrap();
        let renderer = Renderer::Browser(browser);
        let drawer = real_drawer(&renderer, &cache, (800, 450));
        for deck in [&bare, &bespoke] {
            let pixels: Vec<([u8; 3], [u8; 3], [u8; 3])> = (0..3)
                .map(|page| {
                    let r = drawer.render(deck, page).unwrap();
                    assert_eq!(r.pages, 3, "{}", deck.display());
                    let img = r.image.to_rgb8();
                    (
                        img.get_pixel(400, 225).0,
                        img.get_pixel(20, 20).0,
                        img.get_pixel(400, 440).0,
                    )
                })
                .collect();
            let name = deck.display();
            assert_eq!(pixels[0].0, [255, 0, 0], "{name}");
            assert_eq!(pixels[1].0, [0, 255, 0], "{name}");
            assert_eq!(pixels[1].1, [0, 0, 255], "{name}: the fragment is shown");
            assert_eq!(pixels[2].0, [255, 0, 255], "{name}");
            for (_, _, bottom) in &pixels {
                assert_ne!(*bottom, [255, 255, 0], "{name}: the controls are hidden");
            }
        }
        let layouts: Vec<String> = fs::read_dir(&cache)
            .unwrap()
            .map(|e| fs::read_to_string(e.unwrap().path().join("layout.txt")).unwrap())
            .collect();
        assert!(layouts.contains(&"marp-bare".to_string()), "{layouts:?}");
        assert!(layouts.contains(&"marp-bespoke".to_string()), "{layouts:?}");

        if let Some(deck) = std::env::var_os("KURA_TEST_MARP") {
            let copy = dir.path().join("real-marp.html");
            fs::copy(deck, &copy).unwrap();
            let r = drawer.render(&copy, 0).unwrap();
            assert!(r.pages >= 1);
            let last = drawer.render(&copy, r.pages - 1).unwrap();
            eprintln!("KURA_TEST_MARP: {} slides", last.pages);
        }
    }

    /// The browser of this machine opens no port for DevTools (they go
    /// over the pipe): none of its processes listens on TCP, and its
    /// profile has no `DevToolsActivePort`.
    #[cfg(unix)]
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_opens_no_devtools_port() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let page = dir.path().join("busy.html");
        fs::write(
            &page,
            "<p>busy</p><script>setTimeout(() => { while (true) {} }, 500)</script>",
        )
        .unwrap();
        let pids = || -> Vec<String> {
            let out = std::process::Command::new("pgrep")
                .args(["-f", &cache.to_string_lossy()])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .map(String::from)
                .collect()
        };
        let listening = |pid: &str| -> String {
            let out = std::process::Command::new("lsof")
                .args(["-nP", "-a", "-p", pid, "-iTCP", "-sTCP:LISTEN"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let drawing = {
            let (cache, page) = (cache.clone(), page.clone());
            std::thread::spawn(move || {
                let renderer = Renderer::Browser(browser);
                let drawer = real_drawer(&renderer, &cache, (400, 300));
                drawer.render(&page, 0).map(|_| ())
            })
        };
        let start = Instant::now();
        while pids().len() < 2 {
            assert!(start.elapsed() < Duration::from_secs(10), "no browser");
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_secs(2));
        // lsof sees listening sockets: kura's own server is one.
        let me = std::process::id().to_string();
        assert!(
            listening(&me).contains("127.0.0.1"),
            "lsof: {}",
            listening(&me)
        );
        let running = pids();
        assert!(running.len() >= 2, "{running:?}");
        for pid in &running {
            assert_eq!(listening(pid), "", "process {pid} listens");
        }
        let profiles: Vec<PathBuf> = fs::read_dir(&cache)
            .unwrap()
            .map(|e| e.unwrap().path().join("profile"))
            .filter(|p| p.is_dir())
            .collect();
        assert_eq!(profiles.len(), 1);
        assert!(!profiles[0].join("DevToolsActivePort").exists());
        crate::cleanup::kill_under(&cache);
        assert!(drawing.join().unwrap().is_err());
        std::thread::sleep(Duration::from_millis(300));
        assert!(pids().is_empty(), "a browser process is left");
    }

    /// A long page asking for pictures on the web is drawn whole and soon:
    /// those requests fail at once instead of waiting on the proxy.
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_does_not_wait_for_the_web() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let page = dir.path().join("web.html");
        let screens: String = (0..10)
            .map(|i| {
                format!(
                    r#"<div style="height:450px;background:rgb({},0,0)"><img loading="lazy" src="http://example.com/{i}.png" width="10" height="10"><img src="https://203.0.113.9/{i}.png" width="10" height="10"></div>"#,
                    i * 20
                )
            })
            .collect();
        fs::write(&page, format!("<body style=margin:0>{screens}</body>")).unwrap();
        let renderer = Renderer::Browser(browser);
        let drawer = real_drawer(&renderer, &cache, (800, 450));
        let start = Instant::now();
        let r = drawer.render(&page, 0).unwrap();
        eprintln!("10 screens asking the web: {:?}", start.elapsed());
        assert_eq!(r.pages, 10);
        assert!(!drawer.cut(&page));
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "{:?}",
            start.elapsed()
        );
        let last = drawer.render(&page, 9).unwrap().image.to_rgb8();
        assert_eq!(last.get_pixel(400, 300).0, [180, 0, 0]);
    }

    /// A page that changes what scripts call (`scrollTo`, `scrollY`),
    /// opens an `alert()` and has no `<head>` is still drawn a screen at a
    /// time, soon: kura's scripts run in a world of their own.
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_is_not_fooled_by_the_page() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let page = dir.path().join("trap.html");
        let bands: String = [[255, 0, 0], [0, 255, 0], [0, 0, 255]]
            .iter()
            .map(|[r, g, b]| {
                format!(r#"<div style="height:450px;background:rgb({r},{g},{b})"></div>"#)
            })
            .collect();
        fs::write(
            &page,
            format!(
                r#"<body style="margin:0">{bands}<script>
window.scrollTo = () => {{}};
Object.defineProperty(window, 'scrollY', {{ get: () => 99999 }});
window.Promise = function () {{}};
document.head && document.head.remove();
alert('hi');
</script></body>"#
            ),
        )
        .unwrap();
        let renderer = Renderer::Browser(browser);
        let drawer = real_drawer(&renderer, &cache, (800, 450));
        let start = Instant::now();
        let r = drawer.render(&page, 0).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(8),
            "{:?}",
            start.elapsed()
        );
        assert_eq!(r.pages, 3);
        let colours: Vec<[u8; 3]> = (0..3)
            .map(|p| {
                drawer
                    .render(&page, p)
                    .unwrap()
                    .image
                    .to_rgb8()
                    .get_pixel(400, 200)
                    .0
            })
            .collect();
        assert_eq!(colours, [[255, 0, 0], [0, 255, 0], [0, 0, 255]]);
    }

    /// The largest screen (`html_size` 8192x8192) of a page that does not
    /// compress well is drawn within the time.
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_draws_the_largest_screen() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let page = dir.path().join("noise.html");
        fs::write(
            &page,
            r#"<body style="margin:0"><canvas id=c width=8192 height=8192></canvas><script>
const c = document.getElementById('c').getContext('2d');
const img = c.createImageData(8192, 8192);
let x = 1;
for (let i = 0; i < img.data.length; i++) { x = (x * 1103515245 + 12345) >>> 0; img.data[i] = i % 4 == 3 ? 255 : x >>> 24; }
c.putImageData(img, 0, 0);
</script></body>"#,
        )
        .unwrap();
        let renderer = Renderer::Browser(browser);
        let drawer = real_drawer(&renderer, &cache, (SIZE_MAX, SIZE_MAX));
        let start = Instant::now();
        let r = drawer.render(&page, 0).unwrap();
        eprintln!("8192x8192 of noise: {:?}", start.elapsed());
        assert_eq!((r.image.width(), r.image.height()), (8192, 8192));
        assert!(start.elapsed() < HTML_TIMEOUT + Duration::from_secs(1));
    }

    /// The browser of this machine sees the page's folder only: files
    /// elsewhere (`file://`, `..`, a link out) and files the guard denies
    /// are not drawn. `cargo test -- --ignored real_browser`.
    #[cfg(unix)]
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_sees_only_the_page_folder() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let root = dir.path().join("deck");
        fs::create_dir(&root).unwrap();
        let red = |p: &Path| {
            image::RgbImage::from_pixel(100, 100, image::Rgb([255, 0, 0]))
                .save(p)
                .unwrap();
        };
        red(&dir.path().join("outside.png"));
        red(&root.join("secret.png"));
        red(&root.join(".hidden.png"));
        image::RgbImage::from_pixel(100, 100, image::Rgb([0, 255, 0]))
            .save(root.join("ok.png"))
            .unwrap();
        fs::write(
            dir.path().join("outside.html"),
            "<body style=background:red>",
        )
        .unwrap();
        std::os::unix::fs::symlink(dir.path().join("outside.png"), root.join("link.png")).unwrap();
        let outside = document::file_url(&dir.path().join("outside.png"));
        let outside_html = document::file_url(&dir.path().join("outside.html"));
        let at = |x: u32, src: &str| {
            format!(
                r#"<img src="{src}" style="position:absolute;left:{x}px;top:0;width:100px;height:100px">"#
            )
        };
        let page = root.join("page.html");
        fs::write(
            &page,
            format!(
                r#"<body style="margin:0;background:#fff">{}{}{}{}{}{}<iframe src="{outside_html}" style="position:absolute;left:500px;top:0;width:100px;height:100px;border:0"></iframe></body>"#,
                at(0, "ok.png"),
                at(100, &outside),
                at(200, "../outside.png"),
                at(300, "link.png"),
                at(400, "secret.png"),
                at(600, ".hidden.png"),
            ),
        )
        .unwrap();
        let renderer = Renderer::Browser(browser);
        let drawer = Drawer {
            renderer: &renderer,
            cache: &cache,
            size: (800, 450),
            timeout: HTML_TIMEOUT,
            cancelled: &|| false,
            denied: Arc::new(|p: &Path| p.ends_with("secret.png")),
        };
        let img = drawer.render(&page, 0).unwrap().image.to_rgb8();
        assert_eq!(img.get_pixel(50, 50).0, [0, 255, 0], "the folder is served");
        for x in [150, 250, 350, 450, 550, 650] {
            assert_ne!(img.get_pixel(x, 50).0, [255, 0, 0], "leaked at x = {x}");
        }
    }

    /// A page's WebRTC sends no UDP (STUN) to the machine or the local
    /// network.
    #[cfg(unix)]
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_sends_no_webrtc_udp() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let listener = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let page = dir.path().join("rtc.html");
        fs::write(
            &page,
            format!(
                r#"<script>
const pc = new RTCPeerConnection({{iceServers: [{{urls: "stun:127.0.0.1:{port}"}}]}});
pc.createDataChannel("x");
pc.createOffer().then(o => pc.setLocalDescription(o));
</script>"#
            ),
        )
        .unwrap();
        let renderer = Renderer::Browser(browser);
        let drawer = Drawer {
            renderer: &renderer,
            cache: &cache,
            size: (400, 300),
            timeout: HTML_TIMEOUT,
            cancelled: &|| false,
            denied: Arc::new(|_: &Path| false),
        };
        drawer.render(&page, 0).unwrap();
        let mut buf = [0u8; 2048];
        assert!(listener.recv_from(&mut buf).is_err(), "a STUN request came");
    }

    /// A page that never ends its script: the browser is gone as soon as
    /// kura stops it (the preview being dropped as kura exits).
    #[cfg(unix)]
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_is_killed_when_kura_stops() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let page = dir.path().join("busy.html");
        fs::write(&page, "<script>while (true) {}</script>").unwrap();
        let running = || {
            std::process::Command::new("pgrep")
                .args(["-f", &cache.to_string_lossy()])
                .output()
                .is_ok_and(|o| !o.stdout.is_empty())
        };
        let start = std::time::Instant::now();
        let drawing = {
            let (cache, page) = (cache.clone(), page.clone());
            std::thread::spawn(move || {
                let renderer = Renderer::Browser(browser);
                let drawer = Drawer {
                    renderer: &renderer,
                    cache: &cache,
                    size: (400, 300),
                    timeout: HTML_TIMEOUT,
                    cancelled: &|| false,
                    denied: Arc::new(|_: &Path| false),
                };
                drawer.render(&page, 0).map(|_| ())
            })
        };
        while !running() {
            assert!(start.elapsed() < std::time::Duration::from_secs(10));
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        crate::cleanup::kill_under(&cache);
        let stopped = std::time::Instant::now();
        assert!(drawing.join().unwrap().is_err());
        assert!(stopped.elapsed() < std::time::Duration::from_secs(3));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!running(), "a browser process is left");
    }

    /// Draws with the Chrome / Chromium / Edge of this machine; run with
    /// `cargo test -- --ignored real_browser`.
    #[test]
    #[ignore = "needs Chrome, Chromium or Edge on this machine"]
    fn real_browser_draws_a_page_without_the_network() {
        let Some(browser) = detect() else {
            eprintln!("skipped: no browser");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        fs::write(
            dir.path().join("style.css"),
            "body{background:rgb(255,0,0)}",
        )
        .unwrap();
        let page = dir.path().join("page.html");
        fs::write(
            &page,
            r"<link rel=stylesheet href=style.css><body><p id=r>wait</p><script>
fetch('https://example.com',{mode:'no-cors'}).then(()=>{document.body.style.background='rgb(0,0,255)'},()=>{});
</script></body>",
        )
        .unwrap();
        let renderer = Renderer::Browser(browser);
        let drawer = Drawer {
            renderer: &renderer,
            cache: &cache,
            size: (800, 450),
            timeout: HTML_TIMEOUT,
            cancelled: &|| false,
            denied: Arc::new(|_: &Path| false),
        };
        let r = drawer.render(&page, 0).unwrap();
        assert_eq!((r.image.width(), r.image.height()), (800, 450));
        // Red from the CSS next to it; blue would mean the request went out.
        let px = r.image.to_rgb8().get_pixel(400, 400).0;
        assert_eq!(px, [255, 0, 0]);
    }
}
