//! Where a pane looks and how its files are reached.
//!
//! A pane lists a [`Location`] through an [`Fs`]. Today the only location
//! is the local filesystem ([`LocalFs`]); a remote one (SFTP over `ssh`,
//! #90) plugs in as another [`Fs`] implementation.
//!
//! The trait is shaped for a slow, failure-prone backend: every operation
//! returns an [`io::Error`], and file contents are streamed
//! ([`Fs::open_read`] / [`Fs::open_write`]) instead of read in one go.
//! Features that only make sense on the local disk (git status, the
//! directory watcher, image / video previews, diff, the ADE integration)
//! do not go through it; they ask [`Location::local_path`] first.

use std::{
    ffi::{OsStr, OsString},
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

/// Where a pane looks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    /// A directory on the local filesystem.
    Local(PathBuf),
    /// A directory on an ssh host (a `Host` of `~/.ssh/config`), reached
    /// over SFTP; see [`crate::sftp`].
    Remote { host: String, path: PathBuf },
    /// Inside the archive `outer` (a zip or tar file, local or on an ssh
    /// host), read-only, see [`crate::archive_fs`]. `path` is the
    /// archive's own path followed by the path in it.
    Archive { outer: Box<Location>, path: PathBuf },
}

impl Location {
    /// The directory, as a path on the location's filesystem.
    pub fn path(&self) -> &Path {
        match self {
            Location::Local(p) => p,
            Location::Remote { path, .. } | Location::Archive { path, .. } => path,
        }
    }

    /// The directory if it is on the local filesystem; local-only features
    /// (git, watcher, media, diff, ADE) work only then (not inside an
    /// archive, which is no folder on the disk).
    pub fn local_path(&self) -> Option<&Path> {
        match self {
            Location::Local(p) => Some(p),
            Location::Remote { .. } | Location::Archive { .. } => None,
        }
    }

    /// The ssh host, for a remote location; inside an archive, the host
    /// the archive is on (the connection its contents are read through).
    pub fn host(&self) -> Option<&str> {
        match self {
            Location::Local(_) => None,
            Location::Remote { host, .. } => Some(host),
            Location::Archive { outer, .. } => outer.host(),
        }
    }

    /// The archive the location is in, if any.
    pub fn archive(&self) -> Option<&Location> {
        match self {
            Location::Archive { outer, .. } => Some(outer),
            _ => None,
        }
    }

    /// The location outside any archive: the archive itself for a place
    /// in one (what the AI guard and the log judge it by), else itself.
    pub fn outside(&self) -> &Location {
        match self {
            Location::Archive { outer, .. } => outer,
            other => other,
        }
    }

    /// The same kind of location (same host, same archive), at another
    /// path. A path outside the archive is on the filesystem the archive
    /// is on.
    pub fn with_path(&self, path: PathBuf) -> Location {
        match self {
            Location::Local(_) => Location::Local(path),
            Location::Remote { host, .. } => Location::Remote {
                host: host.clone(),
                path,
            },
            Location::Archive { outer, .. } if path.starts_with(outer.path()) => {
                Location::Archive {
                    outer: outer.clone(),
                    path,
                }
            }
            Location::Archive { outer, .. } => outer.with_path(path),
        }
    }

    /// Whether both are on the same filesystem (local, or the same host;
    /// inside the same archive), so that a path of one can be used on the
    /// other.
    pub fn same_fs(&self, other: &Location) -> bool {
        match (self.archive(), other.archive()) {
            (None, None) => self.host() == other.host(),
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// How the location is shown in a pane title: the path, prefixed
    /// with `<host>:` for a remote one. Inside an archive the path goes
    /// on through the archive (`~/a.zip/dir`).
    pub fn display(&self, homes: &[PathBuf]) -> String {
        match self {
            Location::Local(p) => crate::home::tilde_path(p, homes),
            Location::Remote { host, path } => format!("{host}:{}", path.display()),
            Location::Archive { outer, path } => outer.with_path(path.clone()).display(homes),
        }
    }
}

/// What an entry is, without following symlinks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    File,
    Dir,
    Symlink,
}

/// What kura needs to know about an entry to list and sort it.
/// Fields the backend cannot provide are `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub kind: FileKind,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    /// Unix permission bits (`st_mode & 0o7777`).
    pub mode: Option<u32>,
}

impl Metadata {
    pub fn is_dir(&self) -> bool {
        self.kind == FileKind::Dir
    }

    /// Whether any execute bit is set.
    pub fn is_executable(&self) -> bool {
        self.mode.is_some_and(|m| m & 0o111 != 0)
    }
}

impl From<&fs::Metadata> for Metadata {
    fn from(m: &fs::Metadata) -> Self {
        let ft = m.file_type();
        let kind = if ft.is_symlink() {
            FileKind::Symlink
        } else if ft.is_dir() {
            FileKind::Dir
        } else {
            FileKind::File
        };
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            Some(m.permissions().mode() & 0o7777)
        };
        #[cfg(not(unix))]
        let mode = None;
        Metadata {
            kind,
            len: m.len(),
            modified: m.modified().ok(),
            created: m.created().ok(),
            mode,
        }
    }
}

/// One listed entry of a directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    name: OsString,
    path: PathBuf,
    /// The entry itself (a symlink is not followed). `None` if it could
    /// not be read; the entry is still listed.
    pub meta: Option<Metadata>,
    /// Whether it is a directory or a symlink to one (followed, like
    /// opening the entry does).
    pub is_dir: bool,
}

impl Entry {
    /// An entry at `path` (named after its last component).
    pub fn new(path: PathBuf, meta: Option<Metadata>, is_dir: bool) -> Self {
        let name = path.file_name().unwrap_or_default().to_os_string();
        Self {
            name,
            path,
            meta,
            is_dir,
        }
    }

    pub fn file_name(&self) -> &OsStr {
        &self.name
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Kind of the entry itself, not following symlinks (`File` if unknown).
    pub fn kind(&self) -> FileKind {
        self.meta.as_ref().map_or(FileKind::File, |m| m.kind)
    }

    pub fn len(&self) -> u64 {
        self.meta.as_ref().map_or(0, |m| m.len)
    }

    pub fn modified(&self) -> Option<SystemTime> {
        self.meta.as_ref().and_then(|m| m.modified)
    }

    pub fn created(&self) -> Option<SystemTime> {
        self.meta.as_ref().and_then(|m| m.created)
    }

    pub fn is_executable(&self) -> bool {
        self.meta.as_ref().is_some_and(Metadata::is_executable)
    }
}

/// The file operations a pane uses. Paths are paths on this filesystem.
pub trait Fs: Send + Sync {
    /// Read a directory for walking it (copying): every entry, or the error
    /// that kept it from being read, so that nothing is skipped silently.
    fn read_dir_all(&self, dir: &Path) -> io::Result<Vec<io::Result<Entry>>>;

    /// List a directory for the pane. Entries that cannot be read are
    /// skipped so that a single bad entry does not hide the whole listing.
    fn read_dir(&self, dir: &Path) -> io::Result<Vec<Entry>> {
        Ok(self
            .read_dir_all(dir)?
            .into_iter()
            .filter_map(Result::ok)
            .collect())
    }

    /// Hand each entry of `dir` (or why it could not be read) to `each`
    /// until it says to stop, without holding the whole listing (adding
    /// up a folder, [`crate::dir_size`]). A symlink's `is_dir` is not
    /// looked up (`false`). On an ssh host the connection is taken for
    /// one batch of entries at a time, letting other requests in between.
    fn read_dir_each(
        &self,
        dir: &Path,
        each: &mut dyn FnMut(io::Result<Entry>) -> bool,
    ) -> io::Result<()> {
        for e in self.read_dir_all(dir)? {
            if !each(e) {
                break;
            }
        }
        Ok(())
    }

    /// Metadata of `path`, following symlinks.
    fn metadata(&self, path: &Path) -> io::Result<Metadata>;

    /// Metadata of `path` itself (a symlink is not followed).
    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata>;

    /// Absolute path with symlinks resolved; `path` must exist.
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    fn read_link(&self, path: &Path) -> io::Result<PathBuf>;

    /// Create a symlink at `link` pointing to `target`.
    fn symlink(&self, target: &Path, link: &Path) -> io::Result<()>;

    /// Create one directory (its parent must exist).
    fn create_dir(&self, path: &Path) -> io::Result<()>;

    /// Remove a file or a symlink (never its target).
    fn remove_file(&self, path: &Path) -> io::Result<()>;

    /// Remove an empty directory.
    fn remove_dir(&self, path: &Path) -> io::Result<()>;

    /// Remove a directory and everything in it, without following symlinks.
    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;

    /// Rename `from` to `to`. Must not replace an existing entry: fails
    /// with [`io::ErrorKind::AlreadyExists`] if `to` is taken by another
    /// entry (renaming to another spelling of the same entry is allowed).
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;

    /// Read a file as a stream.
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + Send>>;

    /// [`Fs::open_read`], fetching about `step` bytes per round trip on an
    /// ssh host (elsewhere the same), so that a reader that is no longer
    /// wanted can stop soon and does not read past what it needs.
    fn open_read_by(&self, path: &Path, step: usize) -> io::Result<Box<dyn io::Read + Send>> {
        let _ = step;
        self.open_read(path)
    }

    /// [`Fs::open_read_by`] from `offset` bytes into the file on: only the
    /// part asked for is fetched (the table of contents at the end of a
    /// zip archive, [`crate::archive`]). By default the bytes before
    /// `offset` are read and dropped.
    fn open_read_at(
        &self,
        path: &Path,
        offset: u64,
        step: usize,
    ) -> io::Result<Box<dyn io::Read + Send>> {
        let mut r = self.open_read_by(path, step)?;
        io::copy(&mut io::Read::take(&mut r, offset), &mut io::sink())?;
        Ok(r)
    }

    /// Create (or truncate) a file and write it as a stream. Call
    /// [`io::Write::flush`] before dropping it: only that tells whether the
    /// last data arrived (an ssh host in use by a copy may refuse it, see
    /// [`crate::sftp::BUSY`]); dropping does not report.
    fn open_write(&self, path: &Path) -> io::Result<Box<dyn io::Write + Send>>;

    /// Create a new file and write it as a stream; fails with
    /// [`io::ErrorKind::AlreadyExists`] if `path` is taken.
    fn create_write(&self, path: &Path) -> io::Result<Box<dyn io::Write + Send>> {
        if self.try_exists_no_follow(path)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "already exists",
            ));
        }
        self.open_write(path)
    }

    /// [`Fs::rename`] to a name in a folder that only the caller writes
    /// to (a copy's own new folder), so that it need not be looked up
    /// first. Backends that can check cheaply still refuse to replace.
    fn rename_in_own(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.rename(from, to)
    }

    /// Whether the filesystem can still be used (a remote connection may
    /// have broken or ended).
    fn is_alive(&self) -> bool {
        true
    }

    /// Bytes free for the user on the disk holding `path`; `None` where
    /// the backend cannot tell (an ssh server without the
    /// `statvfs@openssh.com` extension).
    fn free_space(&self, path: &Path) -> io::Result<Option<u64>> {
        let _ = path;
        Ok(None)
    }

    /// Set the Unix permission bits of `path` (used to keep them when a
    /// file is copied from another filesystem). Backends without them
    /// ignore it.
    fn set_mode(&self, _path: &Path, _mode: u32) -> io::Result<()> {
        Ok(())
    }

    /// Copy the regular file `src` to `dst` on this filesystem, keeping its
    /// permissions where the backend can.
    fn copy_file(&self, src: &Path, dst: &Path) -> io::Result<()> {
        let mut reader = self.open_read(src)?;
        let mut writer = self.open_write(dst)?;
        io::copy(&mut reader, &mut writer)?;
        writer.flush()
    }

    /// For a filesystem inside an archive ([`crate::archive_fs`]): the
    /// filesystem the archive is on.
    fn archive_base(&self) -> Option<std::sync::Arc<dyn Fs>> {
        None
    }

    /// Let go of what is kept open between reads (a compressed archive's
    /// decompressor, [`crate::archive_fs`]) when no more reads follow for
    /// now: the pane left it, a copy out of it ended. Still readable.
    fn release_readers(&self) {}

    /// Whether `path` is a directory (following symlinks).
    fn is_dir(&self, path: &Path) -> bool {
        self.metadata(path).is_ok_and(|m| m.is_dir())
    }

    /// Whether something (a dangling symlink too) exists at `path`.
    fn exists_no_follow(&self, path: &Path) -> bool {
        self.symlink_metadata(path).is_ok()
    }

    /// [`Fs::exists_no_follow`], but an ssh host in use by a copy
    /// ([`crate::sftp::BUSY`]) is an error, not a free name.
    fn try_exists_no_follow(&self, path: &Path) -> io::Result<bool> {
        match self.symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(e) if crate::sftp::is_busy(&e) => Err(e),
            Err(_) => Ok(false),
        }
    }
}

/// The local filesystem.
#[derive(Clone, Copy, Debug, Default)]
pub struct LocalFs;

impl Fs for LocalFs {
    fn read_dir_all(&self, dir: &Path) -> io::Result<Vec<io::Result<Entry>>> {
        Ok(fs::read_dir(dir)?
            .map(|e| {
                let e = e?;
                let meta = Metadata::from(&e.metadata()?);
                let path = e.path();
                let is_dir = match meta.kind {
                    FileKind::Dir => true,
                    FileKind::File => false,
                    FileKind::Symlink => path.is_dir(),
                };
                Ok(Entry {
                    name: e.file_name(),
                    path,
                    meta: Some(meta),
                    is_dir,
                })
            })
            .collect())
    }

    /// Unlike [`Fs::read_dir_all`], an entry whose metadata cannot be read
    /// is still listed (without it).
    fn read_dir(&self, dir: &Path) -> io::Result<Vec<Entry>> {
        Ok(fs::read_dir(dir)?
            .filter_map(Result::ok)
            .map(|e| {
                let path = e.path();
                let meta = e.metadata().ok().map(|m| Metadata::from(&m));
                let is_dir = match meta.as_ref().map(|m| m.kind) {
                    Some(FileKind::Dir) => true,
                    Some(FileKind::File) => false,
                    // Follows symlinks, like opening an entry does.
                    Some(FileKind::Symlink) | None => path.is_dir(),
                };
                Entry {
                    name: e.file_name(),
                    path,
                    meta,
                    is_dir,
                }
            })
            .collect())
    }

    fn metadata(&self, path: &Path) -> io::Result<Metadata> {
        fs::metadata(path).map(|m| Metadata::from(&m))
    }

    fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
        fs::symlink_metadata(path).map(|m| Metadata::from(&m))
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        fs::canonicalize(path)
    }

    fn read_link(&self, path: &Path) -> io::Result<PathBuf> {
        fs::read_link(path)
    }

    fn symlink(&self, target: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        fs::create_dir(path)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir(path)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir_all(path)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        // Unix `rename` silently replaces an existing entry; refuse instead.
        ensure_rename_target_free(from, to)?;
        fs::rename(from, to)
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + Send>> {
        Ok(Box::new(fs::File::open(path)?))
    }

    fn open_read_at(
        &self,
        path: &Path,
        offset: u64,
        _step: usize,
    ) -> io::Result<Box<dyn io::Read + Send>> {
        use io::Seek;
        let mut file = fs::File::open(path)?;
        file.seek(io::SeekFrom::Start(offset))?;
        Ok(Box::new(file))
    }

    fn open_write(&self, path: &Path) -> io::Result<Box<dyn io::Write + Send>> {
        Ok(Box::new(fs::File::create(path)?))
    }

    fn create_write(&self, path: &Path) -> io::Result<Box<dyn io::Write + Send>> {
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)?;
        Ok(Box::new(file))
    }

    fn free_space(&self, path: &Path) -> io::Result<Option<u64>> {
        local_free_space(path).map(Some)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777))
    }

    fn copy_file(&self, src: &Path, dst: &Path) -> io::Result<()> {
        // Keeps permissions (and uses clonefile on macOS).
        fs::copy(src, dst).map(|_| ())
    }
}

/// Bytes free for the user on the disk holding `path` (`statfs` on macOS,
/// whose `statvfs` counts blocks in 32 bits; `statvfs` elsewhere).
fn local_free_space(path: &Path) -> io::Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    #[cfg(target_os = "macos")]
    {
        // SAFETY: `statfs` only writes to `s`; all-zero is a valid `statfs`.
        let mut s: libc::statfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is a NUL-terminated string that outlives the call, and
        // `statfs` only writes to `s`, which we own.
        if unsafe { libc::statfs(c.as_ptr(), &raw mut s) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(s.f_bavail.saturating_mul(u64::from(s.f_bsize)))
    }
    #[cfg(not(target_os = "macos"))]
    {
        // SAFETY: `statvfs` only writes to `s`; all-zero is a valid `statvfs`.
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is a NUL-terminated string that outlives the call, and
        // `statvfs` only writes to `s`, which we own.
        if unsafe { libc::statvfs(c.as_ptr(), &raw mut s) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // Both are 64 bits on the 64-bit Linux targets.
        Ok(s.f_bavail.saturating_mul(s.f_frsize))
    }
}

/// Check that renaming `old` to `new` would not replace another entry.
/// The same entry under another spelling (e.g. a case-only change on a
/// case-insensitive filesystem) is allowed.
fn ensure_rename_target_free(old: &Path, new: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let Ok(new_meta) = fs::symlink_metadata(new) else {
        return Ok(());
    };
    let old_meta = fs::symlink_metadata(old)?;
    if old_meta.dev() == new_meta.dev() && old_meta.ino() == new_meta.ino() {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "already exists",
    ))
}

/// An in-memory filesystem for tests: a stand-in for a remote backend.
#[cfg(test)]
pub mod mem {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Debug)]
    enum Node {
        Dir,
        File(Vec<u8>),
    }

    /// Paths are absolute; `/` always exists.
    #[derive(Debug, Default)]
    pub struct MemFs {
        nodes: Arc<Mutex<BTreeMap<PathBuf, Node>>>,
        /// Entries that are listed but cannot be read (permission denied).
        unreadable: Mutex<std::collections::HashSet<PathBuf>>,
        /// Entries whose reads fail with the message the host gave.
        failing: Mutex<std::collections::HashMap<PathBuf, String>>,
        /// Stands for a connection that broke ([`Fs::is_alive`]).
        dead: std::sync::atomic::AtomicBool,
        /// `rename` fails as across devices (`EXDEV`).
        no_rename: std::sync::atomic::AtomicBool,
        /// `rename` to another folder fails as across devices; within one
        /// folder it works (as on a real disk mounted below another).
        no_move: std::sync::atomic::AtomicBool,
    }

    fn denied() -> io::Error {
        io::Error::new(io::ErrorKind::PermissionDenied, "Permission denied")
    }

    fn not_found() -> io::Error {
        io::Error::new(io::ErrorKind::NotFound, "No such file")
    }

    impl MemFs {
        /// A filesystem holding `files` (`(path, contents)`); `dirs` and
        /// the parents of every file are directories.
        pub fn with(dirs: &[&str], files: &[(&str, &str)]) -> Arc<Self> {
            let fs = MemFs::default();
            {
                let mut nodes = fs.nodes.lock().unwrap();
                nodes.insert(PathBuf::from("/"), Node::Dir);
                let mut add_dirs = |p: &Path| {
                    for a in p.ancestors() {
                        nodes.insert(a.to_path_buf(), Node::Dir);
                    }
                };
                for d in dirs {
                    add_dirs(Path::new(d));
                }
                for (f, _) in files {
                    add_dirs(Path::new(f).parent().unwrap());
                }
                for (f, text) in files {
                    nodes.insert(PathBuf::from(f), Node::File(text.as_bytes().to_vec()));
                }
            }
            Arc::new(fs)
        }

        /// Contents of the file at `path`, if there is one.
        pub fn read(&self, path: &str) -> Option<String> {
            match self.nodes.lock().unwrap().get(Path::new(path)) {
                Some(Node::File(b)) => Some(String::from_utf8_lossy(b).into_owned()),
                _ => None,
            }
        }

        /// Make the entry at `path` unreadable: walking its directory
        /// reports an error for it, and its metadata and contents fail.
        pub fn make_unreadable(&self, path: &str) {
            self.unreadable.lock().unwrap().insert(PathBuf::from(path));
        }

        /// Make reading the entry at `path` (its metadata and contents)
        /// fail with `message`, as a host may word it.
        pub fn fail_reads_with(&self, path: &str, message: &str) {
            self.failing
                .lock()
                .unwrap()
                .insert(PathBuf::from(path), message.to_string());
        }

        fn check_readable(&self, path: &Path) -> io::Result<()> {
            if let Some(message) = self.failing.lock().unwrap().get(path) {
                return Err(io::Error::other(message.clone()));
            }
            match self.unreadable.lock().unwrap().contains(path) {
                true => Err(denied()),
                false => Ok(()),
            }
        }

        /// Make `rename` fail like a rename across devices (`EXDEV`).
        pub fn refuse_renames(&self) {
            self.no_rename
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }

        /// Make `rename` to another folder fail like one across devices.
        pub fn refuse_moves(&self) {
            self.no_move
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }

        /// Make [`Fs::is_alive`] say the connection is gone.
        pub fn kill(&self) {
            self.dead.store(true, std::sync::atomic::Ordering::Relaxed);
        }

        pub fn exists(&self, path: &str) -> bool {
            self.nodes.lock().unwrap().contains_key(Path::new(path))
        }

        fn meta(node: &Node) -> Metadata {
            let (kind, len) = match node {
                Node::Dir => (FileKind::Dir, 0),
                Node::File(b) => (FileKind::File, b.len() as u64),
            };
            Metadata {
                kind,
                len,
                modified: None,
                created: None,
                mode: Some(0o644),
            }
        }

        fn has_parent_dir(nodes: &BTreeMap<PathBuf, Node>, path: &Path) -> bool {
            path.parent()
                .is_some_and(|p| matches!(nodes.get(p), Some(Node::Dir)))
        }
    }

    /// Stores what was written into the file on flush (and drop).
    struct MemWriter {
        nodes: Arc<Mutex<BTreeMap<PathBuf, Node>>>,
        path: PathBuf,
        buf: Vec<u8>,
    }

    impl io::Write for MemWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.buf.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            let file = Node::File(self.buf.clone());
            self.nodes.lock().unwrap().insert(self.path.clone(), file);
            Ok(())
        }
    }

    impl Drop for MemWriter {
        fn drop(&mut self) {
            let _ = io::Write::flush(self);
        }
    }

    impl Fs for MemFs {
        fn is_alive(&self) -> bool {
            !self.dead.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn read_dir_all(&self, dir: &Path) -> io::Result<Vec<io::Result<Entry>>> {
            self.check_readable(dir)?;
            let nodes = self.nodes.lock().unwrap();
            match nodes.get(dir) {
                Some(Node::Dir) => {}
                Some(Node::File(_)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotADirectory,
                        "Not a directory",
                    ))
                }
                None => return Err(not_found()),
            }
            Ok(nodes
                .iter()
                .filter(|(p, _)| p.parent() == Some(dir))
                .map(|(p, n)| {
                    self.check_readable(p)?;
                    Ok(Entry::new(
                        p.clone(),
                        Some(MemFs::meta(n)),
                        matches!(n, Node::Dir),
                    ))
                })
                .collect())
        }
        fn metadata(&self, path: &Path) -> io::Result<Metadata> {
            self.symlink_metadata(path)
        }
        fn symlink_metadata(&self, path: &Path) -> io::Result<Metadata> {
            self.check_readable(path)?;
            let nodes = self.nodes.lock().unwrap();
            nodes.get(path).map(MemFs::meta).ok_or_else(not_found)
        }
        fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
            self.symlink_metadata(path).map(|_| path.to_path_buf())
        }
        fn read_link(&self, _: &Path) -> io::Result<PathBuf> {
            Err(io::Error::new(io::ErrorKind::InvalidInput, "Not a link"))
        }
        fn symlink(&self, _: &Path, _: &Path) -> io::Result<()> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "No links"))
        }
        fn create_dir(&self, path: &Path) -> io::Result<()> {
            let mut nodes = self.nodes.lock().unwrap();
            if nodes.contains_key(path) {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, "File exists"));
            }
            if !MemFs::has_parent_dir(&nodes, path) {
                return Err(not_found());
            }
            nodes.insert(path.to_path_buf(), Node::Dir);
            Ok(())
        }
        fn remove_file(&self, path: &Path) -> io::Result<()> {
            let mut nodes = self.nodes.lock().unwrap();
            match nodes.get(path) {
                Some(Node::File(_)) => {
                    nodes.remove(path);
                    Ok(())
                }
                Some(Node::Dir) => Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    "Is a directory",
                )),
                None => Err(not_found()),
            }
        }
        fn remove_dir(&self, path: &Path) -> io::Result<()> {
            let mut nodes = self.nodes.lock().unwrap();
            match nodes.get(path) {
                Some(Node::Dir) => {}
                Some(Node::File(_)) => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotADirectory,
                        "Not a directory",
                    ))
                }
                None => return Err(not_found()),
            }
            if nodes.keys().any(|p| p.parent() == Some(path)) {
                return Err(io::Error::new(
                    io::ErrorKind::DirectoryNotEmpty,
                    "Directory not empty",
                ));
            }
            nodes.remove(path);
            Ok(())
        }
        fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
            let mut nodes = self.nodes.lock().unwrap();
            if !nodes.contains_key(path) {
                return Err(not_found());
            }
            nodes.retain(|p, _| !p.starts_with(path));
            Ok(())
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            let elsewhere = self.no_move.load(std::sync::atomic::Ordering::Relaxed)
                && from.parent() != to.parent();
            if elsewhere || self.no_rename.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(io::Error::new(
                    io::ErrorKind::CrossesDevices,
                    "Invalid cross-device link",
                ));
            }
            let mut nodes = self.nodes.lock().unwrap();
            if !nodes.contains_key(from) {
                return Err(not_found());
            }
            if nodes.contains_key(to) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "already exists",
                ));
            }
            let moved: Vec<_> = nodes
                .keys()
                .filter(|p| p.starts_with(from))
                .cloned()
                .collect();
            for p in moved {
                let node = nodes.remove(&p).unwrap();
                nodes.insert(to.join(p.strip_prefix(from).unwrap()), node);
            }
            Ok(())
        }
        fn open_read(&self, path: &Path) -> io::Result<Box<dyn io::Read + Send>> {
            self.check_readable(path)?;
            match self.nodes.lock().unwrap().get(path) {
                Some(Node::File(b)) => Ok(Box::new(io::Cursor::new(b.clone()))),
                Some(Node::Dir) => Err(io::Error::new(
                    io::ErrorKind::IsADirectory,
                    "Is a directory",
                )),
                None => Err(not_found()),
            }
        }
        fn open_write(&self, path: &Path) -> io::Result<Box<dyn io::Write + Send>> {
            {
                let mut nodes = self.nodes.lock().unwrap();
                if !MemFs::has_parent_dir(&nodes, path) {
                    return Err(not_found());
                }
                nodes.insert(path.to_path_buf(), Node::File(Vec::new()))
            };
            Ok(Box::new(MemWriter {
                nodes: Arc::clone(&self.nodes),
                path: path.to_path_buf(),
                buf: Vec::new(),
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn local_read_dir_lists_kinds_sizes_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::write(root.join("f"), "abc").unwrap();
        fs::set_permissions(root.join("f"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir(root.join("d")).unwrap();
        std::os::unix::fs::symlink(root.join("d"), root.join("ld")).unwrap();
        std::os::unix::fs::symlink(root.join("gone"), root.join("dangling")).unwrap();

        let mut entries = LocalFs.read_dir(root).unwrap();
        entries.sort_by(|a, b| a.file_name().cmp(b.file_name()));
        let names: Vec<_> = entries.iter().map(super::Entry::file_name).collect();
        assert_eq!(names, ["d", "dangling", "f", "ld"]);
        let [d, dangling, f, ld] = &*entries else {
            unreachable!()
        };
        assert_eq!(d.path(), root.join("d"));
        assert_eq!((d.kind(), d.is_dir), (FileKind::Dir, true));
        assert_eq!(
            (dangling.kind(), dangling.is_dir),
            (FileKind::Symlink, false)
        );
        assert_eq!((f.kind(), f.is_dir, f.len()), (FileKind::File, false, 3));
        assert!(f.is_executable());
        assert!(f.modified().is_some());
        // A link to a directory opens as one, but is a link itself.
        assert_eq!((ld.kind(), ld.is_dir), (FileKind::Symlink, true));
    }

    #[test]
    fn reading_from_an_offset_starts_there_locally_and_by_default() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("f");
        fs::write(&f, "0123456789").unwrap();
        let mut out = String::new();
        LocalFs
            .open_read_at(&f, 7, 1)
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        assert_eq!(out, "789");
        // The default (a backend that cannot seek) skips the start.
        let mem = mem::MemFs::with(&[], &[("/f", "0123456789")]);
        let mut out = String::new();
        mem.open_read_at(Path::new("/f"), 3, 1)
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        assert_eq!(out, "3456789");
        let mut out = String::new();
        mem.open_read_at(Path::new("/f"), 99, 1)
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        assert_eq!(out, "");
    }

    #[test]
    fn local_rename_refuses_to_replace_another_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let err = LocalFs.rename(&a, &b).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        LocalFs.rename(&a, &tmp.path().join("c")).unwrap();
        assert!(!a.exists());
    }

    #[test]
    fn local_streams_and_directory_operations() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("d");
        LocalFs.create_dir(&dir).unwrap();
        assert!(LocalFs.is_dir(&dir));
        let file = dir.join("f");
        let mut w = LocalFs.open_write(&file).unwrap();
        w.write_all(b"hello").unwrap();
        drop(w);
        let mut text = String::new();
        LocalFs
            .open_read(&file)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "hello");
        assert_eq!(LocalFs.symlink_metadata(&file).unwrap().len, 5);
        LocalFs.remove_dir_all(&dir).unwrap();
        assert!(!LocalFs.exists_no_follow(&dir));
    }

    #[test]
    fn rename_onto_existing_name_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        let b = tmp.path().join("b.txt");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let err = ensure_rename_target_free(&a, &b).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(ensure_rename_target_free(&a, &tmp.path().join("c.txt")).is_ok());
        // Renaming to its own name is not a collision.
        assert!(ensure_rename_target_free(&a, &a).is_ok());
    }

    #[test]
    fn rename_onto_existing_dangling_symlink_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        fs::write(&a, "a").unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(tmp.path().join("missing"), &link).unwrap();
        assert!(ensure_rename_target_free(&a, &link).is_err());
    }

    #[test]
    fn an_unreadable_entry_is_skipped_in_the_listing_but_reported_when_walking() {
        let fs = mem::MemFs::with(&[], &[("/d/a", "a"), ("/d/x", "x")]);
        fs.make_unreadable("/d/x");
        let names: Vec<_> = fs.read_dir(Path::new("/d")).unwrap();
        let names: Vec<_> = names.iter().map(super::Entry::file_name).collect();
        assert_eq!(names, ["a"]);
        let all = fs.read_dir_all(Path::new("/d")).unwrap();
        assert_eq!(all.len(), 2);
        let err = all.into_iter().find_map(Result::err).unwrap();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn local_location_is_local() {
        let loc = Location::Local(PathBuf::from("/a"));
        assert_eq!(loc.local_path(), Some(Path::new("/a")));
        assert_eq!(loc.with_path("/b".into()), Location::Local("/b".into()));
        assert!(loc.same_fs(&Location::Local("/c".into())));
    }

    #[test]
    fn remote_location_keeps_its_host() {
        let loc = Location::Remote {
            host: "web".into(),
            path: "/home/u".into(),
        };
        assert_eq!(loc.local_path(), None);
        assert_eq!(loc.host(), Some("web"));
        assert_eq!(loc.display(&[PathBuf::from("/home/u")]), "web:/home/u");
        let moved = loc.with_path("/srv".into());
        assert_eq!(moved.path(), Path::new("/srv"));
        assert!(moved.same_fs(&loc));
        assert!(!loc.same_fs(&Location::Local("/home/u".into())));
        let other = Location::Remote {
            host: "db".into(),
            path: "/srv".into(),
        };
        assert!(!other.same_fs(&moved));
    }
}
