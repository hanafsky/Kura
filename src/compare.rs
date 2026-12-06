//! Comparing the folders of the two panes (`=`): what is only in one of
//! them, and of the files in both, the newer one or the ones whose size or
//! contents differ. The result is marks in both panes, ready for `c` / `m`.
//!
//! Only the entries the panes list are compared (not what a filter or the
//! mask hides), and only the folder itself: subfolders are not walked into.
//! A folder in both panes is not compared further.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::i18n::{tt, Text, Tr};
use crate::progress::{Job, Progress, Status};
use crate::vfs::{Entry, FileKind, Fs};

/// How the two folders are compared. Whatever is only in one of them is
/// marked by all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareBy {
    /// Names only.
    Name,
    /// Also the newer of two files (whole seconds: an ssh host keeps no
    /// more).
    Time,
    /// Also both files when their sizes differ.
    Size,
    /// Also both files when their contents differ (read; local folders
    /// only).
    Contents,
}

impl CompareBy {
    /// The rows of the compare menu, in order.
    pub const ALL: [CompareBy; 4] = [
        CompareBy::Name,
        CompareBy::Time,
        CompareBy::Size,
        CompareBy::Contents,
    ];

    /// The row of the compare menu.
    pub fn label(self) -> Tr {
        match self {
            CompareBy::Name => Tr::new("Names: only on one side", "名前：片方だけのもの"),
            CompareBy::Time => Tr::new("Time: the newer file too", "日時：新しい方にも"),
            CompareBy::Size => Tr::new("Size: different sizes too", "大きさ：違うものにも"),
            CompareBy::Contents => Tr::new(
                "Contents: different ones too (local)",
                "中身：違うものにも（ローカル）",
            ),
        }
    }
}

/// The result of a comparison: what to mark in each pane and the counts
/// for the status line.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    /// Entries to mark in the left pane.
    pub left: Vec<PathBuf>,
    /// Entries to mark in the right pane.
    pub right: Vec<PathBuf>,
    /// Entries only in the left pane.
    pub left_only: usize,
    /// Entries only in the right pane.
    pub right_only: usize,
    /// Files newer than the one of the same name ([`CompareBy::Time`]).
    pub newer: usize,
    /// Pairs that differ: a file and a folder of the same name, or files
    /// whose size or contents differ.
    pub differ: usize,
    /// Pairs of files of the same size still to be read
    /// ([`CompareBy::Contents`]; see [`compare_contents`]): left, right,
    /// size.
    pub to_read: Vec<(PathBuf, PathBuf, u64)>,
}

impl Outcome {
    /// Whether nothing differs.
    pub fn is_same(&self) -> bool {
        self.left.is_empty() && self.right.is_empty()
    }

    fn mark_both(&mut self, l: &Entry, r: &Entry) {
        self.left.push(l.path().to_path_buf());
        self.right.push(r.path().to_path_buf());
        self.differ += 1;
    }

    /// The status line text: `Left only 3, right only 2, newer 4`.
    pub fn summary(&self, by: CompareBy) -> Text {
        if self.is_same() {
            return Tr::new("No differences", "違いはない").into();
        }
        let (l, r) = (self.left_only, self.right_only);
        let mut text = tt!("Left only {l}, right only {r}", "左だけ {l}、右だけ {r}");
        let n = self.newer;
        if by == CompareBy::Time {
            text.en += &format!(", newer {n}");
            text.ja += &format!("、新しい方 {n}");
        }
        let d = self.differ;
        // Said for the ways that compare sizes or contents; otherwise only
        // a file and a folder of the same name differ.
        if matches!(by, CompareBy::Size | CompareBy::Contents) || d > 0 {
            text.en += &format!(", different {d}");
            text.ja += &format!("、違う {d}");
        }
        text
    }
}

/// The key two entries are matched by: the name, in lower case when the
/// names ignore case.
fn key(e: &Entry, ignore_case: bool) -> String {
    let name = e.file_name().to_string_lossy();
    if ignore_case {
        name.to_lowercase()
    } else {
        name.into_owned()
    }
}

/// Whole seconds since 1970 of the entry's modified time, if known.
fn secs(e: &Entry) -> Option<u64> {
    e.modified()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

/// Compare the entries `left` and `right` (each a pane's listed entries)
/// by `by`, matching names case-insensitively with `ignore_case`. With
/// [`CompareBy::Contents`] the files of the same size are left in
/// [`Outcome::to_read`].
pub fn compare(left: &[Entry], right: &[Entry], by: CompareBy, ignore_case: bool) -> Outcome {
    let mut out = Outcome::default();
    let rights: HashMap<String, &Entry> = right.iter().map(|e| (key(e, ignore_case), e)).collect();
    let mut matched: HashSet<&Path> = HashSet::new();
    for l in left {
        let Some(&r) = rights.get(&key(l, ignore_case)) else {
            out.left.push(l.path().to_path_buf());
            out.left_only += 1;
            continue;
        };
        matched.insert(r.path());
        match (l.is_dir, r.is_dir) {
            // Folders in both: not walked into.
            (true, true) => {}
            (true, false) | (false, true) => out.mark_both(l, r),
            (false, false) => match by {
                CompareBy::Name => {}
                CompareBy::Time => match (secs(l), secs(r)) {
                    (Some(a), Some(b)) if a > b => {
                        out.left.push(l.path().to_path_buf());
                        out.newer += 1;
                    }
                    (Some(a), Some(b)) if a < b => {
                        out.right.push(r.path().to_path_buf());
                        out.newer += 1;
                    }
                    _ => {}
                },
                CompareBy::Size if l.len() != r.len() => out.mark_both(l, r),
                CompareBy::Size => {}
                // A symlink's size is the link's own: only two plain files
                // of other sizes differ without reading them.
                CompareBy::Contents
                    if l.kind() == FileKind::File
                        && r.kind() == FileKind::File
                        && l.len() != r.len() =>
                {
                    out.mark_both(l, r);
                }
                CompareBy::Contents => {
                    out.to_read
                        .push((l.path().to_path_buf(), r.path().to_path_buf(), l.len()));
                }
            },
        }
    }
    for r in right {
        if !matched.contains(&r.path()) {
            out.right.push(r.path().to_path_buf());
            out.right_only += 1;
        }
    }
    out
}

/// Why [`compare_contents`] stopped.
#[derive(Debug)]
pub enum ContentsError {
    /// `Esc` was pressed.
    Cancelled,
    /// A file could not be read.
    Failed(io::Error, PathBuf),
}

/// Bytes read from each file at a time (between progress reports).
const CHUNK: usize = 256 * 1024;

/// Read into `buf` until it is full or the file ends; the bytes read.
fn fill(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Whether `a` and `b` hold the same bytes, reading both a chunk at a
/// time; `step` is told the bytes compared so far after each chunk and
/// cancels with `false` (`Ok(None)`).
fn same_bytes(
    a: &mut dyn Read,
    b: &mut dyn Read,
    mut step: impl FnMut(u64) -> bool,
) -> io::Result<Option<bool>> {
    let (mut x, mut y) = (vec![0; CHUNK], vec![0; CHUNK]);
    let mut done = 0u64;
    loop {
        let n = fill(a, &mut x)?;
        let m = fill(b, &mut y)?;
        if n != m || x[..n] != y[..m] {
            return Ok(Some(false));
        }
        if n == 0 {
            return Ok(Some(true));
        }
        done += n as u64;
        if !step(done) {
            return Ok(None);
        }
    }
}

/// Read the pairs of [`Outcome::to_read`] (left through `left_fs`, right
/// through `right_fs`) and mark those whose contents differ, reporting to
/// `progress` (which cancels).
pub fn compare_contents(
    out: &mut Outcome,
    left_fs: &dyn Fs,
    right_fs: &dyn Fs,
    progress: &mut dyn Progress,
) -> Result<(), ContentsError> {
    let pairs = std::mem::take(&mut out.to_read);
    let items = pairs.len();
    for (i, (l, r, total)) in pairs.into_iter().enumerate() {
        let name = l
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut status = Status {
            item: i + 1,
            items,
            name: &name,
            done: 0,
            total,
            sized: true,
            job: Job::Compare,
        };
        if !progress.update(&status) {
            return Err(ContentsError::Cancelled);
        }
        let failed = |p: &Path| {
            let p = p.to_path_buf();
            move |e| ContentsError::Failed(e, p)
        };
        let mut a = left_fs.open_read(&l).map_err(failed(&l))?;
        let mut b = right_fs.open_read(&r).map_err(failed(&r))?;
        let same = same_bytes(&mut *a, &mut *b, |done| {
            status.done = done;
            progress.update(&status)
        })
        .map_err(failed(&l))?;
        match same {
            None => return Err(ContentsError::Cancelled),
            Some(true) => {}
            Some(false) => {
                out.left.push(l);
                out.right.push(r);
                out.differ += 1;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progress::Silent;
    use crate::vfs::mem::MemFs;
    use crate::vfs::Metadata;
    use std::time::{Duration, SystemTime};

    /// A file `dir/name` of `len` bytes modified `secs` seconds after 1970
    /// (plus `nanos`).
    fn file(dir: &str, name: &str, len: u64, secs: u64, nanos: u32) -> Entry {
        let modified = UNIX_EPOCH + Duration::new(secs, nanos);
        let meta = Metadata {
            kind: FileKind::File,
            len,
            modified: Some(modified),
            created: None,
            mode: None,
        };
        Entry::new(Path::new(dir).join(name), Some(meta), false)
    }

    fn folder(dir: &str, name: &str) -> Entry {
        let meta = Metadata {
            kind: FileKind::Dir,
            len: 0,
            modified: Some(SystemTime::now()),
            created: None,
            mode: None,
        };
        Entry::new(Path::new(dir).join(name), Some(meta), true)
    }

    fn paths(v: &[PathBuf]) -> Vec<String> {
        let mut v: Vec<String> = v.iter().map(|p| p.display().to_string()).collect();
        v.sort();
        v
    }

    /// Left `/l`: a (old), b (10 bytes), same, only_l, dir/, sub/ (folder),
    /// x (file). Right `/r`: a (new), b (20 bytes), same, only_r, dir/,
    /// sub (file), x/ (folder).
    fn sides() -> (Vec<Entry>, Vec<Entry>) {
        let left = vec![
            file("/l", "a", 5, 100, 0),
            file("/l", "b", 10, 100, 0),
            file("/l", "same", 3, 100, 500),
            file("/l", "only_l", 1, 100, 0),
            folder("/l", "dir"),
            folder("/l", "sub"),
            file("/l", "x", 1, 100, 0),
        ];
        let right = vec![
            file("/r", "a", 5, 200, 0),
            file("/r", "b", 20, 50, 0),
            // Nanoseconds are left out: an ssh host keeps whole seconds.
            file("/r", "same", 3, 100, 0),
            file("/r", "only_r", 1, 100, 0),
            folder("/r", "dir"),
            file("/r", "sub", 1, 100, 0),
            folder("/r", "x"),
        ];
        (left, right)
    }

    #[test]
    fn by_name_marks_what_is_only_on_one_side() {
        let (l, r) = sides();
        let o = compare(&l, &r, CompareBy::Name, false);
        // A file and a folder of the same name differ by any comparison.
        assert_eq!(paths(&o.left), ["/l/only_l", "/l/sub", "/l/x"]);
        assert_eq!(paths(&o.right), ["/r/only_r", "/r/sub", "/r/x"]);
        assert_eq!((o.left_only, o.right_only, o.newer, o.differ), (1, 1, 0, 2));
        assert_eq!(
            o.summary(CompareBy::Name).en,
            "Left only 1, right only 1, different 2"
        );
        assert!(o.to_read.is_empty());
    }

    #[test]
    fn by_time_marks_the_newer_file() {
        let (l, r) = sides();
        let o = compare(&l, &r, CompareBy::Time, false);
        assert_eq!(paths(&o.left), ["/l/b", "/l/only_l", "/l/sub", "/l/x"]);
        assert_eq!(paths(&o.right), ["/r/a", "/r/only_r", "/r/sub", "/r/x"]);
        assert_eq!(o.newer, 2);
        let s = o.summary(CompareBy::Time);
        assert_eq!(s.en, "Left only 1, right only 1, newer 2, different 2");
        assert_eq!(s.ja, "左だけ 1、右だけ 1、新しい方 2、違う 2");
    }

    #[test]
    fn an_unknown_time_is_not_newer() {
        let l = [Entry::new(PathBuf::from("/l/a"), None, false)];
        let r = [file("/r", "a", 0, 100, 0)];
        assert!(compare(&l, &r, CompareBy::Time, false).is_same());
    }

    #[test]
    fn by_size_marks_both_files() {
        let (l, r) = sides();
        let o = compare(&l, &r, CompareBy::Size, false);
        assert_eq!(paths(&o.left), ["/l/b", "/l/only_l", "/l/sub", "/l/x"]);
        assert_eq!(paths(&o.right), ["/r/b", "/r/only_r", "/r/sub", "/r/x"]);
        assert_eq!(o.differ, 3);
        assert_eq!(
            o.summary(CompareBy::Size).en,
            "Left only 1, right only 1, different 3"
        );
    }

    #[test]
    fn by_contents_leaves_files_of_the_same_size_to_read() {
        let (l, r) = sides();
        let o = compare(&l, &r, CompareBy::Contents, false);
        assert_eq!(paths(&o.left), ["/l/b", "/l/only_l", "/l/sub", "/l/x"]);
        assert_eq!(
            o.to_read,
            [
                ("/l/a".into(), "/r/a".into(), 5),
                ("/l/same".into(), "/r/same".into(), 3)
            ]
        );
    }

    #[test]
    fn a_symlink_is_read_whatever_its_size() {
        let link = Metadata {
            kind: FileKind::Symlink,
            len: 40,
            modified: None,
            created: None,
            mode: None,
        };
        let l = [Entry::new(PathBuf::from("/l/a"), Some(link), false)];
        let r = [file("/r", "a", 5, 1, 0)];
        let o = compare(&l, &r, CompareBy::Contents, false);
        assert!(o.left.is_empty());
        assert_eq!(o.to_read.len(), 1);
    }

    #[test]
    fn the_same_folders_have_no_differences() {
        let (l, _) = sides();
        for by in CompareBy::ALL {
            let o = compare(&l, &l, by, false);
            assert!(o.left.is_empty() && o.right.is_empty(), "{by:?}");
            assert_eq!(o.summary(by).en, "No differences");
            assert_eq!(o.summary(by).ja, "違いはない");
        }
        // Empty against empty.
        assert!(compare(&[], &[], CompareBy::Name, false).is_same());
    }

    #[test]
    fn case_is_ignored_only_when_asked() {
        let l = [file("/l", "A.txt", 1, 1, 0)];
        let r = [file("/r", "a.txt", 1, 1, 0)];
        assert!(compare(&l, &r, CompareBy::Name, true).is_same());
        let o = compare(&l, &r, CompareBy::Name, false);
        assert_eq!((o.left_only, o.right_only), (1, 1));
    }

    #[test]
    fn contents_are_read_and_compared() {
        let big = "z".repeat(CHUNK + 10);
        let mut big2 = big.clone();
        big2.replace_range(CHUNK + 5..CHUNK + 6, "y");
        let lfs = MemFs::with(
            &[],
            &[
                ("/l/a", "abc"),
                ("/l/b", "abc"),
                ("/l/big", &big),
                ("/l/e", ""),
            ],
        );
        let rfs = MemFs::with(
            &[],
            &[
                ("/r/a", "abc"),
                ("/r/b", "abd"),
                ("/r/big", &big2),
                ("/r/e", ""),
            ],
        );
        let entries = |fs: &MemFs, dir: &str| fs.read_dir(Path::new(dir)).unwrap();
        let (l, r) = (entries(&lfs, "/l"), entries(&rfs, "/r"));
        let mut o = compare(&l, &r, CompareBy::Contents, false);
        assert_eq!(o.to_read.len(), 4);
        compare_contents(&mut o, &*lfs, &*rfs, &mut Silent).unwrap();
        assert!(o.to_read.is_empty());
        assert_eq!(paths(&o.left), ["/l/b", "/l/big"]);
        assert_eq!(paths(&o.right), ["/r/b", "/r/big"]);
        assert_eq!(
            o.summary(CompareBy::Contents).en,
            "Left only 0, right only 0, different 2"
        );
    }

    /// Records the progress lines and cancels at the `stop_at`-th report.
    struct Recorder {
        seen: Vec<String>,
        stop_at: usize,
    }

    impl Progress for Recorder {
        fn update(&mut self, s: &Status) -> bool {
            self.seen.push(crate::progress::text(s));
            self.seen.len() < self.stop_at
        }
    }

    #[test]
    fn reading_reports_progress_and_can_be_cancelled() {
        let big = "z".repeat(CHUNK * 2);
        let lfs = MemFs::with(&[], &[("/l/1big", &big), ("/l/2small", "s")]);
        let rfs = MemFs::with(&[], &[("/r/1big", &big), ("/r/2small", "s")]);
        let (l, r) = (
            lfs.read_dir(Path::new("/l")).unwrap(),
            rfs.read_dir(Path::new("/r")).unwrap(),
        );
        let mut o = compare(&l, &r, CompareBy::Contents, false);
        let mut rec = Recorder {
            seen: Vec::new(),
            stop_at: usize::MAX,
        };
        compare_contents(&mut o, &*lfs, &*rfs, &mut rec).unwrap();
        assert!(o.is_same());
        assert_eq!(
            rec.seen,
            [
                "Comparing 1/2 1big 0.0/512.0 KiB  Esc: cancel",
                "Comparing 1/2 1big 256.0/512.0 KiB  Esc: cancel",
                "Comparing 1/2 1big 512.0/512.0 KiB  Esc: cancel",
                "Comparing 2/2 2small 0/1 B  Esc: cancel",
                "Comparing 2/2 2small 1/1 B  Esc: cancel",
            ]
        );
        // Cancelled at the second report: the rest is not read.
        let mut o = compare(&l, &r, CompareBy::Contents, false);
        let mut rec = Recorder {
            seen: Vec::new(),
            stop_at: 2,
        };
        let res = compare_contents(&mut o, &*lfs, &*rfs, &mut rec);
        assert!(matches!(res, Err(ContentsError::Cancelled)));
        assert_eq!(rec.seen.len(), 2);
    }

    #[test]
    fn an_unreadable_file_stops_with_its_path() {
        let lfs = MemFs::with(&[], &[("/l/a", "x")]);
        let rfs = MemFs::with(&[], &[("/r/a", "x")]);
        let (l, r) = (
            lfs.read_dir(Path::new("/l")).unwrap(),
            rfs.read_dir(Path::new("/r")).unwrap(),
        );
        let mut o = compare(&l, &r, CompareBy::Contents, false);
        rfs.make_unreadable("/r/a");
        match compare_contents(&mut o, &*lfs, &*rfs, &mut Silent) {
            Err(ContentsError::Failed(e, p)) => {
                assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
                assert_eq!(p, Path::new("/r/a"));
            }
            other => panic!("{other:?}"),
        }
    }
}
