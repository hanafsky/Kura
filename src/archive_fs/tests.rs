use super::*;
use crate::app::App;
use crate::archive::fixtures::{gzip, tar_bytes, ENCRYPTED_FLAG};
use crate::command::Command;
use crate::mode::Mode;
use crate::vfs::LocalFs;
use ratatui_image::picker::Picker;
use std::fs;
use std::io::Write;
use std::sync::atomic::AtomicU64;

/// A zip member for [`zip`]: name, method (0 stored, 8 deflate, 12
/// bzip2, or another number written as is), data, flags; the stated size
/// and CRC are the data's unless `lie` gives others.
struct Z<'a> {
    name: &'a [u8],
    method: u16,
    data: &'a [u8],
    flags: u16,
    /// Stated (size, crc) instead of the real ones.
    lie: Option<(u32, u32)>,
    /// Unix mode (`external attributes >> 16`), for a link `0o120777`.
    mode: Option<u32>,
}

fn z<'a>(name: &'a str, method: u16, data: &'a [u8]) -> Z<'a> {
    Z {
        name: name.as_bytes(),
        method,
        data,
        flags: 0,
        lie: None,
        mode: None,
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = flate2::Crc::new();
    crc.update(data);
    crc.sum()
}

fn compress(method: u16, data: &[u8]) -> Vec<u8> {
    match method {
        8 => {
            let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            e.write_all(data).unwrap();
            e.finish().unwrap()
        }
        12 => crate::archive::fixtures::bzip(data),
        _ => data.to_vec(),
    }
}

/// A zip built by hand, so that sizes, CRCs, flags and names can be
/// anything; made on Unix (version made by 3) so that modes are read.
fn zip(members: &[Z]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let le16 = |v: &mut Vec<u8>, x: u16| v.extend_from_slice(&x.to_le_bytes());
    let le32 = |v: &mut Vec<u8>, x: u32| v.extend_from_slice(&x.to_le_bytes());
    for m in members {
        let offset = out.len() as u32;
        let packed = compress(m.method, m.data);
        let (size, crc) = m.lie.unwrap_or((m.data.len() as u32, crc32(m.data)));
        // A local header with an extra field the table of contents does
        // not have: the data is found from the local header.
        let extra = [0xfe, 0xca, 2, 0, 1, 2];
        le32(&mut out, 0x0403_4b50);
        le16(&mut out, 20);
        le16(&mut out, m.flags);
        le16(&mut out, m.method);
        le16(&mut out, 0);
        le16(&mut out, (44 << 9) | (5 << 5) | 1);
        le32(&mut out, crc);
        le32(&mut out, packed.len() as u32);
        le32(&mut out, size);
        le16(&mut out, m.name.len() as u16);
        le16(&mut out, extra.len() as u16);
        out.extend_from_slice(m.name);
        out.extend_from_slice(&extra);
        out.extend_from_slice(&packed);

        le32(&mut central, 0x0201_4b50);
        le16(&mut central, (3 << 8) | 0x14);
        le16(&mut central, 20);
        le16(&mut central, m.flags);
        le16(&mut central, m.method);
        le16(&mut central, 0);
        le16(&mut central, (44 << 9) | (5 << 5) | 1);
        le32(&mut central, crc);
        le32(&mut central, packed.len() as u32);
        le32(&mut central, size);
        le16(&mut central, m.name.len() as u16);
        le16(&mut central, 0);
        le16(&mut central, 0);
        le16(&mut central, 0);
        le16(&mut central, 0);
        let dir = m.name.ends_with(b"/");
        let mode = m.mode.unwrap_or(if dir { 0o040_755 } else { 0o100_644 });
        le32(&mut central, (mode << 16) | if dir { 0x10 } else { 0 });
        le32(&mut central, offset);
        central.extend_from_slice(m.name);
    }
    let at = out.len() as u32;
    out.extend_from_slice(&central);
    le32(&mut out, 0x0605_4b50);
    le32(&mut out, 0);
    le16(&mut out, members.len() as u16);
    le16(&mut out, members.len() as u16);
    le32(&mut out, central.len() as u32);
    le32(&mut out, at);
    le16(&mut out, 0);
    out
}

fn never() -> bool {
    false
}

/// `bytes` written to `dir/name`, entered as an [`ArchiveFs`].
fn archive_at(dir: &Path, name: &str, bytes: &[u8]) -> (PathBuf, ArchiveFs) {
    let path = dir.join(name);
    fs::write(&path, bytes).unwrap();
    let base: Arc<dyn Fs> = Arc::new(LocalFs);
    let kind = archive::kind(&path).unwrap();
    let tree = read_tree(&base, &path, kind, None, &never)
        .unwrap()
        .unwrap();
    let afs = ArchiveFs::new(base, path.clone(), Arc::new(tree));
    (path, afs)
}

fn read_all(fs: &dyn Fs, path: &Path) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    fs.open_read(path)?.read_to_end(&mut out)?;
    Ok(out)
}

fn names(entries: &[Entry]) -> Vec<String> {
    let mut v: Vec<String> = entries
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn hostile_names_become_plain_parts_that_stay_inside() {
    let cases: &[(&str, &[&str])] = &[
        ("../evil", &["!..", "evil"]),
        ("a/../../b", &["a", "!..", "!..", "b"]),
        ("/etc/passwd", &["!root", "etc", "passwd"]),
        ("C:\\Windows\\x", &["!C\u{ff1a}", "Windows", "x"]),
        ("C:x", &["!C\u{ff1a}x"]),
        // An alternate stream on Windows, `..` there.
        ("a/b:c", &["a", "!b\u{ff1a}c"]),
        (".. /x", &["!.. ", "x"]),
        ("...", &["!..."]),
        // A name of its own starting with `!` is not taken for a changed one.
        ("!../e", &["!!..", "e"]),
        ("!root/x", &["!!root", "x"]),
        ("!a:b", &["!!a\u{ff1a}b"]),
        ("\\\\server\\share", &["!root", "server", "share"]),
        ("a\\..\\b", &["a", "!..", "b"]),
        ("./a/./b//c/", &["a", "b", "c"]),
        ("..", &["!.."]),
        ("x\u{1b}[31my", &["x?[31my"]),
        ("a\u{202e}txt.exe", &["a?txt.exe"]),
        ("nul\0byte", &["nul?byte"]),
        ("", &[]),
        (".", &[]),
        ("/", &["!root"]),
    ];
    let dst = Path::new("/tmp/kura-dst");
    for (name, want) in cases {
        let parts = safe_parts(name);
        assert_eq!(&parts, want, "{name:?}");
        assert!(parts.iter().all(|p| is_safe_part(p)), "{name:?}");
        let rel: PathBuf = parts.iter().collect();
        let to = unpacked_into(dst, &rel).expect("inside");
        assert!(to.starts_with(dst) && to != dst || parts.is_empty());
    }
    for bad in [
        "", ".", "..", "...", ".. ", " ", "a:b", "a/b", "a\\b", "a\0b",
    ] {
        assert!(!is_safe_part(bad), "{bad:?}");
    }
    // The check itself refuses what would leave.
    assert_eq!(unpacked_into(dst, Path::new("../x")), None);
    assert_eq!(unpacked_into(dst, Path::new("/etc")), None);
    assert_eq!(unpacked_into(dst, Path::new("a/../../x")), None);
}

#[test]
fn the_tree_keeps_the_later_of_two_names_and_folders_win() {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = zip(&[
        z("dup.txt", 0, b"first"),
        z("dup.txt", 0, b"second"),
        // A file, then a folder of the same name (implied by a member in it).
        z("both", 0, b"a file"),
        z("both/inner.txt", 0, b"in"),
        // A folder, then a file of the same name: the folder stays.
        z("dir/", 0, b""),
        z("dir", 0, b"not me"),
        // Only implied.
        z("deep/er/est.txt", 0, b"x"),
    ]);
    let (root, afs) = archive_at(tmp.path(), "t.zip", &bytes);
    assert_eq!(
        names(&afs.read_dir(&root).unwrap()),
        ["both", "deep", "dir", "dup.txt"]
    );
    assert_eq!(read_all(&afs, &root.join("dup.txt")).unwrap(), b"second");
    assert!(afs.is_dir(&root.join("both")));
    assert_eq!(read_all(&afs, &root.join("both/inner.txt")).unwrap(), b"in");
    assert!(afs.is_dir(&root.join("dir")));
    assert!(afs.is_dir(&root.join("deep/er")));
    // The zip crate keeps one of two same names (the later) itself.
    assert_eq!(afs.tree().left_out, 2);
    assert!(afs.tree().note().is_some());
    // A tar keeps both: the later one is shown.
    let tar = tar_bytes(&[
        (b"dup", tar::EntryType::Regular, b"old", None),
        (b"dup", tar::EntryType::Regular, b"new", None),
    ]);
    let (root, afs) = archive_at(tmp.path(), "t.tar", &tar);
    assert_eq!(names(&afs.read_dir(&root).unwrap()), ["dup"]);
    assert_eq!(read_all(&afs, &root.join("dup")).unwrap(), b"new");
    assert_eq!(afs.tree().left_out, 1);
}

#[test]
fn zip_members_are_read_stored_deflated_and_bzip2() {
    let tmp = tempfile::tempdir().unwrap();
    let text = b"hello hello hello hello archive\n".repeat(100);
    let bytes = zip(&[
        z("s.txt", 0, &text),
        z("d.txt", 8, &text),
        z("b.txt", 12, &text),
        z("sub/", 0, b""),
        z("sub/e.txt", 8, b""),
    ]);
    let (root, afs) = archive_at(tmp.path(), "a.zip", &bytes);
    for name in ["s.txt", "d.txt", "b.txt"] {
        assert_eq!(read_all(&afs, &root.join(name)).unwrap(), text, "{name}");
        let m = afs.metadata(&root.join(name)).unwrap();
        assert_eq!((m.kind, m.len), (FileKind::File, text.len() as u64));
        assert_eq!(m.mode, Some(0o644));
    }
    assert_eq!(read_all(&afs, &root.join("sub/e.txt")).unwrap(), b"");
    // Reading in steps (the pane preview) gives the same.
    let mut part = vec![0; 10];
    let mut r = afs.open_read_by(&root.join("d.txt"), 16).unwrap();
    r.read_exact(&mut part).unwrap();
    assert_eq!(&part, &text[..10]);
    let missing = afs.open_read(&root.join("nope")).err().unwrap();
    assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    assert!(afs.open_read(&root.join("sub")).is_err());
}

#[test]
fn a_zip_bomb_stops_one_byte_past_its_stated_size() {
    let tmp = tempfile::tempdir().unwrap();
    let big = vec![0u8; 1 << 20];
    let small = b"short".to_vec();
    let bytes = zip(&[
        // Says 1 KiB, unpacks to 1 MiB.
        Z {
            lie: Some((1024, crc32(&big[..1024]))),
            ..z("bomb", 8, &big)
        },
        // Says more than it holds.
        Z {
            lie: Some((100, crc32(&small))),
            ..z("short", 8, &small)
        },
        // A wrong checksum.
        Z {
            lie: Some((small.len() as u32, 12345)),
            ..z("bad", 0, &small)
        },
        Z {
            flags: ENCRYPTED_FLAG,
            ..z("secret", 0, b"xxxx")
        },
        z("lzma", 14, b"whatever"),
    ]);
    let (root, afs) = archive_at(tmp.path(), "b.zip", &bytes);
    let why = |name: &str| read_all(&afs, &root.join(name)).unwrap_err().to_string();
    assert_eq!(why("bomb"), LARGER.en);
    assert_eq!(why("short"), SHORTER.en);
    assert_eq!(why("bad"), DAMAGED.en);
    assert_eq!(why("secret"), ENCRYPTED.en);
    assert_eq!(why("lzma"), UNSUPPORTED.en);
    // Never more than stated reaches the reader.
    let mut r = afs.open_read(&root.join("bomb")).unwrap();
    let mut got = Vec::new();
    assert!(r.read_to_end(&mut got).is_err());
    assert!(got.len() <= 1024);
    // Said in the language of the screen.
    assert!(localized(LARGER.en).is_some());
}

#[test]
fn writing_inside_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, afs) = archive_at(tmp.path(), "w.zip", &zip(&[z("f", 0, b"x")]));
    let f = root.join("f");
    let refused: Vec<io::Error> = vec![
        afs.create_dir(&root.join("new")).unwrap_err(),
        afs.remove_file(&f).unwrap_err(),
        afs.remove_dir(&root).unwrap_err(),
        afs.remove_dir_all(&root).unwrap_err(),
        afs.rename(&f, &root.join("g")).unwrap_err(),
        afs.open_write(&f).err().unwrap(),
        afs.create_write(&root.join("g")).err().unwrap(),
        afs.symlink(&f, &root.join("l")).unwrap_err(),
        afs.set_mode(&f, 0o600).unwrap_err(),
        afs.copy_file(&f, &root.join("g")).unwrap_err(),
    ];
    assert!(refused.iter().all(is_read_only));
    assert!(!fs::read(tmp.path().join("w.zip")).unwrap().is_empty());
    assert!(afs.free_space(&root).unwrap().is_none());
}

#[test]
fn links_are_listed_but_not_followed_and_devices_left_out() {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = tar_bytes(&[
        (b"f.txt", tar::EntryType::Regular, b"data", None),
        (b"sym", tar::EntryType::Symlink, b"", Some("/etc/passwd")),
        (b"hard", tar::EntryType::Link, b"", Some("f.txt")),
        (b"fifo", tar::EntryType::Fifo, b"", None),
    ]);
    let (root, afs) = archive_at(tmp.path(), "l.tar", &bytes);
    assert_eq!(
        names(&afs.read_dir(&root).unwrap()),
        ["f.txt", "hard", "sym"]
    );
    // A copy walking the folder does not see the links.
    let walked: Vec<Entry> = afs
        .read_dir_all(&root)
        .unwrap()
        .into_iter()
        .map(Result::unwrap)
        .collect();
    assert_eq!(names(&walked), ["f.txt"]);
    let sym = root.join("sym");
    assert_eq!(afs.symlink_metadata(&sym).unwrap().kind, FileKind::Symlink);
    assert!(!afs.is_dir(&sym));
    assert_eq!(
        read_all(&afs, &sym).unwrap_err().to_string(),
        LINK_NOT_FOLLOWED.en
    );
    assert_eq!(
        afs.read_link(&sym).unwrap_err().to_string(),
        LINK_NOT_FOLLOWED.en
    );
    assert_eq!(read_all(&afs, &root.join("f.txt")).unwrap(), b"data");
    assert_eq!(afs.tree().left_out, 1);
}

/// [`LocalFs`] counting how often the archive is opened.
#[derive(Default)]
struct Opens(AtomicU64);

impl Fs for Opens {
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
        self.0.fetch_add(1, Ordering::SeqCst);
        LocalFs.open_read(p)
    }
    fn open_read_at(&self, p: &Path, at: u64, step: usize) -> io::Result<Box<dyn Read + Send>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        LocalFs.open_read_at(p, at, step)
    }
    fn open_write(&self, p: &Path) -> io::Result<Box<dyn io::Write + Send>> {
        LocalFs.open_write(p)
    }
}

#[test]
fn a_compressed_tar_is_read_on_from_where_the_last_read_stopped() {
    let tmp = tempfile::tempdir().unwrap();
    let tar = tar_bytes(&[
        (b"d/", tar::EntryType::Directory, b"", None),
        (b"d/1.txt", tar::EntryType::Regular, b"one", None),
        (b"d/2.txt", tar::EntryType::Regular, b"two", None),
        (b"d/3.txt", tar::EntryType::Regular, b"three", None),
    ]);
    let path = tmp.path().join("c.tar.gz");
    fs::write(&path, gzip(&tar)).unwrap();
    let opens = Arc::new(Opens::default());
    let base: Arc<dyn Fs> = Arc::<Opens>::clone(&opens);
    let tree = read_tree(&base, &path, Kind::TarGz, None, &never)
        .unwrap()
        .unwrap();
    let afs = ArchiveFs::new(base, path.clone(), Arc::new(tree));
    let before = opens.0.load(Ordering::SeqCst);
    // In the order of the archive (as a copy of the folder reads them):
    // decompressed once.
    let walked: Vec<PathBuf> = afs
        .read_dir_all(&path.join("d"))
        .unwrap()
        .into_iter()
        .map(|e| e.unwrap().path().to_path_buf())
        .collect();
    let read: Vec<Vec<u8>> = walked.iter().map(|p| read_all(&afs, p).unwrap()).collect();
    assert_eq!(read, [b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]);
    assert_eq!(opens.0.load(Ordering::SeqCst) - before, 1);
    // Back to an earlier member: from the start again.
    assert_eq!(read_all(&afs, &path.join("d/1.txt")).unwrap(), b"one");
    assert_eq!(opens.0.load(Ordering::SeqCst) - before, 2);
    // A plain tar is read where each member is.
    let (root, plain) = archive_at(tmp.path(), "p.tar", &tar);
    assert_eq!(read_all(&plain, &root.join("d/2.txt")).unwrap(), b"two");
}

fn app_in(dir: &Path) -> App {
    App::with_dir(Picker::halfblocks(), dir.to_path_buf()).unwrap()
}

fn select(app: &mut App, name: &str) {
    let pane = app.current_pane_mut();
    pane.selected = pane
        .items
        .iter()
        .position(|e| e.file_name() == name)
        .unwrap_or_else(|| panic!("{name} not listed"));
}

fn listed(app: &App) -> Vec<String> {
    names(&app.current_pane().items)
}

fn message(app: &App) -> String {
    app.message
        .as_ref()
        .map(|m| m.en.clone())
        .unwrap_or_default()
}

/// A folder with `a.zip` (`docs/readme.txt`, `docs/img/`, `top.txt`)
/// and an empty folder `out`.
fn world() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = zip(&[
        z("docs/", 0, b""),
        z("docs/readme.txt", 8, b"read me\n"),
        z("docs/img/", 0, b""),
        z("docs/img/x.txt", 0, b"x"),
        z("top.txt", 0, b"top\n"),
        z("inner.zip", 0, &zip(&[z("n", 0, b"n")])),
    ]);
    fs::write(tmp.path().join("a.zip"), bytes).unwrap();
    fs::create_dir(tmp.path().join("out")).unwrap();
    tmp
}

#[test]
fn enter_goes_in_and_leaving_the_top_puts_the_cursor_on_the_archive() {
    let tmp = world();
    let mut app = app_in(tmp.path());
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    let root = tmp.path().join("a.zip");
    assert_eq!(app.current_pane().current_dir(), root);
    assert!(app.current_pane().location.archive().is_some());
    assert_eq!(listed(&app), ["docs", "inner.zip", "top.txt"]);
    // The title shows the path through the archive.
    let shown = app.current_pane().location.display(&[]);
    assert!(shown.ends_with("a.zip"), "{shown}");
    select(&mut app, "docs");
    let _ = app.apply(Command::Open);
    assert_eq!(listed(&app), ["img", "readme.txt"]);
    assert_eq!(
        app.current_pane().location.display(&[]),
        root.join("docs").display().to_string()
    );
    // `h` in the left pane: up, then out.
    let _ = app.apply(Command::MoveLeft);
    assert_eq!(app.current_pane().current_dir(), root);
    let _ = app.apply(Command::MoveLeft);
    let pane = app.current_pane();
    assert_eq!(pane.location, Location::Local(tmp.path().to_path_buf()));
    assert!(pane.fs.archive_base().is_none());
    assert_eq!(
        pane.items[pane.selected].file_name().to_string_lossy(),
        "a.zip"
    );
    // Not kept in the folder history.
    assert!(pane.history.entries().iter().all(|l| l.archive().is_none()));
}

#[test]
fn an_archive_in_an_archive_is_not_entered() {
    let tmp = world();
    let mut app = app_in(tmp.path());
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    select(&mut app, "inner.zip");
    let _ = app.apply(Command::Open);
    assert_eq!(message(&app), NESTED.en);
    assert_eq!(app.current_pane().current_dir(), tmp.path().join("a.zip"));
}

#[test]
fn the_pane_preview_reads_a_file_inside() {
    let tmp = world();
    let mut app = app_in(tmp.path());
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    let _ = app.apply(Command::ToggleTextPreview);
    select(&mut app, "top.txt");
    app.sync_text_preview();
    let preview = app.text.preview.as_ref().unwrap();
    match &preview.content {
        crate::text_view::PreviewContent::Text(doc) => assert_eq!(doc.lines[0].to_string(), "top"),
        crate::text_view::PreviewContent::Message(m) => panic!("not text: {m}"),
    }
}

#[test]
fn copying_out_unpacks_a_folder_into_the_other_pane() {
    let tmp = world();
    let mut app = app_in(tmp.path());
    app.right.change_dir(tmp.path().join("out")).unwrap();
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    select(&mut app, "docs");
    let _ = app.apply(Command::CopyToOther);
    let out = tmp.path().join("out");
    assert_eq!(fs::read(out.join("docs/readme.txt")).unwrap(), b"read me\n");
    assert_eq!(fs::read(out.join("docs/img/x.txt")).unwrap(), b"x");
    // The archive is as it was.
    assert!(tmp.path().join("a.zip").is_file());
    // `u` takes the copy back.
    let _ = app.apply(Command::Undo);
    let _ = app.apply(Command::ConfirmUndo);
    assert!(!out.join("docs").exists(), "{}", message(&app));
    let _ = app.apply(Command::CopyToOther);
    assert!(out.join("docs/readme.txt").is_file());
    // Moving out, and anything into the archive, is refused.
    select(&mut app, "top.txt");
    let _ = app.apply(Command::MoveToOther);
    assert_eq!(message(&app), READ_ONLY.en);
    assert!(!out.join("top.txt").exists());
    app.switch_pane();
    select(&mut app, "docs");
    let _ = app.apply(Command::CopyToOther);
    assert_eq!(message(&app), READ_ONLY.en);
}

#[test]
fn changing_anything_inside_is_refused_before_asking() {
    let tmp = world();
    let mut app = app_in(tmp.path());
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    select(&mut app, "top.txt");
    for cmd in [
        Command::Delete(crate::delete_confirm::DeleteKind::Normal),
        Command::Delete(crate::delete_confirm::DeleteKind::Permanent),
        Command::RenameStart,
        Command::BulkRename,
        Command::MakeDirStart,
        Command::Paste,
    ] {
        app.message = None;
        let _ = app.apply(cmd.clone());
        assert!(matches!(app.mode, Mode::Filer), "{cmd:?}");
        assert_eq!(message(&app), READ_ONLY.en, "{cmd:?}");
    }
    for cmd in [
        Command::OpenExternal,
        Command::OpenEditor,
        Command::PlayVideo,
        Command::CopyAtPaths,
        Command::CopyFiles,
        Command::Find,
        Command::CommandMenu,
    ] {
        app.message = None;
        let _ = app.apply(cmd.clone());
        assert!(matches!(app.mode, Mode::Filer), "{cmd:?}");
        assert_eq!(message(&app), NOT_INSIDE.en, "{cmd:?}");
    }
    // Nothing was handed to a clipboard tool.
    assert!(!app.background.clip_files.running);
    assert!(tmp.path().join("a.zip").is_file());
}

#[test]
fn a_zip_slip_archive_copied_out_stays_in_the_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = zip(&[
        z("../escaped.txt", 0, b"1"),
        z("/abs.txt", 0, b"2"),
        z("..\\..\\win.txt", 0, b"3"),
        z("C:\\drive.txt", 0, b"4"),
        z("ok/../../up.txt", 0, b"5"),
        Z {
            mode: Some(0o120_777),
            ..z("link", 0, b"/etc/passwd")
        },
    ]);
    let work = tmp.path().join("work");
    fs::create_dir_all(work.join("out")).unwrap();
    fs::write(work.join("slip.zip"), bytes).unwrap();
    let mut app = app_in(&work);
    app.right.change_dir(work.join("out")).unwrap();
    select(&mut app, "slip.zip");
    let _ = app.apply(Command::Open);
    assert_eq!(listed(&app), ["!..", "!C\u{ff1a}", "!root", "link", "ok"]);
    // Everything at the top, the link too (it fails alone).
    let pane = app.current_pane_mut();
    for i in 0..pane.items.len() {
        pane.mark_index(i);
    }
    let _ = app.apply(Command::CopyToOther);
    let out = work.join("out");
    let mut found = Vec::new();
    let mut todo = vec![tmp.path().to_path_buf()];
    while let Some(dir) = todo.pop() {
        for e in fs::read_dir(&dir).unwrap() {
            let e = e.unwrap();
            let t = e.file_type().unwrap();
            assert!(!t.is_symlink(), "a link was made: {:?}", e.path());
            if t.is_dir() {
                todo.push(e.path());
            } else if e.path().extension().is_some_and(|x| x == "txt") {
                found.push(e.path());
            }
        }
    }
    found.sort();
    assert_eq!(found.len(), 5, "{found:?}");
    assert!(found.iter().all(|p| p.starts_with(&out)), "{found:?}");
    assert!(out.join("!../escaped.txt").is_file());
    assert!(out.join("!root/abs.txt").is_file());
    assert!(out.join("!../!../win.txt").is_file());
    assert!(out.join("!C\u{ff1a}/drive.txt").is_file());
    assert!(out.join("ok/!../!../up.txt").is_file());
    assert!(!out.join("link").exists());
    assert!(
        message(&app).contains(LINK_NOT_FOLLOWED.en),
        "{}",
        message(&app)
    );
}

#[test]
fn a_changed_archive_is_read_again() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("c.zip");
    fs::write(&path, zip(&[z("one", 0, b"1")])).unwrap();
    let mut app = app_in(tmp.path());
    select(&mut app, "c.zip");
    let _ = app.apply(Command::Open);
    assert_eq!(listed(&app), ["one"]);
    let _ = app.apply(Command::MoveLeft);
    fs::write(&path, zip(&[z("one", 0, b"1"), z("two", 0, b"22")])).unwrap();
    app.current_pane_mut().refresh().unwrap();
    select(&mut app, "c.zip");
    let _ = app.apply(Command::Open);
    assert_eq!(listed(&app), ["one", "two"]);
}

/// A tar has no checksum: a member opened after the archive changed would
/// read other bytes, so it is refused.
#[test]
fn a_member_of_an_archive_changed_since_it_was_read_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("a.tar");
    let tar = |data: &[u8]| tar_bytes(&[(b"f", tar::EntryType::Regular, data, None)]);
    fs::write(&path, tar(b"old")).unwrap();
    let mut app = app_in(tmp.path());
    select(&mut app, "a.tar");
    let _ = app.apply(Command::Open);
    let inside = path.join("f");
    assert_eq!(read_all(&*app.left.fs, &inside).unwrap(), b"old");
    // Same size, another time.
    fs::write(&path, tar(b"new")).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(later)
        .unwrap();
    let e = read_all(&*app.left.fs, &inside).unwrap_err();
    assert_eq!(e.to_string(), CHANGED.en);
    // Entered again: read anew.
    let _ = app.apply(Command::MoveLeft);
    app.current_pane_mut().refresh().unwrap();
    select(&mut app, "a.tar");
    let _ = app.apply(Command::Open);
    assert_eq!(read_all(&*app.left.fs, &inside).unwrap(), b"new");
}

/// [`LocalFs`] whose archive reads wait until `gate` is opened.
struct Slow {
    gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

impl Slow {
    fn wait(&self) {
        let (lock, cv) = &*self.gate;
        let mut open = lock.lock().unwrap();
        while !*open {
            open = cv.wait(open).unwrap();
        }
    }
}

impl Fs for Slow {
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
        self.wait();
        LocalFs.open_read(p)
    }
    fn open_read_at(&self, p: &Path, at: u64, step: usize) -> io::Result<Box<dyn Read + Send>> {
        self.wait();
        LocalFs.open_read_at(p, at, step)
    }
    fn open_write(&self, p: &Path) -> io::Result<Box<dyn io::Write + Send>> {
        LocalFs.open_write(p)
    }
}

fn slow_app(dir: &Path) -> (App, Arc<(Mutex<bool>, std::sync::Condvar)>) {
    let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
    let fs: Arc<dyn Fs> = Arc::new(Slow {
        gate: Arc::clone(&gate),
    });
    let mut app = app_in(dir);
    app.left = crate::app::Pane::with_fs(fs, Location::Local(dir.to_path_buf())).unwrap();
    app.background.archives.threaded = true;
    (app, gate)
}

fn open_gate(gate: &(Mutex<bool>, std::sync::Condvar)) {
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
}

#[test]
fn a_slow_archive_is_read_off_the_event_loop() {
    let tmp = world();
    let (mut app, gate) = slow_app(tmp.path());
    select(&mut app, "a.zip");
    let started = std::time::Instant::now();
    let _ = app.apply(Command::Open);
    // Back at once, still in the folder, saying it reads.
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(app.current_pane().current_dir(), tmp.path());
    assert!(app.background.archives.active());
    assert!(app.background.archives.line().unwrap().contains("a.zip"));
    assert!(!app.poll_archive());
    // The cursor can still move meanwhile.
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::MoveUp(1));
    open_gate(&gate);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.background.archives.active() && std::time::Instant::now() < deadline {
        app.poll_archive();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(app.current_pane().current_dir(), tmp.path().join("a.zip"));
    assert_eq!(listed(&app), ["docs", "inner.zip", "top.txt"]);
}

#[test]
fn an_archive_entered_in_the_background_is_whose_asked_for_it() {
    use crate::app::AgentCursor;
    // The user's `Enter`, then one carried out for an AI.
    for agent in [None, Some("do open")] {
        let tmp = world();
        let (mut app, gate) = slow_app(tmp.path());
        select(&mut app, "a.zip");
        // An AI's request left the cursor there before.
        app.left.agent_cursor = Some(AgentCursor::fresh("cd"));
        app.guard.agent_op = agent.map(str::to_string);
        let _ = app.apply(Command::Open);
        app.guard.agent_op = None;
        assert!(app.background.archives.active());
        open_gate(&gate);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.background.archives.active() && std::time::Instant::now() < deadline {
            app.poll_archive();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(app.current_pane().current_dir(), tmp.path().join("a.zip"));
        // Where the user wanted the pane, or where the AI's request left
        // it (to be looked at).
        assert_eq!(app.left.agent_cursor, agent.map(AgentCursor::fresh));
    }
}

#[test]
fn a_dialog_opened_while_reading_is_not_left() {
    let tmp = world();
    let (mut app, gate) = slow_app(tmp.path());
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    assert!(app.background.archives.active());
    let _ = app.apply(Command::MakeDirStart);
    assert!(matches!(app.mode, Mode::MakeDir { .. }));
    open_gate(&gate);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while app.background.archives.active() && std::time::Instant::now() < deadline {
        app.poll_archive();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Still typing the name, in the folder.
    assert!(matches!(app.mode, Mode::MakeDir { .. }));
    assert_eq!(app.current_pane().current_dir(), tmp.path());
    assert!(
        message(&app).contains("Enter goes into it"),
        "{}",
        message(&app)
    );
    // Kept: `Enter` later goes in at once.
    let _ = app.apply(Command::Back);
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    assert!(!app.background.archives.active());
    assert_eq!(app.current_pane().current_dir(), tmp.path().join("a.zip"));
}

#[test]
fn esc_stops_reading_an_archive() {
    let tmp = world();
    let (mut app, gate) = slow_app(tmp.path());
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    assert!(app.background.archives.active());
    let _ = app.apply(Command::CancelTask);
    assert!(!app.background.archives.active());
    assert_eq!(message(&app), STOPPED.en);
    open_gate(&gate);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(!app.poll_archive());
    assert_eq!(app.current_pane().current_dir(), tmp.path());
}

#[test]
fn a_copy_that_would_not_fit_is_not_started() {
    struct Tiny;
    impl Fs for Tiny {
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
            LocalFs.open_read(p)
        }
        fn open_write(&self, p: &Path) -> io::Result<Box<dyn io::Write + Send>> {
            LocalFs.open_write(p)
        }
        fn free_space(&self, _: &Path) -> io::Result<Option<u64>> {
            Ok(Some(3))
        }
    }
    let tmp = world();
    let mut app = app_in(tmp.path());
    let out = tmp.path().join("out");
    app.right = crate::app::Pane::with_fs(Arc::new(Tiny), Location::Local(out.clone())).unwrap();
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    select(&mut app, "docs");
    let _ = app.apply(Command::CopyToOther);
    assert!(message(&app).contains(NO_SPACE.en), "{}", message(&app));
    assert!(fs::read_dir(&out).unwrap().next().is_none());
}

#[test]
fn locations_inside_an_archive() {
    let outer = Location::Local("/w/a.zip".into());
    let inside = Location::Archive {
        outer: Box::new(outer.clone()),
        path: "/w/a.zip/d".into(),
    };
    assert_eq!(inside.local_path(), None);
    assert_eq!(inside.host(), None);
    assert_eq!(inside.outside(), &outer);
    assert!(!inside.same_fs(&Location::Local("/w".into())));
    assert!(inside.same_fs(&inside.with_path("/w/a.zip".into())));
    assert_eq!(inside.with_path("/w".into()), Location::Local("/w".into()));
    let remote = Location::Archive {
        outer: Box::new(Location::Remote {
            host: "h".into(),
            path: "/r/a.tar".into(),
        }),
        path: "/r/a.tar/x".into(),
    };
    assert_eq!(remote.host(), Some("h"));
    assert_eq!(remote.display(&[]), "h:/r/a.tar/x");
    assert!(!remote.same_fs(&Location::Remote {
        host: "h".into(),
        path: "/r".into()
    }));
    assert_eq!(crate::bookmarks::format_line(&inside, &[]), None);
}

#[test]
fn folder_totals_inside_add_up_the_stated_sizes() {
    let tmp = world();
    let mut app = app_in(tmp.path());
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    select(&mut app, "docs");
    let _ = app.apply(Command::CountSizes);
    let pane = app.current_pane();
    let docs = &pane.items[pane.selected];
    let total = app.dir_size(pane, docs).expect("added up");
    // `read me\n` and `x`, read from the table of contents only.
    assert_eq!((total.bytes, total.files, total.dirs), (9, 2, 1));
    // No free space is told inside.
    assert_eq!(pane.fs.free_space(pane.current_dir()).unwrap(), None);
}

#[test]
fn files_inside_are_viewed_and_media_read_out_of_the_archive() {
    let tmp = world();
    let mut app = app_in(tmp.path());
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    // Images, videos and documents are fetched out of it like from a host.
    match crate::app::media_origin(app.current_pane()) {
        crate::preview::Origin::Remote { host, fs } => {
            assert!(host.starts_with("archive:"), "{host}");
            assert!(fs.archive_base().is_some());
        }
        crate::preview::Origin::Local => panic!("read from the disk"),
    }
    select(&mut app, "top.txt");
    let _ = app.apply(Command::Open);
    let Mode::Viewer { doc, .. } = &app.mode else {
        panic!("the viewer expected: {}", message(&app));
    };
    assert_eq!(doc.lines[0].to_string(), "top");
}

/// Cancels a copy at its `stop_at`-th report.
struct StopAt(usize);

impl crate::progress::Progress for StopAt {
    fn update(&mut self, _: &crate::progress::Status) -> bool {
        self.0 = self.0.saturating_sub(1);
        self.0 > 0
    }
}

#[test]
fn a_copy_out_of_an_archive_can_be_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let big = vec![7u8; 3 << 20];
    let tar = tar_bytes(&[
        (b"d/", tar::EntryType::Directory, b"", None),
        (b"d/big", tar::EntryType::Regular, &big, None),
        (b"d/after", tar::EntryType::Regular, b"after", None),
    ]);
    fs::write(tmp.path().join("c.tar.gz"), gzip(&tar)).unwrap();
    fs::create_dir(tmp.path().join("out")).unwrap();
    let mut app = app_in(tmp.path());
    app.right.change_dir(tmp.path().join("out")).unwrap();
    select(&mut app, "c.tar.gz");
    let _ = app.apply(Command::Open);
    select(&mut app, "d");
    // Stopped in the middle of the big file.
    app.progress = Box::new(StopAt(4));
    let _ = app.apply(Command::CopyToOther);
    assert!(
        message(&app).starts_with("Copy cancelled"),
        "{}",
        message(&app)
    );
    // What was copied in part is removed again.
    let out = tmp.path().join("out");
    assert!(fs::read_dir(&out).unwrap().next().is_none());
    // Copied whole the next time.
    app.progress = Box::new(crate::progress::Silent);
    let _ = app.apply(Command::CopyToOther);
    assert_eq!(fs::read(out.join("d/big")).unwrap(), big);
    assert_eq!(fs::read(out.join("d/after")).unwrap(), b"after");
}

#[test]
fn the_right_pane_leaves_with_l_and_a_yank_inside_is_pasted_outside() {
    let tmp = world();
    let mut app = app_in(tmp.path());
    app.switch_pane();
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    assert!(app.right.location.archive().is_some());
    select(&mut app, "top.txt");
    let _ = app.apply(Command::Yank);
    let _ = app.apply(Command::MoveRight);
    assert_eq!(
        app.right.location,
        Location::Local(tmp.path().to_path_buf())
    );
    assert_eq!(app.right.items[app.right.selected].file_name(), "a.zip");
    select(&mut app, "out");
    let _ = app.apply(Command::Open);
    let _ = app.apply(Command::Paste);
    assert_eq!(fs::read(tmp.path().join("out/top.txt")).unwrap(), b"top\n");
}

/// A red pen copy of an image inside an archive in a folder denied to AI
/// is warned about like the archive (#204).
#[test]
fn a_red_pen_copy_inside_a_denied_archive_warns() {
    let tmp = tempfile::tempdir().unwrap();
    let secret = tmp.path().join("secret");
    let project = tmp.path().join("project");
    fs::create_dir(&secret).unwrap();
    fs::create_dir(&project).unwrap();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 255, 255, 255]))
        .write_to(&mut io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    fs::write(secret.join("s.zip"), zip(&[z("a.png", 0, &png)])).unwrap();
    let mut app = app_in(&secret);
    app.launch_dir = project.clone();
    app.guard.policy = crate::guard::Policy::build(&crate::guard::Sources {
        launch_dir: project.clone(),
        deny: vec![secret.display().to_string()],
        ..Default::default()
    })
    .0;
    select(&mut app, "s.zip");
    let _ = app.apply(Command::Open);
    select(&mut app, "a.png");
    let _ = app.apply(Command::Open);
    app.preview.wait_idle();
    for cmd in [
        Command::Annotate,
        Command::AnnotateConfirm,
        Command::Back,
        Command::AnnotateSave,
    ] {
        let _ = app.apply(cmd);
    }
    assert!(
        message(&app).contains(crate::ade::DENIED_WARNING.en),
        "{}",
        message(&app)
    );
}

/// Reading on to a member deep in a compressed tar stops once its result
/// is no longer wanted, also outside a task (the text loader).
#[test]
fn reading_on_in_a_compressed_tar_stops_when_not_wanted() {
    let tmp = tempfile::tempdir().unwrap();
    let big = vec![0u8; 8 << 20];
    let tar = tar_bytes(&[
        (b"big", tar::EntryType::Regular, &big, None),
        (b"last", tar::EntryType::Regular, b"last", None),
    ]);
    let (root, fs) = archive_at(tmp.path(), "t.tar.gz", &gzip(&tar));
    let checks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = Arc::clone(&checks);
    let _stop = crate::progress::watch_stop(Box::new(move || {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 3
    }));
    let e = read_all(&fs, &root.join("last")).unwrap_err();
    assert_eq!(e.to_string(), STOPPED.en);
    // Stopped after a few chunks, not at the member.
    assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), 4);
}

/// A FIFO named like an archive is not opened: reading it would wait for
/// good (#204).
#[cfg(unix)]
#[test]
fn a_fifo_named_like_an_archive_is_not_entered() {
    let tmp = tempfile::tempdir().unwrap();
    let fifo = tmp.path().join("x.tar");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    let mut app = app_in(tmp.path());
    select(&mut app, "x.tar");
    // On the spot in tests: it would hang here if it were opened.
    let _ = app.apply(Command::Open);
    assert!(!app.background.archives.active());
    assert!(
        message(&app).starts_with("Not a regular file"),
        "{}",
        message(&app)
    );
    assert_eq!(app.left.location, Location::Local(tmp.path().to_path_buf()));
}

/// What a compressed tar keeps open between reads is let go of when no
/// more reads follow (the pane left, a copy ended), and reading still
/// works after.
#[test]
fn the_kept_decompressor_is_let_go_of() {
    let tmp = tempfile::tempdir().unwrap();
    let tar = tar_bytes(&[
        (b"a", tar::EntryType::Regular, b"aa", None),
        (b"b", tar::EntryType::Regular, b"bb", None),
    ]);
    let (root, afs) = archive_at(tmp.path(), "t.tar.xz", &crate::archive::fixtures::xz(&tar));
    assert_eq!(read_all(&afs, &root.join("a")).unwrap(), b"aa");
    assert!(afs.cursor.lock().unwrap().is_some());
    afs.release_readers();
    assert!(afs.cursor.lock().unwrap().is_none());
    assert_eq!(read_all(&afs, &root.join("b")).unwrap(), b"bb");
}

/// A folder copied out with a link in it: the rest is copied, the link is
/// said to be left out.
#[test]
fn links_left_out_of_a_folder_copy_are_told() {
    let tmp = tempfile::tempdir().unwrap();
    let link = Z {
        mode: Some(0o120_777),
        ..z("d/l", 0, b"f")
    };
    let bytes = zip(&[z("d/", 0, b""), z("d/f", 0, b"file"), link]);
    fs::write(tmp.path().join("a.zip"), bytes).unwrap();
    fs::create_dir(tmp.path().join("out")).unwrap();
    let mut app = app_in(tmp.path());
    app.right.change_dir(tmp.path().join("out")).unwrap();
    select(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    select(&mut app, "d");
    let _ = app.apply(Command::CopyToOther);
    let out = tmp.path().join("out/d");
    assert_eq!(fs::read(out.join("f")).unwrap(), b"file");
    assert!(out.join("l").symlink_metadata().is_err());
    assert!(
        message(&app).contains(LINK_NOT_FOLLOWED.en),
        "{}",
        message(&app)
    );
}

#[test]
fn startup_hide_matches_names_inside_as_they_are_in_the_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = zip(&[
        z("a.png", 0, b"png"),
        z("a.png:Zone.Identifier", 0, b"[ZoneTransfer]"),
        z(".DS_Store", 0, b"ds"),
        z("__MACOSX/", 0, b""),
        z("__MACOSX/._a.png", 0, b""),
    ]);
    fs::write(tmp.path().join("w.zip"), bytes).unwrap();
    let mut app = app_in(tmp.path());
    app.left
        .set_hide(crate::app::hide_patterns(&[
            "*:Zone.Identifier",
            "__MACOSX/",
        ]))
        .unwrap();
    select(&mut app, "w.zip");
    let _ = app.apply(Command::Open);
    assert_eq!(listed(&app), [".DS_Store", "a.png"]);
    // `.` once lists them, under the names they are shown with.
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(
        listed(&app),
        // (sorted by `names`)
        [
            "!a.png\u{ff1a}Zone.Identifier",
            ".DS_Store",
            "__MACOSX",
            "a.png"
        ]
    );
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(listed(&app), ["a.png"]);
}
