//! A small HTTP server that shows the browser drawing an HTML file only
//! the file's folder (#211).
//!
//! The page is opened at `http://127.0.0.1:<port>/<token>/…` instead of
//! as a `file://` URL: a page over http cannot load `file://` resources
//! at all, so `<img src="file:///…">` or `<iframe src="file:///etc/hosts">`
//! show nothing. What the server hands out ([`resolve`]):
//!
//! - only under `/<token>/`, a random 128-bit path made for each drawing
//!   (another user of the machine scanning ports cannot guess it), and
//!   only to requests for `Host: 127.0.0.1:<port>` (no DNS rebinding);
//! - only files in the page's folder and below: no `..`, no link leading
//!   out of it, no folder listings, nothing whose name or folder starts
//!   with `.`, and nothing `denied` says no to (the AI guard, `[log]
//!   private`, the usual key folders), except the page itself;
//! - only the page when its folder is the home folder, `/` or a temporary
//!   folder (`/tmp`, …), which hold far more than a page needs.
//!
//! It listens on a free port of 127.0.0.1 for one drawing, answers at
//! most [`MAX_CONNECTIONS`] connections at a time, each for at most
//! [`CONNECTION_TIME`], and stops when dropped (closing the connections
//! still open). The browser reaches only this port (see
//! [`crate::html::browser_args`]).

use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// Tells whether a path must not be handed to the browser.
pub type Denied = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// Most bytes of a request's head (request line and headers).
const MAX_HEAD: u64 = 16 << 10;
/// Most header lines of a request.
const MAX_HEADERS: usize = 64;
/// Most connections answered at a time; more are closed at once.
pub const MAX_CONNECTIONS: usize = 16;
/// Longest a connection may take, reading and answering.
pub const CONNECTION_TIME: Duration = Duration::from_secs(10);

/// The home folders of the user: `$HOME`, and the one of the user's
/// account (also when `HOME` is not set).
fn homes() -> Vec<PathBuf> {
    let mut homes: Vec<PathBuf> = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .into_iter()
        .collect();
    #[cfg(unix)]
    // SAFETY: getpwuid(3) returns a record valid until the next call, or
    // null; pw_dir is a C string or null. Copied at once.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_dir.is_null() {
            let dir = std::ffi::CStr::from_ptr((*pw).pw_dir);
            use std::os::unix::ffi::OsStrExt;
            homes.push(PathBuf::from(std::ffi::OsStr::from_bytes(dir.to_bytes())));
        }
    }
    homes
}

/// The folders that hold far more than a page needs: only the page is
/// served from them. The home folders and their `Downloads`, `Desktop`
/// and `Documents`, `/`, the folders of the users' homes, the temporary
/// folders, and the folders volumes are mounted in.
fn page_only_roots(homes: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = [
        "/",
        "/tmp",
        "/private/tmp",
        "/var/tmp",
        "/private/var/tmp",
        "/dev/shm",
        "/Users",
        "/home",
        "/Volumes",
        "/mnt",
        "/media",
        "/run/media",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    roots.push(std::env::temp_dir());
    if let Some(run) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        roots.push(PathBuf::from(run));
    }
    for home in homes {
        roots.push(home.clone());
        for sub in ["Downloads", "Desktop", "Documents"] {
            roots.push(home.join(sub));
        }
    }
    let real: Vec<PathBuf> = roots.iter().filter_map(|p| p.canonicalize().ok()).collect();
    roots.extend(real);
    roots
}

/// Whether only the page is served when it lies right in `root` (real
/// path): one of [`page_only_roots`], or the root of a volume
/// (`/Volumes/X`, `/mnt/x`, `/media/x`, `/media/USER/x`,
/// `/run/media/USER/x`).
fn page_only(root: &Path, roots: &[PathBuf]) -> bool {
    if roots.iter().any(|r| r == root) {
        return true;
    }
    let mounts = ["/Volumes", "/mnt", "/media", "/run/media"].map(Path::new);
    let parent = root.parent();
    let grandparent = parent.and_then(Path::parent);
    parent.is_some_and(|p| mounts.contains(&p))
        || grandparent.is_some_and(|g| g == Path::new("/media") || g == Path::new("/run/media"))
}

/// What the server may hand out.
pub struct Scope {
    /// Real path of the page's folder.
    pub root: PathBuf,
    /// Real path of the page.
    pub page: PathBuf,
    /// `/<token>/`: the only paths served.
    pub prefix: String,
    /// Only the page (the folder is the home folder, `/`, …).
    pub page_only: bool,
    pub denied: Denied,
}

/// The file `target` (an HTTP request target, `/<token>/sub/a%20b.css?x`)
/// names in `scope`, if it may be served (see the module's description).
pub fn resolve(scope: &Scope, target: &str) -> Option<PathBuf> {
    let path = target.split(['?', '#']).next()?;
    let path = path.strip_prefix(scope.prefix.as_str())?;
    let decoded = percent_decode(path)?;
    let mut joined = scope.root.clone();
    let mut dotted = false;
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            p if p.contains(['\\', '\0']) => return None,
            p => {
                dotted |= p.starts_with('.');
                joined.push(p);
            }
        }
    }
    let real = joined.canonicalize().ok()?;
    if !real.starts_with(&scope.root) || !real.is_file() {
        return None;
    }
    if real == scope.page {
        return Some(real);
    }
    let inner_dotted = real
        .strip_prefix(&scope.root)
        .ok()?
        .components()
        .any(|c| c.as_os_str().to_string_lossy().starts_with('.'));
    if scope.page_only || dotted || inner_dotted {
        return None;
    }
    if (scope.denied)(&joined) || (scope.denied)(&real) {
        return None;
    }
    Some(real)
}

/// `%xx` decoded; None when not valid UTF-8 or a `%` is not followed by
/// two hex digits.
fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// `path` percent-encoded for a URL path (`/` kept).
pub fn encode_path(path: &str) -> String {
    let mut out = String::new();
    for &b in path.as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 128 random bits in hex, for the path prefix.
fn token() -> String {
    let mut bytes = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if read.is_err() {
        // No /dev/urandom: the time, the process and a counter.
        use std::hash::{Hash, Hasher};
        static N: AtomicUsize = AtomicUsize::new(0);
        for half in bytes.chunks_mut(8) {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (
                std::time::SystemTime::now(),
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed),
            )
                .hash(&mut h);
            half.copy_from_slice(&h.finish().to_le_bytes());
        }
    }
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(32), |mut s, b| {
        // Writing to a String does not fail.
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The `Content-Type` of a file, by extension.
pub fn content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "xhtml" => "application/xhtml+xml",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json",
        "md" | "markdown" => "text/markdown; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// Connections being answered, to close when the server stops.
type Open = Arc<Mutex<HashMap<u64, TcpStream>>>;

/// The server for one drawing; stops when dropped.
pub struct Server {
    addr: SocketAddr,
    /// `/<token>/<page>`.
    page_url_path: String,
    stop: Arc<AtomicBool>,
    open: Open,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Serve the folder of `page` on a free port of 127.0.0.1, without
    /// what `denied` says no to.
    pub fn start(page: &Path, denied: Denied) -> io::Result<Server> {
        let page = page.canonicalize()?;
        let root = page
            .parent()
            .ok_or_else(|| io::Error::other("no folder"))?
            .to_path_buf();
        let name = page
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::other("the file name is not UTF-8"))?
            .to_string();
        let page_only = page_only(&root, &page_only_roots(&homes()));
        let prefix = format!("/{}/", token());
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let scope = Arc::new(Scope {
            root,
            page,
            prefix: prefix.clone(),
            page_only,
            denied,
        });
        let stop = Arc::new(AtomicBool::new(false));
        let open: Open = Arc::default();
        let thread = {
            let (stop, open) = (Arc::clone(&stop), Arc::clone(&open));
            std::thread::Builder::new()
                .name("html-serve".into())
                .spawn(move || accept_loop(listener, addr, scope, stop, open))?
        };
        Ok(Server {
            addr,
            page_url_path: format!("{prefix}{}", encode_path(&name)),
            stop,
            open,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The page's URL (with the token: not to be put on a command line,
    /// which other users can see).
    pub fn url(&self) -> String {
        format!("http://{}{}", self.addr, self.page_url_path)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        for (_, stream) in self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
        {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

fn accept_loop(
    listener: TcpListener,
    addr: SocketAddr,
    scope: Arc<Scope>,
    stop: Arc<AtomicBool>,
    open: Open,
) {
    let active = Arc::new(AtomicUsize::new(0));
    let mut next = 0u64;
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else {
            continue;
        };
        if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        }
        next += 1;
        let id = next;
        let Ok(copy) = stream.try_clone() else {
            continue;
        };
        open.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, copy);
        active.fetch_add(1, Ordering::SeqCst);
        let (scope, open2, active2) = (Arc::clone(&scope), Arc::clone(&open), Arc::clone(&active));
        let spawned = std::thread::Builder::new()
            .name("html-serve-conn".into())
            .spawn(move || {
                let _ = serve(stream, addr, &scope);
                open2
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                active2.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            if let Some(s) = open
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id)
            {
                let _ = s.shutdown(Shutdown::Both);
            }
            active.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Time left before `deadline` (at least a millisecond: a zero timeout
/// means none).
fn left(deadline: Instant) -> io::Result<Duration> {
    let rest = deadline.saturating_duration_since(Instant::now());
    if rest.is_zero() {
        return Err(io::Error::new(io::ErrorKind::TimedOut, "too slow"));
    }
    Ok(rest.max(Duration::from_millis(1)))
}

/// Answer one request on `stream` (then close it).
fn serve(stream: TcpStream, addr: SocketAddr, scope: &Scope) -> io::Result<()> {
    let deadline = Instant::now() + CONNECTION_TIME;
    stream.set_read_timeout(Some(left(deadline)?))?;
    stream.set_write_timeout(Some(left(deadline)?))?;
    let mut head = BufReader::new(stream.try_clone()?).take(MAX_HEAD);
    let mut line = String::new();
    head.read_line(&mut line)?;
    let mut host = None;
    let mut headers = 0;
    loop {
        stream.set_read_timeout(Some(left(deadline)?))?;
        let mut header = String::new();
        let n = head.read_line(&mut header)?;
        if n == 0 || header.trim().is_empty() {
            break;
        }
        headers += 1;
        if headers > MAX_HEADERS || !header.ends_with('\n') {
            return Ok(());
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.trim().eq_ignore_ascii_case("host") {
                host = Some(value.trim().to_string());
            }
        }
    }
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let mut out = stream;
    if method != "GET" && method != "HEAD" {
        return respond(
            &mut out,
            "405 Method Not Allowed",
            "text/plain",
            None,
            deadline,
        );
    }
    let expected = format!("127.0.0.1:{}", addr.port());
    if host.as_deref() != Some(expected.as_str()) {
        return respond(&mut out, "404 Not Found", "text/plain", None, deadline);
    }
    let Some(file) = resolve(scope, target).and_then(|real| open_checked(&real)) else {
        return respond(&mut out, "404 Not Found", "text/plain", None, deadline);
    };
    let (f, real, len) = file;
    let body = (method == "GET").then_some(f);
    respond(
        &mut out,
        "200 OK",
        content_type(&real),
        body.map(|f| (f, len)),
        deadline,
    )
}

/// Open the regular file `real` (checked by [`resolve`]) without following
/// a link or waiting on a FIFO swapped in since, and make sure it is the
/// same file: its device and inode.
fn open_checked(real: &Path) -> Option<(std::fs::File, PathBuf, u64)> {
    let before = std::fs::symlink_metadata(real).ok()?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
    };
    let file = options.open(real).ok()?;
    let after = file.metadata().ok()?;
    if !after.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
            return None;
        }
    }
    #[cfg(not(unix))]
    let _ = before;
    Some((file, real.to_path_buf(), after.len()))
}

/// Write the answer: `status`, and the file `body` of type `kind` and its
/// length, within `deadline`.
fn respond(
    out: &mut TcpStream,
    status: &str,
    kind: &str,
    body: Option<(std::fs::File, u64)>,
    deadline: Instant,
) -> io::Result<()> {
    let len = body.as_ref().map_or(0, |(_, len)| *len);
    write!(
        out,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {len}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    )?;
    if let Some((f, len)) = body {
        let mut f = f.take(len);
        let mut buf = vec![0u8; 64 << 10];
        loop {
            out.set_write_timeout(Some(left(deadline)?))?;
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
        }
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("deck");
        fs::create_dir_all(root.join("img")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("deck.html"), "<h1>x</h1>").unwrap();
        fs::write(root.join("img/a b.png"), "png").unwrap();
        fs::write(root.join(".env"), "SECRET=1").unwrap();
        fs::write(root.join(".git/config"), "x").unwrap();
        fs::write(root.join("notes.txt"), "n").unwrap();
        fs::write(tmp.path().join("outside.txt"), "out").unwrap();
        let root = root.canonicalize().unwrap();
        let page = root.join("deck.html");
        (tmp, root, page)
    }

    fn scope(root: &Path, page: &Path, denied: Denied) -> Scope {
        Scope {
            root: root.to_path_buf(),
            page: page.to_path_buf(),
            prefix: "/t0k/".into(),
            page_only: false,
            denied,
        }
    }

    fn none() -> Denied {
        Arc::new(|_: &Path| false)
    }

    #[test]
    fn serves_only_files_in_the_folder_under_the_token() {
        let (_tmp, root, page) = setup();
        let s = scope(&root, &page, none());
        let r = |t: &str| resolve(&s, t);
        assert_eq!(r("/t0k/deck.html"), Some(page.clone()));
        assert_eq!(
            r("/t0k/img/a%20b.png?v=2#x"),
            Some(root.join("img/a b.png"))
        );
        assert_eq!(r("/t0k/./img//a%20b.png"), Some(root.join("img/a b.png")));
        for bad in [
            "/deck.html",
            "/other/deck.html",
            "/t0k/../outside.txt",
            "/t0k/img/../../outside.txt",
            "/t0k/%2e%2e/outside.txt",
            "/t0k/img/%2E%2E/%2E%2E/outside.txt",
            "/t0k/..%2foutside.txt",
            "/t0k/img",
            "/t0k/",
            "/t0k/missing.css",
            "t0k/deck.html",
            "http://example.com/t0k/deck.html",
            "/t0k/%zz",
            "/t0k/img%5c..%5c..%5coutside.txt",
            "/t0k/deck.html%00.png",
            // Names and folders starting with a dot.
            "/t0k/.env",
            "/t0k/.git/config",
            "/t0k/img/../.env",
        ] {
            assert_eq!(r(bad), None, "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_the_folder_or_to_dot_files_are_not_followed() {
        let (tmp, root, page) = setup();
        let link = |to: &Path, name: &str| std::os::unix::fs::symlink(to, root.join(name)).unwrap();
        link(&tmp.path().join("outside.txt"), "link.txt");
        link(tmp.path(), "up");
        link(&root.join("img/a b.png"), "in.png");
        link(&root.join(".env"), "env.txt");
        let s = scope(&root, &page, none());
        let r = |t: &str| resolve(&s, t);
        assert_eq!(r("/t0k/link.txt"), None);
        assert_eq!(r("/t0k/up/outside.txt"), None);
        assert_eq!(r("/t0k/env.txt"), None);
        assert_eq!(r("/t0k/in.png"), Some(root.join("img/a b.png")));
    }

    #[test]
    fn denied_files_are_not_served_but_the_page_is() {
        let (_tmp, root, page) = setup();
        let denied: Denied = Arc::new(|p: &Path| {
            p.file_name()
                .is_some_and(|n| n == "notes.txt" || n == "deck.html")
        });
        let s = scope(&root, &page, denied);
        assert_eq!(resolve(&s, "/t0k/notes.txt"), None);
        assert_eq!(resolve(&s, "/t0k/deck.html"), Some(page.clone()));
        assert!(resolve(&s, "/t0k/img/a%20b.png").is_some());
        // A folder such as the home folder: the page only.
        let only = Scope {
            page_only: true,
            ..scope(&root, &page, none())
        };
        assert_eq!(resolve(&only, "/t0k/deck.html"), Some(page.clone()));
        assert_eq!(resolve(&only, "/t0k/img/a%20b.png"), None);
    }

    #[test]
    fn home_and_temporary_folders_serve_the_page_only() {
        let roots = page_only_roots(&[PathBuf::from("/home/me")]);
        for only in [
            "/",
            "/tmp",
            "/var/tmp",
            "/dev/shm",
            "/home",
            "/Users",
            "/home/me",
            "/home/me/Downloads",
            "/home/me/Desktop",
            "/home/me/Documents",
            "/Volumes/USB",
            "/mnt/c",
            "/media/usb",
            "/media/me/usb",
            "/run/media/me/usb",
        ] {
            assert!(page_only(Path::new(only), &roots), "{only}");
        }
        assert!(page_only(
            &std::env::temp_dir().canonicalize().unwrap(),
            &roots
        ));
        for folder in [
            "/home/me/slides",
            "/home/me/Downloads/deck",
            "/Volumes/USB/deck",
            "/mnt/c/Users",
            "/tmp/deck",
        ] {
            assert!(!page_only(Path::new(folder), &roots), "{folder}");
        }
        // Without `HOME`, the account's home folder still counts.
        #[cfg(unix)]
        assert!(!homes().is_empty());
        // A page right in the temporary folder.
        let page = tempfile::Builder::new().suffix(".html").tempfile().unwrap();
        let server = Server::start(page.path(), none()).unwrap();
        let port = server.port();
        let token = server.page_url_path.split('/').nth(1).unwrap().to_string();
        let name = page.path().file_name().unwrap().to_str().unwrap();
        assert!(get(&format!("/{token}/{name}"), port, None).starts_with("HTTP/1.1 200"));
    }

    fn get(url_path: &str, port: u16, host: Option<&str>) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let host = host.map_or(format!("127.0.0.1:{port}"), str::to_string);
        write!(s, "GET {url_path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn answers_over_http_with_the_token_and_host_and_stops_when_dropped() {
        let (_tmp, _root, page) = setup();
        let server = Server::start(&page, none()).unwrap();
        let port = server.port();
        let url = server.url();
        let path = url
            .strip_prefix(&format!("http://127.0.0.1:{port}"))
            .unwrap();
        assert!(path.ends_with("/deck.html"));
        let token = path.split('/').nth(1).unwrap();
        assert_eq!(token.len(), 32);
        let ok = get(&format!("/{token}/img/a%20b.png"), port, None);
        assert!(ok.starts_with("HTTP/1.1 200 OK\r\n"), "{ok}");
        assert!(
            ok.contains("Content-Type: image/png") && ok.ends_with("\r\n\r\npng"),
            "{ok}"
        );
        assert!(get("/img/a%20b.png", port, None).starts_with("HTTP/1.1 404"));
        assert!(get(&format!("/{token}/.env"), port, None).starts_with("HTTP/1.1 404"));
        // DNS rebinding: another host name.
        let rebound = get(path, port, Some("evil.example"));
        assert!(rebound.starts_with("HTTP/1.1 404"), "{rebound}");
        assert!(get(path, port, None).starts_with("HTTP/1.1 200"));
        // Another server has another token.
        let other = Server::start(&page, none()).unwrap();
        assert_ne!(
            other.url(),
            url.replace(&port.to_string(), &other.port().to_string())
        );
        drop(server);
        assert!(!serves(path, port), "still served once dropped");
    }

    /// Whether `url_path` is answered with 200 on `port`. Once a server
    /// stops, its port may at once be taken by another test's server (they
    /// run in parallel): what must be gone is this page, not the port.
    fn serves(url_path: &str, port: u16) -> bool {
        let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) else {
            return false;
        };
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = s.set_write_timeout(Some(Duration::from_secs(2)));
        if write!(
            s,
            "GET {url_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        )
        .is_err()
        {
            return false;
        }
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        out.starts_with(b"HTTP/1.1 200")
    }

    #[test]
    fn slow_connections_are_limited_and_closed_when_stopped() {
        let (_tmp, _root, page) = setup();
        let server = Server::start(&page, none()).unwrap();
        let port = server.port();
        // Connections that never send a request.
        let idle: Vec<TcpStream> = (0..MAX_CONNECTIONS + 4)
            .map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap())
            .collect();
        std::thread::sleep(Duration::from_millis(200));
        // The ones over the limit were closed at once.
        let ended = |s: &TcpStream, wait: u64| {
            s.set_read_timeout(Some(Duration::from_millis(wait)))
                .unwrap();
            match (&mut &*s).read(&mut [0u8; 1]) {
                Ok(0) => true,
                Err(e) => !matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ),
                Ok(_) => false,
            }
        };
        // (Those already closed end at once; the open ones are waited on
        // briefly, one after another.)
        let closed = idle.iter().filter(|s| ended(s, 20)).count();
        assert!(closed >= 4, "closed: {closed}");
        drop(server);
        // The others are closed by stopping (reads end).
        for s in &idle {
            assert!(ended(s, 2000), "a connection is left open");
        }
    }

    #[test]
    fn paths_are_encoded_for_urls() {
        assert_eq!(
            encode_path("a b/資料.html"),
            "a%20b/%E8%B3%87%E6%96%99.html"
        );
        assert_eq!(percent_decode("a%20b%E8%B3%87"), Some("a b資".to_string()));
        assert_eq!(percent_decode("%e"), None);
        assert_eq!(percent_decode("%ff"), None);
        assert_ne!(token(), token());
    }
}
