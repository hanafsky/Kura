use super::*;

/// The rows of the pane drawn `w` cells wide with line numbers
/// `numbers` and the cursor on `cursor`.
fn numbered_cells(
    pane: &mut Pane,
    w: u16,
    numbers: LineNumbers,
    cursor: usize,
) -> Vec<Vec<String>> {
    pane.selected = cursor;
    let h = pane.items.len() as u16 + 2;
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let extras = PaneExtras {
        numbers,
        ..PaneExtras::default()
    };
    term.draw(|f| {
        draw_pane(f, f.area(), pane, true, SystemTime::now(), &[], extras);
    })
    .unwrap();
    let buf = term.backend().buffer();
    (1..h - 1)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
        .collect()
}

#[test]
fn line_numbers_come_first_and_keep_the_columns_in_line() {
    let (_tmp, mut pane, _) = columns_pane();
    let w = 50;
    let plain = numbered_cells(&mut pane, w, LineNumbers::Off, 2);
    let rel = numbered_cells(&mut pane, w, LineNumbers::Relative, 2);
    let abs = numbered_cells(&mut pane, w, LineNumbers::Absolute, 2);
    // Off: as before, the row starts with the cursor mark or blanks.
    assert_eq!(text(&plain[2][1..4]), ">> ");
    assert_eq!(text(&plain[0][1..4]), "   ");
    // Two digits and a space before `>> `: the cursor row its own
    // number, the others how far they are.
    let starts: Vec<String> = rel.iter().map(|r| text(&r[1..7])).collect();
    assert_eq!(starts, [" 2    ", " 1    ", " 3 >> ", " 1    "]);
    let starts: Vec<String> = abs.iter().map(|r| text(&r[1..7])).collect();
    assert_eq!(starts, [" 1    ", " 2    ", " 3 >> ", " 4    "]);
    // The columns stay where they were, on every row; the name is the
    // one that gives up the room.
    for rows in [&rel, &abs] {
        for (i, row) in rows.iter().enumerate() {
            // The size and the date, with the space before each.
            let columns = w as usize - 1 - (1 + columns::SIZE_WIDTH + 1 + columns::DATE_WIDTH);
            assert_eq!(tail(row, columns), tail(&plain[i], columns), "{i}");
            assert!(text(row).contains(['*', ' ']));
        }
        assert!(text(&rows[1]).contains("notes.txt"));
        assert!(text(&rows[2]).contains('…'), "{}", text(&rows[2]));
    }
}

#[test]
fn line_numbers_are_left_out_of_a_very_narrow_pane() {
    let (_tmp, mut pane, _) = columns_pane();
    pane.show_columns = false;
    // Borders 2, `>> ` 3, marker 2, numbers 3: the name needs 8 more.
    let enough = 2 + 3 + 2 + 3 + line_numbers::NAME_ROOM as u16;
    let rows = numbered_cells(&mut pane, enough, LineNumbers::Relative, 0);
    assert_eq!(text(&rows[0][1..4]), " 1 ", "{rows:?}");
    let rows = numbered_cells(&mut pane, enough - 1, LineNumbers::Relative, 0);
    assert_eq!(text(&rows[0][1..4]), ">> ", "{rows:?}");
    assert_eq!(text(&rows[1][1..4]), "   ", "{rows:?}");
}

/// An app listing `n` files (`f00`, `f01`, ...) with the config file
/// `config` in use.
fn numbered_app(n: usize, config: &str) -> (tempfile::TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("work");
    std::fs::create_dir(&dir).unwrap();
    for i in 0..n {
        std::fs::write(dir.join(format!("f{i:02}")), "").unwrap();
    }
    let file = tmp.path().join("config.toml");
    std::fs::write(&file, config).unwrap();
    let (config, errors) = crate::config::read_file(&file, true);
    assert!(errors.is_empty(), "{errors:?}");
    let mut app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), dir).unwrap();
    app.config_file.settings = config.settings;
    (tmp, app)
}

/// The number at the left of each row of the left pane (rows 2.. of
/// the screen), `None` where there is none.
fn left_numbers(rows: &[String]) -> Vec<Option<usize>> {
    rows[2..rows.len() - 2]
        .iter()
        .map(|r| {
            let digits: String = r
                .chars()
                .skip(1)
                .skip_while(|c| *c == ' ')
                .take_while(char::is_ascii_digit)
                .collect();
            digits.parse().ok()
        })
        .collect()
}

#[test]
fn the_file_list_numbers_rows_relative_to_the_cursor_by_default() {
    let (_tmp, mut app) = numbered_app(5, "");
    app.left.selected = 2;
    // Header, border, 5 rows, border, status line.
    let rows = full_screen(&mut app, 60, 9);
    assert_eq!(
        left_numbers(&rows),
        [Some(2), Some(1), Some(3), Some(1), Some(2)],
        "{rows:#?}"
    );
    let (_tmp, mut app) = numbered_app(5, "[general]\nline_numbers = \"off\"\n");
    app.left.selected = 2;
    let rows = full_screen(&mut app, 60, 9);
    assert_eq!(left_numbers(&rows), [None; 5], "{rows:#?}");
}

#[test]
fn a_shown_number_with_j_or_k_goes_to_its_row() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let modes = [
        ("", false),
        ("[general]\nline_numbers = \"relative\"\n", false),
        ("", true),
    ];
    for (config, visual) in modes {
        // Longer than the screen, with the cursor scrolled down.
        let (_tmp, mut app) = numbered_app(40, config);
        let cursor = 23;
        app.left.selected = cursor;
        // In Visual mode (`V`) a count works too.
        if visual {
            app.mode = Mode::Visual {
                anchor: app.left.items[cursor].path().to_path_buf(),
            };
        }
        // Header, border, 12 rows, border, status line.
        let rows = full_screen(&mut app, 60, 16);
        let first = app.layout.screen.left.unwrap().offset;
        assert_eq!(first, cursor - 11, "scrolled only to show the cursor");
        let numbers = left_numbers(&rows);
        assert_eq!(numbers.len(), 12);
        for (i, n) in numbers.into_iter().enumerate() {
            let row = first + i;
            let n = n.unwrap_or_else(|| panic!("no number on row {row}: {rows:#?}"));
            // Each row is the file it says it is.
            let name = format!("f{row:02}");
            assert!(rows[2 + i].contains(&name), "{name}: {}", rows[2 + i]);
            if row == cursor {
                assert_eq!(n, cursor + 1);
                continue;
            }
            let key = if row > cursor { 'j' } else { 'k' };
            let mut keys = crate::input::KeyState::default();
            let typed: Vec<char> = n.to_string().chars().chain([key]).collect();
            let mut cmd = None;
            for c in typed {
                cmd = keys.translate(
                    &app.mode,
                    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                );
            }
            let _ = app.apply(cmd.expect("a move"));
            assert_eq!(app.left.selected, row, "{n}{key} from {cursor}");
            app.left.selected = cursor;
        }
    }
}

#[test]
fn the_number_column_keeps_its_width_as_the_cursor_moves() {
    // 150 entries: the cursor crosses 99 / 100 and the list scrolls.
    let (_tmp, mut app) = numbered_app(150, "");
    let mut starts = Vec::new();
    for cursor in [0, 8, 9, 50, 98, 99, 100, 149] {
        app.left.selected = cursor;
        let rows = full_screen(&mut app, 60, 16);
        let first = app.layout.screen.left.unwrap().offset;
        // Where the cursor row's `>>` starts, in characters.
        let row = &rows[2 + cursor - first];
        let start = row.find(">>").unwrap_or_else(|| panic!("{rows:#?}"));
        starts.push(row[..start].chars().count());
        // Each name starts in the same place on every row.
        let names: Vec<usize> = rows[2..14]
            .iter()
            .map(|r| r.find('f').map(|i| r[..i].chars().count()).unwrap())
            .collect();
        assert!(names.iter().all(|&n| n == names[0]), "{cursor}: {rows:#?}");
    }
    // Three digits and a space after the border, at every cursor.
    assert!(starts.iter().all(|&s| s == 1 + 4), "{starts:?}");
}

#[test]
fn absolute_numbers_are_the_rows_from_one() {
    let (_tmp, mut app) = numbered_app(40, "[general]\nline_numbers = \"absolute\"\n");
    app.left.selected = 23;
    let rows = full_screen(&mut app, 60, 16);
    let first = app.layout.screen.left.unwrap().offset;
    let want: Vec<Option<usize>> = (first + 1..=first + 12).map(Some).collect();
    assert_eq!(left_numbers(&rows), want, "{rows:#?}");
}

#[test]
fn a_click_on_the_number_or_the_name_picks_the_row_shown_there() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let (_tmp, mut app) = numbered_app(40, "");
    app.left.selected = 23;
    let rows = full_screen(&mut app, 60, 16);
    let first = app.layout.screen.left.unwrap().offset;
    let y = 6u16;
    let row = first + usize::from(y) - 2;
    assert!(rows[usize::from(y)].contains(&format!("f{row:02}")));
    for x in [1u16, 2, 3, 12, 20] {
        let ev = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        };
        let action = crate::mouse::MouseState::default()
            .translate(
                &app.layout.screen,
                &app.mode,
                app.layout.pane_ratio,
                false,
                ev,
                std::time::Instant::now(),
            )
            .unwrap();
        assert_eq!(
            action.commands,
            [crate::command::Command::ClickPane {
                pane: PaneType::Left,
                row: Some(row),
            }],
            "{x}"
        );
    }
}
