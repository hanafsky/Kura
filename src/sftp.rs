//! An SFTP (version 3) client: a remote [`Fs`] spoken over a byte stream,
//! normally the standard input / output of `ssh -s <host> sftp` (see
//! [`crate::ssh`]).
//!
//! Requests are synchronous: one caller at a time holds the session, sends
//! its requests and waits for the replies. Reads and writes of file contents
//! send several requests before waiting ([`PIPELINE`] chunks of [`CHUNK`]
//! bytes), so a large file does not cost one round trip per chunk. Replies
//! are read and requests written on background threads, which lets a
//! request give up after [`REPLY_TIMEOUT`] instead of freezing kura on a
//! dead connection, whether the server stopped answering or stopped
//! reading. A connection given up on is closed (`ssh` is stopped).

use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::i18n::Tr;
use crate::vfs::{Entry, FileKind, Fs, Metadata};

/// Packet types (draft-ietf-secsh-filexfer-02, SFTP version 3).
mod fxp {
    pub const INIT: u8 = 1;
    pub const VERSION: u8 = 2;
    pub const OPEN: u8 = 3;
    pub const CLOSE: u8 = 4;
    pub const READ: u8 = 5;
    pub const WRITE: u8 = 6;
    pub const LSTAT: u8 = 7;
    pub const SETSTAT: u8 = 9;
    pub const OPENDIR: u8 = 11;
    pub const READDIR: u8 = 12;
    pub const REMOVE: u8 = 13;
    pub const MKDIR: u8 = 14;
    pub const RMDIR: u8 = 15;
    pub const REALPATH: u8 = 16;
    pub const STAT: u8 = 17;
    pub const RENAME: u8 = 18;
    pub const READLINK: u8 = 19;
    pub const SYMLINK: u8 = 20;
    pub const EXTENDED: u8 = 200;
    pub const STATUS: u8 = 101;
    pub const HANDLE: u8 = 102;
    pub const DATA: u8 = 103;
    pub const NAME: u8 = 104;
    pub const ATTRS: u8 = 105;
    pub const EXTENDED_REPLY: u8 = 201;
}

/// Status codes of `SSH_FXP_STATUS`.
mod status {
    pub const OK: u32 = 0;
    pub const EOF: u32 = 1;
    pub const NO_SUCH_FILE: u32 = 2;
    pub const PERMISSION_DENIED: u32 = 3;
    pub const OP_UNSUPPORTED: u32 = 8;
}

/// Flags of `SSH_FXP_OPEN`.
mod open {
    pub const READ: u32 = 0x01;
    pub const WRITE: u32 = 0x02;
    pub const CREAT: u32 = 0x08;
    pub const TRUNC: u32 = 0x10;
    pub const EXCL: u32 = 0x20;
}

/// Which fields of an attribute block are present.
mod attr {
    pub const SIZE: u32 = 0x01;
    pub const UIDGID: u32 = 0x02;
    pub const PERMISSIONS: u32 = 0x04;
    pub const ACMODTIME: u32 = 0x08;
    pub const EXTENDED: u32 = 0x8000_0000;
}

/// Bytes asked for or sent per READ / WRITE request (servers accept at
/// least 32 KiB).
pub const CHUNK: usize = 32 * 1024;
/// READ / WRITE requests sent before waiting for their replies.
pub const PIPELINE: usize = 16;
/// Longest packet accepted. A length beyond it means the stream is not
/// SFTP, typically text printed by the remote shell's startup files.
const MAX_PACKET: usize = 1024 * 1024;
/// How long a request waits for its reply once connected, and how long
/// writing one request (at most a [`CHUNK`] and its header) may take
/// before the server is taken to have stopped reading. One limit for both:
/// either way the connection is stuck, and the limit is for a stuck
/// connection, not for how long a whole transfer takes.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a wait goes on before `Esc` (during a copy with a progress)
/// may give it up, closing the connection (see [`crate::progress`]).
/// Shorter waits end by themselves and the copy stops at its next chunk;
/// long enough that a slow but working link (one [`PIPELINE`] of replies
/// can take seconds) is not cut by an ordinary `Esc`.
const CANCEL_AFTER: Duration = Duration::from_secs(5);
/// How often a wait looks for `Esc`.
const WAIT_SLICE: Duration = Duration::from_millis(100);

/// Why a connection was given up on: the server stopped answering or
/// stopped reading what kura sends.
pub const STALLED: Tr = Tr::new(
    "The server stopped responding; disconnected (S to reconnect)",
    "サーバーが応答しないので接続を切った（S で接続し直せる）",
);
/// Why an ssh host is not used now: a copy (a task) is in a request to it,
/// and kura does not wait for that, so that it keeps responding.
pub const BUSY: Tr = Tr::new(
    "Busy: a copy is using this host; try again when it is done",
    "使用中: この接続先はコピーに使っている。終わってからもう一度",
);
/// How long a request off a task's thread waits for the connection while
/// a task holds it before it is [`BUSY`]. A task holds it for one
/// [`PIPELINE`] of chunks (512 KiB) at a time and lets a waiting request
/// in between: long enough for that at 256 KiB/s, so that browsing during
/// an ordinary upload is not refused, short of [`CANCEL_AFTER`].
const BUSY_AFTER: Duration = Duration::from_secs(2);

/// How long a connection waits: [`REPLY_TIMEOUT`], [`CANCEL_AFTER`],
/// [`BUSY_AFTER`] and [`WALK_TURN`] ([`Limits::default`]); the tests pass
/// their own.
#[derive(Clone, Copy, Debug)]
struct Limits {
    reply: Duration,
    cancel_after: Duration,
    busy_after: Duration,
    walk_turn: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            reply: REPLY_TIMEOUT,
            cancel_after: CANCEL_AFTER,
            busy_after: BUSY_AFTER,
            walk_turn: WALK_TURN,
        }
    }
}
/// Longest a request and the walk of `I` wait for each other's turn
/// ([`Inner::lock_yielding`]).
const WALK_TURN: Duration = Duration::from_millis(100);
/// Why an ssh host is not used now: adding up a folder (`I`) is in a
/// request to it that has not been answered for a while.
pub const BUSY_COUNTING: Tr = Tr::new(
    "Busy: adding up a folder (I) on this host; the server is not answering",
    "使用中: この接続先でフォルダの合計（I）を計算している。サーバーが応答しない",
);
/// Why a connection was closed: `Esc` while the server was not answering.
pub const CANCELLED: Tr = Tr::new(
    "Cancelled while the server was not responding; disconnected (S to reconnect)",
    "サーバーの応答を待つ間に止めたので接続を切った（S で接続し直せる）",
);

/// The screen text for an error message of this module (which is in
/// English, like the OS's), if it has one.
/// The error for [`BUSY`].
pub fn busy() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, BUSY.en)
}

/// The error for [`BUSY_COUNTING`].
fn busy_counting() -> io::Error {
    io::Error::new(io::ErrorKind::WouldBlock, BUSY_COUNTING.en)
}

/// Whether `e` is [`BUSY`]: an ssh host in use by a copy, not an answer.
pub fn is_busy(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::WouldBlock && e.to_string() == BUSY.en
}

pub fn localized(reason: &str) -> Option<&'static str> {
    [STALLED, CANCELLED, BUSY, BUSY_COUNTING]
        .into_iter()
        .find(|t| t.en == reason)
        .map(Tr::get)
}

fn stalled() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, STALLED.en)
}

/// The message for a stream that is not SFTP.
pub const NOT_SFTP: &str =
    "Unexpected data from the server (does the remote shell print text at login?)";

fn protocol_error(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

/// A decoded reply (the request id already matched).
#[derive(Debug)]
enum Reply {
    Status(u32, String),
    Handle(Vec<u8>),
    Data(Vec<u8>),
    Name(Vec<(Vec<u8>, Attrs)>),
    Attrs(Attrs),
    /// The data of an `SSH_FXP_EXTENDED_REPLY`.
    Extended(Vec<u8>),
}

/// The attributes kura uses. Missing fields are `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Attrs {
    size: Option<u64>,
    permissions: Option<u32>,
    mtime: Option<u32>,
}

impl Attrs {
    fn kind(&self) -> FileKind {
        match self.permissions.map(|p| p & 0o170_000) {
            Some(0o040_000) => FileKind::Dir,
            Some(0o120_000) => FileKind::Symlink,
            _ => FileKind::File,
        }
    }

    fn metadata(&self) -> Metadata {
        Metadata {
            kind: self.kind(),
            len: self.size.unwrap_or(0),
            modified: self
                .mtime
                .map(|t| UNIX_EPOCH + Duration::from_secs(u64::from(t))),
            created: None,
            mode: self.permissions.map(|p| p & 0o7777),
        }
    }
}

/// Reads the fields of a packet in order.
struct Cursor<'a> {
    buf: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        if self.buf.len() < n {
            return Err(protocol_error("Truncated reply from the server"));
        }
        let (head, rest) = self.buf.split_at(n);
        self.buf = rest;
        Ok(head)
    }

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> io::Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from(self.u32()?) << 32 | u64::from(self.u32()?))
    }

    fn string(&mut self) -> io::Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    fn attrs(&mut self) -> io::Result<Attrs> {
        let flags = self.u32()?;
        let mut a = Attrs::default();
        if flags & attr::SIZE != 0 {
            a.size = Some(self.u64()?);
        }
        if flags & attr::UIDGID != 0 {
            self.u32()?;
            self.u32()?;
        }
        if flags & attr::PERMISSIONS != 0 {
            a.permissions = Some(self.u32()?);
        }
        if flags & attr::ACMODTIME != 0 {
            self.u32()?; // atime
            a.mtime = Some(self.u32()?);
        }
        if flags & attr::EXTENDED != 0 {
            for _ in 0..self.u32()? {
                self.string()?;
                self.string()?;
            }
        }
        Ok(a)
    }
}

fn put_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_be_bytes());
}

fn put_u64(buf: &mut Vec<u8>, v: u64) {
    buf.extend_from_slice(&v.to_be_bytes());
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "SFTP strings (names, paths, handles, chunks) are far below 4 GiB"
)]
fn put_bytes(buf: &mut Vec<u8>, b: &[u8]) {
    put_u32(buf, b.len() as u32);
    buf.extend_from_slice(b);
}

fn put_path(buf: &mut Vec<u8>, p: &Path) {
    put_bytes(buf, p.as_os_str().as_bytes());
}

/// The extension that tells the free space of a disk (OpenSSH's
/// `PROTOCOL`, section "statvfs@openssh.com").
const STATVFS: &str = "statvfs@openssh.com";

/// The (name, version) pairs at the end of `SSH_FXP_VERSION`; stops at the
/// first one cut short.
fn extensions(mut c: Cursor<'_>) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        if c.buf.is_empty() {
            return None;
        }
        Some((c.string().ok()?, c.string().ok()?))
    })
}

/// Bytes free for the user in a `statvfs@openssh.com` reply: `f_bavail`
/// blocks of `f_frsize` bytes (of the eleven 64-bit fields `f_bsize`,
/// `f_frsize`, `f_blocks`, `f_bfree`, `f_bavail`, ...).
fn statvfs_free(data: &[u8]) -> io::Result<u64> {
    let mut c = Cursor { buf: data };
    let bsize = c.u64()?;
    let frsize = c.u64()?;
    // Some servers leave the fragment size out.
    let frsize = if frsize == 0 { bsize } else { frsize };
    let _blocks = c.u64()?;
    let _bfree = c.u64()?;
    let bavail = c.u64()?;
    Ok(bavail.saturating_mul(frsize))
}

/// Parse a reply packet (type, id, payload) into its id and contents.
fn parse_reply(packet: &[u8]) -> io::Result<(u32, Reply)> {
    let mut c = Cursor { buf: packet };
    let ty = c.u8()?;
    let id = c.u32()?;
    let reply = match ty {
        fxp::STATUS => {
            let code = c.u32()?;
            // Version 3 servers may leave out the message and language.
            let msg = c.string().unwrap_or_default();
            Reply::Status(code, String::from_utf8_lossy(msg).into_owned())
        }
        fxp::HANDLE => Reply::Handle(c.string()?.to_vec()),
        fxp::DATA => Reply::Data(c.string()?.to_vec()),
        fxp::NAME => {
            let n = c.u32()?;
            let mut names = Vec::with_capacity(n.min(1024) as usize);
            for _ in 0..n {
                let name = c.string()?.to_vec();
                c.string()?; // long name (`ls -l` style)
                names.push((name, c.attrs()?));
            }
            Reply::Name(names)
        }
        fxp::ATTRS => Reply::Attrs(c.attrs()?),
        fxp::EXTENDED_REPLY => Reply::Extended(c.buf.to_vec()),
        _ => return Err(protocol_error("Unexpected reply from the server")),
    };
    Ok((id, reply))
}

/// The error for a non-OK status.
fn status_error(code: u32, msg: &str) -> io::Error {
    let (kind, default) = match code {
        status::EOF => (io::ErrorKind::UnexpectedEof, "End of file"),
        status::NO_SUCH_FILE => (io::ErrorKind::NotFound, "No such file"),
        status::PERMISSION_DENIED => (io::ErrorKind::PermissionDenied, "Permission denied"),
        status::OP_UNSUPPORTED => (io::ErrorKind::Unsupported, "Not supported by the server"),
        _ => (io::ErrorKind::Other, "Failure"),
    };
    let text = if msg.trim().is_empty() {
        default
    } else {
        msg.trim()
    };
    io::Error::new(kind, text.to_string())
}

fn unexpected() -> io::Error {
    protocol_error("Unexpected reply from the server")
}

fn expect_ok(reply: Reply) -> io::Result<()> {
    match reply {
        Reply::Status(status::OK, _) => Ok(()),
        Reply::Status(code, msg) => Err(status_error(code, &msg)),
        _ => Err(unexpected()),
    }
}

fn expect_handle(reply: Reply) -> io::Result<Vec<u8>> {
    match reply {
        Reply::Handle(h) => Ok(h),
        Reply::Status(code, msg) => Err(status_error(code, &msg)),
        _ => Err(unexpected()),
    }
}

fn expect_attrs(reply: Reply) -> io::Result<Attrs> {
    match reply {
        Reply::Attrs(a) => Ok(a),
        Reply::Status(code, msg) => Err(status_error(code, &msg)),
        _ => Err(unexpected()),
    }
}

/// The single name of a REALPATH / READLINK reply.
fn expect_one_name(reply: Reply) -> io::Result<PathBuf> {
    match reply {
        Reply::Name(names) if names.len() == 1 => {
            let (name, _) = &names[0];
            Ok(PathBuf::from(OsStr::from_bytes(name)))
        }
        Reply::Status(code, msg) => Err(status_error(code, &msg)),
        _ => Err(unexpected()),
    }
}

/// Read one length-prefixed packet. `Ok(None)` at a clean end of stream.
fn read_packet(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > MAX_PACKET {
        return Err(protocol_error(NOT_SFTP));
    }
    let mut packet = vec![0; len];
    r.read_exact(&mut packet)?;
    Ok(Some(packet))
}

/// Read packets from `r` on a background thread until the stream ends or
/// breaks; the last message is the error that ended it.
fn spawn_reader(mut r: impl Read + Send + 'static) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || loop {
        let packet = match read_packet(&mut r) {
            Ok(Some(p)) => Ok(p),
            Ok(None) => Err(closed()),
            Err(e) if is_disconnect(&e) => Err(closed()),
            Err(e) => Err(e),
        };
        let end = packet.is_err();
        if tx.send(packet).is_err() || end {
            return;
        }
    });
    rx
}

/// Write the packets sent on the returned channel to `w` on a background
/// thread, answering each with the result on the other. The thread ends
/// (closing `w`) when the sender is dropped or a write fails. It is never
/// joined: a write the server does not read blocks until `ssh` is killed,
/// and with a shared connection (`ControlMaster`) maybe not even then.
fn spawn_writer(
    mut w: impl Write + Send + 'static,
) -> (mpsc::Sender<Vec<u8>>, mpsc::Receiver<io::Result<()>>) {
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        for packet in rx {
            let res = w.write_all(&packet).and_then(|()| w.flush());
            let end = res.is_err();
            if done_tx.send(res).is_err() || end {
                return;
            }
        }
    });
    (tx, done_rx)
}

/// How a wait on a background thread ended without a value.
enum Waited {
    /// The limit passed.
    TimedOut,
    /// The thread ended.
    Closed,
    /// The task was cancelled, or `Esc` pressed (see
    /// [`crate::progress::cancel_while_waiting`]).
    Cancelled,
}

/// The next value from `rx`, waiting at most `limit` (`None`: forever).
/// After `cancel_after` ([`CANCEL_AFTER`]), a cancelled task (or `Esc`)
/// gives the wait up.
fn wait_cancelling_after<T>(
    rx: &mpsc::Receiver<T>,
    limit: Option<Duration>,
    cancel_after: Duration,
) -> Result<T, Waited> {
    let started = Instant::now();
    loop {
        let elapsed = started.elapsed();
        let slice = match limit {
            Some(l) if elapsed >= l => return Err(Waited::TimedOut),
            Some(l) => WAIT_SLICE.min(l.saturating_sub(elapsed)),
            None => WAIT_SLICE,
        };
        match rx.recv_timeout(slice) {
            Ok(v) => return Ok(v),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Waited::Closed),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if started.elapsed() >= cancel_after && crate::progress::cancel_while_waiting() {
            return Err(Waited::Cancelled);
        }
    }
}

/// The connection: requests out, replies in.
struct Session {
    /// Requests for the writing thread ([`spawn_writer`]).
    requests: mpsc::Sender<Vec<u8>>,
    /// Its answer to each request: written or not.
    written: mpsc::Receiver<io::Result<()>>,
    replies: mpsc::Receiver<io::Result<Vec<u8>>>,
    /// Replies that arrived before the one being waited for.
    stash: HashMap<u32, Reply>,
    next_id: u32,
    /// Why the connection is unusable; every later request fails with it.
    broken: Option<(io::ErrorKind, String)>,
    /// How long to wait for a reply, or for a request to be written
    /// (`None`: forever).
    timeout: Option<Duration>,
    /// When a wait may be given up ([`CANCEL_AFTER`]).
    cancel_after: Duration,
    /// The `ssh` process, stopped when the session ends or breaks.
    child: Option<Child>,
}

impl Session {
    fn check(&self) -> io::Result<()> {
        match &self.broken {
            Some((kind, msg)) => Err(io::Error::new(*kind, msg.clone())),
            None => Ok(()),
        }
    }

    /// Mark the connection unusable (and stop `ssh`); returns the error.
    fn fail(&mut self, e: io::Error) -> io::Error {
        if self.broken.is_none() {
            self.broken = Some((e.kind(), e.to_string()));
            if let Some(child) = self.child.as_mut() {
                let _ = child.kill();
            }
        }
        e
    }

    /// The error for a wait that ended without a value; the connection
    /// is given up on.
    fn give_up(&mut self, why: Waited) -> io::Error {
        let e = match why {
            Waited::TimedOut => stalled(),
            Waited::Closed => closed(),
            Waited::Cancelled => io::Error::new(io::ErrorKind::ConnectionAborted, CANCELLED.en),
        };
        self.fail(e)
    }

    /// Write `packet`, waiting at most [`Session::timeout`] for it to be
    /// taken (a server that does not read leaves it blocked).
    fn write_packet(&mut self, packet: Vec<u8>) -> io::Result<()> {
        if self.requests.send(packet).is_err() {
            return Err(self.fail(closed()));
        }
        match wait_cancelling_after(&self.written, self.timeout, self.cancel_after) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => {
                let e = if is_disconnect(&e) { closed() } else { e };
                Err(self.fail(e))
            }
            Err(why) => Err(self.give_up(why)),
        }
    }

    /// Send a request whose payload `body` writes; returns its id.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "kura's packets carry at most CHUNK bytes of data: far below 4 GiB"
    )]
    fn send(&mut self, ty: u8, body: impl FnOnce(&mut Vec<u8>)) -> io::Result<u32> {
        self.check()?;
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        let mut packet = vec![0, 0, 0, 0, ty];
        put_u32(&mut packet, id);
        body(&mut packet);
        let len = (packet.len() - 4) as u32;
        packet[..4].copy_from_slice(&len.to_be_bytes());
        self.write_packet(packet)?;
        Ok(id)
    }

    /// Wait for the reply to request `id`.
    fn recv(&mut self, id: u32) -> io::Result<Reply> {
        loop {
            if let Some(reply) = self.stash.remove(&id) {
                return Ok(reply);
            }
            self.check()?;
            let packet = match wait_cancelling_after(&self.replies, self.timeout, self.cancel_after)
            {
                Ok(p) => p,
                Err(why) => return Err(self.give_up(why)),
            };
            let (got, reply) = match packet.and_then(|p| parse_reply(&p)) {
                Ok(r) => r,
                Err(e) => return Err(self.fail(e)),
            };
            if got == id {
                return Ok(reply);
            }
            self.stash.insert(got, reply);
        }
    }

    fn call(&mut self, ty: u8, body: impl FnOnce(&mut Vec<u8>)) -> io::Result<Reply> {
        let id = self.send(ty, body)?;
        self.recv(id)
    }

    fn close_handle(&mut self, handle: &[u8]) -> io::Result<()> {
        let reply = self.call(fxp::CLOSE, |b| put_bytes(b, handle))?;
        expect_ok(reply)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Closing ssh's input (ending the writing thread, unless it is
        // stuck in a write) ends it; do not wait on a hung connection.
        self.requests = mpsc::channel().0;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Whether `e` means the other end went away (which error depends on the
/// platform and on what was left unread).
fn is_disconnect(e: &io::Error) -> bool {
    use io::ErrorKind::{
        BrokenPipe, ConnectionAborted, ConnectionReset, NotConnected, UnexpectedEof,
    };
    matches!(
        e.kind(),
        UnexpectedEof | BrokenPipe | ConnectionReset | ConnectionAborted | NotConnected
    )
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "Connection closed")
}

struct Inner {
    session: Mutex<Session>,
    /// The server answers `statvfs@openssh.com` ([`Fs::free_space`]).
    statvfs: bool,
    /// A task's thread holds [`Inner::session`] ([`Held`]).
    task_holds: AtomicBool,
    /// Requests off a task's thread waiting for [`Inner::session`]: a
    /// task lets them in before taking it again.
    waiting: AtomicUsize,
    /// A walk adding up a folder (`I`) holds [`Inner::session`]
    /// ([`Inner::lock_yielding`]).
    walk_holds: AtomicBool,
    /// The walk let a request in and now waits for its turn: the next
    /// request lets it go first ([`Inner::lock_off_task`]).
    walk_turn: AtomicBool,
    /// Requests off a task's thread served so far (how the walk knows
    /// one went in).
    served: AtomicU64,
    /// How long a request waits for a task or a walk ([`BUSY_AFTER`]).
    busy_after: Duration,
    /// Longest a request and a walk wait for each other's turn
    /// ([`WALK_TURN`]).
    turn_wait: Duration,
}

/// The connection, held for a request; says when a task's thread lets go.
struct Held<'a> {
    session: MutexGuard<'a, Session>,
    task_holds: Option<&'a AtomicBool>,
}

impl std::ops::Deref for Held<'_> {
    type Target = Session;
    fn deref(&self) -> &Session {
        &self.session
    }
}

impl std::ops::DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Session {
        &mut self.session
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        if let Some(flag) = self.task_holds {
            flag.store(false, Ordering::SeqCst);
        }
    }
}

impl Inner {
    /// The connection, for a request. A task's thread waits as long as it
    /// takes. Any other (the event loop, the preview's) waits for another
    /// of them as before, but for a task [`BUSY_AFTER`] at most, then gives
    /// up with [`BUSY`]: a task's request to a host that stopped answering
    /// holds the connection until it gives up itself.
    fn lock(&self) -> io::Result<Held<'_>> {
        if crate::progress::on_task_thread() {
            return Ok(self.lock_for_task());
        }
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let held = self.lock_off_task();
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        held
    }

    /// [`Inner::lock`] on a task's thread: after letting a waiting request
    /// in, as long as it takes, and said ([`Inner::task_holds`]).
    fn lock_for_task(&self) -> Held<'_> {
        let start = Instant::now();
        while self.waiting.load(Ordering::SeqCst) > 0
            && start.elapsed() < Duration::from_millis(100)
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        let session = self.lock_waiting();
        self.task_holds.store(true, Ordering::SeqCst);
        Held {
            session,
            task_holds: Some(&self.task_holds),
        }
    }

    /// Whether a task holds the connection now.
    fn task_holds(&self) -> bool {
        self.task_holds.load(Ordering::SeqCst)
    }

    fn lock_off_task(&self) -> io::Result<Held<'_>> {
        // The walk of `I` took its turn after this side's last request:
        // it goes first (one batch), so that both get on.
        let start = Instant::now();
        while self.walk_turn.load(Ordering::SeqCst) && start.elapsed() < self.turn_wait {
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut held_since = None;
        loop {
            let session = match self.session.try_lock() {
                Ok(session) => Some(session),
                Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
                Err(TryLockError::WouldBlock) => None,
            };
            if let Some(session) = session {
                self.served.fetch_add(1, Ordering::SeqCst);
                return Ok(Held {
                    session,
                    task_holds: None,
                });
            }
            // A task or a walk in a request to a host that may have
            // stopped answering: given up on after a while.
            let task = self.task_holds.load(Ordering::SeqCst);
            let walk = self.walk_holds.load(Ordering::SeqCst);
            if !task && !walk {
                held_since = None;
            } else if held_since.get_or_insert_with(Instant::now).elapsed() >= self.busy_after {
                return Err(if task { busy() } else { busy_counting() });
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The connection for one request of a long walk off a task's thread
    /// ([`Fs::read_dir_each`]): a request waiting for it goes first, so
    /// that the event loop is not held up behind the walk (a mutex does
    /// not take turns by itself).
    ///
    /// The two take turns: the walk lets one waiting request in, then
    /// marks that it is its turn ([`Inner::walk_turn`]), which the next
    /// request waits for. A task holding the connection makes the walk
    /// [`BUSY`] like any other request.
    fn lock_yielding(&self) -> io::Result<Held<'_>> {
        if crate::progress::on_task_thread() {
            return Ok(self.lock_for_task());
        }
        let start = Instant::now();
        let served = self.served.load(Ordering::SeqCst);
        while self.waiting.load(Ordering::SeqCst) > 0
            && self.served.load(Ordering::SeqCst) == served
            && start.elapsed() < self.turn_wait
        {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.walk_turn.store(true, Ordering::SeqCst);
        let mut task_since = None;
        let session = loop {
            match self.session.try_lock() {
                Ok(session) => break session,
                Err(TryLockError::Poisoned(e)) => break e.into_inner(),
                Err(TryLockError::WouldBlock) => {}
            }
            if !self.task_holds.load(Ordering::SeqCst) {
                task_since = None;
            } else if task_since.get_or_insert_with(Instant::now).elapsed() >= self.busy_after {
                self.walk_turn.store(false, Ordering::SeqCst);
                return Err(busy());
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        self.walk_turn.store(false, Ordering::SeqCst);
        self.walk_holds.store(true, Ordering::SeqCst);
        Ok(Held {
            session,
            task_holds: Some(&self.walk_holds),
        })
    }

    /// The connection, however long it takes (closing a handle).
    fn lock_waiting(&self) -> MutexGuard<'_, Session> {
        // A panic while holding the lock leaves the session as it was;
        // carrying on is no worse than any other broken connection.
        self.session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A remote filesystem reached over SFTP.
#[derive(Clone)]
pub struct SftpFs {
    inner: Arc<Inner>,
}

impl SftpFs {
    /// Speak SFTP with the server at the other end of `reader` / `writer`:
    /// send `INIT`, wait for `VERSION`, and ask where the session starts
    /// (the remote home directory). `child` is the `ssh` process, stopped
    /// when the filesystem is dropped. Waits as long as it takes (the
    /// user may be typing a password meanwhile); later requests time out
    /// after [`REPLY_TIMEOUT`].
    pub fn start(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
        child: Option<Child>,
    ) -> io::Result<(SftpFs, PathBuf)> {
        Self::start_with(reader, writer, child, Limits::default())
    }

    #[expect(
        clippy::map_err_ignore,
        reason = "a closed channel means the session ended; the RecvError carries nothing"
    )]
    fn start_with(
        reader: impl Read + Send + 'static,
        writer: impl Write + Send + 'static,
        child: Option<Child>,
        limits: Limits,
    ) -> io::Result<(SftpFs, PathBuf)> {
        let (requests, written) = spawn_writer(writer);
        let mut session = Session {
            requests,
            written,
            replies: spawn_reader(reader),
            stash: HashMap::new(),
            next_id: 1,
            broken: None,
            timeout: None,
            cancel_after: limits.cancel_after,
            child,
        };
        // INIT carries a version instead of a request id.
        let mut init = vec![0, 0, 0, 5, fxp::INIT];
        put_u32(&mut init, 3);
        session.write_packet(init)?;
        let packet = session.replies.recv().map_err(|_| closed()).and_then(|p| p);
        let packet = packet.map_err(|e| session.fail(e))?;
        let mut c = Cursor { buf: &packet };
        if c.u8()? != fxp::VERSION {
            return Err(session.fail(protocol_error(NOT_SFTP)));
        }
        if c.u32()? < 3 {
            return Err(session.fail(protocol_error("The server's SFTP version is too old")));
        }
        let statvfs = extensions(Cursor { buf: c.buf })
            .any(|(name, version)| name == STATVFS.as_bytes() && version == b"2");
        session.timeout = Some(limits.reply);
        let home = session.call(fxp::REALPATH, |b| put_bytes(b, b"."))?;
        let home = expect_one_name(home)?;
        let fs = SftpFs {
            inner: Arc::new(Inner {
                session: Mutex::new(session),
                statvfs,
                task_holds: AtomicBool::new(false),
                waiting: AtomicUsize::new(0),
                walk_holds: AtomicBool::new(false),
                walk_turn: AtomicBool::new(false),
                served: AtomicU64::new(0),
                busy_after: limits.busy_after,
                turn_wait: limits.walk_turn,
            }),
        };
        Ok((fs, home))
    }

    fn lock(&self) -> io::Result<Held<'_>> {
        self.inner.lock()
    }

    /// Close `handle` (a file read or written): a handle is never left
    /// open. On a task's thread it waits its turn ([`Inner::lock`]); on
    /// any other it waits [`BUSY_AFTER`] at most, and if a task holds a
    /// host that stopped answering, a thread of its own closes it later,
    /// so that the event loop is not held up.
    fn close_soon(&self, handle: Vec<u8>) {
        if crate::progress::on_task_thread() {
            let _ = self.inner.lock_for_task().close_handle(&handle);
            return;
        }
        match self.inner.lock() {
            Ok(mut s) => {
                let _ = s.close_handle(&handle);
            }
            Err(_) => {
                let fs = self.clone();
                let _ = std::thread::Builder::new()
                    .name("kura-sftp-close".into())
                    .spawn(move || {
                        let _ = fs.inner.lock_waiting().close_handle(&handle);
                    });
            }
        }
    }

    fn open_writer(&self, path: &Path, flags: u32) -> io::Result<Box<dyn Write + Send>> {
        let reply = self.lock()?.call(fxp::OPEN, |b| {
            put_path(b, path);
            put_u32(b, flags);
            put_u32(b, 0);
        })?;
        let handle = expect_handle(reply)?;
        Ok(Box::new(SftpWriter {
            fs: self.clone(),
            handle,
            offset: 0,
            buf: Vec::new(),
        }))
    }

    fn stat_with(&self, ty: u8, path: &Path) -> io::Result<Attrs> {
        let reply = self.lock()?.call(ty, |b| put_path(b, path))?;
        expect_attrs(reply)
    }

    fn path_ok(&self, ty: u8, path: &Path) -> io::Result<()> {
        let reply = self.lock()?.call(ty, |b| put_path(b, path))?;
        expect_ok(reply)
    }

    /// Every name in `dir` (without `.` and `..`) and its attributes.
    fn list(&self, dir: &Path) -> io::Result<Vec<(Vec<u8>, Attrs)>> {
        let mut s = self.lock()?;
        let handle = expect_handle(s.call(fxp::OPENDIR, |b| put_path(b, dir))?)?;
        let mut names = Vec::new();
        let result = loop {
            match s.call(fxp::READDIR, |b| put_bytes(b, &handle)) {
                Ok(Reply::Name(batch)) => names.extend(batch),
                Ok(Reply::Status(status::EOF, _)) => break Ok(()),
                Ok(Reply::Status(code, msg)) => break Err(status_error(code, &msg)),
                Ok(_) => break Err(unexpected()),
                Err(e) => break Err(e),
            }
        };
        let closed = s.close_handle(&handle);
        result?;
        closed?;
        names.retain(|(n, _)| n != b"." && n != b"..");
        Ok(names)
    }

    fn remove_tree(&self, path: &Path, attrs: &Attrs) -> io::Result<()> {
        if attrs.kind() != FileKind::Dir {
            return self.path_ok(fxp::REMOVE, path);
        }
        for (name, a) in self.list(path)? {
            self.remove_tree(&path.join(OsStr::from_bytes(&name)), &a)?;
        }
        self.path_ok(fxp::RMDIR, path)
    }
}

impl Fs for SftpFs {
    fn is_alive(&self) -> bool {
        // In use by a copy (or `I`): alive as far as anyone knows, without
        // waiting.
        let walking = self.inner.walk_holds.load(Ordering::SeqCst);
        if (self.inner.task_holds() || walking) && !crate::progress::on_task_thread() {
            return true;
        }
        let Ok(mut s) = self.lock() else {
            return true;
        };
        let exited = s
            .child
            .as_mut()
            .is_some_and(|c| !matches!(c.try_wait(), Ok(None)));
        s.broken.is_none() && !exited
    }

    fn free_space(&self, path: &Path) -> io::Result<Option<u64>> {
        if !self.inner.statvfs {
            return Ok(None);
        }
        let reply = self.lock()?.call(fxp::EXTENDED, |b| {
            put_bytes(b, STATVFS.as_bytes());
            put_path(b, path);
        })?;
        match reply {
            Reply::Extended(data) => statvfs_free(&data).map(Some),
            Reply::Status(code, msg) => Err(status_error(code, &msg)),
            _ => Err(unexpected()),
        }
    }

    /// One `READDIR` (a batch of entries, with the attributes of `lstat`)
    /// per turn on the connection ([`Inner::lock_yielding`]); a symlink is
    /// not looked up.
    fn read_dir_each(
        &self,
        dir: &Path,
        each: &mut dyn FnMut(io::Result<Entry>) -> bool,
    ) -> io::Result<()> {
        let reply = self
            .inner
            .lock_yielding()?
            .call(fxp::OPENDIR, |b| put_path(b, dir))?;
        let handle = expect_handle(reply)?;
        let result = 'read: loop {
            let reply = self
                .inner
                .lock_yielding()
                .and_then(|mut s| s.call(fxp::READDIR, |b| put_bytes(b, &handle)));
            match reply {
                Ok(Reply::Name(batch)) => {
                    for (name, a) in batch {
                        if name == b"." || name == b".." {
                            continue;
                        }
                        let path = dir.join(OsStr::from_bytes(&name));
                        let is_dir = a.kind() == FileKind::Dir;
                        if !each(Ok(Entry::new(path, Some(a.metadata()), is_dir))) {
                            break 'read Ok(());
                        }
                    }
                }
                Ok(Reply::Status(status::EOF, _)) => break Ok(()),
                Ok(Reply::Status(code, msg)) => break Err(status_error(code, &msg)),
                Ok(_) => break Err(unexpected()),
                Err(e) => break Err(e),
            }
        };
        self.close_soon(handle);
        result
    }

    fn read_dir_all(&self, dir: &Path) -> io::Result<Vec<io::Result<Entry>>> {
        let names = self.list(dir)?;
        let paths: Vec<PathBuf> = names
            .iter()
            .map(|(n, _)| dir.join(OsStr::from_bytes(n)))
            .collect();
        // Whether each symlink points at a directory: one STAT each, sent
        // together before waiting for the answers.
        let mut link_is_dir = HashMap::new();
        {
            let mut s = self.lock()?;
            let mut ids = Vec::new();
            for (i, (_, a)) in names.iter().enumerate() {
                if a.kind() == FileKind::Symlink {
                    ids.push((i, s.send(fxp::STAT, |b| put_path(b, &paths[i]))?));
                }
            }
            for (i, id) in ids {
                let is_dir = match s.recv(id)? {
                    Reply::Attrs(a) => a.kind() == FileKind::Dir,
                    _ => false,
                };
                link_is_dir.insert(i, is_dir);
            }
        }
        Ok(names
            .into_iter()
            .zip(paths)
            .enumerate()
            .map(|(i, ((_, a), path))| {
                let is_dir = match a.kind() {
                    FileKind::Dir => true,
                    FileKind::File => false,
                    FileKind::Symlink => link_is_dir.get(&i).copied().unwrap_or(false),
                };
                Ok(Entry::new(path, Some(a.metadata()), is_dir))
            })
            .collect())
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.stat_with(fxp::STAT, path).map(|a| a.metadata())
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.stat_with(fxp::LSTAT, path).map(|a| a.metadata())
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let reply = self.lock()?.call(fxp::REALPATH, |b| put_path(b, path))?;
        let real = expect_one_name(reply)?;
        // Some servers resolve paths that do not exist; the trait asks
        // for an existing one.
        self.symlink_metadata(&real)?;
        Ok(real)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        let reply = self.lock()?.call(fxp::READLINK, |b| put_path(b, path))?;
        expect_one_name(reply)
    }

    fn symlink(&self, target: &Path, link: &Path) -> io::Result<()> {
        // OpenSSH takes the target first, the reverse of the draft; other
        // servers follow OpenSSH here.
        let reply = self.lock()?.call(fxp::SYMLINK, |b| {
            put_path(b, target);
            put_path(b, link);
        })?;
        expect_ok(reply)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        let reply = self.lock()?.call(fxp::MKDIR, |b| {
            put_path(b, path);
            put_u32(b, 0); // no attributes
        })?;
        // A plain FAILURE is what OpenSSH answers for an existing name.
        match expect_ok(reply) {
            Err(e) if e.kind() == io::ErrorKind::Other && self.try_exists_no_follow(path)? => Err(
                io::Error::new(io::ErrorKind::AlreadyExists, "already exists"),
            ),
            r => r,
        }
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.path_ok(fxp::REMOVE, path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.path_ok(fxp::RMDIR, path)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        let attrs = self.stat_with(fxp::LSTAT, path)?;
        self.remove_tree(path, &attrs)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        if from != to && self.try_exists_no_follow(to)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "already exists",
            ));
        }
        self.rename_in_own(from, to)
    }

    /// One request: OpenSSH's server does not replace an entry on rename
    /// (it links), and answers a taken name with a plain FAILURE.
    fn rename_in_own(&self, from: &Path, to: &Path) -> io::Result<()> {
        let reply = self.lock()?.call(fxp::RENAME, |b| {
            put_path(b, from);
            put_path(b, to);
        })?;
        match expect_ok(reply) {
            Err(e) if e.kind() == io::ErrorKind::Other && self.try_exists_no_follow(to)? => Err(
                io::Error::new(io::ErrorKind::AlreadyExists, "already exists"),
            ),
            r => r,
        }
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        self.open_read_by(path, CHUNK * PIPELINE)
    }

    fn open_read_by(&self, path: &Path, step: usize) -> io::Result<Box<dyn Read + Send>> {
        self.open_read_at(path, 0, step)
    }

    /// READ requests carry their offset: nothing before it is fetched.
    fn open_read_at(
        &self,
        path: &Path,
        offset: u64,
        step: usize,
    ) -> io::Result<Box<dyn Read + Send>> {
        let reply = self.lock()?.call(fxp::OPEN, |b| {
            put_path(b, path);
            put_u32(b, open::READ);
            put_u32(b, 0);
        })?;
        let handle = expect_handle(reply)?;
        Ok(Box::new(SftpReader {
            fs: self.clone(),
            handle,
            offset,
            buf: Vec::new(),
            pos: 0,
            eof: false,
            pipeline: step.div_ceil(CHUNK).clamp(1, PIPELINE),
        }))
    }

    fn open_write(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
        self.open_writer(path, open::WRITE | open::CREAT | open::TRUNC)
    }

    /// One request: the server refuses a taken name.
    fn create_write(&self, path: &Path) -> io::Result<Box<dyn Write + Send>> {
        self.open_writer(path, open::WRITE | open::CREAT | open::EXCL)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        let reply = self.lock()?.call(fxp::SETSTAT, |b| {
            put_path(b, path);
            put_u32(b, attr::PERMISSIONS);
            put_u32(b, mode & 0o7777);
        })?;
        expect_ok(reply)
    }
}

/// A remote file being read; fetches `pipeline` chunks at a time (at most
/// [`PIPELINE`]).
struct SftpReader {
    fs: SftpFs,
    handle: Vec<u8>,
    /// Offset of the next byte to fetch.
    offset: u64,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
    /// READ requests sent per round trip.
    pipeline: usize,
}

impl SftpReader {
    /// Fetch the next bytes into `buf`.
    #[expect(clippy::cast_possible_truncation, reason = "CHUNK is 32 KiB")]
    fn fill(&mut self) -> io::Result<()> {
        let mut s = self.fs.lock()?;
        let mut ids = Vec::with_capacity(self.pipeline);
        for i in 0..self.pipeline as u64 {
            let off = self.offset + i * CHUNK as u64;
            ids.push(s.send(fxp::READ, |b| {
                put_bytes(b, &self.handle);
                put_u64(b, off);
                put_u32(b, CHUNK as u32);
            })?);
        }
        self.buf.clear();
        self.pos = 0;
        // Only the bytes up to the first short read are contiguous; the
        // rest is fetched again by the next call.
        let mut contiguous = true;
        let mut first_err = None;
        for id in ids {
            match s.recv(id)? {
                Reply::Data(d) if contiguous => {
                    contiguous = d.len() == CHUNK;
                    self.buf.extend_from_slice(&d);
                }
                Reply::Data(_) => {}
                Reply::Status(status::EOF, _) => {
                    if contiguous {
                        self.eof = true;
                    }
                    contiguous = false;
                }
                Reply::Status(code, msg) => {
                    contiguous = false;
                    first_err.get_or_insert_with(|| status_error(code, &msg));
                }
                _ => {
                    contiguous = false;
                    first_err.get_or_insert_with(unexpected);
                }
            }
        }
        self.offset += self.buf.len() as u64;
        match first_err {
            Some(e) if self.buf.is_empty() => Err(e),
            _ => Ok(()),
        }
    }
}

impl Read for SftpReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.buf.len() {
            if self.eof || buf.is_empty() {
                return Ok(0);
            }
            self.fill()?;
        }
        let n = buf.len().min(self.buf.len() - self.pos);
        buf[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Drop for SftpReader {
    fn drop(&mut self) {
        self.fs.close_soon(std::mem::take(&mut self.handle));
    }
}

/// A remote file being written; sends [`PIPELINE`] chunks at a time.
struct SftpWriter {
    fs: SftpFs,
    handle: Vec<u8>,
    offset: u64,
    buf: Vec<u8>,
}

impl SftpWriter {
    /// Send everything buffered and wait until the server accepted it.
    fn send_buffered(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let mut s = self.fs.lock()?;
        let mut ids = Vec::new();
        for chunk in self.buf.chunks(CHUNK) {
            let off = self.offset;
            ids.push(s.send(fxp::WRITE, |b| {
                put_bytes(b, &self.handle);
                put_u64(b, off);
                put_bytes(b, chunk);
            })?);
            self.offset += chunk.len() as u64;
        }
        self.buf.clear();
        let mut first_err = None;
        for id in ids {
            if let Err(e) = expect_ok(s.recv(id)?) {
                first_err.get_or_insert(e);
            }
        }
        first_err.map_or(Ok(()), Err)
    }
}

impl Write for SftpWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = CHUNK * PIPELINE - self.buf.len();
        let n = buf.len().min(room);
        self.buf.extend_from_slice(&buf[..n]);
        if self.buf.len() == CHUNK * PIPELINE {
            self.send_buffered()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send_buffered()
    }
}

impl Drop for SftpWriter {
    fn drop(&mut self) {
        // A writer that is kept is flushed first ([`Fs::open_write`]), so
        // that an error reaches its caller; one dropped unflushed is given
        // up on after an error was returned already.
        let _ = self.send_buffered();
        self.fs.close_soon(std::mem::take(&mut self.handle));
    }
}

#[cfg(test)]
mod tests;
