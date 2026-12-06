//! HTML previews (#211): an HTML file drawn as images by the Chrome,
//! Chromium or Edge already on the machine (kura ships no browser), shown
//! and marked up with the red pen like a PDF page ([`crate::document`]).
//!
//! - **Finding a browser** ([`find_browser`]): on macOS the apps in
//!   `/Applications` and `~/Applications` (Google Chrome, Chromium,
//!   Microsoft Edge), then on every system `google-chrome`, `chromium`,
//!   `chromium-browser`, `microsoft-edge`, … on `PATH` (in WSL, a browser
//!   on the Linux side). [`Places::windows_program_dirs`] can find Edge or
//!   Chrome of Windows from WSL, run with Windows paths (`wslpath -w`),
//!   but [`detect`] does not use it yet (untried).
//! - **Drawing** ([`browser_args`]): `--headless=new --screenshot` at
//!   `[preview] html_size` (1920x1080 by default), with a fresh profile
//!   (`--user-data-dir`, only its owner may enter, removed afterwards) and
//!   **no network**: every request goes to a proxy address that refuses
//!   connections (a port kura holds bound, [`dead_proxy`]; loopback
//!   included), host names do not resolve, and WebRTC sends UDP only
//!   through the proxy (a preference of the profile, [`write_preferences`]:
//!   the command-line flag alone does not do it). The page is opened from
//!   kura's own server ([`crate::html_serve`], the one address the proxy
//!   lets through), which hands out only the page's folder, under a
//!   random path the browser learns from a launch page in the profile
//!   (never on the command line); over http a page cannot load `file://`
//!   at all. Scripts run, as slide frameworks need them.
//! - **Pages**: one page, what the window shows first. A reveal.js deck
//!   (told by its DOM after the scripts ran, [`reveal_slides`]) has a page
//!   per slide, drawn at `#/h/v` with every fragment shown. A long page is
//!   not cut into pages yet (that needs the DevTools protocol).
//! - **`[preview] html_renderer`** replaces the browser with a command
//!   writing a PNG at `{out}`; an image taller than the page size is cut
//!   into pages of that height ([`split_pages`]).
//! - **Limits**: each run of the browser may take [`HTML_TIMEOUT`]; it runs
//!   in a process group of its own, killed with everything it started when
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
    sync::OnceLock,
    time::Duration,
};

use image::DynamicImage;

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

/// Virtual time the browser lets pass (timers, animations, a slide
/// framework setting itself up) before it draws. Virtual: it does not
/// take as long.
const VIRTUAL_TIME_MS: u32 = 3000;

/// Fragment index past any slide's last: reveal.js shows them all.
const ALL_FRAGMENTS: u32 = 9999;

/// Largest part of the file read to tell whether it may be a slide deck.
const SNIFF_BYTES: u64 = 4 << 20;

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
    /// A Windows program run from WSL: paths are given as Windows paths.
    pub windows: bool,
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

/// Windows programs under `Program Files` (from WSL).
const WINDOWS_PROGRAMS: &[&str] = &[
    "Microsoft/Edge/Application/msedge.exe",
    "Google/Chrome/Application/chrome.exe",
];

/// Where to look for a browser.
#[derive(Clone, Debug, Default)]
pub struct Places {
    /// A `PATH` value.
    pub path_var: Option<OsString>,
    /// Folders holding macOS apps (`/Applications`, `~/Applications`).
    pub mac_app_dirs: Vec<PathBuf>,
    /// Windows `Program Files` folders seen from WSL; empty elsewhere.
    pub windows_program_dirs: Vec<PathBuf>,
}

/// The first browser found in `places`: a macOS app, then a program on
/// `PATH`, then (WSL) a Windows one.
pub fn find_browser(places: &Places) -> Option<Browser> {
    let mac = places.mac_app_dirs.iter().flat_map(|dir| {
        MAC_APPS
            .iter()
            .map(move |app| dir.join(format!("{app}.app/Contents/MacOS/{app}")))
    });
    let linux = PATH_NAMES
        .iter()
        .filter_map(|name| document::find_program(name, places.path_var.as_deref(), &[]));
    let native = mac
        .filter(|p| document::is_executable(p))
        .chain(linux)
        .map(|program| Browser {
            program,
            windows: false,
        });
    let windows = places.windows_program_dirs.iter().flat_map(|dir| {
        WINDOWS_PROGRAMS
            .iter()
            .map(move |p| dir.join(p))
            .filter(|p| p.is_file())
            .map(|program| Browser {
                program,
                windows: true,
            })
    });
    native.chain(windows).next()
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
    // Windows' Edge / Chrome from WSL (`windows_program_dirs`) is not
    // used yet: untried on a real WSL, and killing it from Linux may not
    // stop it. A browser on the Linux side is.
    Places {
        path_var: std::env::var_os("PATH"),
        mac_app_dirs,
        windows_program_dirs: Vec::new(),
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
    (wanted && machine_browser().is_none()).then_some(Tr::new(
        "No Chrome / Chromium / Edge found: HTML is shown as text",
        "Chrome・Chromium・Edge が見つからないので HTML はテキストで表示する",
    ))
}

/// What the browser is asked to do.
#[derive(Clone, Copy, Debug)]
pub enum Action<'a> {
    /// Draw the window into a PNG.
    Screenshot(&'a OsStr),
    /// Print the DOM after the scripts ran.
    DumpDom,
}

/// The browser's arguments to load `url` in a window of `size` with the
/// profile `profile`, without the network but for kura's server on
/// `port` of 127.0.0.1 ([`crate::html_serve`]): every other request goes
/// to the proxy `dead_proxy`, an address that refuses connections.
pub fn browser_args(
    profile: &OsStr,
    size: (u32, u32),
    action: Action,
    url: &str,
    port: u16,
    dead_proxy: &str,
) -> Vec<OsString> {
    let mut user_data_dir = OsString::from("--user-data-dir=");
    user_data_dir.push(profile);
    let mut args: Vec<OsString> = vec!["--headless=new".into(), user_data_dir];
    args.extend(
        [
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
    args.push(format!("--virtual-time-budget={VIRTUAL_TIME_MS}").into());
    match action {
        Action::Screenshot(out) => {
            let mut arg = OsString::from("--screenshot=");
            arg.push(out);
            args.push(arg);
        }
        Action::DumpDom => args.push("--dump-dom".into()),
    }
    args.push(url.into());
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

/// A reveal.js deck's slides in the DOM `dom` (after its scripts ran), as
/// `(horizontal, vertical)` indices: a `<section>` in the `slides` element
/// is a slide, or a stack of the slides in it. Empty when `dom` is not a
/// reveal.js deck.
#[expect(
    clippy::expect_used,
    reason = "the patterns are constant and valid (see the tests)"
)]
pub fn reveal_slides(dom: &str) -> Vec<(usize, usize)> {
    static REVEAL: OnceLock<regex::Regex> = OnceLock::new();
    static TAG: OnceLock<regex::Regex> = OnceLock::new();
    let reveal = REVEAL.get_or_init(|| {
        regex::Regex::new(
            r#"(?s)class="[^"]*\breveal\b[^"]*".*?<div\b[^>]*\bclass="(?:[^"]*\s)?slides(?:\s[^"]*)?""#,
        )
        .expect("valid regex")
    });
    let tag =
        TAG.get_or_init(|| regex::Regex::new(r"(?i)<(/?)(section|div)\b").expect("valid regex"));
    let Some(found) = reveal.find(dom) else {
        return Vec::new();
    };
    let mut slides = Vec::new();
    // Depth in sections, and in the divs at the top (to find the end of
    // the slides element).
    let (mut depth, mut divs) = (0usize, 0usize);
    let (mut h, mut v) = (0usize, 0usize);
    for cap in tag.captures_iter(&dom[found.end()..]) {
        let closing = &cap[1] == "/";
        let section = cap[2].eq_ignore_ascii_case("section");
        match (section, closing) {
            (true, false) => {
                depth += 1;
                if depth == 2 {
                    slides.push((h, v));
                    v += 1;
                }
            }
            (true, true) => {
                if depth == 1 {
                    // A slide of its own when nothing was stacked in it.
                    if v == 0 {
                        slides.push((h, 0));
                    }
                    h += 1;
                    v = 0;
                }
                depth = depth.saturating_sub(1);
            }
            (false, false) if depth == 0 => divs += 1,
            (false, true) if depth == 0 => {
                if divs == 0 {
                    break;
                }
                divs -= 1;
            }
            _ => {}
        }
        if slides.len() >= MAX_PAGES {
            break;
        }
    }
    slides
}

/// The URL fragment showing slide `(h, v)` with every fragment.
pub fn slide_fragment((h, v): (usize, usize)) -> String {
    format!("#/{h}/{v}/{ALL_FRAGMENTS}")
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

/// Whether `path` may be a reveal.js deck (its first [`SNIFF_BYTES`]
/// name reveal), worth asking the browser for its slides.
fn mentions_reveal(path: &Path) -> bool {
    let mut head = Vec::new();
    let read = fs::File::open(path).and_then(|f| f.take(SNIFF_BYTES).read_to_end(&mut head));
    read.is_ok() && head.windows(6).any(|w| w.eq_ignore_ascii_case(b"reveal"))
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
            Renderer::Browser(b) => (0u8, &b.program, b.windows).hash(h),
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
        let pages = self.pages(path, &dir)?;
        if page >= pages {
            return Err(io::Error::other(format!("No page {}", page + 1)));
        }
        let png = dir.join(page_name(page));
        if !png.exists() {
            let Renderer::Browser(browser) = self.renderer else {
                return Err(io::Error::other(format!("No page {}", page + 1)));
            };
            let slide = read_slides(&dir).get(page).copied();
            let part = dir.join(format!("page-{}.part.png", page + 1));
            let _ = fs::remove_file(&part);
            let out = os_path(browser, &part)?;
            self.browser(browser, &dir, Action::Screenshot(&out), path, slide)?;
            if !part.exists() {
                return Err(io::Error::other("The browser made no image"));
            }
            fs::rename(&part, &png)?;
        }
        Ok(Rendered {
            image: image::open(&png).map_err(io::Error::other)?,
            pages,
            first_page_only: false,
        })
    }

    /// The number of pages, found on the first call: the slides of a
    /// reveal.js deck, else one; with `[preview] html_renderer`, what its
    /// image is cut into (all pages are made then).
    fn pages(&self, path: &Path, dir: &Path) -> io::Result<usize> {
        let saved = dir.join("pages.txt");
        if let Some(n) = fs::read_to_string(&saved)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return Ok(n);
        }
        let n = match self.renderer {
            Renderer::Browser(browser) if mentions_reveal(path) => {
                let dom = self.browser(browser, dir, Action::DumpDom, path, None)?;
                let slides = reveal_slides(&String::from_utf8_lossy(&dom));
                let lines: Vec<String> = slides.iter().map(|(h, v)| format!("{h} {v}")).collect();
                fs::write(dir.join("slides.txt"), lines.join("\n"))?;
                slides.len().max(1)
            }
            Renderer::Browser(_) => 1,
            Renderer::Custom(words) => self.custom(words, path, dir)?,
        };
        fs::write(&saved, n.to_string())?;
        Ok(n)
    }

    /// Run the browser on `path` (at `slide` of a deck) with a fresh
    /// profile (removed afterwards), served by kura's server for this run
    /// only: the browser sees the page's folder and nothing else.
    fn browser(
        &self,
        browser: &Browser,
        dir: &Path,
        action: Action,
        path: &Path,
        slide: Option<(usize, usize)>,
    ) -> io::Result<Vec<u8>> {
        let server = crate::html_serve::Server::start(path, std::sync::Arc::clone(&self.denied))?;
        let mut url = server.url();
        if let Some(slide) = slide {
            url.push_str(&slide_fragment(slide));
        }
        let profile = document::fresh_dir(dir, "profile")?;
        let _removed_if_killed = crate::cleanup::remove_on_kill(&profile);
        let result = prepare_profile(&profile, &url).and_then(|launch| {
            let (dead, _held) = dead_proxy()?;
            let profile_arg = os_path(browser, &profile)?;
            let mut cmd = Command::new(&browser.program);
            cmd.args(browser_args(
                &profile_arg,
                self.size,
                action,
                &document::file_url(&launch),
                server.port(),
                &dead,
            ));
            document::run_with(cmd, self.timeout, "Browser", self.cancelled, Some(&profile))
        });
        drop(server);
        let _ = fs::remove_dir_all(&profile);
        result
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
/// settings the command line cannot give, and the page that sends the
/// browser to `url` (returned). `url` holds the server's secret path: it
/// goes in this file, not on the command line, which other users can
/// see. The browser opens that page as a `file://` URL and goes on to
/// `url` over http, where `file://` cannot be loaded.
fn prepare_profile(profile: &Path, url: &str) -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(profile, fs::Permissions::from_mode(0o700))?;
    };
    write_preferences(profile)?;
    let launch = profile.join("launch.html");
    let target = serde_json::to_string(url).map_err(io::Error::other)?;
    fs::write(
        &launch,
        format!("<!doctype html><script>location.replace({target})</script>\n"),
    )?;
    Ok(launch)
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

/// A proxy address that refuses every connection, kept so while the
/// returned socket lives: a port of 127.0.0.1 bound but not listening,
/// so no other process can take it.
#[cfg(unix)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "AF_INET and the size of `sockaddr_in` are small constants"
)]
fn dead_proxy() -> io::Result<(String, std::os::fd::OwnedFd)> {
    use std::os::fd::{FromRawFd, OwnedFd};
    // SAFETY: socket(2), bind(2) and getsockname(2) on a fresh descriptor
    // with a zeroed sockaddr_in; the descriptor is owned (closed on drop).
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = OwnedFd::from_raw_fd(fd);
        // Not handed to the browser (nor to any other child).
        if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut addr: libc::sockaddr_in = std::mem::zeroed();
        addr.sin_family = libc::AF_INET as libc::sa_family_t;
        addr.sin_addr.s_addr = u32::from(std::net::Ipv4Addr::LOCALHOST).to_be();
        addr.sin_port = 0;
        let len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
        if libc::bind(fd, (&raw const addr).cast(), len) != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut got: libc::sockaddr_in = std::mem::zeroed();
        let mut got_len = len;
        if libc::getsockname(fd, (&raw mut got).cast(), &raw mut got_len) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((format!("127.0.0.1:{}", u16::from_be(got.sin_port)), owned))
    }
}

#[cfg(not(unix))]
fn dead_proxy() -> io::Result<(String, ())> {
    Ok(("127.0.0.1:9".to_string(), ()))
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

/// `path` as the browser takes it: a Windows path for a Windows browser.
fn os_path(browser: &Browser, path: &Path) -> io::Result<OsString> {
    if browser.windows {
        return crate::media::wslpath_windows(path).map(OsString::from);
    }
    Ok(path.as_os_str().to_os_string())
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

    #[cfg(unix)]
    #[test]
    fn finds_a_mac_app_then_path_then_windows() {
        let dir = tempfile::tempdir().unwrap();
        let apps = dir.path().join("Applications");
        let bin = dir.path().join("bin");
        let win = dir.path().join("Program Files");
        let none = Places::default();
        assert_eq!(find_browser(&none), None);

        let edge_win = win.join("Microsoft/Edge/Application/msedge.exe");
        fs::create_dir_all(edge_win.parent().unwrap()).unwrap();
        fs::write(&edge_win, "").unwrap();
        let places = Places {
            path_var: Some(bin.clone().into_os_string()),
            mac_app_dirs: vec![apps.clone()],
            windows_program_dirs: vec![win.clone()],
        };
        // Windows programs are not executable from Linux's view: found as files.
        assert_eq!(
            find_browser(&places),
            Some(Browser {
                program: edge_win,
                windows: true
            })
        );

        let chromium = bin.join("chromium");
        exe(&chromium);
        assert_eq!(
            find_browser(&places),
            Some(Browser {
                program: chromium.clone(),
                windows: false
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
    fn the_browser_runs_without_network_and_with_its_own_profile() {
        let out = OsString::from("/c/page-1.part.png");
        let args = browser_args(
            OsStr::new("/c/profile"),
            (1920, 1080),
            Action::Screenshot(&out),
            "file:///c/profile/launch.html",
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
            "--proxy-server=127.0.0.1:5678",
            "--disable-crash-reporter",
            "--proxy-bypass-list=<-loopback>;127.0.0.1:4321",
            "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
            "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
            "--disable-background-networking",
            "--window-size=1920,1080",
            "--screenshot=/c/page-1.part.png",
        ] {
            assert!(args.iter().any(|a| a == want), "{want} missing: {args:?}");
        }
        assert_eq!(args.last().unwrap(), "file:///c/profile/launch.html");
        assert!(!args.iter().any(|a| a.contains("allow-file-access")));
        let dump = browser_args(
            OsStr::new("/p"),
            (800, 600),
            Action::DumpDom,
            "file:///x",
            1,
            "127.0.0.1:2",
        );
        assert!(dump.contains(&OsString::from("--dump-dom")));
        assert!(!dump
            .iter()
            .any(|a| a.to_string_lossy().starts_with("--screenshot")));
    }

    #[test]
    fn the_profile_keeps_webrtc_behind_the_proxy_and_hides_the_url() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("profile");
        fs::create_dir(&profile).unwrap();
        let launch = prepare_profile(&profile, "http://127.0.0.1:1/t\"o/a.html").unwrap();
        let prefs = fs::read_to_string(profile.join("Default/Preferences")).unwrap();
        let prefs: serde_json::Value = serde_json::from_str(&prefs).unwrap();
        assert_eq!(
            prefs["webrtc"]["ip_handling_policy"],
            "disable_non_proxied_udp"
        );
        let page = fs::read_to_string(&launch).unwrap();
        assert!(
            page.contains(r#"location.replace("http://127.0.0.1:1/t\"o/a.html")"#),
            "{page}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&profile).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_proxy_refuses_connections() {
        let (addr, held) = dead_proxy().unwrap();
        assert!(std::net::TcpStream::connect(&addr).is_err());
        // Not inherited by the browser.
        use std::os::fd::AsRawFd;
        // SAFETY: `F_GETFD` only reads the flags of a descriptor that `held`
        // keeps open.
        let flags = unsafe { libc::fcntl(held.as_raw_fd(), libc::F_GETFD) };
        assert_ne!(flags & libc::FD_CLOEXEC, 0);
        // Nobody else can listen there meanwhile.
        assert!(std::net::TcpListener::bind(&addr).is_err());
        drop(held);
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
    fn finds_reveal_slides_and_stacks() {
        let dom = r#"<html class="reveal-full-page"><body><div class="reveal slide center" role="application">
<div class="slides"><section class="present"><h1>One</h1></section>
<section class="stack future"><section>Two A</section><section><div>Two B</div></section></section>
<section class="future"><div class="x"><p>Three</p></div></section>
</div><div class="backgrounds"><section>bg</section></div></div></body></html>"#;
        assert_eq!(reveal_slides(dom), [(0, 0), (1, 0), (1, 1), (2, 0)]);
        assert_eq!(slide_fragment((1, 1)), "#/1/1/9999");
        // Sections of an ordinary page are not slides.
        let page = "<html><body><section>a</section><section>b</section></body></html>";
        assert!(reveal_slides(page).is_empty());
        assert!(
            reveal_slides(r#"<div class="reveal"><div class="slides"></div></div>"#).is_empty()
        );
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

    fn renderer_for(program: &Path) -> Renderer {
        Renderer::Browser(Browser {
            program: program.to_path_buf(),
            windows: false,
        })
    }

    /// A stand-in browser: writes `png` to `--screenshot=`, prints `dom`
    /// for `--dump-dom`, and logs its arguments to `log`.
    #[cfg(unix)]
    fn fake_browser(dir: &Path, png: &Path, dom: &str) -> PathBuf {
        let script = dir.join("chrome");
        let log = dir.join("log");
        let dom_file = dir.join("dom.html");
        fs::write(&dom_file, dom).unwrap();
        write_script(
            &script,
            &format!(
                r#"last=""
for a in "$@"; do last="$a"; done
# The page the launch page sends the browser to.
target=$(sed -n 's/.*location.replace("\([^"]*\)").*/\1/p' "${{last#file://}}")
echo "$@ -> $target" >> '{log}'
for a in "$@"; do
  case "$a" in
    --user-data-dir=*) [ -d "${{a#--user-data-dir=}}" ] || {{ echo "no profile" >&2; exit 2; }};;
    --screenshot=*) cp '{png}' "${{a#--screenshot=}}";;
    --dump-dom) cat '{dom}';;
  esac
done"#,
                log = log.display(),
                png = png.display(),
                dom = dom_file.display(),
            ),
        );
        script
    }

    fn tiny_png(dir: &Path) -> PathBuf {
        let png = dir.join("fixture.png");
        DynamicImage::new_rgb8(16, 9).save(&png).unwrap();
        png
    }

    #[cfg(unix)]
    #[test]
    fn draws_a_page_once_and_removes_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let png = tiny_png(dir.path());
        let browser = fake_browser(dir.path(), &png, "");
        let page = dir.path().join("my page.html");
        fs::write(&page, "<h1>hi</h1>").unwrap();
        let renderer = renderer_for(&browser);
        let drawer = Drawer {
            renderer: &renderer,
            cache: &cache,
            size: DEFAULT_SIZE,
            timeout: HTML_TIMEOUT,
            cancelled: &|| false,
            denied: Arc::new(|_: &Path| false),
        };
        let r = drawer.render(&page, 0).unwrap();
        assert_eq!((r.pages, r.image.width()), (1, 16));
        assert!(drawer.render(&page, 1).is_err());
        // Drawn from the cache the second time.
        drawer.render(&page, 0).unwrap();
        let log = fs::read_to_string(dir.path().join("log")).unwrap();
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(log.contains("my%20page.html"), "{log}");
        assert!(!log.contains("--dump-dom"), "not a deck: {log}");
        // The command line has only the launch page; the server's secret
        // path is in that page.
        let (args, target) = log.trim().split_once(" -> ").unwrap();
        assert!(!args.contains("http://"), "{args}");
        assert!(args.ends_with("/launch.html"), "{args}");
        let rest = target.strip_prefix("http://127.0.0.1:").unwrap();
        let token = rest.split('/').nth(1).unwrap();
        assert_eq!(token.len(), 32, "{target}");
        assert!(target.ends_with("/my%20page.html"), "{target}");
        let key = fs::read_dir(&cache)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(!key.join("profile").exists());
        assert!(!needs_render(
            &page,
            0,
            &cache,
            &document::Tools {
                browser: Some(Browser {
                    program: browser.clone(),
                    windows: false
                }),
                ..document::Tools::default()
            }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_reveal_deck_has_a_page_per_slide() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let png = tiny_png(dir.path());
        let dom = r#"<div class="reveal"><div class="slides"><section>1</section><section><section>2a</section><section>2b</section></section></div></div>"#;
        let browser = fake_browser(dir.path(), &png, dom);
        let deck = dir.path().join("deck.html");
        fs::write(&deck, r#"<script src="reveal.js"></script>"#).unwrap();
        let renderer = renderer_for(&browser);
        let drawer = Drawer {
            renderer: &renderer,
            cache: &cache,
            size: (1280, 720),
            timeout: HTML_TIMEOUT,
            cancelled: &|| false,
            denied: Arc::new(|_: &Path| false),
        };
        assert_eq!(drawer.render(&deck, 2).unwrap().pages, 3);
        let log = fs::read_to_string(dir.path().join("log")).unwrap();
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.len(), 2, "{log}");
        assert!(lines[0].contains("--dump-dom"));
        assert!(lines[1].ends_with("deck.html#/1/1/9999"), "{}", lines[1]);
        assert!(lines[1].contains("--window-size=1280,720"));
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
