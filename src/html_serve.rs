//! A small HTTP server that shows the browser drawing an HTML file only
//! the file's folder (#211).
//!
//! The page is opened at `http://127.0.0.1:<port>/…` instead of as a
//! `file://` URL: a page over http cannot load `file://` resources at
//! all, so `<img src="file:///…">` or `<iframe src="file:///etc/hosts">`
//! show nothing. The server hands out only files in the page's folder and
//! below ([`resolve`]): no `..`, no link leading out of it, no folder
//! listings, and nothing the AI guard denies (`.env`, …), except the page
//! itself. It listens on a free port of 127.0.0.1 for one drawing and
//! stops when dropped. The browser reaches only this port (see
//! [`crate::html::browser_args`]).

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::JoinHandle,
    time::Duration,
};

/// Tells whether the AI guard denies a path.
pub type Denied = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// Longest request line or header line read.
const MAX_LINE: u64 = 16 << 10;

/// The file `target` (an HTTP request target, `/sub/a%20b.css?x`) names
/// under the folder `root` (its real path), if it may be served: a file
/// whose real path is in `root`, not denied by `denied` unless it is the
/// page `page` (real path) itself.
pub fn resolve(
    root: &Path,
    page: &Path,
    target: &str,
    denied: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let path = target.split(['?', '#']).next()?;
    let path = path.strip_prefix('/')?;
    let decoded = percent_decode(path)?;
    let mut joined = root.to_path_buf();
    for part in decoded.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            p if p.contains(['\\', '\0']) => return None,
            p => joined.push(p),
        }
    }
    let real = joined.canonicalize().ok()?;
    if !real.starts_with(root) || !real.is_file() {
        return None;
    }
    if real != page && (denied(&joined) || denied(&real)) {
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

/// `path` relative to nothing, percent-encoded for a URL path (`/` kept).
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

/// The server for one drawing; stops when dropped.
pub struct Server {
    addr: SocketAddr,
    /// The page's path under the folder, for its URL.
    page_path: String,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Serve the folder of `page` on a free port of 127.0.0.1.
    pub fn start(page: &Path, denied: Denied) -> io::Result<Server> {
        let page = page.canonicalize()?;
        let root = page
            .parent()
            .ok_or_else(|| io::Error::other("no folder"))?
            .to_path_buf();
        let name = page
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| io::Error::other("the file name is not UTF-8"))?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            let page = page.clone();
            std::thread::spawn(move || {
                let root = Arc::new(root);
                let page = Arc::new(page);
                while !stop.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let (root, page, denied) = (root.clone(), page.clone(), denied.clone());
                            std::thread::spawn(move || {
                                let _ = serve(stream, &root, &page, denied.as_ref());
                            });
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            })
        };
        Ok(Server {
            addr,
            page_path: encode_path(name),
            stop,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// The page's URL.
    pub fn url(&self) -> String {
        format!("http://{}/{}", self.addr, self.page_path)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Answer one request on `stream` (then close it).
fn serve(
    stream: TcpStream,
    root: &Path,
    page: &Path,
    denied: &dyn Fn(&Path) -> bool,
) -> io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    (&mut reader).take(MAX_LINE).read_line(&mut line)?;
    // Headers are read and dropped.
    loop {
        let mut header = String::new();
        let n = (&mut reader).take(MAX_LINE).read_line(&mut header)?;
        if n == 0 || header.trim().is_empty() {
            break;
        }
    }
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let mut out = stream;
    if method != "GET" && method != "HEAD" {
        return respond(&mut out, "405 Method Not Allowed", "text/plain", None, 0);
    }
    let Some(file) = resolve(root, page, target, denied) else {
        return respond(&mut out, "404 Not Found", "text/plain", None, 0);
    };
    let Ok(f) = std::fs::File::open(&file) else {
        return respond(&mut out, "404 Not Found", "text/plain", None, 0);
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let body = (method == "GET").then_some(f);
    respond(&mut out, "200 OK", content_type(&file), body, len)
}

fn respond(
    out: &mut TcpStream,
    status: &str,
    kind: &str,
    body: Option<std::fs::File>,
    len: u64,
) -> io::Result<()> {
    write!(
        out,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {len}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    )?;
    if let Some(mut f) = body {
        io::copy(&mut (&mut f).take(len), out)?;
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
        fs::write(root.join("deck.html"), "<h1>x</h1>").unwrap();
        fs::write(root.join("img/a b.png"), "png").unwrap();
        fs::write(root.join(".env"), "SECRET=1").unwrap();
        fs::write(tmp.path().join("outside.txt"), "out").unwrap();
        let root = root.canonicalize().unwrap();
        let page = root.join("deck.html");
        (tmp, root, page)
    }

    fn no(_: &Path) -> bool {
        false
    }

    #[test]
    fn serves_only_files_in_the_folder() {
        let (_tmp, root, page) = setup();
        let r = |t: &str| resolve(&root, &page, t, &no);
        assert_eq!(r("/deck.html"), Some(page.clone()));
        assert_eq!(r("/img/a%20b.png?v=2#x"), Some(root.join("img/a b.png")));
        assert_eq!(r("/./img//a%20b.png"), Some(root.join("img/a b.png")));
        for bad in [
            "/../outside.txt",
            "/img/../../outside.txt",
            "/%2e%2e/outside.txt",
            "/img/%2E%2E/%2E%2E/outside.txt",
            "/..%2foutside.txt",
            "/img",
            "/",
            "/missing.css",
            "deck.html",
            "http://example.com/deck.html",
            "/%zz",
            "/img%5c..%5c..%5coutside.txt",
            "/deck.html%00.png",
        ] {
            assert_eq!(r(bad), None, "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_the_folder_are_not_followed() {
        let (tmp, root, page) = setup();
        std::os::unix::fs::symlink(tmp.path().join("outside.txt"), root.join("link.txt")).unwrap();
        std::os::unix::fs::symlink(tmp.path(), root.join("up")).unwrap();
        std::os::unix::fs::symlink(root.join("img/a b.png"), root.join("in.png")).unwrap();
        let r = |t: &str| resolve(&root, &page, t, &no);
        assert_eq!(r("/link.txt"), None);
        assert_eq!(r("/up/outside.txt"), None);
        assert_eq!(r("/in.png"), Some(root.join("img/a b.png")));
    }

    #[test]
    fn denied_files_are_not_served_but_the_page_is() {
        let (_tmp, root, page) = setup();
        let denied = |p: &Path| {
            p.file_name()
                .is_some_and(|n| n == ".env" || n == "deck.html")
        };
        assert_eq!(resolve(&root, &page, "/.env", &denied), None);
        assert_eq!(
            resolve(&root, &page, "/deck.html", &denied),
            Some(page.clone())
        );
        assert!(resolve(&root, &page, "/img/a%20b.png", &denied).is_some());
    }

    fn get(url_path: &str, port: u16) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET {url_path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        out
    }

    #[test]
    fn answers_over_http_and_stops_when_dropped() {
        let (_tmp, root, page) = setup();
        let denied: Denied = Arc::new(|p: &Path| p.ends_with(".env"));
        let server = Server::start(&page, denied).unwrap();
        let port = server.port();
        assert_eq!(server.url(), format!("http://127.0.0.1:{port}/deck.html"));
        let ok = get("/img/a%20b.png", port);
        assert!(ok.starts_with("HTTP/1.1 200 OK\r\n"), "{ok}");
        assert!(
            ok.contains("Content-Type: image/png") && ok.ends_with("\r\n\r\npng"),
            "{ok}"
        );
        assert!(get("/.env", port).starts_with("HTTP/1.1 404"));
        assert!(get("/../outside.txt", port).starts_with("HTTP/1.1 404"));
        drop(server);
        let _ = root;
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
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
    }
}
