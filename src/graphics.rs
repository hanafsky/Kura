//! Terminal graphics protocol detection.
//!
//! The terminal is asked which image protocol it supports (Kitty graphics
//! query, DA1 for Sixel, `CSI 16 t` for the cell size, DSR as a terminator)
//! and its replies are read from stdin. Keys the user types meanwhile arrive
//! on the same stdin, so the reader keeps every byte that is not a reply and
//! hands it to the event loop as type-ahead (see [`split_replies`]).
//!
//! We do this ourselves instead of using `ratatui-image`'s
//! `Picker::from_query_stdio` because that one
//! - drops every byte that is not a reply (keys typed during startup),
//! - stops at the DSR reply, missing a Kitty reply that some multiplexers
//!   (e.g. herdr) forward a bit later, and
//! - reads stdin from a thread that stays blocked after its timeout when the
//!   terminal never answers, swallowing the next key press.
//!
//! An explicit override is possible via `KURA_IMAGE_PROTOCOL`, and the cell
//! size via `KURA_CELL_SIZE`.

use crate::config::Origin;
use crate::i18n::{tf, Tr};
use crossterm::event::KeyCode;
use ratatui_image::picker::{Picker, ProtocolType};
#[cfg(unix)]
use ratatui_image::FontSize;

/// Environment variable to force a protocol: kitty | sixel | iterm2 | halfblocks.
pub const PROTOCOL_ENV: &str = "KURA_IMAGE_PROTOCOL";
/// Environment variable to set the cell size in pixels (`12x32`), for
/// terminals that do not tell it.
pub const CELL_SIZE_ENV: &str = "KURA_CELL_SIZE";

/// Result of [`detect`].
pub struct Detected {
    pub picker: Picker,
    /// Short description for the UI.
    pub info: String,
    /// Keys typed while the terminal was being queried, oldest first.
    pub typeahead: Vec<KeyCode>,
    /// The cell size was unknown, so `picker` is a stand-in; see [`Retry`].
    pub retry: Option<Retry>,
}

/// What detection learned when the cell size was missing, to build the real
/// picker once the window size in pixels becomes known.
///
/// herdr (0.9.5) starts plugin panes (splits and popups) with no pixel size
/// in their window size and does not answer `CSI 16 t` for them, although it
/// does answer the Kitty query. Neither changes with time: the size comes
/// only with a resize (SIGWINCH), and a popup is never resized on its own.
/// So a terminal that answers Kitty gets Kitty at once, with
/// [`GUESSED_CELL`] (see [`from_query`]), and the real size replaces the
/// guess at the first resize. The window size is read with an ioctl, so
/// nothing is sent to the terminal and no reply can be mixed with the
/// user's keys.
#[derive(Clone, Debug, PartialEq)]
pub struct Retry {
    /// Protocol the replies pointed to.
    pub(crate) replied: Option<ProtocolType>,
    /// Protocol forced by [`PROTOCOL_ENV`] or the config file.
    pub(crate) forced: Option<(ProtocolType, Origin)>,
}

impl Retry {
    /// The picker and its description for a cell size of `cell` (width,
    /// height) in pixels.
    pub fn with_cell_size(&self, cell: (u16, u16)) -> (Picker, String) {
        let picker = picker_for(cell, self.replied, self.forced.map(|(p, _)| p));
        let note = self.forced.map(|(_, origin)| forced_note(origin));
        let info = describe(&picker, note);
        (picker, info)
    }
}

/// Cell size (width, height) in pixels assumed while the terminal does not
/// tell it, for Kitty only: kura states the cells an image takes
/// ([`crate::kitty`]), so a wrong guess cannot cut the image off; it only
/// makes it a little less sharp (or, where the terminal stretches the image
/// to the cells as herdr does, slightly out of proportion). 8x16 is what
/// herdr itself assumes on WSL, and `image_scale = "auto"` makes it with
/// twice the pixels ([`crate::zoom::auto_scale`]).
pub const GUESSED_CELL: (u16, u16) = (8, 16);

/// Detect the graphics protocol. Must be called after raw mode is enabled and
/// before the event loop starts reading input. Takes at most about a second
/// even if the terminal never answers.
pub fn detect() -> Detected {
    let forced = setting(PROTOCOL_ENV, parse_protocol);
    let cell_env = setting(CELL_SIZE_ENV, parse_cell_size);
    let query = query_terminal();
    let (picker, info, retry) = from_query(&query, forced, cell_env);
    Detected {
        picker,
        info,
        typeahead: query.typeahead,
        retry,
    }
}

/// The setting of `env` read with `parse`, and whether it came from the
/// variable or the config file.
fn setting<T>(env: &str, parse: fn(&str) -> Option<T>) -> Option<(T, Origin)> {
    crate::config::env_or_origin(env)
        .and_then(|(v, origin)| parse(&v.to_string_lossy()).map(|p| (p, origin)))
}

/// What the terminal query found out.
struct Query {
    /// Cell size (width, height) in pixels, from the reply or the window size.
    cell_size: Option<(u16, u16)>,
    /// Protocol the replies point to.
    replied: Option<ProtocolType>,
    /// The terminal did not answer at all.
    no_reply: bool,
    typeahead: Vec<KeyCode>,
    /// A picker made by ratatui-image (other platforms), used as is, with
    /// a note on why its query failed.
    picker: Option<(Picker, Option<String>)>,
}

/// The picker, its description and, when the cell size is unknown, what is
/// needed to retry later.
fn from_query(
    q: &Query,
    forced: Option<(ProtocolType, Origin)>,
    cell_env: Option<((u16, u16), Origin)>,
) -> (Picker, String, Option<Retry>) {
    let forced_by = forced.map(|(_, origin)| forced_note(origin));
    let cell_origin = cell_env.map(|(_, origin)| origin);
    let cell_env = cell_env.map(|(cell, _)| cell);
    let forced_protocol = forced.map(|(p, _)| p);
    if let Some((mut picker, failed)) = q.picker.clone() {
        if let Some(p) = forced_protocol {
            picker.set_protocol_type(p);
        }
        let note = forced_by.or(failed);
        let info = describe(&picker, note);
        return (picker, info, None);
    }
    if forced_protocol == Some(ProtocolType::Halfblocks) && cell_env.or(q.cell_size).is_none() {
        // Half blocks need no cell size.
        let picker = Picker::halfblocks();
        let info = describe(&picker, forced_by);
        return (picker, info, None);
    }
    match cell_env.or(q.cell_size) {
        Some(cell) => {
            let picker = picker_for(cell, q.replied, forced_protocol);
            let mut notes = Vec::new();
            if let Some(origin) = cell_origin {
                notes.push(tf!(
                    "cell size from {}",
                    "セルの大きさ: {}",
                    origin.describe(CELL_SIZE_ENV)
                ));
            }
            if let Some(note) = forced_by {
                notes.push(note);
            } else if picker.protocol_type() == ProtocolType::Halfblocks {
                let why = if q.no_reply {
                    Tr::new("no reply", "応答なし")
                } else {
                    Tr::new("no image protocol", "画像のプロトコルなし")
                }
                .get();
                notes.push(tf!(
                    "{why}; set {PROTOCOL_ENV} to force one",
                    "{why}; {PROTOCOL_ENV} で指定できる"
                ));
            }
            let note = (!notes.is_empty()).then(|| notes.join("; "));
            let info = describe(&picker, note);
            (picker, info, None)
        }
        None => {
            let retry = Retry {
                replied: q.replied,
                forced,
            };
            if forced_protocol.or(q.replied) == Some(ProtocolType::Kitty) {
                // Kitty is told the cells an image takes, so a guessed cell
                // size cannot cut it off. Until a resize brings the real one.
                let picker = picker_for(GUESSED_CELL, q.replied, forced_protocol);
                let mut notes = vec![guessed_cell_note()];
                notes.extend(forced_by);
                let info = describe(&picker, Some(notes.join("; ")));
                return (picker, info, Some(retry));
            }
            // Other protocols would scale the image with a made-up cell
            // size (blurred, and cut off where it is too big), so stay with
            // halfblocks even if one is forced, until the size is known.
            (Picker::halfblocks(), no_cell_size_info(), Some(retry))
        }
    }
}

/// Description when the cell size is unknown: why, and what helps.
fn no_cell_size_info() -> String {
    tf!(
        "Halfblocks: no cell size; resize the pane or set e.g. {CELL_SIZE_ENV}=12x32",
        "Halfblocks: セルの大きさが不明; ペインの大きさを変えるか {CELL_SIZE_ENV}=12x32 などを設定"
    )
}

/// Note when the cell size is [`GUESSED_CELL`]: what gives the real one.
fn guessed_cell_note() -> String {
    tf!(
        "cell size guessed; resize the pane or set e.g. {CELL_SIZE_ENV}=12x32",
        "セルの大きさは推定; ペインの大きさを変えるか {CELL_SIZE_ENV}=12x32 などを設定"
    )
}

/// `KURA_CELL_SIZE`: the cell size in pixels as `WIDTHxHEIGHT`.
pub fn parse_cell_size(s: &str) -> Option<(u16, u16)> {
    let (w, h) = s.trim().split_once(['x', 'X'])?;
    let (w, h) = (w.trim().parse::<u16>().ok()?, h.trim().parse::<u16>().ok()?);
    (w > 0 && h > 0).then_some((w, h))
}

/// `forced by KURA_IMAGE_PROTOCOL`, or by the config file's setting.
fn forced_note(origin: Origin) -> String {
    tf!("forced by {}", "指定: {}", origin.describe(PROTOCOL_ENV))
}

fn describe(picker: &Picker, note: Option<String>) -> String {
    let fs = picker.font_size();
    let mut info = format!("{:?} {}x{}px", picker.protocol_type(), fs.width, fs.height);
    if let Some(n) = note {
        info.push_str(&format!(" ({n})"));
    }
    info
}

/// The picker for a known cell size: the forced protocol, else the one the
/// replies point to, else ratatui-image's guess from the environment.
fn picker_for(
    (w, h): (u16, u16),
    replied: Option<ProtocolType>,
    forced: Option<ProtocolType>,
) -> Picker {
    #[expect(deprecated, reason = "the font size is known: no terminal query")]
    let mut picker = Picker::from_fontsize(ratatui_image::FontSize::new(w, h));
    if let Some(p) = forced.or(replied) {
        picker.set_protocol_type(p);
    }
    picker
}

#[cfg(unix)]
fn query_terminal() -> Query {
    use ratatui_image::picker::cap_parser::{Parser, QueryStdioOptions};
    use std::io::Write;

    // Only for its side effects: tmux detection and enabling tmux
    // passthrough, which must happen before the query is sent.
    #[expect(deprecated, reason = "only for its side effects, see above")]
    let is_tmux = Picker::from_fontsize(FontSize::new(10, 20)).tmux_detected();

    // Like ratatui-image: WezTerm and Konsole get iTerm2 (from the env)
    // because their Kitty / Sixel support is incomplete.
    let env_set = |k: &str| std::env::var(k).is_ok_and(|v| !v.is_empty());
    let pixel_protocols_ok = !env_set("WEZTERM_EXECUTABLE") && !env_set("KONSOLE_VERSION");
    let mut options = QueryStdioOptions::default();
    if !pixel_protocols_ok {
        options.blacklist_protocols = vec![ProtocolType::Kitty, ProtocolType::Sixel];
    }
    let query = Parser::query(is_tmux, options);

    let mut out = std::io::stdout();
    let replies = if out
        .write_all(query.as_bytes())
        .and_then(|()| out.flush())
        .is_ok()
    {
        read_replies(pixel_protocols_ok)
    } else {
        Scan::default()
    };

    Query {
        cell_size: replies.replies.cell_size.or_else(cell_size_from_winsize),
        replied: choose_protocol(&replies.replies),
        no_reply: !replies.replies.status,
        typeahead: crate::input::typeahead_keys(&replies.input),
        picker: None,
    }
}

#[cfg(not(unix))]
fn query_terminal() -> Query {
    let picker = match Picker::from_query_stdio() {
        Ok(p) => (p, None),
        Err(e) => (Picker::halfblocks(), Some(format!("query failed: {e:?}"))),
    };
    Query {
        cell_size: None,
        replied: None,
        no_reply: false,
        typeahead: Vec::new(),
        picker: Some(picker),
    }
}

#[cfg(not(unix))]
pub fn cell_size_from_winsize() -> Option<(u16, u16)> {
    None
}

/// Give up on the terminal after this long, answered or not.
#[cfg(unix)]
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_millis(1000);
/// After the DSR reply, how long to wait for a Kitty reply that some
/// multiplexers forward late.
#[cfg(unix)]
const KITTY_GRACE: std::time::Duration = std::time::Duration::from_millis(150);

/// Read stdin until the replies are complete (see [`query_done`]) or the
/// deadline passes. Reads the file descriptor directly, so no byte is left
/// behind in a buffer the event loop cannot see.
#[cfg(unix)]
fn read_replies(kitty_queried: bool) -> Scan {
    use std::time::Instant;

    let start = Instant::now();
    let deadline = start + QUERY_DEADLINE;
    let mut buf = Vec::new();
    let mut status_at: Option<Instant> = None;
    loop {
        let scan = split_replies(&buf);
        let now = Instant::now();
        if scan.replies.status {
            status_at.get_or_insert(now);
        }
        let since_status = status_at.map(|t| now.duration_since(t));
        if now >= deadline || query_done(&scan, kitty_queried, since_status) {
            return scan.finish();
        }
        let mut wait = deadline - now;
        if let Some(s) = since_status {
            wait = wait.min(KITTY_GRACE.saturating_sub(s));
        }
        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = libc::c_int::try_from(wait.as_millis().max(1)).unwrap_or(libc::c_int::MAX);
        // SAFETY: `pfd` is one `pollfd` that we own, and the count given is 1.
        let ready = unsafe { libc::poll(&raw mut pfd, 1, ms) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return scan.finish();
        }
        if ready == 0 || pfd.revents & libc::POLLIN == 0 {
            continue;
        }
        let mut chunk = [0u8; 256];
        // SAFETY: `chunk` is a live buffer of `chunk.len()` bytes; `read` writes
        // at most that many.
        let n = unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
        let n = match usize::try_from(n) {
            Ok(n) if n > 0 => n,
            _ => return scan.finish(),
        };
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// Whether to stop reading: the DSR reply (sent last) has arrived, no reply
/// is half-read, and either Kitty has answered, was not asked, or had
/// [`KITTY_GRACE`] to do so.
#[cfg(unix)]
fn query_done(scan: &Scan, kitty_queried: bool, since_status: Option<std::time::Duration>) -> bool {
    scan.replies.status
        && (!scan.partial || scan.lone_esc)
        && (scan.replies.kitty_answered
            || !kitty_queried
            || since_status.is_some_and(|s| s >= KITTY_GRACE))
}

/// Cell size from the window size in pixels, for terminals that do not
/// answer `CSI 16 t`.
#[cfg(unix)]
pub fn cell_size_from_winsize() -> Option<(u16, u16)> {
    // SAFETY: `winsize` is plain integers; all-zero is a valid value.
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: `TIOCGWINSZ` writes one `winsize` through the pointer, and `ws`
    // is one that we own.
    if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } != 0 {
        return None;
    }
    if ws.ws_xpixel == 0 || ws.ws_ypixel == 0 || ws.ws_col == 0 || ws.ws_row == 0 {
        return None;
    }
    Some((ws.ws_xpixel / ws.ws_col, ws.ws_ypixel / ws.ws_row))
}

/// The protocol the replies point to, best first; `None` leaves the guess
/// from the environment (e.g. iTerm2) in place.
fn choose_protocol(r: &Replies) -> Option<ProtocolType> {
    if r.kitty {
        Some(ProtocolType::Kitty)
    } else if r.sixel {
        Some(ProtocolType::Sixel)
    } else {
        None
    }
}

fn parse_protocol(s: &str) -> Option<ProtocolType> {
    match s.trim().to_lowercase().as_str() {
        "kitty" => Some(ProtocolType::Kitty),
        "sixel" => Some(ProtocolType::Sixel),
        "iterm2" | "iterm" => Some(ProtocolType::Iterm2),
        "halfblocks" | "halfblock" | "none" => Some(ProtocolType::Halfblocks),
        _ => None,
    }
}

/// What the terminal told us.
#[derive(Debug, Default, PartialEq)]
pub struct Replies {
    /// The Kitty graphics query was answered (OK or an error).
    pub kitty_answered: bool,
    /// The Kitty graphics query was answered with OK.
    pub kitty: bool,
    /// DA1 lists Sixel (attribute 4).
    pub sixel: bool,
    /// Cell size in pixels (width, height) from `CSI 6 ; h ; w t`.
    pub cell_size: Option<(u16, u16)>,
    /// The DSR reply (`CSI 0 n`) arrived.
    pub status: bool,
}

/// Bytes read from stdin while querying, split into replies and user input.
#[derive(Debug, Default, PartialEq)]
pub struct Scan {
    pub replies: Replies,
    /// Everything that is not a reply (keys typed meanwhile), in order.
    pub input: Vec<u8>,
    /// The bytes end in the middle of an escape sequence. It is left out of
    /// `input`; once more bytes arrive the whole buffer is split again.
    pub partial: bool,
    /// The held-back tail is a single Esc: once the replies are complete it
    /// can only be the Esc key.
    pub lone_esc: bool,
}

impl Scan {
    /// Final result when reading stops: a trailing lone Esc is the Esc key;
    /// any other unfinished sequence is dropped (read as keys, its `?`,
    /// digits, … would trigger commands).
    pub fn finish(mut self) -> Scan {
        if self.lone_esc {
            self.input.push(ESC);
        }
        self.partial = false;
        self.lone_esc = false;
        self
    }
}

const ESC: u8 = 0x1b;

/// Split the bytes read so far into the terminal's replies and the user's
/// key presses. Recognised as replies: APC (Kitty `ESC _ G … ESC \`), OSC and
/// DCS strings, DA1 (`CSI ? … c`), cell size (`CSI 6 ; h ; w t`) and DSR
/// (`CSI 0 n` / `CSI 3 n`). Everything else, including CSI sequences typed by
/// the user such as arrow keys, is kept as input.
pub fn split_replies(buf: &[u8]) -> Scan {
    let mut scan = Scan::default();
    let mut i = 0;
    while i < buf.len() {
        if buf[i] != ESC {
            scan.input.push(buf[i]);
            i += 1;
            continue;
        }
        let Some(&kind) = buf.get(i + 1) else {
            scan.partial = true;
            scan.lone_esc = true;
            break;
        };
        match kind {
            // String sequences, terminated by ST (`ESC \`) or, for OSC, BEL.
            b'_' | b']' | b'P' => {
                let body_start = i + 2;
                let Some((body_end, next)) = find_string_end(buf, body_start, kind == b']') else {
                    scan.partial = true;
                    break;
                };
                let body = &buf[body_start..body_end];
                if kind == b'_' && body.first() == Some(&b'G') && contains(body, b"i=31") {
                    scan.replies.kitty_answered = true;
                    if contains(body, b";OK") {
                        scan.replies.kitty = true;
                    }
                }
                i = next;
            }
            b'[' => {
                // Parameter / intermediate bytes, then a final byte.
                let Some(fin) = (i + 2..buf.len()).find(|&j| !(0x20..=0x3f).contains(&buf[j]))
                else {
                    scan.partial = true;
                    break;
                };
                let params = &buf[i + 2..fin];
                if classify_csi(params, buf[fin], &mut scan.replies) {
                    i = fin + 1;
                } else {
                    scan.input.extend_from_slice(&buf[i..=fin]);
                    i = fin + 1;
                }
            }
            _ => {
                // Esc pressed on its own, or Alt+key: user input.
                scan.input.push(ESC);
                i += 1;
            }
        }
    }
    scan
}

/// End of a string sequence starting at `from`: (end of body, index after
/// the terminator).
fn find_string_end(buf: &[u8], from: usize, bel_ends: bool) -> Option<(usize, usize)> {
    (from..buf.len()).find_map(|j| match buf[j] {
        0x07 if bel_ends => Some((j, j + 1)),
        ESC if buf.get(j + 1) == Some(&b'\\') => Some((j, j + 2)),
        _ => None,
    })
}

/// Record a CSI sequence if it is one of the replies; false if it is not.
fn classify_csi(params: &[u8], fin: u8, r: &mut Replies) -> bool {
    let text = std::str::from_utf8(params).unwrap_or("");
    match fin {
        b'c' if text.starts_with('?') => {
            r.sixel |= text[1..].split(';').any(|p| p == "4");
            true
        }
        b't' => {
            let nums: Vec<&str> = text.split(';').collect();
            match nums[..] {
                ["6", h, w] => {
                    if let (Ok(h), Ok(w)) = (h.parse::<u16>(), w.parse::<u16>()) {
                        if h > 0 && w > 0 {
                            r.cell_size = Some((w, h));
                        }
                    }
                    true
                }
                _ => false,
            }
        }
        b'n' if text == "0" || text == "3" => {
            r.status = true;
            true
        }
        _ => false,
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// What [`detect`] gives in a herdr plugin pane: Kitty answered, no cell
/// size.
#[cfg(test)]
pub(crate) fn detected_in_a_herdr_plugin_pane() -> (Picker, String, Option<Retry>) {
    let q = Query {
        cell_size: None,
        replied: Some(ProtocolType::Kitty),
        no_reply: false,
        typeahead: Vec::new(),
        picker: None,
    };
    from_query(&q, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KITTY_OK: &[u8] = b"\x1b_Gi=31;OK\x1b\\";
    const DA1_SIXEL: &[u8] = b"\x1b[?62;4;22c";
    const CELL: &[u8] = b"\x1b[6;20;10t";
    const DSR: &[u8] = b"\x1b[0n";

    fn cat(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[test]
    fn full_reply_is_parsed_with_no_input() {
        let s = split_replies(&cat(&[KITTY_OK, DA1_SIXEL, CELL, DSR]));
        assert_eq!(
            s.replies,
            Replies {
                kitty_answered: true,
                kitty: true,
                sixel: true,
                cell_size: Some((10, 20)),
                status: true,
            }
        );
        assert!(s.input.is_empty());
        assert!(!s.partial);
    }

    #[test]
    fn keys_before_between_and_after_replies_are_kept_in_order() {
        let s = split_replies(&cat(&[b"j", KITTY_OK, b"k", DA1_SIXEL, CELL, DSR, b"q"]));
        assert_eq!(s.input, b"jkq");
        assert!(s.replies.kitty && s.replies.status);
    }

    #[test]
    fn key_typed_before_a_kitty_answering_terminal_replies_is_kept() {
        let ghostty = split_replies(&cat(&[b"j", KITTY_OK, DA1_SIXEL, CELL, DSR]));
        // herdr: cell size and DSR first, Kitty and DA1 a little later.
        let herdr = split_replies(&cat(&[b"j", CELL, DSR, KITTY_OK, b"\x1b[?62;22c"]));
        for s in [ghostty, herdr] {
            assert_eq!(s.input, b"j");
            assert!(s.replies.kitty && s.replies.status);
            assert_eq!(crate::input::typeahead_keys(&s.input), [KeyCode::Char('j')]);
        }
    }

    #[test]
    fn user_csi_sequences_are_input_not_replies() {
        // Arrow up, Delete, and a DSR-looking-but-different `CSI 6 n`.
        let s = split_replies(&cat(&[b"\x1b[A", b"\x1b[3~", DSR]));
        assert_eq!(s.input, b"\x1b[A\x1b[3~");
        assert!(s.replies.status);
    }

    #[test]
    fn lone_escape_and_alt_key_are_input() {
        let s = split_replies(&cat(&[DSR, b"\x1bj"]));
        assert_eq!(s.input, b"\x1bj");
    }

    #[test]
    fn incomplete_sequence_at_the_end_is_partial_and_held_back() {
        let s = split_replies(b"j\x1b_Gi=31;O");
        assert!(s.partial);
        assert_eq!(s.input, b"j");
        assert!(!s.replies.kitty_answered);

        let s = split_replies(b"j\x1b[?62");
        assert!(s.partial);
        assert_eq!(s.input, b"j");

        // A trailing Esc may be the start of a reply, too.
        assert!(split_replies(b"\x1b").partial);
    }

    #[test]
    fn finish_keeps_a_trailing_esc_key_and_drops_other_fragments() {
        let s = split_replies(&cat(&[DSR, b"\x1b"])).finish();
        assert_eq!(s.input, b"\x1b");
        assert!(!s.partial);
        // No reply at all, only Esc pressed.
        assert_eq!(split_replies(b"\x1b").finish().input, b"\x1b");
        // A reply cut off by the deadline is not turned into keys.
        assert_eq!(split_replies(b"j\x1b[?62").finish().input, b"j");
    }

    #[test]
    fn kitty_error_counts_as_answered_but_not_supported() {
        let s = split_replies(b"\x1b_Gi=31;ENOTSUPPORTED:\x1b\\");
        assert!(s.replies.kitty_answered);
        assert!(!s.replies.kitty);
    }

    #[test]
    fn da1_without_sixel_and_other_strings_are_consumed() {
        let s = split_replies(b"\x1b[?62;22c\x1b]11;rgb:0/0/0\x07\x1bP1$r0m\x1b\\");
        assert!(!s.replies.sixel);
        assert!(s.input.is_empty());
        // Attribute 42 is not 4.
        assert!(!split_replies(b"\x1b[?62;42c").replies.sixel);
    }

    #[test]
    fn protocol_choice_prefers_kitty_then_sixel() {
        let mut r = Replies {
            sixel: true,
            ..Replies::default()
        };
        assert_eq!(choose_protocol(&r), Some(ProtocolType::Sixel));
        r.kitty = true;
        assert_eq!(choose_protocol(&r), Some(ProtocolType::Kitty));
        assert_eq!(choose_protocol(&Replies::default()), None);
    }

    #[cfg(unix)]
    #[test]
    fn query_is_done_after_dsr_and_kitty_or_its_grace_period() {
        use std::time::Duration;
        let dsr_only = split_replies(DSR);
        assert!(!query_done(&dsr_only, true, Some(Duration::ZERO)));
        assert!(query_done(&dsr_only, true, Some(KITTY_GRACE)));
        assert!(query_done(&dsr_only, false, Some(Duration::ZERO)));
        assert!(query_done(
            &split_replies(&cat(&[KITTY_OK, DSR])),
            true,
            Some(Duration::ZERO)
        ));
        // Nothing yet, or a reply still coming in.
        assert!(!query_done(&split_replies(b""), true, None));
        let partial = split_replies(&cat(&[DSR, b"\x1b_Gi=31"]));
        assert!(!query_done(&partial, true, Some(KITTY_GRACE)));
        // A trailing Esc after the DSR reply does not hold things up.
        let esc = split_replies(&cat(&[KITTY_OK, DSR, b"\x1b"]));
        assert!(query_done(&esc, true, Some(Duration::ZERO)));
    }

    fn query(cell_size: Option<(u16, u16)>, replied: Option<ProtocolType>) -> Query {
        Query {
            cell_size,
            replied,
            no_reply: false,
            typeahead: Vec::new(),
            picker: None,
        }
    }

    #[test]
    fn known_cell_size_uses_the_replied_protocol() {
        let kitty = query(Some((12, 32)), Some(ProtocolType::Kitty));
        let (picker, info, retry) = from_query(&kitty, None, None);
        assert_eq!(picker.protocol_type(), ProtocolType::Kitty);
        assert_eq!(info, "Kitty 12x32px");
        assert_eq!(retry, None);

        let (picker, info, _) = from_query(&kitty, Some((ProtocolType::Sixel, Origin::Env)), None);
        assert_eq!(picker.protocol_type(), ProtocolType::Sixel);
        assert_eq!(info, format!("Sixel 12x32px (forced by {PROTOCOL_ENV})"));
    }

    #[test]
    fn halfblocks_with_a_known_cell_size_says_why_and_what_helps() {
        let silent = Query {
            no_reply: true,
            ..query(Some((10, 20)), None)
        };
        let (picker, info, _) = from_query(&silent, None, None);
        assert_eq!(picker.protocol_type(), ProtocolType::Halfblocks);
        assert_eq!(
            info,
            format!("Halfblocks 10x20px (no reply; set {PROTOCOL_ENV} to force one)")
        );
        let (_, info, _) = from_query(&query(Some((10, 20)), None), None, None);
        assert!(info.contains("(no image protocol; set"), "{info}");
    }

    #[test]
    fn kitty_without_a_cell_size_is_used_with_a_guess_until_a_resize() {
        // herdr's plugin panes (#242): Kitty answered, but no `CSI 16 t`
        // reply and no pixels in the window size, also later.
        let (picker, info, retry) = from_query(&query(None, Some(ProtocolType::Kitty)), None, None);
        assert_eq!(picker.protocol_type(), ProtocolType::Kitty);
        let fs = picker.font_size();
        assert_eq!((fs.width, fs.height), GUESSED_CELL);
        assert!(
            info.starts_with("Kitty 8x16px (cell size guessed"),
            "{info}"
        );
        assert!(
            info.contains("resize the pane") && info.contains(CELL_SIZE_ENV),
            "{info}"
        );

        // The guess is kept only until the real size is known.
        let (picker, info) = retry.unwrap().with_cell_size((12, 32));
        assert_eq!(picker.protocol_type(), ProtocolType::Kitty);
        assert_eq!(
            (picker.font_size().width, picker.font_size().height),
            (12, 32)
        );
        assert_eq!(info, "Kitty 12x32px");

        // Kitty forced: the same, and the footer says it was forced.
        let (picker, info, retry) = from_query(
            &query(None, None),
            Some((ProtocolType::Kitty, Origin::Env)),
            None,
        );
        assert_eq!(picker.protocol_type(), ProtocolType::Kitty);
        assert!(info.contains("cell size guessed"), "{info}");
        assert!(info.contains("forced by"), "{info}");
        assert!(retry.is_some());
    }

    #[test]
    fn other_protocols_without_a_cell_size_fall_back_to_halfblocks() {
        // Sixel only, or no image protocol at all: a guessed size would
        // blur the image and cut it off.
        for replied in [Some(ProtocolType::Sixel), None] {
            let (picker, info, retry) = from_query(&query(None, replied), None, None);
            assert_eq!(picker.protocol_type(), ProtocolType::Halfblocks);
            assert!(info.starts_with("Halfblocks: no cell size"), "{info}");
            assert!(
                info.contains("resize the pane") && info.contains(CELL_SIZE_ENV),
                "{info}"
            );
            assert!(retry.is_some());
        }
        let (_, _, retry) = from_query(&query(None, Some(ProtocolType::Sixel)), None, None);
        let (picker, _) = retry.unwrap().with_cell_size((12, 32));
        assert_eq!(picker.protocol_type(), ProtocolType::Sixel);
    }

    #[test]
    fn a_forced_protocol_waits_for_the_cell_size() {
        // A made-up cell size would blur the image and cut it off.
        let (picker, info, retry) = from_query(
            &query(None, Some(ProtocolType::Kitty)),
            Some((ProtocolType::Sixel, Origin::Env)),
            None,
        );
        assert_eq!(picker.protocol_type(), ProtocolType::Halfblocks);
        assert!(info.contains(CELL_SIZE_ENV), "{info}");

        let (picker, info) = retry.unwrap().with_cell_size((12, 32));
        assert_eq!(picker.protocol_type(), ProtocolType::Sixel);
        assert_eq!(info, format!("Sixel 12x32px (forced by {PROTOCOL_ENV})"));
    }

    #[test]
    fn forced_halfblocks_need_no_cell_size() {
        let (picker, info, retry) = from_query(
            &query(None, Some(ProtocolType::Kitty)),
            Some((ProtocolType::Halfblocks, Origin::Env)),
            None,
        );
        assert_eq!(picker.protocol_type(), ProtocolType::Halfblocks);
        assert_eq!(
            info,
            format!("Halfblocks 10x20px (forced by {PROTOCOL_ENV})")
        );
        assert_eq!(retry, None);
    }

    #[test]
    fn cell_size_from_the_env_wins_over_the_terminal() {
        let (picker, info, retry) = from_query(
            &query(None, Some(ProtocolType::Kitty)),
            None,
            Some(((12, 32), Origin::Env)),
        );
        assert_eq!(picker.protocol_type(), ProtocolType::Kitty);
        assert_eq!(
            info,
            format!("Kitty 12x32px (cell size from {CELL_SIZE_ENV})")
        );
        assert_eq!(retry, None);

        let (picker, _, _) = from_query(
            &query(Some((10, 20)), None),
            None,
            Some(((9, 18), Origin::Env)),
        );
        assert_eq!(
            (picker.font_size().width, picker.font_size().height),
            (9, 18)
        );
    }

    #[test]
    fn settings_from_the_config_file_say_so() {
        let config = Origin::Config {
            section: "preview",
            key: "image_protocol",
        };
        let cell = Origin::Config {
            section: "preview",
            key: "cell_size",
        };
        let kitty = query(Some((12, 32)), Some(ProtocolType::Kitty));
        let (_, info, _) = from_query(&kitty, Some((ProtocolType::Sixel, config)), None);
        assert_eq!(
            info,
            "Sixel 12x32px (forced by preview.image_protocol in the config file)"
        );
        let (_, info, _) = from_query(&kitty, None, Some(((9, 18), cell)));
        assert_eq!(
            info,
            "Kitty 9x18px (cell size from preview.cell_size in the config file)"
        );
        // Still so once the cell size becomes known.
        let (_, _, retry) = from_query(
            &query(None, Some(ProtocolType::Kitty)),
            Some((ProtocolType::Sixel, config)),
            None,
        );
        let (_, info) = retry.unwrap().with_cell_size((12, 32));
        assert_eq!(
            info,
            "Sixel 12x32px (forced by preview.image_protocol in the config file)"
        );
    }

    #[test]
    fn cell_size_parsing() {
        assert_eq!(parse_cell_size("12x32"), Some((12, 32)));
        assert_eq!(parse_cell_size(" 9 X 18 "), Some((9, 18)));
        for bad in ["", "12", "12x", "x32", "0x32", "12x0", "axb", "12x32x1"] {
            assert_eq!(parse_cell_size(bad), None, "{bad}");
        }
    }

    #[test]
    fn protocol_parsing() {
        assert_eq!(parse_protocol("Kitty"), Some(ProtocolType::Kitty));
        assert_eq!(parse_protocol(" sixel "), Some(ProtocolType::Sixel));
        assert_eq!(parse_protocol("bogus"), None);
    }
}
