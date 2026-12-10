//! The table of contents of an archive (zip, tar, tar.gz), read without
//! unpacking anything (#204); also tar.bz2, tar.xz and tar.zst (pure Rust
//! decoders, no C library). The `P` pane preview and the `Enter` viewer
//! show it ([`crate::text_load`]); entering an archive as a read-only
//! folder will build on [`Listing`] and [`RangeReader`].
//!
//! - zip: only the central directory at the end is read, through
//!   [`RangeReader`] ([`Fs::open_read_at`]), so a large zip on an ssh host
//!   costs a few round trips.
//!   A table of contents over [`TOC_MAX`] bytes or [`TOC_ENTRIES_MAX`] members
//!   (told by the end record) is not read at all.
//! - tar: the headers are read, the contents skipped by seeking.
//! - compressed tar (tar.gz, tar.bz2, tar.xz, tar.zst): the whole file has
//!   to be decompressed, up to [`INFLATE_MAX`] bytes and past the members
//!   listed no further ([`Stop`]).
//! - On an ssh host a tar, compressed or not, is read only up to
//!   `[preview] remote_max_size` ([`Limits::stream_max`]).
//!
//! Names are kept as they are stored ([`Member::raw_name`]); a zip name
//! that is not UTF-8 is read as Shift_JIS (CP932), as Japanese Windows
//! writes them. For the screen they are made harmless ([`shown`]), and
//! names that would land outside the folder they are unpacked into (`../`,
//! absolute paths) are marked ([`Member::escapes`]).

use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::i18n::{tf, Tr};
use crate::vfs::Fs;

/// Members kept for the listing; past it only counted (a compressed tar
/// stops reading there, see [`Stop::Members`]).
pub const MAX_MEMBERS: usize = 10_000;
/// Largest zip table of contents (central directory) read: the zip crate
/// keeps all of it in memory.
pub const TOC_MAX: u64 = 64 << 20;
/// Most bytes of names (and link targets) kept for the listing; past it
/// members are only counted, as past [`MAX_MEMBERS`].
pub const NAMES_MAX: u64 = 16 << 20;
/// Most zip members read: far more than [`MAX_MEMBERS`] is not listed.
pub const TOC_ENTRIES_MAX: u64 = 100 * MAX_MEMBERS as u64;
/// Most bytes decompressed to list a compressed tar (a decompression
/// bomb stops here, with what was found until then).
pub const INFLATE_MAX: u64 = 2 << 30;

/// Archive formats read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Zip => "zip",
            Kind::Tar => "tar",
            Kind::TarGz => "tar.gz",
            Kind::TarBz2 => "tar.bz2",
            Kind::TarXz => "tar.xz",
            Kind::TarZst => "tar.zst",
        }
    }
}

/// The archive format of `path`, by its name only: `.docx`, `.xlsx`,
/// `.epub`, `.jar`, ... are zip files too, but are not listed as archives.
pub fn kind(path: &Path) -> Option<Kind> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    if std::path::Path::new(&name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        Some(Kind::Zip)
    } else if std::path::Path::new(&name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tar"))
    {
        Some(Kind::Tar)
    } else if [".tar.gz", ".tgz"].iter().any(|e| name.ends_with(e)) {
        Some(Kind::TarGz)
    } else if [".tar.bz2", ".tbz2", ".tbz"]
        .iter()
        .any(|e| name.ends_with(e))
    {
        Some(Kind::TarBz2)
    } else if [".tar.xz", ".txz"].iter().any(|e| name.ends_with(e)) {
        Some(Kind::TarXz)
    } else if [".tar.zst", ".tzst"].iter().any(|e| name.ends_with(e)) {
        Some(Kind::TarZst)
    } else {
        None
    }
}

/// What a member is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberKind {
    File,
    Dir,
    Symlink,
    /// A hard link (tar).
    Link,
    /// A device, a FIFO, ...
    Other,
}

/// One entry of an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// The name as stored.
    pub raw_name: Vec<u8>,
    /// [`Member::raw_name`] decoded (UTF-8, else Shift_JIS); not yet made
    /// safe for the screen.
    pub name: String,
    pub kind: MemberKind,
    /// Unpacked size in bytes.
    pub size: u64,
    pub modified: Option<SystemTime>,
    /// Target of a link, decoded like the name.
    pub link: Option<String>,
    pub encrypted: bool,
    /// Where its contents are, for reading it ([`crate::archive_fs`]);
    /// `None` when it cannot be read (a folder, a link, a sparse tar
    /// member).
    pub data: Option<Data>,
    /// Unix permission bits as stored (`None` when not stored).
    pub mode: Option<u32>,
    /// See [`Member::escapes`]; told from the whole name and link, before
    /// they were cut to [`NAME_KEEP_MAX`].
    outside: bool,
}

/// Where the contents of a member are in the archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Data {
    /// A zip member: its local header at `header`, then `packed` bytes
    /// compressed with `method`, which unpack to [`Member::size`] bytes
    /// with the CRC-32 `crc` (all from the table of contents).
    Zip {
        header: u64,
        packed: u64,
        method: ZipMethod,
        crc: u32,
    },
    /// A tar member: its [`Member::size`] bytes at `at`, in the
    /// decompressed stream of a compressed tar.
    Tar { at: u64 },
}

/// How a zip member is compressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZipMethod {
    Stored,
    Deflated,
    Bzip2,
    /// Another method (deflate64, LZMA, zstd, AES, ...): not read.
    Other,
}

/// Bytes of a name or link target kept (and shown); a longer one is cut
/// and ends in `…`.
pub const NAME_KEEP_MAX: usize = 4096;

impl Member {
    /// A member named `raw` (a link to `link`), with the name and link
    /// decoded and cut to [`NAME_KEEP_MAX`].
    pub fn new(
        raw: &[u8],
        kind: MemberKind,
        size: u64,
        modified: Option<SystemTime>,
        link: Option<&[u8]>,
        encrypted: bool,
    ) -> Self {
        let name = decode_name(raw);
        let link = link.map(decode_name);
        let outside = escapes(&name)
            || match (kind, link.as_deref()) {
                (MemberKind::Symlink, Some(target)) => link_escapes(&name, target),
                // A hard link names another member.
                (MemberKind::Link, Some(target)) => escapes(target),
                _ => false,
            };
        Member {
            raw_name: raw[..raw.len().min(NAME_KEEP_MAX)].to_vec(),
            name: cut_name(name),
            kind,
            size,
            modified,
            link: link.map(cut_name),
            encrypted,
            data: None,
            mode: None,
            outside,
        }
    }

    /// Whether the member leads out of the folder the archive is unpacked
    /// into: its name is an absolute path, a drive (`C:`) or has a `..`
    /// part, or it is a link to such a place. Such members are shown as
    /// they are, and marked.
    pub fn escapes(&self) -> bool {
        self.outside
    }

    /// Bytes this member keeps for its names.
    fn name_bytes(&self) -> u64 {
        let link = self.link.as_ref().map_or(0, String::len);
        (self.raw_name.len() + self.name.len() + link) as u64
    }
}

/// `name` cut to at most [`NAME_KEEP_MAX`] bytes (at a character) and `…`.
/// A new string, so that it holds no more than it shows (a cut 1 MiB name
/// would keep its 1 MiB otherwise).
fn cut_name(mut name: String) -> String {
    if name.len() > NAME_KEEP_MAX {
        let mut at = NAME_KEEP_MAX;
        while !name.is_char_boundary(at) {
            at -= 1;
        }
        let mut cut = String::with_capacity(at + '…'.len_utf8());
        cut.push_str(&name[..at]);
        cut.push('…');
        return cut;
    }
    name.shrink_to_fit();
    name
}

/// Whether a symbolic link `name` to `target` points out of the folder
/// the archive is unpacked into: to an absolute path, or up past its top
/// (`dir/link` to `../../x`).
pub fn link_escapes(name: &str, target: &str) -> bool {
    if absolute(target) {
        return true;
    }
    let parts = |path: &str| -> Vec<String> {
        path.split(['/', '\\'])
            .filter(|p| !p.is_empty() && *p != ".")
            .map(str::to_string)
            .collect()
    };
    let mut depth = i64::try_from(parts(name).len()).unwrap_or(i64::MAX) - 1;
    for part in parts(target) {
        depth += if part == ".." { -1 } else { 1 };
        if depth < 0 {
            return true;
        }
    }
    false
}

/// Whether the member name `name` leads out of the folder it is unpacked into.
pub fn escapes(name: &str) -> bool {
    absolute(name) || name.split(['/', '\\']).any(|part| part == "..")
}

/// Whether `name` starts at a root: `/`, `\`, or a drive (`C:`).
fn absolute(name: &str) -> bool {
    let bytes = name.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    name.starts_with('/') || name.starts_with('\\') || drive
}

/// The table of contents of an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub kind: Kind,
    /// The first [`MAX_MEMBERS`] members, in the order of the archive.
    pub members: Vec<Member>,
    /// All members, also those past [`MAX_MEMBERS`].
    pub count: u64,
    /// Size of the archive file.
    pub packed: u64,
    /// Sum of the unpacked sizes of all members.
    pub unpacked: u64,
    /// Members that are encrypted (zip).
    pub encrypted: u64,
    /// Members that lead out of the folder ([`Member::escapes`]).
    pub escaping: u64,
    /// Bytes the kept members hold for their names ([`Limits::names_max`]).
    pub name_bytes: u64,
    /// Why reading stopped before the end (a tar): the counts and sizes
    /// are then of what was read.
    pub stopped: Option<Stop>,
}

/// Why a tar was not read to its end: the counts and sizes are then of
/// what was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// More than [`Limits::members`] members (a compressed tar).
    Members,
    /// [`Limits::inflate_max`] bytes were decompressed.
    Inflated { max: u64 },
    /// The file ends early: cut in the middle, or without the blocks
    /// that end a tar.
    Cut,
    /// A long name or link over [`NAME_HEADER_MAX`], or a pax header over
    /// [`PAX_HEADER_MAX`] (`max`).
    LongHeader { max: u64 },
    /// A pax header gives another size than the tar header.
    PaxSize,
    /// A sparse file with extension headers (not read).
    Sparse,
    /// What followed could not be read (made safe for the screen).
    Broken(String),
}

impl Listing {
    fn new(kind: Kind, packed: u64) -> Self {
        Listing {
            kind,
            members: Vec::new(),
            count: 0,
            packed,
            unpacked: 0,
            encrypted: 0,
            escaping: 0,
            name_bytes: 0,
            stopped: None,
        }
    }

    /// Count `member`, and keep it while fewer than `limits.members` are
    /// kept and their names stay within `limits.names_max`. Once one is
    /// left out, all after it are.
    fn add(&mut self, member: Member, limits: &Limits) {
        self.count += 1;
        self.unpacked = self.unpacked.saturating_add(member.size);
        self.encrypted += u64::from(member.encrypted);
        self.escaping += u64::from(member.escapes());
        let bytes = self.name_bytes.saturating_add(member.name_bytes());
        let kept_all = self.members.len() as u64 + 1 == self.count;
        if kept_all && self.members.len() < limits.members && bytes <= limits.names_max {
            self.name_bytes = bytes;
            self.members.push(member);
        }
    }

    /// Whether members were left out ([`MAX_MEMBERS`]).
    pub fn truncated(&self) -> bool {
        self.stopped.is_some() || (self.members.len() as u64) < self.count
    }
}

/// How much to read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Members kept ([`MAX_MEMBERS`]).
    pub members: usize,
    /// Largest archive read from start to end (a tar, compressed or not);
    /// `None`: any. Set for an ssh host (`[preview] remote_max_size`).
    pub stream_max: Option<u64>,
    /// Largest zip table of contents ([`TOC_MAX`]).
    pub toc_max: u64,
    /// Most zip members ([`TOC_ENTRIES_MAX`]).
    pub toc_entries_max: u64,
    /// Most bytes decompressed for a compressed tar ([`INFLATE_MAX`]).
    pub inflate_max: u64,
    /// Most memory for the xz decoder in KiB ([`XZ_MEM_MAX_KIB`]).
    pub xz_mem_kib: u32,
    /// Most bytes of names kept ([`NAMES_MAX`]).
    pub names_max: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            members: MAX_MEMBERS,
            stream_max: None,
            toc_max: TOC_MAX,
            toc_entries_max: TOC_ENTRIES_MAX,
            inflate_max: INFLATE_MAX,
            xz_mem_kib: XZ_MEM_MAX_KIB,
            names_max: NAMES_MAX,
        }
    }
}

/// Why there is no listing.
#[derive(Debug)]
pub enum Error {
    /// Reading the file failed (not found, permission, connection).
    Io(io::Error),
    /// The file is not a readable archive.
    Unreadable(String),
    /// Too large to read through on an ssh host.
    TooLarge { max: u64 },
    /// The zip table of contents is too large or has too many members
    /// ([`Limits::toc_max`], [`Limits::toc_entries_max`]); not read.
    TocTooLarge { size: u64, entries: u64 },
}

impl Error {
    /// A line for the preview.
    pub fn message(&self) -> String {
        match self {
            Error::Io(e) => e.to_string(),
            Error::Unreadable(why) => tf!(
                "Cannot read the archive: {why}",
                "アーカイブを読めない: {why}"
            ),
            Error::TocTooLarge { size, entries } => {
                let size = crate::columns::format_size(*size);
                tf!(
                    "The table of contents is too large to list ({entries} item(s), {size})",
                    "目次が大きすぎて一覧にできない（{entries} 件、{size}）"
                )
            }
            Error::TooLarge { max } => {
                let max = crate::columns::format_size(*max);
                tf!(
                    "Too large to list over ssh (over {max}; [preview] remote_max_size)",
                    "ssh 越しに一覧するには大きすぎる（{max} 超。[preview] remote_max_size）"
                )
            }
        }
    }
}

/// The error a [`RangeReader`] or a stream returns once `cancelled` says so.
fn cancelled_error() -> io::Error {
    io::Error::other("cancelled")
}

/// List the archive `path` on `fs`. `None` when `cancelled` said so
/// meanwhile.
pub fn list(
    fs: &Arc<dyn Fs>,
    path: &Path,
    kind: Kind,
    limits: Limits,
    cancelled: &dyn Fn() -> bool,
) -> Option<Result<Listing, Error>> {
    let packed = match fs.metadata(path) {
        Ok(m) => m.len,
        Err(e) => return Some(Err(Error::Io(e))),
    };
    // A failed read after the file was opened is the archive's fault,
    // unless it was the connection (or a cancel).
    let result = match kind {
        Kind::Zip => {
            // Until the end record is read: its size at most.
            let budget = Budget::new(zip_budget(0));
            let r = RangeReader::new(Arc::clone(fs), path, packed, cancelled).budget(&budget);
            match read_zip(r, packed, &limits, &budget) {
                Ok(Err(e)) => return Some(Err(e)),
                Ok(Ok(listing)) => Ok(listing),
                Err(e) => Err(e),
            }
        }
        // On a host a tar is read through too (its headers are spread
        // over all of it).
        _ if limits.stream_max.is_some_and(|max| packed > max) => {
            let max = limits.stream_max.unwrap_or_default();
            return Some(Err(Error::TooLarge { max }));
        }
        Kind::Tar => {
            let r = RangeReader::new(Arc::clone(fs), path, packed, cancelled);
            read_tar(r, packed, &limits)
        }
        Kind::TarGz | Kind::TarBz2 | Kind::TarXz | Kind::TarZst => match fs.open_read(path) {
            Ok(r) => {
                let r = Cancellable {
                    inner: r,
                    cancelled,
                };
                unpacked(kind, io::BufReader::new(r), &limits)
                    .and_then(|r| read_tar_stream(r, kind, packed, &limits, cancelled))
            }
            Err(e) => return Some(Err(Error::Io(e))),
        },
    };
    if cancelled() {
        return None;
    }
    Some(result.map_err(|e| {
        if crate::sftp::is_busy(&e) || is_connection(&e) {
            Error::Io(e)
        } else {
            Error::Unreadable(shown(&e.to_string()))
        }
    }))
}

/// `r` decompressed as `kind` says.
fn unpacked<'a, R: io::BufRead + 'a>(
    kind: Kind,
    r: R,
    limits: &Limits,
) -> io::Result<Box<dyn Read + 'a>> {
    Ok(match kind {
        Kind::TarGz => Box::new(flate2::bufread::MultiGzDecoder::new(r)),
        Kind::TarBz2 => Box::new(bzip2::bufread::MultiBzDecoder::new(r)),
        // The dictionary and decoder are bounded ([`Limits::xz_mem_kib`]).
        Kind::TarXz => Box::new(lzma_rust2::XzReader::new_mem_limit(
            r,
            true,
            limits.xz_mem_kib,
        )),
        Kind::TarZst => Box::new(ZstdFrames::new(r)),
        Kind::Zip | Kind::Tar => Box::new(r),
    })
}

/// [`unpacked`] for a reader that may go to another thread (reading a
/// member of a compressed tar, [`crate::archive_fs`]).
pub fn unpacked_send<R: io::BufRead + Send + 'static>(
    kind: Kind,
    r: R,
    xz_mem_kib: u32,
) -> Box<dyn Read + Send> {
    match kind {
        Kind::TarGz => Box::new(flate2::bufread::MultiGzDecoder::new(r)),
        Kind::TarBz2 => Box::new(bzip2::bufread::MultiBzDecoder::new(r)),
        Kind::TarXz => Box::new(lzma_rust2::XzReader::new_mem_limit(r, true, xz_mem_kib)),
        Kind::TarZst => Box::new(ZstdFrames::new(r)),
        Kind::Zip | Kind::Tar => Box::new(r),
    }
}

/// Most memory the xz decoder may take, in KiB (`xz -9` needs about
/// 65 MiB).
pub const XZ_MEM_MAX_KIB: u32 = 256 * 1024;

/// A zstd stream of any number of frames, skippable frames skipped (one
/// [`ruzstd::decoding::StreamingDecoder`] reads one frame only).
struct ZstdFrames<R> {
    source: R,
    decoder: ruzstd::decoding::FrameDecoder,
    /// A frame is being decoded.
    active: bool,
}

impl<R: io::BufRead> ZstdFrames<R> {
    fn new(source: R) -> Self {
        ZstdFrames {
            source,
            decoder: ruzstd::decoding::FrameDecoder::new(),
            active: false,
        }
    }
}

impl<R: io::BufRead> Read for ZstdFrames<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
        let invalid =
            |e: FrameDecoderError| io::Error::new(io::ErrorKind::InvalidData, e.to_string());
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.active {
                let d = &mut self.decoder;
                if d.can_collect() > 0 {
                    return d.read(buf);
                }
                if !d.is_finished() {
                    let one = ruzstd::decoding::BlockDecodingStrategy::UptoBlocks(1);
                    d.decode_blocks(&mut self.source, one).map_err(invalid)?;
                    continue;
                }
                self.active = false;
            }
            if self.source.fill_buf()?.is_empty() {
                return Ok(0);
            }
            match self.decoder.reset(&mut self.source) {
                Ok(()) => self.active = true,
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    let skipped = io::copy(
                        &mut (&mut self.source).take(u64::from(length)),
                        &mut io::sink(),
                    )?;
                    if skipped < u64::from(length) {
                        return Err(io::ErrorKind::UnexpectedEof.into());
                    }
                }
                Err(e) => return Err(invalid(e)),
            }
        }
    }
}

/// Whether `e` came from the file system rather than from the contents.
fn is_connection(e: &io::Error) -> bool {
    use io::ErrorKind::{
        BrokenPipe, ConnectionAborted, ConnectionReset, NotConnected, NotFound, PermissionDenied,
        TimedOut,
    };
    matches!(
        e.kind(),
        NotFound
            | PermissionDenied
            | ConnectionReset
            | ConnectionAborted
            | NotConnected
            | BrokenPipe
            | TimedOut
    )
}

/// Bytes at the end of a zip searched for its end record: the record (22
/// bytes) with a comment of up to 64 KiB, and the zip64 locator (20 bytes)
/// before it.
const ZIP_TAIL: u64 = 22 + 0xffff + 20;

/// Bytes a [`RangeReader`] may fetch (each byte counted once) to list a
/// zip whose end record says its table of contents has `toc` bytes: the
/// end, the table, and the blocks around them (fetches start at a block).
pub fn zip_budget(toc: u64) -> u64 {
    toc.saturating_add(ZIP_TAIL + 56)
        .saturating_add(8 * BLOCK as u64)
}

/// How much a [`RangeReader`] may fetch, and whether it wanted more.
#[derive(Default)]
pub struct Budget {
    pub limit: std::cell::Cell<u64>,
    pub over: std::cell::Cell<bool>,
}

impl Budget {
    pub fn new(limit: u64) -> Self {
        Budget {
            limit: std::cell::Cell::new(limit),
            over: std::cell::Cell::new(false),
        }
    }
}

/// Read the central directory of a zip archive; `Ok(Err(_))` when it is
/// too large to read ([`Error::TocTooLarge`]), told from the end record
/// before anything is kept in memory, or when it has no end record.
/// `budget` is what `r` may fetch: set to [`zip_budget`] of the size the
/// end record gives (at most [`Limits::toc_max`]) once it is read; a zip
/// that needs more (a table of contents larger than it says) is
/// [`Error::TocTooLarge`].
pub fn read_zip<R: Read + Seek>(
    mut r: R,
    packed: u64,
    limits: &Limits,
    budget: &Budget,
) -> io::Result<Result<Listing, Error>> {
    let over_budget = || budget.over.get();
    let (entries, size) = match zip_toc(&mut r) {
        Ok(Ok(toc)) => toc,
        Ok(Err(e)) => return Ok(Err(e)),
        Err(_) if over_budget() => {
            return Ok(Err(Error::TocTooLarge {
                size: 0,
                entries: 0,
            }))
        }
        Err(e) => return Err(e),
    };
    let too_large = Error::TocTooLarge { size, entries };
    if size > limits.toc_max || entries > limits.toc_entries_max {
        return Ok(Err(too_large));
    }
    budget.limit.set(zip_budget(size));
    let archive = match r
        .seek(SeekFrom::Start(0))
        .map_err(zip::result::ZipError::Io)
        .and_then(|_| zip::ZipArchive::new(r))
    {
        Ok(archive) => archive,
        Err(_) if over_budget() => return Ok(Err(too_large)),
        Err(e) => return Err(zip_error(e)),
    };
    let mut listing = Listing::new(Kind::Zip, packed);
    for i in 0..archive.len() {
        let entry = archive.by_index_data(i).map_err(zip_error)?;
        let kind = if entry.is_dir() {
            MemberKind::Dir
        } else if entry.is_symlink() {
            MemberKind::Symlink
        } else {
            MemberKind::File
        };
        let mut member = Member::new(
            entry.name_raw(),
            kind,
            entry.size(),
            entry.last_modified().and_then(dos_time),
            None,
            entry.encrypted(),
        );
        if kind == MemberKind::File {
            let method = entry.compression();
            let method = if method == zip::CompressionMethod::STORE {
                ZipMethod::Stored
            } else if method == zip::CompressionMethod::DEFLATE {
                ZipMethod::Deflated
            } else if method == zip::CompressionMethod::BZIP2 {
                ZipMethod::Bzip2
            } else {
                ZipMethod::Other
            };
            member.data = Some(Data::Zip {
                header: entry.header_start(),
                packed: entry.compressed_size(),
                method,
                crc: entry.crc32(),
            });
        }
        member.mode = entry.unix_mode().map(|m| m & 0o7777);
        listing.add(member, limits);
    }
    Ok(Ok(listing))
}

/// The number of members and the size of the table of contents, from the
/// end records of a zip: every place in its last [`ZIP_TAIL`] bytes that
/// looks like one counts (one in the comment could hide the real one), and
/// the largest values are taken. One that says zip64 must lead to a zip64
/// record. `Ok(Err(_))`: no end record (not a zip), or a broken zip64 one.
fn zip_toc<R: Read + Seek>(r: &mut R) -> io::Result<Result<(u64, u64), Error>> {
    const EOCD: [u8; 4] = 0x0605_4b50u32.to_le_bytes();
    const LOCATOR: [u8; 4] = 0x0706_4b50u32.to_le_bytes();
    const EOCD64: [u8; 4] = 0x0606_4b50u32.to_le_bytes();
    let unreadable = |why: &str| Ok(Err(Error::Unreadable(why.to_string())));
    let len = r.seek(SeekFrom::End(0))?;
    let tail_len = len.min(ZIP_TAIL);
    let start = len - tail_len;
    r.seek(SeekFrom::Start(start))?;
    let mut tail = vec![0; tail_len as usize];
    r.read_exact(&mut tail)?;
    let u16_at = |b: &[u8], i: usize| u64::from(u16::from_le_bytes([b[i], b[i + 1]]));
    let u32_at =
        |b: &[u8], i: usize| u64::from(u32::from_le_bytes(std::array::from_fn(|k| b[i + k])));
    let u64_at = |b: &[u8], i: usize| u64::from_le_bytes(std::array::from_fn(|k| b[i + k]));
    // Any field at its largest says zip64 (the real values are in the
    // zip64 record).
    let zip64 = |i: usize| {
        [4, 6, 8, 10]
            .iter()
            .any(|&f| u16_at(&tail, i + f) == 0xffff)
            || u32_at(&tail, i + 12) == 0xffff_ffff
            || u32_at(&tail, i + 16) == 0xffff_ffff
    };
    // As the zip crate checks them (the bytes may be by chance in the data
    // of the last member): the comment ends with the file; for a 32-bit
    // record also one disk, as many members on it as in all, and the table
    // of contents before the record. A zip64 one is not held to more than
    // the zip crate holds it to: else the zip crate would take one dropped
    // here.
    let candidates: Vec<usize> = (0..tail.len().saturating_sub(21))
        .filter(|&i| tail[i..i + 4] == EOCD)
        .filter(|&i| {
            let at = start + i as u64;
            let comment = u16_at(&tail, i + 20);
            if at + 22 + comment > len {
                return false;
            }
            zip64(i)
                || (u16_at(&tail, i + 4) == 0
                    && u16_at(&tail, i + 6) == 0
                    && u16_at(&tail, i + 8) == u16_at(&tail, i + 10)
                    && u32_at(&tail, i + 16) < at)
        })
        .collect();
    if candidates.is_empty() {
        return unreadable("no end of central directory record (not a zip file)");
    }
    let (mut entries, mut size) = (0, 0);
    for at in candidates {
        let (mut n, mut bytes) = (u16_at(&tail, at + 10), u32_at(&tail, at + 12));
        if zip64(at) {
            let Some(loc) = at.checked_sub(20).filter(|&i| tail[i..i + 4] == LOCATOR) else {
                return unreadable("zip64 end record without its locator");
            };
            // Where the locator says, or right before it (data added in
            // front of the zip moves everything).
            let stated = u64_at(&tail, loc + 8);
            let before = (start + loc as u64).checked_sub(56);
            let mut found = None;
            for at64 in [Some(stated), before].into_iter().flatten() {
                if at64.checked_add(56).is_none_or(|end| end > len) {
                    continue;
                }
                r.seek(SeekFrom::Start(at64))?;
                let mut rec = [0; 56];
                r.read_exact(&mut rec)?;
                if rec[..4] == EOCD64 {
                    found = Some((u64_at(&rec, 32), u64_at(&rec, 40)));
                    break;
                }
            }
            let Some(toc) = found else {
                return unreadable("broken zip64 end record");
            };
            (n, bytes) = toc;
        }
        entries = entries.max(n);
        size = size.max(bytes);
    }
    Ok(Ok((entries, size)))
}

fn zip_error(e: zip::result::ZipError) -> io::Error {
    match e {
        zip::result::ZipError::Io(e) => e,
        e => io::Error::new(io::ErrorKind::InvalidData, e.to_string()),
    }
}

/// Longest GNU long name / long link read: it is kept in memory (the tar
/// crate would read any size).
pub const NAME_HEADER_MAX: u64 = 64 * 1024;
/// Longest pax header read: larger than a name, as macOS `tar` puts
/// extended attributes (resource forks too) in it.
pub const PAX_HEADER_MAX: u64 = 1024 * 1024;

/// Read the headers of a tar archive, skipping the contents by seeking.
/// A tar that ends without its end-of-archive blocks is listed as cut
/// short ([`Stop::Cut`]).
pub fn read_tar<R: Read + Seek>(r: R, packed: u64, limits: &Limits) -> io::Result<Listing> {
    let mut archive = tar::Archive::new(r);
    let entries = archive.entries_with_seek()?.raw(true);
    let (mut listing, end) = collect_tar(entries, Kind::Tar, packed, limits, None)?;
    // Two blocks of zeros end a tar.
    if listing.stopped.is_none() && packed < end.saturating_add(1024) {
        listing.stopped = Some(Stop::Cut);
    }
    Ok(listing)
}

/// Read the headers of a tar stream (decompressed on the way), reading
/// through the contents. Stops past [`Limits::members`] members, or once
/// [`Limits::inflate_max`] bytes were decompressed ([`Listing::stopped`]).
pub fn read_tar_stream<R: Read>(
    r: R,
    kind: Kind,
    packed: u64,
    limits: &Limits,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Listing> {
    let hit = std::cell::Cell::new(false);
    let capped = Capped {
        inner: r,
        left: limits.inflate_max,
        hit: &hit,
        cancelled,
    };
    let mut archive = tar::Archive::new(capped);
    let stream = StreamStop {
        hit: &hit,
        inflate_max: limits.inflate_max,
    };
    let entries = archive.entries()?.raw(true);
    collect_tar(entries, kind, packed, limits, Some(stream)).map(|(listing, _)| listing)
}

/// When a tar stream stops early.
struct StreamStop<'a> {
    hit: &'a std::cell::Cell<bool>,
    inflate_max: u64,
}

/// A decompressed stream that ends with an error after `left` bytes,
/// setting `hit`, or once `cancelled` says so.
struct Capped<'a, R> {
    inner: R,
    left: u64,
    hit: &'a std::cell::Cell<bool>,
    cancelled: &'a dyn Fn() -> bool,
}

impl<R: Read> Read for Capped<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.cancelled)() {
            return Err(cancelled_error());
        }
        if self.left == 0 {
            self.hit.set(true);
            return Err(io::Error::other("decompression limit"));
        }
        let want = buf
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let n = self.inner.read(&mut buf[..want])?;
        self.left -= n as u64;
        Ok(n)
    }
}

/// What the extension headers before a member said about it.
#[derive(Default)]
struct Extensions {
    long_name: Option<Vec<u8>>,
    long_link: Option<Vec<u8>>,
    pax: Option<Vec<u8>>,
}

/// The value of `key` in pax extended header `data`.
fn pax_value<'a>(data: &'a [u8], key: &str) -> Option<&'a [u8]> {
    tar::PaxExtensions::new(data)
        .filter_map(Result::ok)
        .filter(|e| e.key() == Ok(key))
        .last()
        .map(|e| e.value_bytes())
}

/// A GNU long name or link without its trailing NULs.
fn trim_nuls(mut v: Vec<u8>) -> Vec<u8> {
    while v.last() == Some(&0) {
        v.pop();
    }
    v
}

/// Go through the raw entries of a tar (extension headers are read here,
/// at most [`NAME_HEADER_MAX`] / [`PAX_HEADER_MAX`] each). Returns the listing and where the
/// last entry ends. An error after some members ends the listing with
/// what was read ([`Stop`]); before any, it is returned.
fn collect_tar<R: Read>(
    entries: tar::Entries<'_, R>,
    kind: Kind,
    packed: u64,
    limits: &Limits,
    stream: Option<StreamStop>,
) -> io::Result<(Listing, u64)> {
    let mut listing = Listing::new(kind, packed);
    let mut ext = Extensions::default();
    let mut end = 0;
    // Ends the listing with what was read, or fails when nothing was.
    let failed = |listing: &mut Listing, e: io::Error| -> io::Result<()> {
        if let Some(s) = stream.as_ref().filter(|s| s.hit.get()) {
            listing.stopped = Some(Stop::Inflated { max: s.inflate_max });
            return Ok(());
        }
        if listing.count == 0 {
            return Err(e);
        }
        listing.stopped = Some(if e.kind() == io::ErrorKind::UnexpectedEof {
            Stop::Cut
        } else {
            Stop::Broken(shown(&e.to_string()))
        });
        Ok(())
    };
    for entry in entries {
        let mut entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                failed(&mut listing, e)?;
                break;
            }
        };
        let header = entry.header().clone();
        let stored = entry.size();
        end = entry
            .raw_file_position()
            .saturating_add(stored.div_ceil(512).saturating_mul(512));
        let t = header.entry_type();
        let slot = if t.is_gnu_longname() {
            Some((&mut ext.long_name, NAME_HEADER_MAX))
        } else if t.is_gnu_longlink() {
            Some((&mut ext.long_link, NAME_HEADER_MAX))
        } else if t.is_pax_local_extensions() {
            Some((&mut ext.pax, PAX_HEADER_MAX))
        } else {
            None
        };
        if let Some((slot, max)) = slot {
            if stored > max {
                listing.stopped = Some(Stop::LongHeader { max });
                break;
            }
            let mut data = Vec::new();
            if let Err(e) = (&mut entry).take(max).read_to_end(&mut data) {
                failed(&mut listing, e)?;
                break;
            }
            *slot = Some(data);
            continue;
        }
        if t.is_pax_global_extensions() {
            continue;
        }
        // A stream is not read past the members listed.
        if stream.is_some() && listing.members.len() >= limits.members {
            listing.stopped = Some(Stop::Members);
            break;
        }
        // Its extension headers (and data) are not where the size says;
        // the tar crate reads them only when not raw.
        if t.is_gnu_sparse() && header.as_gnu().is_some_and(tar::GnuHeader::is_extended) {
            listing.stopped = Some(Stop::Sparse);
            break;
        }
        let ext = std::mem::take(&mut ext);
        let pax = ext.pax.as_deref().unwrap_or_default();
        // The next header is found by the size in this one: a pax size
        // that says otherwise would read the rest out of step.
        if let Some(size) = pax_value(pax, "size") {
            let same = std::str::from_utf8(size).ok().and_then(|s| s.parse().ok()) == Some(stored);
            if !same {
                listing.stopped = Some(Stop::PaxSize);
                break;
            }
        }
        let raw = pax_value(pax, "path")
            .map(<[u8]>::to_vec)
            .or(ext.long_name.map(trim_nuls))
            .unwrap_or_else(|| header.path_bytes().into_owned());
        let link = pax_value(pax, "linkpath")
            .map(<[u8]>::to_vec)
            .or(ext.long_link.map(trim_nuls))
            .or_else(|| header.link_name_bytes().map(std::borrow::Cow::into_owned));
        use tar::EntryType as T;
        let member_kind = match t {
            T::Regular | T::Continuous | T::GNUSparse => MemberKind::File,
            T::Directory => MemberKind::Dir,
            T::Symlink => MemberKind::Symlink,
            T::Link => MemberKind::Link,
            _ => MemberKind::Other,
        };
        let size = match header.as_gnu() {
            Some(g) if t.is_gnu_sparse() => g.real_size().unwrap_or(stored),
            _ => stored,
        };
        let mtime = pax_value(pax, "mtime")
            .and_then(|v| std::str::from_utf8(v).ok())
            .and_then(|v| v.split('.').next()?.parse::<u64>().ok())
            .or_else(|| header.mtime().ok());
        let mut member = Member::new(
            &raw,
            member_kind,
            size,
            // Any number fits in a header (base-256); a time past what
            // the system holds is none.
            mtime.and_then(|s| UNIX_EPOCH.checked_add(Duration::from_secs(s))),
            link.as_deref(),
            false,
        );
        // A sparse member's stored bytes are not its contents.
        if member_kind == MemberKind::File && !t.is_gnu_sparse() {
            member.data = Some(Data::Tar {
                at: entry.raw_file_position(),
            });
        }
        member.mode = header.mode().ok().map(|m| m & 0o7777);
        listing.add(member, limits);
    }
    Ok((listing, end))
}

/// A name as stored: UTF-8, or else Shift_JIS (CP932; zip files made on
/// Japanese Windows do not mark their names as UTF-8).
pub fn decode_name(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::SHIFT_JIS.decode(raw).0.into_owned(),
    }
}

/// `name` made harmless for the screen: control characters (escape
/// sequences, line breaks) and the characters that turn the writing
/// direction around become `?`.
pub fn shown(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_control() || is_direction(c) {
                '?'
            } else {
                c
            }
        })
        .collect()
}

/// Whether `c` sets or marks the writing direction (or separates lines
/// or paragraphs): drawn, it can show text in another order than it is
/// read (Trojan Source).
pub fn is_direction(c: char) -> bool {
    matches!(
        c,
        '\u{200e}'
            | '\u{200f}'
            | '\u{061c}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// A zip time (local time, as MS-DOS kept it).
fn dos_time(t: zip::DateTime) -> Option<SystemTime> {
    if !t.is_valid() {
        return None;
    }
    let secs = local_to_epoch(
        i32::from(t.year()),
        u32::from(t.month()),
        u32::from(t.day()),
        u32::from(t.hour()),
        u32::from(t.minute()),
        u32::from(t.second()),
    )?;
    u64::try_from(secs)
        .ok()
        .map(|s| UNIX_EPOCH + Duration::from_secs(s))
}

#[cfg(unix)]
fn local_to_epoch(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> Option<i64> {
    // SAFETY: all-zero is a valid `tm`; `mktime` only reads and normalises it.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = i32::try_from(month).ok()? - 1;
    tm.tm_mday = i32::try_from(day).ok()?;
    tm.tm_hour = i32::try_from(hour).ok()?;
    tm.tm_min = i32::try_from(min).ok()?;
    tm.tm_sec = i32::try_from(sec).ok()?;
    tm.tm_isdst = -1;
    // SAFETY: `tm` is an initialised `tm` that we own; `mktime` reads and
    // normalises it in place and keeps no pointer to it.
    let t = unsafe { libc::mktime(&raw mut tm) };
    #[expect(
        clippy::useless_conversion,
        reason = "`time_t` is 32 bits wide on some systems"
    )]
    (t != -1).then_some(i64::from(t))
}

/// Without a time zone database: as UTC.
#[cfg(not(unix))]
fn local_to_epoch(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32) -> Option<i64> {
    // Days from civil (Howard Hinnant's algorithm).
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec))
}

/// A stream that fails once `cancelled` says so.
struct Cancellable<'a, R> {
    inner: R,
    cancelled: &'a dyn Fn() -> bool,
}

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.cancelled)() {
            return Err(cancelled_error());
        }
        self.inner.read(buf)
    }
}

/// Bytes kept by a [`RangeReader`] and fetched at a time.
const BLOCK: usize = 64 * 1024;

/// A file on an [`Fs`] read at any offset ([`Read`] + [`Seek`]): the
/// block around the position is kept (blocks start at multiples of
/// [`BLOCK`], so reading backwards a little at a time fetches each block
/// once), reading on goes on with the open stream, and a jump elsewhere
/// opens the file again there ([`Fs::open_read_at`]). On an ssh host only
/// the parts asked for are fetched. Fails once `cancelled` says so, or
/// once it would fetch more new bytes than its [`Budget`] (bytes fetched
/// again count once).
pub struct RangeReader<'a> {
    fs: Arc<dyn Fs>,
    path: std::path::PathBuf,
    len: u64,
    pos: u64,
    /// The block kept, starting at `block_at`.
    block: Vec<u8>,
    block_at: u64,
    /// The open stream and the offset of its next byte.
    stream: Option<(Box<dyn Read + Send>, u64)>,
    cancelled: &'a dyn Fn() -> bool,
    budget: Option<&'a Budget>,
    /// Blocks fetched (their starts), and the new bytes they held.
    fetched: std::collections::HashSet<u64>,
    spent: u64,
}

impl<'a> RangeReader<'a> {
    pub fn new(fs: Arc<dyn Fs>, path: &Path, len: u64, cancelled: &'a dyn Fn() -> bool) -> Self {
        RangeReader {
            fs,
            path: path.to_path_buf(),
            len,
            pos: 0,
            block: Vec::new(),
            block_at: 0,
            stream: None,
            cancelled,
            budget: None,
            fetched: std::collections::HashSet::new(),
            spent: 0,
        }
    }

    /// Fail (setting [`Budget::over`]) instead of fetching more new bytes
    /// than [`Budget::limit`].
    pub fn budget(mut self, budget: &'a Budget) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Fetch the block holding `self.pos`.
    #[expect(clippy::expect_used, reason = "the stream was set just above")]
    fn fill(&mut self) -> io::Result<()> {
        if (self.cancelled)() {
            return Err(cancelled_error());
        }
        let at = self.pos - self.pos % BLOCK as u64;
        let new = !self.fetched.contains(&at);
        if let Some(budget) = self.budget.filter(|_| new) {
            let size = (self.len - at).min(BLOCK as u64);
            if self.spent.saturating_add(size) > budget.limit.get() {
                budget.over.set(true);
                return Err(io::Error::other("read more than the table of contents"));
            }
        }
        let reuse = matches!(&self.stream, Some((_, next)) if *next == at);
        if !reuse {
            self.stream = None;
            let r = self.fs.open_read_at(&self.path, at, BLOCK)?;
            self.stream = Some((r, at));
        }
        let (stream, next) = self.stream.as_mut().expect("a stream");
        self.block.resize(BLOCK, 0);
        let mut filled = 0;
        while filled < BLOCK {
            match stream.read(&mut self.block[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    self.stream = None;
                    self.block.clear();
                    return Err(e);
                }
            }
        }
        self.block.truncate(filled);
        if new && filled > 0 {
            self.fetched.insert(at);
            self.spent = self.spent.saturating_add(filled as u64);
        }
        self.block_at = at;
        *next = at + filled as u64;
        Ok(())
    }
}

impl Read for RangeReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        let end = self.block_at + self.block.len() as u64;
        if self.pos < self.block_at || self.pos >= end {
            self.fill()?;
            // The file got shorter meanwhile.
            if self.pos >= self.block_at + self.block.len() as u64 {
                return Ok(0);
            }
        }
        // Below `self.block.len()`, as checked above.
        let from = usize::try_from(self.pos - self.block_at).unwrap_or(self.block.len());
        let n = buf.len().min(self.block.len() - from);
        buf[..n].copy_from_slice(&self.block[from..from + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for RangeReader<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let pos = match pos {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        let pos = pos
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        self.pos = pos;
        Ok(pos)
    }
}

/// The preview of `listing`: a heading (format, members, packed and
/// unpacked sizes), then one line per member with its size, modified time
/// and path.
pub fn render(listing: &Listing) -> String {
    use crate::columns::format_size;
    let mut out = String::new();
    let kind = listing.kind.label();
    // Of what was read, when not read to the end.
    let more = if listing.stopped.is_some() { "+" } else { "" };
    let count = format!("{}{more}", listing.count);
    let packed = format_size(listing.packed);
    let unpacked = format!("{}{more}", format_size(listing.unpacked));
    let heading = tf!(
        "{kind} archive: {count} item(s), {packed} packed, {unpacked} unpacked",
        "{kind} アーカイブ: {count} 件、圧縮後 {packed}、展開後 {unpacked}"
    );
    out.push_str(&heading);
    out.push('\n');
    if listing.encrypted > 0 {
        let n = listing.encrypted;
        out.push_str(&tf!(
            "Encrypted: {n} item(s) need a password",
            "暗号化: {n} 件はパスワードが必要"
        ));
        out.push('\n');
    }
    let escaping = listing.escaping;
    if escaping > 0 {
        out.push_str(&tf!(
            "Warning: {escaping} item(s) point outside the folder (marked !)",
            "注意: {escaping} 件はフォルダの外を指している（! の行）"
        ));
        out.push('\n');
    }
    if let Some(stop) = &listing.stopped {
        let shown = listing.members.len();
        out.push_str(&match stop {
            Stop::Members => tf!(
                "Showing the first {shown} items; the rest were not read",
                "先頭の {shown} 件だけを表示（残りは読んでいない）"
            ),
            Stop::Inflated { max } => {
                let max = format_size(*max);
                tf!(
                    "Partial: stopped after decompressing {max}; {shown} item(s) found until then",
                    "途中まで: {max} を伸長したところで止めた（そこまでの {shown} 件）"
                )
            }
            Stop::Cut => tf!(
                "Partial: the archive is cut short; {shown} item(s) found until then",
                "途中まで: アーカイブが途中で切れている（そこまでの {shown} 件）"
            ),
            Stop::LongHeader { max } => {
                let max = format_size(*max);
                tf!(
                    "Partial: a name or header over {max}; {shown} item(s) found until then",
                    "途中まで: {max} を超える名前かヘッダーがあった（そこまでの {shown} 件）"
                )
            }
            Stop::PaxSize => tf!(
                "Partial: a pax header gives another size than the tar header; {shown} item(s) found until then",
                "途中まで: pax ヘッダーの大きさが tar ヘッダーと違う（そこまでの {shown} 件）"
            ),
            Stop::Sparse => tf!(
                "Partial: a sparse file with extension headers is not read; {shown} item(s) found until then",
                "途中まで: 拡張ヘッダー付きの sparse ファイルは読まない（そこまでの {shown} 件）"
            ),
            Stop::Broken(why) => tf!(
                "Partial: could not read on ({why}); {shown} item(s) found until then",
                "途中まで: 先を読めない（{why}）（そこまでの {shown} 件）"
            ),
        });
        out.push('\n');
    } else if listing.truncated() {
        let (shown, all) = (listing.members.len(), listing.count);
        out.push_str(&tf!(
            "Showing the first {shown} of {all} items; the rest are left out",
            "{all} 件のうち先頭の {shown} 件だけを表示（残りは省略）"
        ));
        out.push('\n');
    }
    out.push('\n');
    let encrypted = ENCRYPTED.get();
    for m in &listing.members {
        let size = match m.kind {
            MemberKind::Dir => "-".to_string(),
            _ => format_size(m.size),
        };
        let date = m.modified.map_or_else(|| "-".to_string(), full_date);
        let mark = if m.escapes() { '!' } else { ' ' };
        let mut name = shown(&m.name);
        if m.kind == MemberKind::Dir && !name.ends_with('/') {
            name.push('/');
        }
        out.push_str(&format!("{mark}{size:>6}  {date:<16}  {name}"));
        if let Some(link) = &m.link {
            let arrow = if m.kind == MemberKind::Link {
                "=>"
            } else {
                "->"
            };
            out.push_str(&format!(" {arrow} {}", shown(link)));
        }
        if m.encrypted {
            out.push_str(&format!("  [{encrypted}]"));
        }
        out.push('\n');
    }
    out
}

const ENCRYPTED: Tr = Tr::new("encrypted", "暗号化");

/// `2025-03-14 09:56` in the local time zone.
fn full_date(t: SystemTime) -> String {
    match crate::columns::local_time(t) {
        Some(t) => format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            t.year, t.month, t.day, t.hour, t.minute
        ),
        None => "-".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use crate::vfs::{Entry, LocalFs, Metadata};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn zip_listing(bytes: &[u8], max: usize) -> io::Result<Listing> {
        let limits = Limits {
            members: max,
            ..Limits::default()
        };
        let listing = read_zip(
            io::Cursor::new(bytes),
            bytes.len() as u64,
            &limits,
            &Budget::new(u64::MAX),
        )?;
        Ok(listing.expect("a table of contents within the limits"))
    }

    fn names(listing: &Listing) -> Vec<&str> {
        listing.members.iter().map(|m| m.name.as_str()).collect()
    }

    /// [`LocalFs`] counting the bytes read from files.
    #[derive(Default)]
    struct CountingFs {
        read: Arc<AtomicU64>,
        opens: AtomicU64,
    }

    struct Counted {
        inner: Box<dyn Read + Send>,
        read: Arc<AtomicU64>,
    }

    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read.fetch_add(n as u64, Ordering::SeqCst);
            Ok(n)
        }
    }

    impl Fs for CountingFs {
        fn read_dir_all(&self, dir: &Path) -> io::Result<Vec<io::Result<Entry>>> {
            LocalFs.read_dir_all(dir)
        }
        fn metadata(&self, p: &Path) -> io::Result<Metadata> {
            LocalFs.metadata(p)
        }
        fn symlink_metadata(&self, p: &Path) -> io::Result<Metadata> {
            LocalFs.symlink_metadata(p)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            LocalFs.canonicalize(p)
        }
        fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
            LocalFs.read_link(p)
        }
        fn symlink(&self, t: &Path, l: &Path) -> io::Result<()> {
            LocalFs.symlink(t, l)
        }
        fn create_dir(&self, p: &Path) -> io::Result<()> {
            LocalFs.create_dir(p)
        }
        fn remove_file(&self, p: &Path) -> io::Result<()> {
            LocalFs.remove_file(p)
        }
        fn remove_dir(&self, p: &Path) -> io::Result<()> {
            LocalFs.remove_dir(p)
        }
        fn remove_dir_all(&self, p: &Path) -> io::Result<()> {
            LocalFs.remove_dir_all(p)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            LocalFs.rename(from, to)
        }
        fn open_read(&self, p: &Path) -> io::Result<Box<dyn Read + Send>> {
            let inner = LocalFs.open_read(p)?;
            self.opens.fetch_add(1, Ordering::SeqCst);
            let read = Arc::clone(&self.read);
            Ok(Box::new(Counted { inner, read }))
        }
        fn open_read_at(
            &self,
            p: &Path,
            offset: u64,
            step: usize,
        ) -> io::Result<Box<dyn Read + Send>> {
            let inner = LocalFs.open_read_at(p, offset, step)?;
            self.opens.fetch_add(1, Ordering::SeqCst);
            let read = Arc::clone(&self.read);
            Ok(Box::new(Counted { inner, read }))
        }
        fn open_write(&self, p: &Path) -> io::Result<Box<dyn Write + Send>> {
            LocalFs.open_write(p)
        }
    }

    fn list_file(fs: Arc<dyn Fs>, path: &Path, limits: Limits) -> Result<Listing, Error> {
        let kind = kind(path).expect("an archive name");
        list(&fs, path, kind, limits, &|| false).expect("not cancelled")
    }

    #[test]
    fn archives_are_told_by_their_names_only() {
        let k = |name: &str| kind(Path::new(name));
        assert_eq!(k("a.zip"), Some(Kind::Zip));
        assert_eq!(k("A.ZIP"), Some(Kind::Zip));
        assert_eq!(k("a.tar"), Some(Kind::Tar));
        assert_eq!(k("a.tar.gz"), Some(Kind::TarGz));
        assert_eq!(k("a.tgz"), Some(Kind::TarGz));
        for (name, kind) in [
            ("a.tar.bz2", Kind::TarBz2),
            ("a.tbz2", Kind::TarBz2),
            ("a.tbz", Kind::TarBz2),
            ("a.tar.xz", Kind::TarXz),
            ("a.txz", Kind::TarXz),
            ("a.tar.zst", Kind::TarZst),
            ("a.tzst", Kind::TarZst),
        ] {
            assert_eq!(k(name), Some(kind), "{name}");
        }
        // Zip files inside, but documents (shown by their own previews).
        for name in [
            "a.docx", "a.xlsx", "a.epub", "a.jar", "a.gz", "zip", "a.7z", "a.rar",
        ] {
            assert_eq!(k(name), None, "{name}");
        }
    }

    #[test]
    fn a_zip_lists_folders_files_sizes_and_times() {
        let bytes = zip_bytes(&[
            (b"docs/", UTF8, b""),
            (b"docs/a.txt", UTF8, b"hello"),
            (b"b.bin", 0, &[0; 3000]),
        ]);
        let listing = zip_listing(&bytes, MAX_MEMBERS).unwrap();
        assert_eq!(names(&listing), ["docs/", "docs/a.txt", "b.bin"]);
        let kinds: Vec<_> = listing.members.iter().map(|m| m.kind).collect();
        assert_eq!(kinds, [MemberKind::Dir, MemberKind::File, MemberKind::File]);
        assert_eq!(listing.members[1].size, 5);
        assert_eq!((listing.count, listing.unpacked), (3, 3005));
        assert_eq!(listing.packed, bytes.len() as u64);
        assert!(!listing.truncated());
        // The local time it was written in.
        let t = crate::columns::local_time(listing.members[1].modified.unwrap()).unwrap();
        assert_eq!(
            (t.year, t.month, t.day, t.hour, t.minute),
            (2024, 5, 1, 12, 34)
        );

        let text = render(&listing);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(
            lines[0],
            format!(
                "zip archive: 3 item(s), {} packed, 2.9K unpacked",
                crate::columns::format_size(bytes.len() as u64)
            )
        );
        assert_eq!(lines[1], "");
        assert_eq!(lines[2], "      -  2024-05-01 12:34  docs/");
        assert_eq!(lines[3], "      5  2024-05-01 12:34  docs/a.txt");
        assert_eq!(lines[4], "   2.9K  2024-05-01 12:34  b.bin");
        assert_eq!(lines.len(), 5);
    }

    #[test]
    fn members_past_the_limit_are_counted_but_left_out() {
        let bytes = zip_bytes(&[
            (b"1", 0, b"a"),
            (b"2", 0, b"bb"),
            (b"3", 0, b"ccc"),
            (b"4", 0, b"dddd"),
        ]);
        let listing = zip_listing(&bytes, 2).unwrap();
        assert_eq!(names(&listing), ["1", "2"]);
        assert_eq!((listing.count, listing.unpacked), (4, 10));
        assert!(listing.truncated());
        let text = render(&listing);
        assert!(text.contains("zip archive: 4 item(s)"), "{text}");
        assert!(
            text.contains("Showing the first 2 of 4 items; the rest are left out"),
            "{text}"
        );

        let tar = tar_bytes(&[
            (b"a", tar::EntryType::Regular, b"1", None),
            (b"b", tar::EntryType::Regular, b"22", None),
            (b"c", tar::EntryType::Regular, b"333", None),
        ]);
        let one = Limits {
            members: 1,
            ..Limits::default()
        };
        let listing = read_tar(io::Cursor::new(&tar), tar.len() as u64, &one).unwrap();
        assert_eq!(names(&listing), ["a"]);
        assert_eq!((listing.count, listing.unpacked), (3, 6));
    }

    #[test]
    fn zip_names_that_are_not_utf8_are_read_as_shift_jis() {
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("資料/日本語.txt");
        assert!(std::str::from_utf8(&sjis).is_err());
        let bytes = zip_bytes(&[
            (&sjis, 0, b"x"),
            ("ユニコード.txt".as_bytes(), UTF8, b"y"),
            // UTF-8 without the flag (macOS, Linux) stays UTF-8.
            ("フラグなし.txt".as_bytes(), 0, b"z"),
        ]);
        let listing = zip_listing(&bytes, MAX_MEMBERS).unwrap();
        assert_eq!(
            names(&listing),
            ["資料/日本語.txt", "ユニコード.txt", "フラグなし.txt"]
        );
        assert_eq!(listing.members[0].raw_name, sjis.as_ref());
    }

    #[test]
    fn encrypted_members_are_marked() {
        let bytes = zip_bytes(&[
            (b"secret.txt", ENCRYPTED_FLAG, &[0; 20]),
            (b"open.txt", 0, b"hi"),
        ]);
        let listing = zip_listing(&bytes, MAX_MEMBERS).unwrap();
        let flags: Vec<_> = listing.members.iter().map(|m| m.encrypted).collect();
        assert_eq!(flags, [true, false]);
        assert_eq!(listing.encrypted, 1);
        let text = render(&listing);
        assert!(
            text.contains("Encrypted: 1 item(s) need a password"),
            "{text}"
        );
        assert!(text.contains("secret.txt  [encrypted]"), "{text}");
        assert!(text.contains("  open.txt\n"), "{text}");
    }

    #[test]
    fn names_leading_outside_are_shown_as_they_are_and_marked() {
        let bytes = zip_bytes(&[
            (b"../evil.sh", 0, b"x"),
            (b"/etc/passwd", 0, b"x"),
            (b"a/../../b", 0, b"x"),
            (b"C:\\Windows\\x", 0, b"x"),
            (b"ok/..file", 0, b"x"),
        ]);
        let listing = zip_listing(&bytes, MAX_MEMBERS).unwrap();
        let marks: Vec<_> = listing.members.iter().map(Member::escapes).collect();
        assert_eq!(marks, [true, true, true, true, false]);
        let text = render(&listing);
        assert!(
            text.contains("Warning: 4 item(s) point outside the folder (marked !)"),
            "{text}"
        );
        assert!(
            text.contains("\n!     1  2024-05-01 12:34  ../evil.sh\n"),
            "{text}"
        );
        assert!(
            text.contains("\n!     1  2024-05-01 12:34  /etc/passwd\n"),
            "{text}"
        );
        assert!(
            text.contains("\n      1  2024-05-01 12:34  ok/..file\n"),
            "{text}"
        );

        let tar = tar_bytes(&[
            (b"../up", tar::EntryType::Regular, b"x", None),
            (b"link", tar::EntryType::Symlink, b"", Some("../../etc")),
        ]);
        let listing =
            read_tar(io::Cursor::new(&tar), tar.len() as u64, &Limits::default()).unwrap();
        assert_eq!(names(&listing), ["../up", "link"]);
        assert!(listing.members[0].escapes());
        let text = render(&listing);
        assert!(text.contains("  ../up\n"), "{text}");
        assert!(text.contains("  link -> ../../etc\n"), "{text}");
    }

    #[test]
    fn links_out_of_the_folder_are_marked() {
        let ok = |name, target| !link_escapes(name, target);
        assert!(ok("dir/link", "../x"));
        assert!(ok("dir/link", "./sub/../file"));
        assert!(ok("a/b/link", "../../c"));
        assert!(!ok("dir/link", "../../x"));
        assert!(!ok("link", "../x"));
        assert!(!ok("link", "/etc/passwd"));
        assert!(!ok("link", "sub/../../x"));
        let tar = tar_bytes(&[
            (b"dir/in", tar::EntryType::Symlink, b"", Some("../top")),
            (b"dir/out", tar::EntryType::Symlink, b"", Some("../../up")),
            (b"abs", tar::EntryType::Symlink, b"", Some("/etc")),
            (b"hard", tar::EntryType::Link, b"", Some("../x")),
            (b"hard2", tar::EntryType::Link, b"", Some("dir/in")),
        ]);
        let listing =
            read_tar(io::Cursor::new(&tar), tar.len() as u64, &Limits::default()).unwrap();
        let marks: Vec<_> = listing.members.iter().map(Member::escapes).collect();
        assert_eq!(marks, [false, true, true, true, false]);
        assert_eq!(listing.escaping, 3);
    }

    #[test]
    fn members_leading_outside_past_the_limit_are_still_warned_of() {
        let bytes = zip_bytes(&[(b"a", 0, b"x"), (b"b", 0, b"x"), (b"../c", 0, b"x")]);
        let listing = zip_listing(&bytes, 2).unwrap();
        assert_eq!(names(&listing), ["a", "b"]);
        assert_eq!(listing.escaping, 1);
        let text = render(&listing);
        assert!(
            text.contains("Warning: 1 item(s) point outside the folder (marked !)"),
            "{text}"
        );
    }

    #[test]
    fn control_characters_in_names_are_made_harmless() {
        let bytes = zip_bytes(&[
            (b"a\x1b[2Jb\r\nc\x07.txt", 0, b"x"),
            ("x\u{202e}txt.exe".as_bytes(), UTF8, b"x"),
            ("c1\u{9b}31m".as_bytes(), UTF8, b"x"),
        ]);
        let listing = zip_listing(&bytes, MAX_MEMBERS).unwrap();
        // Kept as stored, for the folder view to come.
        assert_eq!(listing.members[0].name, "a\x1b[2Jb\r\nc\x07.txt");
        let text = render(&listing);
        assert!(text.contains("  a?[2Jb??c?.txt\n"), "{text}");
        assert!(text.contains("  x?txt.exe\n"), "{text}");
        assert!(text.contains("  c1?31m\n"), "{text}");
        assert!(!text.contains('\x1b') && !text.contains('\r') && !text.contains('\u{202e}'));
        assert_eq!(shown("ok 名前.txt"), "ok 名前.txt");
    }

    #[test]
    fn a_tar_lists_kinds_links_and_times() {
        let tar = tar_bytes(&[
            (b"dir/", tar::EntryType::Directory, b"", None),
            (b"dir/file", tar::EntryType::Regular, &[7; 2048], None),
            (b"dir/sym", tar::EntryType::Symlink, b"", Some("file")),
            (b"dir/hard", tar::EntryType::Link, b"", Some("dir/file")),
        ]);
        let listing =
            read_tar(io::Cursor::new(&tar), tar.len() as u64, &Limits::default()).unwrap();
        assert_eq!(names(&listing), ["dir/", "dir/file", "dir/sym", "dir/hard"]);
        let kinds: Vec<_> = listing.members.iter().map(|m| m.kind).collect();
        assert_eq!(
            kinds,
            [
                MemberKind::Dir,
                MemberKind::File,
                MemberKind::Symlink,
                MemberKind::Link
            ]
        );
        assert_eq!(listing.unpacked, 2048);
        assert_eq!(
            listing.members[1].modified,
            Some(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        );
        let text = render(&listing);
        assert!(text.starts_with("tar archive: 4 item(s), "), "{text}");
        assert!(text.contains("   2.0K  "), "{text}");
        assert!(text.contains("  dir/sym -> file\n"), "{text}");
        assert!(text.contains("  dir/hard => dir/file\n"), "{text}");
    }

    #[test]
    fn archives_are_listed_from_a_file_system() {
        let tmp = tempfile::tempdir().unwrap();
        let tar = tar_bytes(&[
            (b"a.txt", tar::EntryType::Regular, b"hello", None),
            (b"b/", tar::EntryType::Directory, b"", None),
        ]);
        std::fs::write(tmp.path().join("t.tar"), &tar).unwrap();
        std::fs::write(tmp.path().join("t.tgz"), gzip(&tar)).unwrap();
        std::fs::write(tmp.path().join("t.tar.gz"), gzip(&tar)).unwrap();
        std::fs::write(tmp.path().join("t.tar.bz2"), bzip(&tar)).unwrap();
        std::fs::write(tmp.path().join("t.tar.xz"), xz(&tar)).unwrap();
        std::fs::write(tmp.path().join("t.tar.zst"), zstd(&tar)).unwrap();
        let zip = zip_bytes(&[(b"z.txt", 0, b"zz")]);
        std::fs::write(tmp.path().join("t.zip"), &zip).unwrap();
        let fs: Arc<dyn Fs> = Arc::new(LocalFs);
        let all = [
            "t.tar",
            "t.tgz",
            "t.tar.gz",
            "t.tar.bz2",
            "t.tar.xz",
            "t.tar.zst",
        ];
        for name in all {
            let path = tmp.path().join(name);
            let listing = list_file(Arc::clone(&fs), &path, Limits::default()).unwrap();
            assert_eq!(names(&listing), ["a.txt", "b/"], "{name}");
            let packed = std::fs::metadata(&path).unwrap().len();
            assert_eq!(listing.packed, packed);
        }
        let listing = list_file(
            Arc::clone(&fs),
            &tmp.path().join("t.zip"),
            Limits::default(),
        );
        assert_eq!(names(&listing.unwrap()), ["z.txt"]);
        let missing = list_file(fs, &tmp.path().join("gone.zip"), Limits::default());
        assert!(matches!(missing, Err(Error::Io(_))), "{missing:?}");
    }

    #[test]
    fn a_zip_is_listed_from_its_end_only() {
        let tmp = tempfile::tempdir().unwrap();
        let big = vec![1u8; 4 << 20];
        let zip = zip_bytes(&[(b"big.bin", 0, &big), (b"small.txt", 0, b"s")]);
        let path = tmp.path().join("big.zip");
        std::fs::write(&path, &zip).unwrap();
        let counting = Arc::new(CountingFs::default());
        let fs: Arc<dyn Fs> = Arc::<CountingFs>::clone(&counting);
        let listing = list_file(fs, &path, Limits::default()).unwrap();
        assert_eq!(names(&listing), ["big.bin", "small.txt"]);
        let read = counting.read.load(Ordering::SeqCst);
        assert!(read < 512 * 1024, "read {read} bytes of {}", zip.len());
    }

    #[test]
    fn a_compressed_tar_over_the_limit_is_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let tar = tar_bytes(&[(b"a", tar::EntryType::Regular, &vec![3; 50_000], None)]);
        let gz = gzip(&tar);
        let path = tmp.path().join("t.tgz");
        std::fs::write(&path, &gz).unwrap();
        let counting = Arc::new(CountingFs::default());
        let fs: Arc<dyn Fs> = Arc::<CountingFs>::clone(&counting);
        let limits = Limits {
            stream_max: Some(gz.len() as u64 - 1),
            ..Limits::default()
        };
        let err = list_file(Arc::clone(&fs), &path, limits).unwrap_err();
        assert!(matches!(err, Error::TooLarge { .. }), "{err:?}");
        assert!(
            err.message().contains("remote_max_size"),
            "{}",
            err.message()
        );
        assert_eq!(counting.read.load(Ordering::SeqCst), 0);
        let limits = Limits {
            stream_max: Some(gz.len() as u64),
            ..Limits::default()
        };
        assert_eq!(names(&list_file(fs, &path, limits).unwrap()), ["a"]);
    }

    #[test]
    fn broken_archives_are_unreadable_not_failed() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = zip_bytes(&[(b"a.txt", 0, b"hello"), (b"b.txt", 0, b"world")]);
        let tar = tar_bytes(&[(b"a.txt", tar::EntryType::Regular, &[1; 600], None)]);
        let mut bad_header = tar.clone();
        bad_header[148..156].copy_from_slice(b"bad cksm"); // checksum
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("cut.zip", zip[..zip.len() - 10].to_vec()),
            ("text.zip", b"not a zip at all".to_vec()),
            ("empty.zip", Vec::new()),
            ("text.tgz", b"not gzip".to_vec()),
            ("cut.tar.gz", gzip(&tar)[..20].to_vec()),
            ("text.tar.bz2", b"not bzip2".to_vec()),
            ("cut.tar.bz2", bzip(&tar)[..30].to_vec()),
            ("text.tar.xz", b"not xz".to_vec()),
            ("cut.tar.xz", xz(&tar)[..30].to_vec()),
            ("text.tar.zst", b"not zstd".to_vec()),
            ("cut.tar.zst", zstd(&tar)[..20].to_vec()),
            ("bad.tar", bad_header),
        ];
        let fs: Arc<dyn Fs> = Arc::new(LocalFs);
        for (name, bytes) in cases {
            let path = tmp.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            match list_file(Arc::clone(&fs), &path, Limits::default()) {
                Err(e @ Error::Unreadable(_)) => {
                    assert!(
                        e.message().starts_with("Cannot read the archive: "),
                        "{name}"
                    );
                }
                other => panic!("{name}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_cancelled_listing_stops() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("t.tgz");
        let tar = tar_bytes(&[(b"a", tar::EntryType::Regular, b"x", None)]);
        std::fs::write(&path, gzip(&tar)).unwrap();
        let fs: Arc<dyn Fs> = Arc::new(LocalFs);
        for path in [path, tmp.path().join("t.zip")] {
            if !path.exists() {
                std::fs::write(&path, zip_bytes(&[(b"a", 0, b"x")])).unwrap();
            }
            let kind = kind(&path).unwrap();
            assert!(list(&fs, &path, kind, Limits::default(), &|| true).is_none());
        }
    }

    /// `bytes` (a zip from [`zip_bytes`]) with a zip64 end record saying
    /// `entries` members in `size` bytes of table of contents.
    fn as_zip64(bytes: &[u8], entries: u64, size: u64) -> Vec<u8> {
        let eocd = bytes.len() - 22;
        let mut out = bytes[..eocd].to_vec();
        let record = out.len() as u64;
        out.extend_from_slice(&0x0606_4b50u32.to_le_bytes());
        out.extend_from_slice(&44u64.to_le_bytes());
        out.extend_from_slice(&[45, 0, 45, 0]);
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&entries.to_le_bytes());
        out.extend_from_slice(&entries.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&bytes[eocd + 16..eocd + 20]); // offset, low
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&0x0706_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&record.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        let mut end = bytes[eocd..].to_vec();
        end[8..12].copy_from_slice(&[0xff; 4]);
        end[12..16].copy_from_slice(&[0xff; 4]);
        out.extend_from_slice(&end);
        out
    }

    #[test]
    fn a_zip_table_of_contents_too_large_is_not_read() {
        let bytes = zip_bytes(&[(b"a", 0, b"x"), (b"b", 0, b"y"), (b"c", 0, b"z")]);
        let toc = zip_toc(&mut io::Cursor::new(&bytes)).unwrap().unwrap();
        assert_eq!(toc.0, 3);
        let read = |bytes: &[u8], limits: Limits| {
            read_zip(
                io::Cursor::new(bytes),
                bytes.len() as u64,
                &limits,
                &Budget::new(u64::MAX),
            )
            .unwrap()
        };
        let few = Limits {
            toc_entries_max: 2,
            ..Limits::default()
        };
        let small = Limits {
            toc_max: toc.1 - 1,
            ..Limits::default()
        };
        for limits in [few, small] {
            match read(&bytes, limits) {
                Err(e @ Error::TocTooLarge { .. }) => assert!(
                    e.message()
                        .starts_with("The table of contents is too large to list (3 item(s), "),
                    "{}",
                    e.message()
                ),
                other => panic!("{other:?}"),
            }
        }
        let within = Limits {
            toc_entries_max: 3,
            toc_max: toc.1,
            ..Limits::default()
        };
        assert_eq!(names(&read(&bytes, within).unwrap()), ["a", "b", "c"]);

        // A zip64 end record is followed; the absurd count is refused
        // before the zip crate reads (and keeps) anything.
        let big = as_zip64(&bytes, 50_000_000, 6 << 30);
        assert_eq!(
            zip_toc(&mut io::Cursor::new(&big)).unwrap().ok(),
            Some((50_000_000, 6 << 30))
        );
        assert!(matches!(
            read(&big, Limits::default()),
            Err(Error::TocTooLarge {
                entries: 50_000_000,
                ..
            })
        ));
        // Not a zip: said at once, without the zip crate searching it.
        assert!(matches!(
            zip_toc(&mut io::Cursor::new(b"plain text")).unwrap(),
            Err(Error::Unreadable(_))
        ));
    }

    #[test]
    fn a_tar_on_a_host_is_read_up_to_the_limit_only() {
        let tmp = tempfile::tempdir().unwrap();
        let tar = tar_bytes(&[(b"a", tar::EntryType::Regular, &[1; 3000], None)]);
        let path = tmp.path().join("t.tar");
        std::fs::write(&path, &tar).unwrap();
        let fs: Arc<dyn Fs> = Arc::new(LocalFs);
        let limits = |max: u64| Limits {
            stream_max: Some(max),
            ..Limits::default()
        };
        let err = list_file(Arc::clone(&fs), &path, limits(tar.len() as u64 - 1)).unwrap_err();
        assert!(matches!(err, Error::TooLarge { .. }), "{err:?}");
        let listing = list_file(fs, &path, limits(tar.len() as u64)).unwrap();
        assert_eq!(names(&listing), ["a"]);
    }

    #[test]
    fn a_decompression_bomb_is_listed_up_to_the_limit() {
        let tar = tar_bytes(&[
            (b"first", tar::EntryType::Regular, b"x", None),
            (b"bomb", tar::EntryType::Regular, &vec![0; 1 << 20], None),
            (b"after", tar::EntryType::Regular, b"y", None),
        ]);
        let gz = gzip(&tar);
        assert!(gz.len() < 10_000);
        let limits = Limits {
            inflate_max: 100_000,
            ..Limits::default()
        };
        let listing = read_tar_stream(
            flate2::read::GzDecoder::new(&*gz),
            Kind::TarGz,
            gz.len() as u64,
            &limits,
            &|| false,
        )
        .unwrap();
        assert_eq!(names(&listing), ["first", "bomb"]);
        assert_eq!(listing.stopped, Some(Stop::Inflated { max: 100_000 }));
        let text = render(&listing);
        assert!(text.starts_with("tar.gz archive: 2+ item(s), "), "{text}");
        assert!(
            text.contains("Partial: stopped after decompressing 98K; 2 item(s) found until then"),
            "{text}"
        );
        // Within the limit: to the end.
        let listing = read_tar_stream(
            flate2::read::GzDecoder::new(&*gz),
            Kind::TarGz,
            gz.len() as u64,
            &Limits::default(),
            &|| false,
        )
        .unwrap();
        assert_eq!(names(&listing), ["first", "bomb", "after"]);
        assert_eq!(listing.stopped, None);
    }

    #[test]
    fn a_compressed_tar_stops_at_the_member_limit() {
        // Past the 2 members kept comes 1 MiB that is never decompressed:
        // with a 100 kB limit it would otherwise stop as a bomb.
        let tar = tar_bytes(&[
            (b"a", tar::EntryType::Regular, b"1", None),
            (b"b", tar::EntryType::Regular, b"2", None),
            (b"c", tar::EntryType::Regular, b"3", None),
            (b"big", tar::EntryType::Regular, &vec![0; 1 << 20], None),
        ]);
        let gz = gzip(&tar);
        let limits = Limits {
            members: 2,
            inflate_max: 100_000,
            ..Limits::default()
        };
        let listing = read_tar_stream(
            flate2::read::GzDecoder::new(&*gz),
            Kind::TarGz,
            gz.len() as u64,
            &limits,
            &|| false,
        )
        .unwrap();
        assert_eq!(names(&listing), ["a", "b"]);
        assert_eq!(listing.stopped, Some(Stop::Members));
        let text = render(&listing);
        assert!(text.starts_with("tar.gz archive: 2+ item(s), "), "{text}");
        assert!(
            text.contains("Showing the first 2 items; the rest were not read"),
            "{text}"
        );
        assert!(!text.contains("of 2"), "{text}");
    }

    fn stream(bytes: &[u8], kind: Kind, limits: &Limits) -> io::Result<Listing> {
        let r = unpacked(kind, io::BufReader::new(bytes), limits)?;
        read_tar_stream(r, kind, bytes.len() as u64, limits, &|| false)
    }

    fn seekable(tar: &[u8]) -> io::Result<Listing> {
        read_tar(io::Cursor::new(tar), tar.len() as u64, &Limits::default())
    }

    #[test]
    fn a_time_past_what_the_system_holds_is_none_not_a_panic() {
        let mut header = gnu_header(b"far", tar::EntryType::Regular, 1);
        header.set_mtime(u64::MAX); // base-256
        let tar = raw_tar(&mut [(header, b"x")]);
        let listing = seekable(&tar).unwrap();
        assert_eq!(names(&listing), ["far"]);
        assert_eq!(listing.members[0].modified, None);
        assert!(render(&listing).contains("      1  -                 far\n"));
    }

    #[test]
    fn long_names_links_and_pax_headers_are_read_up_to_a_limit() {
        let long = "d/".repeat(150) + "file";
        let mut name = long.clone().into_bytes();
        name.push(0);
        let pax = |records: &[(&str, &str)]| -> Vec<u8> {
            let mut out = Vec::new();
            for (k, v) in records {
                let body = format!(" {k}={v}\n");
                let mut n = body.len() + 1;
                while format!("{n}{body}").len() != n {
                    n += 1;
                }
                out.extend_from_slice(format!("{n}{body}").as_bytes());
            }
            out
        };
        let x = pax(&[
            ("path", "pax/name"),
            ("mtime", "1600000000.5"),
            ("linkpath", "t"),
        ]);
        let x_size = pax(&[("size", "1")]);
        let tar = raw_tar(&mut [
            (
                gnu_header(
                    b"././@LongLink",
                    tar::EntryType::GNULongName,
                    name.len() as u64,
                ),
                &name,
            ),
            (gnu_header(b"short", tar::EntryType::Regular, 1), b"a"),
            (
                gnu_header(b"././@LongLink", tar::EntryType::GNULongLink, 9),
                b"long/lnk\0",
            ),
            (gnu_header(b"sym", tar::EntryType::Symlink, 0), b""),
            (
                gnu_header(b"pax", tar::EntryType::XHeader, x.len() as u64),
                &x,
            ),
            (gnu_header(b"old", tar::EntryType::Symlink, 0), b""),
            (
                gnu_header(b"pax", tar::EntryType::XHeader, x_size.len() as u64),
                &x_size,
            ),
            (gnu_header(b"same", tar::EntryType::Regular, 1), b"b"),
        ]);
        let listing = seekable(&tar).unwrap();
        assert_eq!(names(&listing), [long.as_str(), "sym", "pax/name", "same"]);
        assert_eq!(listing.members[1].link.as_deref(), Some("long/lnk"));
        assert_eq!(listing.members[2].link.as_deref(), Some("t"));
        assert_eq!(
            listing.members[2].modified,
            Some(UNIX_EPOCH + Duration::from_secs(1_600_000_000))
        );
        assert_eq!(listing.stopped, None);
        let gz = gzip(&tar);
        assert_eq!(
            names(&stream(&gz, Kind::TarGz, &Limits::default()).unwrap()).len(),
            4
        );

        // Over the limit: not read into memory, the listing ends there.
        let name_max = NAME_HEADER_MAX as usize;
        let pax_max = PAX_HEADER_MAX as usize;
        let cases = [
            (
                tar::EntryType::GNULongName,
                name_max + 1,
                NAME_HEADER_MAX,
                "64K",
            ),
            (
                tar::EntryType::GNULongLink,
                name_max + 1,
                NAME_HEADER_MAX,
                "64K",
            ),
            (tar::EntryType::XHeader, pax_max + 1, PAX_HEADER_MAX, "1.0M"),
        ];
        for (kind, len, max, label) in cases {
            let big = vec![b'a'; len];
            let tar = raw_tar(&mut [
                (gnu_header(b"first", tar::EntryType::Regular, 1), b"a"),
                (gnu_header(b"././@LongLink", kind, big.len() as u64), &big),
                (gnu_header(b"next", tar::EntryType::Regular, 1), b"b"),
            ]);
            for listing in [
                seekable(&tar).unwrap(),
                stream(&gzip(&tar), Kind::TarGz, &Limits::default()).unwrap(),
            ] {
                assert_eq!(names(&listing), ["first"], "{kind:?}");
                assert_eq!(listing.stopped, Some(Stop::LongHeader { max }));
                let text = render(&listing);
                let said = format!("Partial: a name or header over {label}; 1 item(s)");
                assert!(text.contains(&said), "{text}");
            }
        }

        // A pax header over the name limit but within its own (extended
        // attributes): read.
        let mut x = pax(&[("path", "with-xattrs")]);
        let xattr = "z".repeat(name_max * 2);
        x.extend(pax(&[("LIBARCHIVE.xattr.com.apple.ResourceFork", &xattr)]));
        let tar = raw_tar(&mut [
            (
                gnu_header(b"pax", tar::EntryType::XHeader, x.len() as u64),
                &x,
            ),
            (gnu_header(b"plain", tar::EntryType::Regular, 1), b"a"),
            (gnu_header(b"next", tar::EntryType::Regular, 1), b"b"),
        ]);
        let listing = seekable(&tar).unwrap();
        assert_eq!(names(&listing), ["with-xattrs", "next"]);
        assert_eq!(listing.stopped, None);
    }

    #[test]
    fn a_pax_size_unlike_the_header_stops_the_listing() {
        let x = b"12 size=999\n";
        let tar = raw_tar(&mut [
            (gnu_header(b"first", tar::EntryType::Regular, 1), b"a"),
            (
                gnu_header(b"pax", tar::EntryType::XHeader, x.len() as u64),
                x,
            ),
            (gnu_header(b"liar", tar::EntryType::Regular, 1), b"b"),
            (gnu_header(b"after", tar::EntryType::Regular, 1), b"c"),
        ]);
        let listing = seekable(&tar).unwrap();
        assert_eq!(names(&listing), ["first"]);
        assert_eq!(listing.stopped, Some(Stop::PaxSize));
        assert!(render(&listing).contains("Partial: a pax header gives another size"));
    }

    #[test]
    fn sparse_files_with_extension_headers_are_not_followed() {
        let mut sparse = gnu_header(b"sparse", tar::EntryType::GNUSparse, 0);
        let gnu = sparse.as_gnu_mut().unwrap();
        gnu.isextended[0] = 1;
        // What follows is a sparse extension header the tar crate would
        // read (and keep) without end when not raw.
        let ext = [0x55u8; 512];
        let mut plain = gnu_header(b"plain-sparse", tar::EntryType::GNUSparse, 0);
        plain.as_gnu_mut().unwrap().set_real_size(5000);
        let tar = raw_tar(&mut [
            (plain, b""),
            (sparse, &ext),
            (gnu_header(b"after", tar::EntryType::Regular, 1), b"c"),
        ]);
        let listing = seekable(&tar).unwrap();
        assert_eq!(names(&listing), ["plain-sparse"]);
        assert_eq!(listing.members[0].size, 5000);
        assert_eq!(listing.stopped, Some(Stop::Sparse));
    }

    #[test]
    fn cut_archives_list_what_was_read() {
        let tar = tar_bytes(&[
            (b"a", tar::EntryType::Regular, b"1", None),
            (b"b", tar::EntryType::Regular, b"2", None),
        ]);
        // Cut right after a member: no end blocks.
        let cut = &tar[..tar.len() - 1024];
        let listing = seekable(cut).unwrap();
        assert_eq!(names(&listing), ["a", "b"]);
        assert_eq!(listing.stopped, Some(Stop::Cut));
        assert!(render(&listing).contains("Partial: the archive is cut short; 2 item(s)"));
        assert_eq!(seekable(&tar).unwrap().stopped, None);

        // A compressed tar cut in the middle of its second member.
        // Incompressible (xorshift), so that the compressed stream has
        // many blocks / chunks and half of it still holds the first.
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let noise: Vec<u8> = (0..400_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        let tar = tar_bytes(&[
            (b"a", tar::EntryType::Regular, b"1", None),
            (b"noise", tar::EntryType::Regular, &noise, None),
            (b"c", tar::EntryType::Regular, b"3", None),
        ]);
        for (kind, packed) in [
            (Kind::TarGz, gzip(&tar)),
            (Kind::TarBz2, bzip(&tar)),
            (Kind::TarXz, xz(&tar)),
        ] {
            let cut = &packed[..packed.len() / 2];
            let listing =
                stream(cut, kind, &Limits::default()).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
            assert_eq!(names(&listing), ["a", "noise"], "{kind:?}");
            assert!(listing.stopped.is_some(), "{kind:?}");
            assert!(render(&listing).contains("Partial: "), "{kind:?}");
        }
        // A zstd frame of known size keeps all it decodes until its end
        // (it is its own window): cut, nothing comes out of it.
        let packed = zstd(&tar);
        assert!(stream(
            &packed[..packed.len() / 2],
            Kind::TarZst,
            &Limits::default()
        )
        .is_err());
    }

    #[test]
    fn all_frames_of_a_zstd_stream_are_read() {
        let tar = tar_bytes(&[
            (b"a", tar::EntryType::Regular, &[1; 3000], None),
            (b"b", tar::EntryType::Regular, &[2; 3000], None),
        ]);
        let half = tar.len() / 2;
        let mut frames = zstd(&tar[..half]);
        // A skippable frame between them.
        frames.extend_from_slice(&0x184d_2a53u32.to_le_bytes());
        frames.extend_from_slice(&5u32.to_le_bytes());
        frames.extend_from_slice(b"skip!");
        frames.extend_from_slice(&zstd(&tar[half..]));
        let listing = stream(&frames, Kind::TarZst, &Limits::default()).unwrap();
        assert_eq!(names(&listing), ["a", "b"]);
        assert_eq!(listing.stopped, None);
    }

    #[test]
    fn decompression_is_cancelled_on_the_decompressed_side() {
        // 4 MiB of zeros: a few hundred bytes of bzip2.
        let tar = tar_bytes(&[(b"bomb", tar::EntryType::Regular, &vec![0; 4 << 20], None)]);
        let bz = bzip(&tar);
        assert!(bz.len() < 10_000);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bomb.tar.bz2");
        std::fs::write(&path, &bz).unwrap();
        let fs: Arc<dyn Fs> = Arc::new(LocalFs);
        let asked = std::cell::Cell::new(0);
        let cancelled = || {
            asked.set(asked.get() + 1);
            asked.get() > 20
        };
        assert!(list(&fs, &path, Kind::TarBz2, Limits::default(), &cancelled).is_none());
        // Stopped soon, not after all 4 MiB (some 500 reads of 8 KiB).
        assert!(asked.get() < 100, "{}", asked.get());
    }

    #[test]
    fn the_xz_decoder_memory_is_bounded() {
        let tar = tar_bytes(&[(b"a", tar::EntryType::Regular, b"1", None)]);
        let packed = xz(&tar); // preset 0: a 256 KiB dictionary
        let small = Limits {
            xz_mem_kib: 64,
            ..Limits::default()
        };
        assert!(stream(&packed, Kind::TarXz, &small).is_err());
        assert_eq!(
            names(&stream(&packed, Kind::TarXz, &Limits::default()).unwrap()),
            ["a"]
        );
    }

    #[test]
    fn error_messages_are_made_harmless() {
        let mut header = gnu_header(b"x", tar::EntryType::Regular, 1);
        header
            .as_old_mut()
            .size
            .copy_from_slice(b"\x1b[2J\x1b]0;\x07   ");
        let tar = raw_tar(&mut [(header, b"x")]);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("evil.tar");
        std::fs::write(&path, &tar).unwrap();
        let err = list_file(Arc::new(LocalFs), &path, Limits::default()).unwrap_err();
        let text = err.message();
        assert!(text.starts_with("Cannot read the archive: "), "{text}");
        assert!(!text.contains('\x1b') && !text.contains('\x07'), "{text:?}");
    }

    #[test]
    fn line_separators_and_arabic_marks_are_made_harmless() {
        assert_eq!(shown("a\u{2028}b\u{2029}c\u{061c}d"), "a?b?c?d");
    }

    /// `bytes` (from [`zip_bytes`]) with its end record's comment set to
    /// `comment`.
    fn with_comment(bytes: &[u8], comment: &[u8]) -> Vec<u8> {
        let mut out = bytes.to_vec();
        let n = out.len();
        out[n - 2..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        out.extend_from_slice(comment);
        out
    }

    /// An end record with these fields.
    fn eocd(entries: u16, size: u32, offset: u32) -> Vec<u8> {
        let mut e = 0x0605_4b50u32.to_le_bytes().to_vec();
        e.extend_from_slice(&[0; 4]);
        e.extend_from_slice(&entries.to_le_bytes());
        e.extend_from_slice(&entries.to_le_bytes());
        e.extend_from_slice(&size.to_le_bytes());
        e.extend_from_slice(&offset.to_le_bytes());
        e.extend_from_slice(&[0; 2]);
        e
    }

    #[test]
    fn end_records_are_all_weighed_and_zip64_ones_must_hold() {
        let names_: Vec<String> = (0..50).map(|i| format!("f{i}")).collect();
        let members: Vec<_> = names_
            .iter()
            .map(|n| (n.as_bytes(), 0, &b"x"[..]))
            .collect();
        let bytes = zip_bytes(&members);
        let toc = |b: &[u8]| zip_toc(&mut io::Cursor::new(b)).unwrap();
        let real = toc(&bytes).unwrap();
        assert_eq!(real.0, 50);

        // A small fake record in the comment does not hide the real one.
        let faked = with_comment(&bytes, &eocd(1, 10, 0));
        assert_eq!(toc(&faked).unwrap(), real);

        // A record saying zip64 (by any field) without a zip64 record is
        // refused, not read as the 32-bit values.
        for fake in [
            eocd(1, 10, 0xffff_ffff),
            eocd(0xffff, 10, 0),
            eocd(1, 0xffff_ffff, 0),
        ] {
            let faked = with_comment(&bytes, &fake);
            assert!(matches!(toc(&faked), Err(Error::Unreadable(_))));
        }

        // A zip64 zip with data in front: its record is found before the
        // locator when not where the locator says.
        let zip64 = as_zip64(&bytes, 50, real.1);
        let mut prefixed = vec![b'#'; 1000];
        prefixed.extend_from_slice(&zip64);
        assert_eq!(toc(&prefixed).unwrap(), (50, real.1));
    }

    #[test]
    fn a_zip_reading_past_its_table_of_contents_stops() {
        let tmp = tempfile::tempdir().unwrap();
        let names_: Vec<String> = (0..20_000).map(|i| format!("{i:08}")).collect();
        let members: Vec<_> = names_.iter().map(|n| (n.as_bytes(), 0, &b""[..])).collect();
        let mut bytes = zip_bytes(&members);
        // The end record says the table of contents is empty.
        let n = bytes.len();
        bytes[n - 10..n - 6].copy_from_slice(&0u32.to_le_bytes());
        let path = tmp.path().join("liar.zip");
        std::fs::write(&path, &bytes).unwrap();
        let counting = Arc::new(CountingFs::default());
        let fs: Arc<dyn Fs> = Arc::<CountingFs>::clone(&counting);
        let limits = Limits {
            toc_max: 1000,
            ..Limits::default()
        };
        let result = list_file(fs, &path, limits);
        assert!(
            matches!(result, Err(Error::TocTooLarge { .. })),
            "{result:?}"
        );
        let read = counting.read.load(Ordering::SeqCst);
        assert!(
            read <= zip_budget(0) + BLOCK as u64,
            "read {read} of {}",
            bytes.len()
        );
    }

    #[test]
    fn a_file_named_zip_that_is_not_one_is_refused_at_once() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("text.zip");
        std::fs::write(&path, "not a zip\n".repeat(30_000)).unwrap();
        let counting = Arc::new(CountingFs::default());
        let fs: Arc<dyn Fs> = Arc::<CountingFs>::clone(&counting);
        let err = list_file(fs, &path, Limits::default()).unwrap_err();
        assert!(matches!(err, Error::Unreadable(_)), "{err:?}");
        assert!(counting.opens.load(Ordering::SeqCst) <= 2);
    }

    /// A pax header setting `path`.
    fn pax_path(path: &str) -> Vec<u8> {
        let body = format!(" path={path}\n");
        let mut n = body.len() + 1;
        while format!("{n}{body}").len() != n {
            n += 1;
        }
        format!("{n}{body}").into_bytes()
    }

    #[test]
    fn long_names_are_kept_cut_and_still_checked_whole() {
        // A 200 KiB name whose `..` comes after what is kept.
        let long = "d/".repeat(100_000) + "../../escape";
        let x = pax_path(&long);
        let tar = raw_tar(&mut [
            (
                gnu_header(b"pax", tar::EntryType::XHeader, x.len() as u64),
                &x,
            ),
            (gnu_header(b"short", tar::EntryType::Regular, 1), b"a"),
        ]);
        let listing = seekable(&tar).unwrap();
        let m = &listing.members[0];
        assert_eq!(m.raw_name.len(), NAME_KEEP_MAX);
        assert!(
            m.name.capacity() <= NAME_KEEP_MAX + 3,
            "{}",
            m.name.capacity()
        );
        assert!(m.name.ends_with('…') && m.name.len() <= NAME_KEEP_MAX + 3);
        assert!(m.escapes(), "checked on the whole name");
        assert_eq!(listing.escaping, 1);
        assert!(render(&listing).contains("\n!     1  "));

        // A zip name too (up to 64 KiB), cut at a character.
        let name = "あ".repeat(5000);
        let bytes = zip_bytes(&[(name.as_bytes(), UTF8, b"x")]);
        let listing = zip_listing(&bytes, MAX_MEMBERS).unwrap();
        let kept = &listing.members[0].name;
        assert!(kept.ends_with('…') && kept.len() <= NAME_KEEP_MAX + 3);
        assert!(kept.trim_end_matches('…').chars().all(|c| c == 'あ'));
    }

    #[test]
    fn the_names_kept_have_a_budget() {
        // 10 members with 100 KiB names: each keeps about 8 KiB (the bytes
        // as stored and decoded).
        let x = pax_path(&"n".repeat(100 * 1024));
        let mut entries: Vec<(tar::Header, &[u8])> = Vec::new();
        for _ in 0..10 {
            entries.push((
                gnu_header(b"pax", tar::EntryType::XHeader, x.len() as u64),
                &x,
            ));
            entries.push((gnu_header(b"f", tar::EntryType::Regular, 1), b"a"));
        }
        let tar = raw_tar(&mut entries);
        let limits = Limits {
            names_max: 20 * 1024,
            ..Limits::default()
        };
        for listing in [
            read_tar(io::Cursor::new(&tar), tar.len() as u64, &limits).unwrap(),
            stream(&gzip(&tar), Kind::TarGz, &limits).unwrap(),
        ] {
            assert_eq!(listing.members.len(), 2);
            assert_eq!((listing.count, listing.unpacked), (10, 10));
            assert!(listing.name_bytes <= limits.names_max);
            let kept: u64 = listing.members.iter().map(Member::name_bytes).sum();
            assert_eq!(kept, listing.name_bytes);
            // What is held, not only what is shown.
            for m in &listing.members {
                assert!(
                    m.name.capacity() <= NAME_KEEP_MAX + 3,
                    "{}",
                    m.name.capacity()
                );
                assert!(m.raw_name.capacity() <= NAME_KEEP_MAX);
            }
            let text = render(&listing);
            assert!(text.contains("Showing the first 2 of 10 items"), "{text}");
        }
    }

    #[test]
    fn a_zip_with_a_full_comment_and_a_table_near_the_limit_is_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let names_: Vec<String> = (0..3000).map(|i| format!("{i:08}")).collect();
        let members: Vec<_> = names_.iter().map(|n| (n.as_bytes(), 0, &b""[..])).collect();
        let bytes = with_comment(&zip_bytes(&members), &vec![b'c'; 0xffff]);
        let (_, size) = zip_toc(&mut io::Cursor::new(&bytes)).unwrap().unwrap();
        let path = tmp.path().join("commented.zip");
        std::fs::write(&path, &bytes).unwrap();
        let counting = Arc::new(CountingFs::default());
        let fs: Arc<dyn Fs> = Arc::<CountingFs>::clone(&counting);
        let limits = Limits {
            toc_max: size,
            ..Limits::default()
        };
        let listing = list_file(fs, &path, limits).unwrap();
        assert_eq!(listing.count, 3000);
        let read = counting.read.load(Ordering::SeqCst);
        assert!(read <= zip_budget(size), "read {read}");
    }

    #[test]
    fn an_end_record_signature_in_the_data_is_not_taken_for_one() {
        let mut data = b"PK\x05\x06".to_vec();
        data.extend_from_slice(&[0xff; 40]);
        let bytes = zip_bytes(&[(b"a", 0, b"x"), (b"last", 0, &data)]);
        assert_eq!(zip_toc(&mut io::Cursor::new(&bytes)).unwrap().unwrap().0, 2);
        let listing = zip_listing(&bytes, MAX_MEMBERS).unwrap();
        assert_eq!(names(&listing), ["a", "last"]);
    }

    #[test]
    fn a_zip64_record_cannot_be_hidden_behind_a_fake_one() {
        let bytes = zip_bytes(&[(b"a", 0, b"x")]);
        let (_, size) = zip_toc(&mut io::Cursor::new(&bytes)).unwrap().unwrap();
        // A real zip64 end saying a huge count, its 32-bit record with
        // other counts on this disk (0xfffe) than in all (0xffff).
        let mut zip64 = as_zip64(&bytes, 4_000_000_000, size);
        let n = zip64.len();
        zip64[n - 14..n - 12].copy_from_slice(&0xfffeu16.to_le_bytes());
        let read = |b: &[u8]| {
            read_zip(
                io::Cursor::new(b),
                b.len() as u64,
                &Limits::default(),
                &Budget::new(u64::MAX),
            )
            .unwrap()
        };
        assert!(
            matches!(
                read(&zip64),
                Err(Error::TocTooLarge {
                    entries: 4_000_000_000,
                    ..
                })
            ),
            "{:?}",
            read(&zip64).map(|l| l.count)
        );
        // ... and a fake record in its comment with disk 0xffff.
        let mut fake = eocd(1, 10, 0);
        fake[4..6].copy_from_slice(&0xffffu16.to_le_bytes());
        let hidden = with_comment(&zip64, &fake);
        let result = read(&hidden);
        assert!(
            matches!(
                result,
                Err(Error::TocTooLarge { .. } | Error::Unreadable(_))
            ),
            "{:?}",
            result.map(|l| l.count)
        );
    }

    #[test]
    fn a_range_reader_reads_and_seeks_like_a_file() {
        let tmp = tempfile::tempdir().unwrap();
        let data: Vec<u8> = (0..(3 * BLOCK + 100)).map(|i| (i % 251) as u8).collect();
        let path = tmp.path().join("f");
        std::fs::write(&path, &data).unwrap();
        let fs: Arc<dyn Fs> = Arc::new(LocalFs);
        let never = || false;
        let mut r = RangeReader::new(fs, &path, data.len() as u64, &never);
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(all, data);
        let mut buf = [0; 10];
        r.seek(SeekFrom::End(-5)).unwrap();
        assert_eq!(r.read(&mut buf).unwrap(), 5);
        assert_eq!(buf[..5], data[data.len() - 5..]);
        r.seek(SeekFrom::Start(BLOCK as u64 - 3)).unwrap();
        r.read_exact(&mut buf).unwrap();
        assert_eq!(buf[..], data[BLOCK - 3..BLOCK + 7]);
        r.seek(SeekFrom::Current(-20)).unwrap();
        r.read_exact(&mut buf).unwrap();
        assert_eq!(buf[..], data[BLOCK - 13..BLOCK - 3]);
        assert!(r.seek(SeekFrom::Current(-(10 * BLOCK as i64))).is_err());
    }
}

/// Archives built for tests.
#[cfg(test)]
pub mod fixtures {
    use std::io::Write;

    /// 2024-05-01 12:34:56 as MS-DOS keeps it.
    const DOS_DATE: u16 = ((2024 - 1980) << 9) | (5 << 5) | 1;
    const DOS_TIME: u16 = (12 << 11) | (34 << 5) | (56 / 2);
    pub const UTF8: u16 = 1 << 11;
    pub const ENCRYPTED_FLAG: u16 = 1;

    /// A zip of stored members `(raw name, flags, data)`, built by hand so
    /// that any name and flag can be written. A name ending in `/` is a
    /// folder.
    pub fn zip_bytes(members: &[(&[u8], u16, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, flags, data) in members {
            let offset = out.len() as u32;
            let le16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
            let le32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
            le32(&mut out, 0x0403_4b50);
            le16(&mut out, 20);
            le16(&mut out, flags);
            le16(&mut out, 0); // stored
            le16(&mut out, DOS_TIME);
            le16(&mut out, DOS_DATE);
            le32(&mut out, 0); // crc, not checked for a listing
            le32(&mut out, data.len() as u32);
            le32(&mut out, data.len() as u32);
            le16(&mut out, name.len() as u16);
            le16(&mut out, 0);
            out.extend_from_slice(name);
            out.extend_from_slice(data);

            le32(&mut central, 0x0201_4b50);
            le16(&mut central, 20);
            le16(&mut central, 20);
            le16(&mut central, flags);
            le16(&mut central, 0);
            le16(&mut central, DOS_TIME);
            le16(&mut central, DOS_DATE);
            le32(&mut central, 0);
            le32(&mut central, data.len() as u32);
            le32(&mut central, data.len() as u32);
            le16(&mut central, name.len() as u16);
            le16(&mut central, 0);
            le16(&mut central, 0);
            le16(&mut central, 0);
            le16(&mut central, 0);
            let dir = name.ends_with(b"/");
            le32(&mut central, if dir { 0x10 } else { 0 });
            le32(&mut central, offset);
            central.extend_from_slice(name);
        }
        let at = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        let n = (members.len() as u16).to_le_bytes();
        out.extend_from_slice(&n);
        out.extend_from_slice(&n);
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&[0; 2]);
        out
    }

    /// A member for [`tar_bytes`]: name, kind, data, link target.
    pub type TarMember<'a> = (&'a [u8], tar::EntryType, &'a [u8], Option<&'a str>);

    /// A tar of `(name, kind, data, link)`; names are written as they are
    /// (also `../`), which `tar::Header::set_path` refuses.
    pub fn tar_bytes(members: &[TarMember]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for &(name, kind, data, link) in members {
            let mut header = tar::Header::new_gnu();
            header.as_old_mut().name[..name.len()].copy_from_slice(name);
            header.set_entry_type(kind);
            header.set_size(data.len() as u64);
            header.set_mtime(1_700_000_000);
            header.set_mode(0o644);
            if let Some(link) = link {
                header.set_link_name(link).unwrap();
            }
            header.set_cksum();
            builder.append(&header, data).unwrap();
        }
        builder.into_inner().unwrap()
    }

    /// A GNU tar header as [`tar_bytes`] writes it, for entries built by
    /// hand ([`raw_tar`]); the checksum is set by `raw_tar`.
    pub fn gnu_header(name: &[u8], kind: tar::EntryType, size: u64) -> tar::Header {
        let mut header = tar::Header::new_gnu();
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        header.set_entry_type(kind);
        header.set_size(size);
        header.set_mtime(1_700_000_000);
        header.set_mode(0o644);
        header
    }

    /// A tar of headers and their data as given (with the end blocks).
    pub fn raw_tar(entries: &mut [(tar::Header, &[u8])]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (header, data) in entries.iter_mut() {
            header.set_cksum();
            builder.append(header, *data).unwrap();
        }
        builder.into_inner().unwrap()
    }

    pub fn bzip(bytes: &[u8]) -> Vec<u8> {
        let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        bz.write_all(bytes).unwrap();
        bz.finish().unwrap()
    }

    pub fn xz(bytes: &[u8]) -> Vec<u8> {
        let options = lzma_rust2::XzOptions::with_preset(0);
        let mut xz = lzma_rust2::XzWriter::new(Vec::new(), options).unwrap();
        xz.write_all(bytes).unwrap();
        xz.finish().unwrap()
    }

    pub fn zstd(bytes: &[u8]) -> Vec<u8> {
        let level = ruzstd::encoding::CompressionLevel::Fastest;
        ruzstd::encoding::compress_to_vec(bytes, level)
    }

    pub fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(bytes).unwrap();
        gz.finish().unwrap()
    }
}
