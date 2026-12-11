use super::*;

#[test]
fn pane_title_shows_active_filters() {
    let tmp = tempfile::tempdir().unwrap();
    let mut pane = Pane::new(tmp.path().to_path_buf()).unwrap();
    let title = |pane: &Pane| {
        let mut term = Terminal::new(TestBackend::new(200, 3)).unwrap();
        term.draw(|f| {
            draw_pane(
                f,
                f.area(),
                pane,
                true,
                SystemTime::now(),
                &[],
                PaneExtras::default(),
            );
        })
        .unwrap();
        let buf = term.backend().buffer();
        (0..200).map(|x| buf[(x, 0)].symbol()).collect::<String>()
    };
    assert!(!title(&pane).contains("[no hidden]"));
    assert!(!title(&pane).contains("[all shown]"));
    // `.` once shows the names of `[startup] hide` too (#214).
    pane.toggle_hidden().unwrap();
    assert!(title(&pane).contains("[all shown]"));
    pane.toggle_hidden().unwrap();
    assert!(title(&pane).contains("[no hidden]"));
    assert!(!title(&pane).contains("[all shown]"));
    // Without names to hide, nothing more is shown.
    pane.set_hide(Vec::new()).unwrap();
    pane.hiding = crate::app::Hiding::Nothing;
    assert!(!title(&pane).contains("[all shown]"));
    pane.set_hide(crate::app::hide_patterns(crate::app::DEFAULT_HIDE))
        .unwrap();
    pane.hiding = crate::app::Hiding::All;
    // The ignore filter is shown only when it is in effect (in a repo).
    pane.hide_ignored = true;
    assert_eq!(
        title(&pane).contains("[no ignored]"),
        pane.ignore_filter_active()
    );
    assert!(!title(&pane).contains("[mask"));
    pane.set_mask(crate::pattern::Pattern::parse("*.rs;*.md"))
        .unwrap();
    assert!(
        title(&pane).contains("[mask: *.rs;*.md]"),
        "{}",
        title(&pane)
    );
}

#[test]
fn pane_title_says_inside_an_archive_and_read_only() {
    use crate::vfs::{Fs, LocalFs, Location};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("a.zip");
    let bytes = crate::archive::fixtures::zip_bytes(&[(b"d/f", 0, b"x")]);
    std::fs::write(&path, bytes).unwrap();
    let base: std::sync::Arc<dyn Fs> = std::sync::Arc::new(LocalFs);
    let never = || false;
    let tree = crate::archive_fs::read_tree(&base, &path, crate::archive::Kind::Zip, None, &never)
        .unwrap()
        .unwrap();
    let fs = crate::archive_fs::ArchiveFs::new(base, path.clone(), std::sync::Arc::new(tree));
    let location = Location::Archive {
        outer: Box::new(Location::Local(path.clone())),
        path: path.join("d"),
    };
    let pane = Pane::with_fs(std::sync::Arc::new(fs), location).unwrap();
    let mut term = Terminal::new(TestBackend::new(200, 3)).unwrap();
    term.draw(|f| {
        draw_pane(
            f,
            f.area(),
            &pane,
            true,
            SystemTime::now(),
            &[],
            PaneExtras::default(),
        );
    })
    .unwrap();
    let buf = term.backend().buffer();
    let title: String = (0..200).map(|x| buf[(x, 0)].symbol()).collect();
    let want = format!(" {} [zip, read-only] ", path.join("d").display());
    assert!(title.contains(&want), "{title}");
}

/// The rows of the pane drawn `w` cells wide, as cell symbols.
fn pane_cells(pane: &Pane, w: u16) -> Vec<Vec<String>> {
    let h = pane.items.len() as u16 + 2;
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| {
        draw_pane(
            f,
            f.area(),
            pane,
            true,
            SystemTime::now(),
            &[],
            PaneExtras::default(),
        );
    })
    .unwrap();
    let buf = term.backend().buffer();
    (1..h - 1)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect()
}

#[test]
fn columns_show_size_and_date_aligned_on_the_right() {
    let (_tmp, pane, t) = columns_pane();
    let this_year = columns::local_time(SystemTime::now()).unwrap().year;
    let date = columns::format_date(columns::local_time(t).unwrap(), this_year);
    let date = format!("{date:>11}");
    let w = 60;
    let rows = pane_cells(&pane, w);
    // Size (5) and date (11) end at the right border, each after a space.
    let size_x = w as usize - 1 - 11 - 1 - 5;
    let tails: Vec<String> = rows.iter().map(|r| tail(r, size_x - 1)).collect();
    assert_eq!(tails[0], format!("     - {date}"));
    assert_eq!(tails[1], format!("  4.2K {date}"));
    // The wide name does not push the columns out of line.
    assert_eq!(tails[2], format!("   13M {date}"));
    assert_eq!(tails[3], "     -           -");
    assert!(text(&rows[2]).contains("日本語のとても長いファイル名.md"));
    // A pane on an ssh host shows the values read with the listing.
    let mut remote = pane;
    remote.location = crate::vfs::Location::Remote {
        host: "h".into(),
        path: "/r".into(),
    };
    assert_eq!(pane_cells(&remote, w)[1..], rows[1..]);
}

#[test]
fn a_folder_added_up_shows_its_total_until_it_changes() {
    let (_tmp, mut pane, t) = columns_pane();
    let sub = pane.items[0].path().to_path_buf();
    let mut sizes = crate::dir_size::Sizes::default();
    let total = crate::dir_size::Total {
        bytes: 5 << 20,
        ..Default::default()
    };
    sizes.keep(
        &pane.location.with_path(sub.clone()),
        crate::dir_size::Sized {
            total,
            stamp: Some(t),
        },
    );
    let w = 60u16;
    let size_x = w as usize - 1 - 11 - 1 - 5;
    let draw = |pane: &Pane, free: Option<u64>| {
        let h = pane.items.len() as u16 + 2;
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let extras = PaneExtras {
            sizes: Some(&sizes),
            free,
            ..PaneExtras::default()
        };
        term.draw(|f| {
            draw_pane(f, f.area(), pane, true, SystemTime::now(), &[], extras);
        })
        .unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect::<Vec<Vec<String>>>()
    };
    let rows = draw(&pane, None);
    assert_eq!(rows[1][size_x - 1..size_x + 5].concat(), "  5.0M");
    // The free space of the disk, in the bottom border.
    let rows = draw(&pane, Some(120 << 30));
    let bottom = rows.last().unwrap().concat();
    assert!(bottom.contains(" 120G free "), "{bottom}");
    // Changed since (another modified time): not shown.
    let later = t + std::time::Duration::from_secs(60);
    let meta = pane.items[0].meta.clone().map(|mut m| {
        m.modified = Some(later);
        m
    });
    pane.items[0] = crate::vfs::Entry::new(sub, meta, true);
    let rows = draw(&pane, None);
    assert_eq!(rows[1][size_x - 1..size_x + 5].concat(), "     -");
}

#[test]
fn columns_are_dropped_date_first_when_the_pane_is_narrow() {
    let (_tmp, mut pane, t) = columns_pane();
    let this_year = columns::local_time(SystemTime::now()).unwrap().year;
    let date = columns::format_date(columns::local_time(t).unwrap(), this_year);
    // Fixed cells: borders 2, `>> ` 3, marker 2.
    let fixed = 7;
    let size_only = (fixed + columns::NAME_MIN + 1 + columns::SIZE_WIDTH) as u16;
    let both = size_only + 1 + columns::DATE_WIDTH as u16;

    let rows = pane_cells(&pane, both);
    assert!(
        tail(&rows[1], 0).ends_with(&format!(" 4.2K  {date}")),
        "{rows:?}"
    );

    let rows = pane_cells(&pane, both - 1);
    assert!(tail(&rows[1], 0).ends_with(" 4.2K"), "{rows:?}");
    let x = both as usize - 1 - 1 - 5 - 1;
    assert_eq!(tail(&rows[2], x), "   13M");
    // The wide name is cut to the name width, with `…`.
    let line = text(&rows[2]);
    assert!(line.contains('…'), "{line}");
    assert!(!line.contains("ファイル名"), "{line}");

    let rows = pane_cells(&pane, size_only - 1);
    assert!(!tail(&rows[1], 0).contains("4.2K"));
    assert!(tail(&rows[1], 0).contains("notes.txt"));

    // The sort order in the top border stays apart from the columns.
    pane.sort = Some(crate::fs_utils::SortBy::Extension);
    pane.reverse = true;
    for w in [size_only - 1, size_only, both] {
        let mut term = Terminal::new(TestBackend::new(w, 6)).unwrap();
        term.draw(|f| {
            draw_pane(
                f,
                f.area(),
                &pane,
                true,
                SystemTime::now(),
                &[],
                PaneExtras::default(),
            );
        })
        .unwrap();
        let buf = term.backend().buffer();
        let row = |y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>();
        let indicator = crate::fs_utils::sort_indicator(pane.sort, true);
        assert!(row(0).contains(&indicator), "{}", row(0));
        assert!(row(1).ends_with('│'), "{}", row(1));
    }
    pane.sort = None;
    pane.reverse = false;

    // Off: just the names, as before.
    pane.show_columns = false;
    let rows = pane_cells(&pane, 80);
    assert!(!rows[1].concat().contains("4.2K"));
}

/// A pane of long names: Japanese, a folder, and names whose
/// graphemes are more than one character (#225).
fn long_names_pane() -> (tempfile::TempDir, Pane, SystemTime) {
    use crate::vfs::{Entry, FileKind, Metadata};
    let (tmp, mut pane, t) = columns_pane();
    let meta = |kind| Metadata {
        kind,
        len: 4300,
        modified: Some(t),
        created: None,
        mode: Some(0o644),
    };
    let dir = tmp.path();
    let file = |name: &str| Entry::new(dir.join(name), Some(meta(FileKind::File)), false);
    pane.items = vec![
        file("2026年度_営業報告書_最終版_修正.xlsx"),
        Entry::new(
            dir.join("a_very_long_folder_name.with_a_dot"),
            Some(meta(FileKind::Dir)),
            true,
        ),
        file(&format!("{}.txt", "e\u{301}".repeat(30))),
        file(&format!("{}.png", "\u{2764}\u{fe0f}".repeat(20))),
        file(&format!(
            "{}.gif",
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}".repeat(20)
        )),
    ];
    (tmp, pane, t)
}

#[test]
fn long_names_keep_the_extension_with_or_without_the_columns() {
    let (_tmp, mut pane, t) = long_names_pane();
    let this_year = columns::local_time(SystemTime::now()).unwrap().year;
    let date = columns::format_date(columns::local_time(t).unwrap(), this_year);
    let date = format!("{date:>11}");
    let w = 50;
    let rows = pane_cells(&pane, w);
    let size_x = w as usize - 1 - 11 - 1 - 5;
    // Every row, whatever its graphemes, keeps the columns in line.
    for (i, row) in rows.iter().enumerate() {
        let want = if i == 1 { "     -" } else { "  4.2K" };
        assert_eq!(tail(row, size_x - 1), format!("{want} {date}"), "{i}");
    }
    let name = text(&rows[0][..size_x - 1]);
    assert!(name.contains('…'), "{name}");
    assert!(name.trim_end().ends_with("修正.xlsx"), "{name}");
    // A folder has no extension: a third of the room for its end,
    // not the whole `.with_a_dot` a file would keep.
    let name = text(&rows[1][..size_x - 1]);
    assert!(name.trim_end().ends_with("…th_a_dot"), "{name}");
    for (i, ext) in [(2, ".txt"), (3, ".png"), (4, ".gif")] {
        let name = rows[i][..size_x - 1].concat();
        assert!(name.trim_end().ends_with(ext), "{name}");
    }

    // Without the columns: the same rule over the whole row, and the
    // row still ends at the border.
    pane.show_columns = false;
    let w = 30;
    let rows = pane_cells(&pane, w);
    let name = text(&rows[0]);
    assert!(name.contains('…'), "{name}");
    assert!(
        name.trim_end_matches(['│', ' ']).ends_with("修正.xlsx"),
        "{name}"
    );
    for (i, ext) in [(2, ".txt"), (3, ".png"), (4, ".gif")] {
        let row = rows[i].concat();
        assert!(row.trim_end_matches(['│', ' ']).ends_with(ext), "{row}");
        assert_eq!(rows[i].last().map(String::as_str), Some("│"), "{row}");
    }
}

#[test]
fn pane_title_shows_the_sort_order_and_direction() {
    let tmp = tempfile::tempdir().unwrap();
    let mut pane = Pane::new(tmp.path().to_path_buf()).unwrap();
    let title = |pane: &Pane| {
        let mut term = Terminal::new(TestBackend::new(200, 3)).unwrap();
        term.draw(|f| {
            draw_pane(
                f,
                f.area(),
                pane,
                true,
                SystemTime::now(),
                &[],
                PaneExtras::default(),
            );
        })
        .unwrap();
        let buf = term.backend().buffer();
        (0..200).map(|x| buf[(x, 0)].symbol()).collect::<String>()
    };
    assert!(title(&pane).contains(" name ↑ ┐"));
    pane.reverse = true;
    assert!(title(&pane).contains(" name ↓ ┐"));
    pane.sort = Some(crate::fs_utils::SortBy::Modified);
    assert!(title(&pane).contains(" mtime ↓ ┐"));
    pane.sort = Some(crate::fs_utils::SortBy::Size);
    assert!(title(&pane).contains(" size ↑ ┐"));

    // A path longer than the pane does not hide it.
    let mut term = Terminal::new(TestBackend::new(20, 3)).unwrap();
    term.draw(|f| {
        draw_pane(
            f,
            f.area(),
            &pane,
            true,
            SystemTime::now(),
            &[],
            PaneExtras::default(),
        );
    })
    .unwrap();
    let buf = term.backend().buffer();
    let narrow = (0..20).map(|x| buf[(x, 0)].symbol()).collect::<String>();
    assert!(narrow.ends_with(" size ↑ ┐"), "{narrow}");
}

#[test]
fn pane_title_shows_the_home_directory_as_tilde() {
    // The home as given (on macOS `/var/...`, a symlink to
    // `/private/var/...`) while the pane is at the canonical path.
    let home = tempfile::tempdir().unwrap();
    let real = home.path().canonicalize().unwrap();
    let dir = real.join("storehouse");
    std::fs::create_dir(&dir).unwrap();
    let homes = crate::home::home_dirs(Some(home.path().as_os_str()));
    let title = |pane: &Pane| {
        let mut term = Terminal::new(TestBackend::new(200, 3)).unwrap();
        term.draw(|f| {
            draw_pane(
                f,
                f.area(),
                pane,
                true,
                SystemTime::now(),
                &homes,
                PaneExtras::default(),
            );
        })
        .unwrap();
        let buf = term.backend().buffer();
        (0..200).map(|x| buf[(x, 0)].symbol()).collect::<String>()
    };
    let mut pane = Pane::new(dir).unwrap();
    assert!(title(&pane).contains(" ~/storehouse "));
    assert!(!title(&pane).contains(&*real.to_string_lossy()));
    // The pane itself keeps the absolute path.
    assert!(pane.current_dir().is_absolute());
    pane.change_dir(real.clone()).unwrap();
    assert!(title(&pane).contains(" ~ "));
}

#[test]
fn draw_records_the_file_list_height_for_page_keys() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().to_path_buf(),
    )
    .unwrap();
    assert_eq!(app.layout.list_height, None);
    // Header, pane border, 4 entry rows, border, status line.
    full_screen(&mut app, 24, 8);
    assert_eq!(app.layout.list_height, Some(4));
}
