//! Inside an archive as a read-only folder (#204, stage 2): `Enter` on a
//! zip, tar or compressed tar lists it in the pane like a folder, through
//! an [`ArchiveFs`] laid over the filesystem the archive is on (the local
//! disk or an ssh host).
//!
//! - The table of contents is read once, off the event loop
//!   ([`App::enter_archive`], `Esc` stops it), with the limits of the
//!   listing ([`crate::archive`]), and kept as a [`Tree`] in memory; it is
//!   read again when the archive changes (its time or size in the listing).
//!   Listing, looking up and walking the tree never touch the file: only
//!   reading a member does ([`Fs::open_read`]).
//! - Paths inside are the archive's own path and the path in it
//!   (`/home/u/a.zip/dir/file`), so that leaving the top goes back to the
//!   folder the archive is in with the cursor on it ([`Pane::go_parent`]).
//! - Names are made harmless before they become names in the tree
//!   ([`safe_parts`]): every name is one plain path part (never empty,
//!   `.`, `..`, never holding `/`, `\` or a control character), so that a
//!   copy, which joins the names to its destination, stays inside it. A
//!   `..` part is shown as `!..`, a drive (`C:`) as `!C:`, an absolute
//!   name under the folder `!root`.
//! - Links (symbolic or hard) are listed but never followed or copied;
//!   devices and FIFOs are left out. Of two members with the same name the
//!   later one is kept (as unpacking them in order would leave it); a
//!   folder wins over a file of the same name.
//! - Reading a member checks its size against the stated one (a zip bomb
//!   stops one byte past it) and, in a zip, its CRC-32. Zip members stored
//!   or compressed with deflate or bzip2 are read (pure Rust, `flate2` and
//!   `bzip2`); other methods and encrypted members are refused with why.
//!   In a compressed tar the stream is read on from where the last read
//!   stopped when it can ([`ArchiveFs`] keeps it), so that a folder copied
//!   in the order of the archive is decompressed once.
//! - Writing (new folders, renames, deletes, a copy or move into it) is
//!   refused ([`READ_ONLY`]).
//!
//! [`Pane::go_parent`]: crate::app::Pane::go_parent

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::SystemTime;

use crate::archive::{self, Data, Kind, Listing, MemberKind, ZipMethod};
use crate::i18n::{tf, Tr};
use crate::vfs::{Entry, FileKind, Fs, Location, Metadata};

/// Why a change inside an archive is refused.
pub const READ_ONLY: Tr = Tr::new(
    "Read-only: inside an archive",
    "読み取り専用: 圧縮ファイルの中",
);
/// Why a link inside an archive is not read or copied.
pub const LINK_NOT_FOLLOWED: Tr = Tr::new(
    "Links inside an archive are not followed or copied",
    "圧縮ファイルの中のリンクはたどらず、コピーもしない",
);
/// Why an encrypted zip member is not read.
pub const ENCRYPTED: Tr = Tr::new(
    "Encrypted: cannot be read without the password",
    "暗号化されていて読めない（パスワードが必要）",
);
/// Why a zip member compressed in another way is not read.
pub const UNSUPPORTED: Tr = Tr::new(
    "Compressed with a method kura cannot read",
    "kura が読めない方式で圧縮されている",
);
/// A member unpacks to more than its stated size (a zip bomb?).
pub const LARGER: Tr = Tr::new(
    "Unpacks to more than its stated size; stopped",
    "書かれた大きさより大きく展開されるので止めた",
);
/// A member unpacks to less than its stated size.
pub const SHORTER: Tr = Tr::new(
    "Unpacks to less than its stated size",
    "書かれた大きさより小さく展開された",
);
/// The CRC-32 of a zip member does not match.
pub const DAMAGED: Tr = Tr::new(
    "Damaged: the checksum does not match",
    "壊れている: チェックサムが合わない",
);
/// A member whose contents cannot be read (a sparse tar member).
pub const NOT_READABLE: Tr = Tr::new(
    "Cannot be read from the archive",
    "圧縮ファイルから読めない",
);
/// A member of a compressed tar past what was decompressed to list it.
pub const TOO_DEEP: Tr = Tr::new(
    "Too far into the compressed archive to read",
    "圧縮ファイルの奥すぎて読めない",
);
/// A zip whose local header is not where its table of contents says.
pub const BROKEN: Tr = Tr::new(
    "Broken archive: a member's header is missing",
    "壊れた圧縮ファイル: メンバーのヘッダーがない",
);
/// Archives inside archives are not entered (yet).
pub const NESTED: Tr = Tr::new(
    "An archive inside an archive cannot be entered; copy it out first",
    "圧縮ファイルの中の圧縮ファイルには入れない。先に外へコピーする",
);
/// What cannot be done with a file inside an archive (`o`, `e`, `w`, ...).
pub const NOT_INSIDE: Tr = Tr::new(
    "Not available inside an archive; copy the file out first",
    "圧縮ファイルの中では使えない。先に外へコピーする",
);
/// Why `b` does not bookmark a folder inside an archive.
pub const NOT_BOOKMARKED: Tr = Tr::new(
    "Folders inside an archive are not bookmarked",
    "圧縮ファイルの中のフォルダはお気に入りにしない",
);
/// The name of the folder absolute member names are put under.
pub const ROOT_NAME: &str = "!root";

/// The screen text for an error message of this module (which is in
/// English, like the OS's), if it has one.
pub fn localized(reason: &str) -> Option<&'static str> {
    [
        READ_ONLY,
        LINK_NOT_FOLLOWED,
        ENCRYPTED,
        UNSUPPORTED,
        LARGER,
        SHORTER,
        DAMAGED,
        NOT_READABLE,
        TOO_DEEP,
        BROKEN,
        NO_SPACE,
        CHANGED,
        STOPPED,
    ]
    .into_iter()
    .find(|t| t.en == reason)
    .map(Tr::get)
}

fn error(kind: io::ErrorKind, why: Tr) -> io::Error {
    io::Error::new(kind, why.en)
}

/// The error for a change inside an archive.
pub fn read_only() -> io::Error {
    error(io::ErrorKind::ReadOnlyFilesystem, READ_ONLY)
}

/// Whether `e` is [`READ_ONLY`].
#[cfg(test)]
pub fn is_read_only(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::ReadOnlyFilesystem && e.to_string() == READ_ONLY.en
}

/// The parts of the member name `name` as names in the tree: split at `/`
/// and `\`, empty and `.` parts dropped, an absolute name put under
/// [`ROOT_NAME`], control characters and those that turn the writing
/// around as `?` ([`archive::shown`]). A part that is not kept as it is
/// starts with `!`: only dots and spaces (`..`, `.. `, which Windows
/// reads as `..`) as `!..`, a drive (`C:`) or another `:` (an alternate
/// stream on Windows) as `!C：` with a full-width colon; a name that
/// starts with `!` itself is shown as `!!…`, so that none of them is
/// taken for another. Every part is [`is_safe_part`]; a name with none
/// (`/`, `./`) has no place in the tree.
pub fn safe_parts(name: &str) -> Vec<String> {
    let mut parts = Vec::new();
    if name.starts_with(['/', '\\']) {
        parts.push(ROOT_NAME.to_string());
    }
    for part in name.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        let dots = part.chars().all(|c| c == '.' || c == ' ');
        let mut safe = part.replace(':', "\u{ff1a}");
        if dots || part.starts_with('!') || part.contains(':') {
            safe.insert(0, '!');
        }
        parts.push(archive::shown(&safe));
    }
    debug_assert!(parts.iter().all(|p| is_safe_part(p)));
    parts
}

/// The name `part` of [`safe_parts`] as it is in the archive, for
/// matching it against a pattern (`[startup] hide`): a part starting
/// with `!` without it and with `：` as `:` again (`!a：Zone.Identifier`
/// is `a:Zone.Identifier`). Only for matching: shown and copied, the
/// name stays `part`. A `?` put for a control character stays.
pub fn name_in_archive(part: &str) -> std::borrow::Cow<'_, str> {
    match part.strip_prefix('!') {
        Some(rest) => rest.replace('\u{ff1a}', ":").into(),
        None => part.into(),
    }
}

/// Whether `part` is one plain name that stays in the folder it is joined
/// to: not empty, not only dots and spaces (`..`, or `.. ` on Windows),
/// without `/`, `\`, `:` or NUL, and one normal path component.
pub fn is_safe_part(part: &str) -> bool {
    let mut parts = Path::new(part).components();
    !part.is_empty()
        && !part.chars().all(|c| c == '.' || c == ' ')
        && !part.contains(['/', '\\', ':', '\0'])
        && matches!(parts.next(), Some(Component::Normal(_)))
        && parts.next().is_none()
}

/// Where `rel` (a path in an archive, as the tree names it) lands when
/// unpacked into `dst`: inside it, or `None` if it would not (lexically:
/// no `..`, no root, no prefix). Every path in a [`Tree`] lands inside.
#[cfg(test)]
pub fn unpacked_into(dst: &Path, rel: &Path) -> Option<PathBuf> {
    let mut out = dst.to_path_buf();
    for c in rel.components() {
        match c {
            Component::Normal(name) if is_safe_part(&name.to_string_lossy()) => out.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    out.starts_with(dst).then_some(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeKind {
    Dir,
    File,
    /// A symbolic or hard link: listed, never followed.
    Link,
}

#[derive(Clone, Debug)]
struct Node {
    name: OsString,
    kind: NodeKind,
    /// The member it was made from (none: a folder only implied by the
    /// names of what is in it).
    member: Option<usize>,
    children: Vec<usize>,
}

/// The table of contents of an archive as folders and files, with
/// harmless names ([`safe_parts`]).
#[derive(Debug)]
pub struct Tree {
    pub listing: Listing,
    /// Index 0 is the top of the archive.
    nodes: Vec<Node>,
    lookup: HashMap<(usize, OsString), usize>,
    /// Members not in the tree: devices and FIFOs, nameless ones, and
    /// those another member of the same name replaced.
    pub left_out: u64,
}

impl Tree {
    /// The tree of `listing`'s members, in the order of the archive.
    pub fn build(listing: Listing) -> Tree {
        let mut tree = Tree {
            nodes: vec![Node {
                name: OsString::new(),
                kind: NodeKind::Dir,
                member: None,
                children: Vec::new(),
            }],
            lookup: HashMap::new(),
            left_out: 0,
            listing,
        };
        for i in 0..tree.listing.members.len() {
            tree.add(i);
        }
        tree
    }

    fn add(&mut self, i: usize) {
        let member = &self.listing.members[i];
        let kind = match member.kind {
            MemberKind::Dir => NodeKind::Dir,
            MemberKind::File => NodeKind::File,
            MemberKind::Symlink | MemberKind::Link => NodeKind::Link,
            MemberKind::Other => {
                self.left_out += 1;
                return;
            }
        };
        let parts = safe_parts(&member.name);
        let Some((leaf, dirs)) = parts.split_last() else {
            self.left_out += 1;
            return;
        };
        let mut at = 0;
        for dir in dirs {
            at = self.child_dir(at, dir);
        }
        let key = (at, OsString::from(leaf));
        match self.lookup.get(&key).copied() {
            None => {
                let n = self.push(at, leaf, kind);
                self.nodes[n].member = Some(i);
            }
            // A folder named again (its time, its mode), or a file made a
            // folder: what was in the file's place is left out.
            Some(n) if kind == NodeKind::Dir => {
                if self.nodes[n].kind != NodeKind::Dir {
                    self.left_out += 1;
                }
                let node = &mut self.nodes[n];
                node.kind = NodeKind::Dir;
                node.member = Some(i);
            }
            // A file where a folder is: the folder wins.
            Some(n) if self.nodes[n].kind == NodeKind::Dir => self.left_out += 1,
            // The same name again: the later member wins.
            Some(n) => {
                self.left_out += 1;
                let node = &mut self.nodes[n];
                node.kind = kind;
                node.member = Some(i);
            }
        }
    }

    /// The folder `name` in folder `at`, made if missing (a file in its
    /// place becomes the folder).
    fn child_dir(&mut self, at: usize, name: &str) -> usize {
        match self.lookup.get(&(at, OsString::from(name))).copied() {
            Some(n) => {
                if self.nodes[n].kind != NodeKind::Dir {
                    self.left_out += 1;
                    self.nodes[n].kind = NodeKind::Dir;
                    self.nodes[n].member = None;
                }
                n
            }
            None => self.push(at, name, NodeKind::Dir),
        }
    }

    fn push(&mut self, at: usize, name: &str, kind: NodeKind) -> usize {
        let n = self.nodes.len();
        self.nodes.push(Node {
            name: OsString::from(name),
            kind,
            member: None,
            children: Vec::new(),
        });
        self.nodes[at].children.push(n);
        self.lookup.insert((at, OsString::from(name)), n);
        n
    }

    /// The node at `rel` (a path in the archive).
    fn node(&self, rel: &Path) -> Option<usize> {
        let mut at = 0;
        for c in rel.components() {
            match c {
                Component::Normal(name) => {
                    at = *self.lookup.get(&(at, name.to_os_string()))?;
                }
                Component::CurDir => {}
                _ => return None,
            }
        }
        Some(at)
    }

    fn member(&self, n: usize) -> Option<&archive::Member> {
        self.nodes[n].member.map(|i| &self.listing.members[i])
    }

    fn metadata(&self, n: usize) -> Metadata {
        let node = &self.nodes[n];
        let member = self.member(n);
        let kind = match node.kind {
            NodeKind::Dir => FileKind::Dir,
            NodeKind::File => FileKind::File,
            NodeKind::Link => FileKind::Symlink,
        };
        Metadata {
            kind,
            len: match node.kind {
                NodeKind::File => member.map_or(0, |m| m.size),
                _ => 0,
            },
            modified: member.and_then(|m| m.modified),
            created: None,
            // No set-user-ID and the like from an archive.
            mode: member.and_then(|m| m.mode).map(|m| m & 0o777),
        }
    }

    /// A line for the status line when entering: what was left out.
    pub fn note(&self) -> Option<String> {
        let shown = self.listing.members.len();
        if self.listing.truncated() {
            let all = self.listing.count;
            let more = if self.listing.stopped.is_some() {
                "+"
            } else {
                ""
            };
            return Some(tf!(
                "Only the first {shown} of {all}{more} items are shown",
                "{all}{more} 件のうち先頭の {shown} 件だけを表示"
            ));
        }
        let n = self.left_out;
        (n > 0).then(|| {
            tf!(
                "{n} item(s) not shown (devices, duplicate names)",
                "{n} 件は表示していない（デバイス、同じ名前の重複）"
            )
        })
    }
}

/// A decompressed compressed tar being read, at `pos` bytes into it.
struct TarCursor {
    reader: Box<dyn Read + Send>,
    pos: u64,
}

/// An archive as a read-only filesystem, laid over `base`, the filesystem
/// the archive is on. Its paths start with the archive's own path.
pub struct ArchiveFs {
    base: Arc<dyn Fs>,
    /// The archive on `base`: the top of the paths.
    root: PathBuf,
    tree: Arc<Tree>,
    /// Most bytes decompressed to reach a member of a compressed tar, as
    /// many as were decompressed to list it ([`archive::Limits::inflate_max`]).
    inflate_max: u64,
    xz_mem_kib: u32,
    /// Where the last read of a compressed tar stopped, to go on from.
    cursor: Arc<Mutex<Option<TarCursor>>>,
    /// The time and size of the archive when `tree` was read: each member
    /// opened checks it is still the same file ([`CHANGED`]).
    stamp: Option<Stamp>,
}

impl ArchiveFs {
    pub fn new(base: Arc<dyn Fs>, root: PathBuf, tree: Arc<Tree>) -> Self {
        let limits = archive::Limits::default();
        ArchiveFs {
            base,
            root,
            tree,
            inflate_max: limits.inflate_max,
            xz_mem_kib: limits.xz_mem_kib,
            cursor: Arc::new(Mutex::new(None)),
            stamp: None,
        }
    }

    /// Members are read only while the archive still has `stamp`.
    pub fn checked_against(mut self, stamp: Stamp) -> Self {
        self.stamp = Some(stamp);
        self
    }

    #[cfg(test)]
    pub fn tree(&self) -> &Arc<Tree> {
        &self.tree
    }

    /// The node at `path`, or not found.
    fn find(&self, path: &Path) -> io::Result<usize> {
        path.strip_prefix(&self.root)
            .ok()
            .and_then(|rel| self.tree.node(rel))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "No such file or directory"))
    }

    fn entries(&self, dir: &Path, links: bool) -> io::Result<Vec<Entry>> {
        let n = self.find(dir)?;
        let node = &self.tree.nodes[n];
        if node.kind != NodeKind::Dir {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "Not a directory",
            ));
        }
        Ok(node
            .children
            .iter()
            .filter(|&&c| links || self.tree.nodes[c].kind != NodeKind::Link)
            // Never made ([`safe_parts`]); a copy joins the names to where
            // it goes.
            .filter(|&&c| is_safe_part(&self.tree.nodes[c].name.to_string_lossy()))
            .map(|&c| {
                let child = &self.tree.nodes[c];
                let is_dir = child.kind == NodeKind::Dir;
                Entry::new(dir.join(&child.name), Some(self.tree.metadata(c)), is_dir)
            })
            .collect())
    }

    /// Read the member at `path`, fetching about `step` bytes at a time.
    fn open(&self, path: &Path, step: usize) -> io::Result<Box<dyn Read + Send>> {
        let n = self.find(path)?;
        match self.tree.nodes[n].kind {
            NodeKind::Dir => {
                return Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    "Is a directory",
                ))
            }
            NodeKind::Link => return Err(error(io::ErrorKind::Unsupported, LINK_NOT_FOLLOWED)),
            NodeKind::File => {}
        }
        let member = self
            .tree
            .member(n)
            .ok_or_else(|| error(io::ErrorKind::Unsupported, NOT_READABLE))?;
        if member.encrypted {
            return Err(error(io::ErrorKind::PermissionDenied, ENCRYPTED));
        }
        // Another file now: the places in the table of contents would read
        // something else (a tar has no checksum to tell).
        if let Some(stamp) = self.stamp {
            let now = self.base.metadata(&self.root)?;
            if (now.modified, now.len) != stamp {
                return Err(error(io::ErrorKind::InvalidData, CHANGED));
            }
        }
        let size = member.size;
        match member.data {
            Some(Data::Zip {
                header,
                packed,
                method,
                crc,
            }) => {
                let raw = self.zip_data(header, packed, step)?;
                let unpacked: Box<dyn Read + Send> = match method {
                    ZipMethod::Stored => raw,
                    ZipMethod::Deflated => Box::new(flate2::read::DeflateDecoder::new(raw)),
                    ZipMethod::Bzip2 => Box::new(bzip2::read::BzDecoder::new(raw)),
                    ZipMethod::Other => return Err(error(io::ErrorKind::Unsupported, UNSUPPORTED)),
                };
                Ok(Box::new(Checked::new(unpacked, size, Some(crc), true)))
            }
            Some(Data::Tar { at }) if self.tree.listing.kind == Kind::Tar => {
                let raw = self.base.open_read_at(&self.root, at, step)?.take(size);
                Ok(Box::new(Checked::new(raw, size, None, false)))
            }
            Some(Data::Tar { at }) => {
                if at.saturating_add(size) > self.inflate_max {
                    return Err(error(io::ErrorKind::Unsupported, TOO_DEEP));
                }
                let cursor = self.tar_cursor(at, step)?;
                let reader = TarMember {
                    stopped: false,
                    cursor: Some(cursor),
                    skip_to: at,
                    left: size,
                    slot: Arc::clone(&self.cursor),
                };
                Ok(Box::new(Checked::new(reader, size, None, false)))
            }
            None => Err(error(io::ErrorKind::Unsupported, NOT_READABLE)),
        }
    }

    /// The `packed` bytes of a zip member whose local header is at
    /// `header`: the header is read to find where they start (its name
    /// and extra field may differ from the table of contents').
    fn zip_data(&self, header: u64, packed: u64, step: usize) -> io::Result<Box<dyn Read + Send>> {
        let mut r = self.base.open_read_at(&self.root, header, step)?;
        let mut head = [0u8; 30];
        r.read_exact(&mut head).map_err(|e| match e.kind() {
            io::ErrorKind::UnexpectedEof => error(io::ErrorKind::InvalidData, BROKEN),
            _ => e,
        })?;
        if head[..4] != 0x0403_4b50u32.to_le_bytes() {
            return Err(error(io::ErrorKind::InvalidData, BROKEN));
        }
        let skip = u64::from(u16::from_le_bytes([head[26], head[27]]))
            + u64::from(u16::from_le_bytes([head[28], head[29]]));
        if io::copy(&mut (&mut r).take(skip), &mut io::sink())? < skip {
            return Err(error(io::ErrorKind::InvalidData, BROKEN));
        }
        Ok(Box::new(r.take(packed)))
    }

    /// The decompressed stream of a compressed tar, at or before `at`:
    /// the one the last read left, if it has not passed `at`, else read
    /// anew from the start.
    fn tar_cursor(&self, at: u64, step: usize) -> io::Result<TarCursor> {
        let kept = self
            .cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(cursor) = kept.filter(|c| c.pos <= at) {
            return Ok(cursor);
        }
        let raw = self.base.open_read_by(&self.root, step)?;
        let unpacked = archive::unpacked_send(
            self.tree.listing.kind,
            io::BufReader::with_capacity(64 * 1024, raw),
            self.xz_mem_kib,
        );
        Ok(TarCursor {
            reader: unpacked,
            pos: 0,
        })
    }
}

/// A member of a compressed tar: the stream is read on to `skip_to`
/// (stopping if the task is cancelled), then `left` bytes. Once read to
/// its end the stream is kept for the next read ([`ArchiveFs::cursor`]).
struct TarMember {
    cursor: Option<TarCursor>,
    /// Stopped ([`crate::progress::stop_requested`]): every read fails,
    /// so that a reader retrying [`io::ErrorKind::Interrupted`] ends.
    stopped: bool,
    skip_to: u64,
    left: u64,
    slot: Arc<Mutex<Option<TarCursor>>>,
}

impl Read for TarMember {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stopped {
            return Err(error(io::ErrorKind::Other, STOPPED));
        }
        let Some(cursor) = self.cursor.as_mut() else {
            return Ok(0);
        };
        let failed = |me: &mut TarMember, e: io::Error| {
            me.cursor = None;
            Err(e)
        };
        if cursor.pos < self.skip_to {
            let mut scratch = vec![0u8; 64 * 1024];
            while cursor.pos < self.skip_to {
                if crate::progress::stop_requested() {
                    self.stopped = true;
                    return failed(self, error(io::ErrorKind::Other, STOPPED));
                }
                let want = usize::try_from(self.skip_to - cursor.pos)
                    .map_or(scratch.len(), |n| n.min(scratch.len()));
                match cursor.reader.read(&mut scratch[..want]) {
                    Ok(0) => {
                        let e = io::Error::from(io::ErrorKind::UnexpectedEof);
                        return failed(self, e);
                    }
                    Ok(n) => cursor.pos += n as u64,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return failed(self, e),
                }
            }
        }
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        match cursor.reader.read(&mut buf[..want]) {
            Ok(n) => {
                cursor.pos += n as u64;
                self.left -= n as u64;
                Ok(n)
            }
            Err(e) => failed(self, e),
        }
    }
}

impl Drop for TarMember {
    fn drop(&mut self) {
        if let Some(cursor) = self.cursor.take() {
            *self
                .slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cursor);
        }
    }
}

/// A member's contents checked as they are read: exactly `size` bytes
/// (more is refused at the first byte past it, when `probe`: the reader
/// is not cut to `size` itself), and the CRC-32 `crc` at the end.
struct Checked<R> {
    inner: R,
    size: u64,
    done: u64,
    crc: Option<(u32, flate2::Crc)>,
    probe: bool,
    finished: bool,
}

impl<R: Read> Checked<R> {
    fn new(inner: R, size: u64, crc: Option<u32>, probe: bool) -> Self {
        Checked {
            inner,
            size,
            done: 0,
            crc: crc.map(|c| (c, flate2::Crc::new())),
            probe,
            finished: false,
        }
    }
}

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.finished {
            return Ok(0);
        }
        if self.done == self.size {
            if self.probe {
                let mut one = [0u8; 1];
                loop {
                    match self.inner.read(&mut one) {
                        Ok(0) => break,
                        Ok(_) => return Err(error(io::ErrorKind::InvalidData, LARGER)),
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(e) => return Err(e),
                    }
                }
            }
            if let Some((want, crc)) = &self.crc {
                if crc.sum() != *want {
                    return Err(error(io::ErrorKind::InvalidData, DAMAGED));
                }
            }
            self.finished = true;
            return Ok(0);
        }
        let want = buf
            .len()
            .min(usize::try_from(self.size - self.done).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            return Err(error(io::ErrorKind::UnexpectedEof, SHORTER));
        }
        self.done += n as u64;
        if let Some((_, crc)) = &mut self.crc {
            crc.update(&buf[..n]);
        }
        Ok(n)
    }
}

/// Bytes fetched at a time by [`Fs::open_read`] (as on an ssh host).
const STEP: usize = 512 * 1024;

impl Fs for ArchiveFs {
    fn read_dir_all(&self, dir: &Path) -> io::Result<Vec<io::Result<Entry>>> {
        // Links are left out: a copy walking the folder skips them.
        Ok(self.entries(dir, false)?.into_iter().map(Ok).collect())
    }

    fn read_dir(&self, dir: &Path) -> io::Result<Vec<Entry>> {
        self.entries(dir, true)
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        // A link is not followed: it is what it is.
        self.symlink_metadata(path)
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        self.find(path).map(|n| self.tree.metadata(n))
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.find(path)?;
        let rel = path.strip_prefix(&self.root).unwrap_or(path);
        Ok(self.root.join(
            rel.components()
                .filter(|c| matches!(c, Component::Normal(_)))
                .collect::<PathBuf>(),
        ))
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        self.find(path)?;
        Err(error(io::ErrorKind::Unsupported, LINK_NOT_FOLLOWED))
    }

    fn symlink(&self, _target: &Path, _link: &Path) -> io::Result<()> {
        Err(read_only())
    }

    fn create_dir(&self, _path: &Path) -> io::Result<()> {
        Err(read_only())
    }

    fn remove_file(&self, _path: &Path) -> io::Result<()> {
        Err(read_only())
    }

    fn remove_dir(&self, _path: &Path) -> io::Result<()> {
        Err(read_only())
    }

    fn remove_dir_all(&self, _path: &Path) -> io::Result<()> {
        Err(read_only())
    }

    fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(read_only())
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        self.open(path, STEP)
    }

    fn open_read_by(&self, path: &Path, step: usize) -> io::Result<Box<dyn Read + Send>> {
        self.open(path, step)
    }

    fn open_write(&self, _path: &Path) -> io::Result<Box<dyn io::Write + Send>> {
        Err(read_only())
    }

    fn create_write(&self, _path: &Path) -> io::Result<Box<dyn io::Write + Send>> {
        Err(read_only())
    }

    fn is_alive(&self) -> bool {
        self.base.is_alive()
    }

    fn set_mode(&self, _path: &Path, _mode: u32) -> io::Result<()> {
        Err(read_only())
    }

    fn copy_file(&self, _src: &Path, _dst: &Path) -> io::Result<()> {
        Err(read_only())
    }

    fn archive_base(&self) -> Option<Arc<dyn Fs>> {
        Some(Arc::clone(&self.base))
    }

    /// The clipboard or a preview may keep this filesystem long after;
    /// the decompressor (up to 256 MiB for xz) or the connection's file
    /// handle is not kept with it.
    fn release_readers(&self) {
        self.cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

/// Why a copy out of an archive was not started.
pub const NO_SPACE: Tr = Tr::new(
    "Not enough free space for what the archive unpacks to",
    "展開した大きさに対してコピー先の空きが足りない",
);

/// The stated sizes of the files at and under `path` on `fs` (in the
/// memory of an [`ArchiveFs`]: no file is read) added up.
/// What `path` unpacks to as stated, and the links in it (a folder's),
/// which a copy leaves out.
fn stated_size(fs: &dyn Fs, path: &Path, links: &mut Vec<PathBuf>) -> u64 {
    let mut sum = 0u64;
    let mut todo = vec![path.to_path_buf()];
    while let Some(p) = todo.pop() {
        match fs.symlink_metadata(&p) {
            Ok(m) if m.is_dir() => {
                let entries = fs.read_dir(&p).unwrap_or_default();
                for e in entries {
                    match e.meta.as_ref().map(|m| m.kind) {
                        Some(FileKind::Symlink) => links.push(e.path().to_path_buf()),
                        _ => todo.push(e.path().to_path_buf()),
                    }
                }
            }
            Ok(m) if m.kind == FileKind::File => sum = sum.saturating_add(m.len),
            _ => {}
        }
    }
    sum
}

/// For a copy out of an archive (`src`) into `dst_dir` on `dst`, before
/// it starts: `Err` with the failure to report instead of copying `steps`
/// when what they unpack to (as stated) is more than the free space
/// there; else the links in the folders copied, which are left out (each
/// a failure to report). Asked on the copy's thread (on an ssh host it is
/// a round trip); a disk that cannot tell its free space lets the copy go
/// on.
pub fn copy_out_check(
    src: &dyn Fs,
    dst: &dyn Fs,
    dst_dir: &Path,
    steps: &[crate::paste::Step],
) -> Result<Vec<(PathBuf, io::Error)>, (PathBuf, io::Error)> {
    if src.archive_base().is_none() {
        return Ok(Vec::new());
    }
    let mut first = None;
    let mut needed = 0u64;
    let mut links = Vec::new();
    for step in steps {
        let (crate::paste::Step::Copy { src: p, .. }
        | crate::paste::Step::Overwrite { src: p, .. }) = step
        else {
            continue;
        };
        first.get_or_insert_with(|| p.clone());
        needed = needed.saturating_add(stated_size(src, p, &mut links));
    }
    let free = dst.free_space(dst_dir).ok().flatten();
    if free.is_some_and(|free| needed > free) {
        let e = io::Error::new(io::ErrorKind::StorageFull, NO_SPACE.en);
        return Err((first.unwrap_or_default(), e));
    }
    let not_followed = |p| (p, error(io::ErrorKind::Unsupported, LINK_NOT_FOLLOWED));
    Ok(links.into_iter().map(not_followed).collect())
}

/// The table of contents of the archive at `path` on `base` as a tree;
/// `None` when `cancelled` said so meanwhile.
pub fn read_tree(
    base: &Arc<dyn Fs>,
    path: &Path,
    kind: Kind,
    stream_max: Option<u64>,
    cancelled: &dyn Fn() -> bool,
) -> Option<Result<Tree, archive::Error>> {
    let limits = archive::Limits {
        stream_max,
        ..archive::Limits::default()
    };
    archive::list(base, path, kind, limits, cancelled).map(|r| r.map(Tree::build))
}

/// The time and size of an archive as listed: its table of contents is
/// read again when they change.
pub type Stamp = (Option<SystemTime>, u64);

/// Archives kept in memory at most ([`Archives::cache`]).
const CACHED: usize = 4;

/// An archive whose table of contents is being read to enter it.
pub struct Opening {
    /// Which pane (`true`: the left one) and the folder it showed.
    left: bool,
    from: Location,
    /// The archive (on the same filesystem as `from`).
    outer: Location,
    base: Arc<dyn Fs>,
    cancel: Arc<AtomicBool>,
    /// The tree and the time and size of the archive when it was read.
    rx: mpsc::Receiver<Option<Result<(Stamp, Tree), archive::Error>>>,
    name: String,
    /// The request of an AI that asked for it, if one did: the cursor is
    /// then where that left it ([`crate::app::AgentCursor`]).
    agent: Option<String>,
}

/// The archives entered ([`crate::app::Background::archives`]): the one
/// being read, and the tables of contents kept.
pub struct Archives {
    opening: Option<Opening>,
    /// Most recent last: the archive, its stamp and its tree.
    cache: Vec<(Location, Stamp, Arc<Tree>)>,
    /// Read on a thread of its own (off in tests: on the spot).
    pub threaded: bool,
}

impl Default for Archives {
    fn default() -> Self {
        Archives {
            opening: None,
            cache: Vec::new(),
            threaded: !cfg!(test),
        }
    }
}

impl Archives {
    /// Whether a table of contents is being read.
    pub fn active(&self) -> bool {
        self.opening.is_some()
    }

    /// The status line while reading.
    pub fn line(&self) -> Option<String> {
        let name = &self.opening.as_ref()?.name;
        Some(tf!(
            "Reading {name}…  Esc: cancel",
            "{name} を読み込み中…  Esc: 止める"
        ))
    }

    fn cached(&mut self, outer: &Location, stamp: Stamp) -> Option<(Stamp, Arc<Tree>)> {
        let i = self
            .cache
            .iter()
            .position(|(l, s, _)| l == outer && *s == stamp)?;
        let kept = self.cache.remove(i);
        let tree = Arc::clone(&kept.2);
        self.cache.push(kept);
        Some((stamp, tree))
    }

    fn keep(&mut self, outer: Location, stamp: Stamp, tree: Arc<Tree>) {
        self.cache.retain(|(l, _, _)| *l != outer);
        self.cache.push((outer, stamp, tree));
        if self.cache.len() > CACHED {
            self.cache.remove(0);
        }
    }

    /// Stop reading; whether one was read.
    pub fn cancel(&mut self) -> bool {
        match self.opening.take() {
            Some(o) => {
                o.cancel.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }
}

/// A member opened after the archive changed on disk.
pub const CHANGED: Tr = Tr::new(
    "The archive changed since it was read; leave it and enter it again",
    "読んだ後で圧縮ファイルが変わった。出てから入り直す",
);

/// Said when reading a table of contents was stopped (`Esc`).
pub const STOPPED: Tr = Tr::new(
    "Stopped reading the archive",
    "圧縮ファイルの読み込みを止めた",
);

impl crate::app::App {
    /// `Enter` on an archive in the active pane: list it as a folder,
    /// from the kept table of contents or once it is read in the
    /// background. False when `path` is not an archive kura enters.
    pub fn enter_archive(&mut self, path: &Path) -> bool {
        let Some(kind) = archive::kind(path) else {
            return false;
        };
        let pane = self.current_pane();
        if pane.fs.archive_base().is_some() {
            self.notify_info(NESTED);
            return true;
        }
        let Some(entry) = pane.items.get(pane.selected).filter(|e| e.path() == path) else {
            return false;
        };
        if entry.is_dir {
            return false;
        }
        let stamp = (entry.modified(), entry.len());
        let outer = pane.location.with_path(path.to_path_buf());
        let base = Arc::clone(&pane.fs);
        let from = pane.location.clone();
        let left = self.active == crate::mode::PaneType::Left;
        // Kept when the listing says the archive is the same; opening a
        // member checks it again ([`CHANGED`]).
        if let Some((stamp, tree)) = self.background.archives.cached(&outer, stamp) {
            self.open_archive(base, outer, stamp, tree);
            return true;
        }
        // A copy holds the host's only connection.
        if let Some(host) = outer.host() {
            if self.background.tasks.uses_host(host) {
                self.notify_error(crate::sftp::BUSY);
                return true;
            }
        }
        self.background.archives.cancel();
        let stream_max = outer.host().map(|_| self.preview.remote_max());
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let name = path
            .file_name()
            .map(|n| archive::shown(&n.to_string_lossy()))
            .unwrap_or_default();
        self.background.archives.opening = Some(Opening {
            left,
            from,
            outer,
            base: Arc::clone(&base),
            cancel: Arc::clone(&cancel),
            rx,
            name,
            agent: self.guard.agent_op.clone(),
        });
        let path = path.to_path_buf();
        let work = move || {
            let cancelled = || cancel.load(Ordering::Relaxed);
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // Its time and size now, not as listed (maybe a while ago).
                let stamp = match base.metadata(&path) {
                    Ok(m) => (m.modified, m.len),
                    Err(e) => return Some(Err(archive::Error::Io(e))),
                };
                read_tree(&base, &path, kind, stream_max, &cancelled)
                    .map(|r| r.map(|tree| (stamp, tree)))
            }))
            .unwrap_or_else(|_| {
                Some(Err(archive::Error::Unreadable(
                    "the archive could not be read".into(),
                )))
            });
            let _ = tx.send(read);
        };
        if self.background.archives.threaded {
            let spawned = std::thread::Builder::new()
                .name("kura-archive".into())
                .spawn(work);
            if let Err(e) = spawned {
                self.background.archives.opening = None;
                let place = self.current_pane().location.path().to_path_buf();
                self.notify_error(crate::app::fs_error_message(&e, &place));
            }
        } else {
            work();
            self.poll_archive();
        }
        true
    }

    /// List the archive `outer` read as `tree` in the active pane.
    fn open_archive(&mut self, base: Arc<dyn Fs>, outer: Location, stamp: Stamp, tree: Arc<Tree>) {
        let note = tree.note();
        let root = outer.path().to_path_buf();
        let fs = ArchiveFs::new(base, root.clone(), tree).checked_against(stamp);
        let fs: Arc<dyn Fs> = Arc::new(fs);
        let location = Location::Archive {
            outer: Box::new(outer),
            path: root.clone(),
        };
        match self.current_pane_mut().open(fs, location) {
            Ok(()) => {
                if let Some(note) = note {
                    self.notify_info(note);
                }
            }
            Err(e) => self.notify_error(crate::app::fs_error_message(&e, &root)),
        }
    }

    /// Enter the archive whose table of contents was read meanwhile, if
    /// the pane still shows the folder it is in. Called in the event loop;
    /// whether the screen changed.
    pub fn poll_archive(&mut self) -> bool {
        let Some(opening) = self.background.archives.opening.as_ref() else {
            return false;
        };
        let read = match opening.rx.try_recv() {
            Ok(read) => read,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => None,
        };
        let Some(opening) = self.background.archives.opening.take() else {
            return false;
        };
        let tree = match read {
            None => return true,
            Some(Err(e)) => {
                let name = &opening.name;
                let why = match &e {
                    archive::Error::Io(e) => crate::app::fs_error_message(e, Path::new(name)),
                    e => format!("{}: {name}", e.message()),
                };
                self.notify_error(why);
                return true;
            }
            Some(Ok((stamp, tree))) => (stamp, Arc::new(tree)),
        };
        let (stamp, tree) = tree;
        self.background
            .archives
            .keep(opening.outer.clone(), stamp, Arc::clone(&tree));
        // The pane moved on meanwhile: kept for the next time only.
        let left = self.active == crate::mode::PaneType::Left;
        if left != opening.left || self.current_pane().location != opening.from {
            return true;
        }
        // A dialog, a preview or typing was started meanwhile: not taken
        // from under it; `Enter` goes in at once later.
        if !matches!(self.mode, crate::mode::Mode::Filer) {
            let name = &opening.name;
            self.notify_info(tf!(
                "{name} was read: Enter goes into it",
                "{name} を読んだ: Enter で中に入る"
            ));
            return true;
        }
        let before = match opening.agent {
            Some(_) => None,
            None => self.user_event_begins(),
        };
        self.open_archive(opening.base, opening.outer, stamp, tree);
        match &opening.agent {
            Some(op) => {
                self.current_pane_mut().agent_cursor = Some(crate::app::AgentCursor::fresh(op));
            }
            // Where the user wanted the pane.
            None => self.user_moved(before),
        }
        true
    }

    /// `Esc`: stop reading an archive; whether one was read.
    pub fn cancel_archive(&mut self) -> bool {
        if self.background.archives.cancel() {
            self.notify_info(STOPPED);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests;
