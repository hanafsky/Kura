use super::*;

fn help_row(keys: &str, action: &'static str, description: &str) -> crate::keymap::HelpRow {
    crate::keymap::HelpRow {
        keys: keys.into(),
        action,
        description: description.into(),
    }
}

/// The text of key help items, one string per line.
fn help_text(items: Vec<ListItem<'static>>, avail: u16) -> Vec<String> {
    let height = items
        .iter()
        .map(ratatui::widgets::ListItem::height)
        .sum::<usize>() as u16;
    let mut term = Terminal::new(TestBackend::new(avail, height)).unwrap();
    term.draw(|f| f.render_widget(List::new(items), f.area()))
        .unwrap();
    let buf = term.backend().buffer();
    (0..height)
        .map(|y| {
            let mut out = String::new();
            let mut x = 0;
            while x < avail {
                let s = buf[(x, y)].symbol();
                out.push_str(s);
                x += UnicodeWidthStr::width(s).max(1) as u16;
            }
            out.trim_end().to_string()
        })
        .collect()
}

#[test]
fn wrap_to_width_breaks_at_spaces_and_between_wide_characters() {
    assert_eq!(
        wrap_to_width("Open the other pane's folder here", 16),
        ["Open the other", "pane's folder", "here"]
    );
    // By display width; an ASCII word is kept whole.
    assert_eq!(
        wrap_to_width("Markdown: 整形表示／元のテキスト", 14),
        ["Markdown: 整形", "表示／元のテキ", "スト"]
    );
    assert_eq!(
        wrap_to_width("@path をエージェント", 8),
        ["@path を", "エージェ", "ント"]
    );
    // A word wider than a line is cut.
    assert_eq!(wrap_to_width("abcdefgh", 3), ["abc", "def", "gh"]);
    assert_eq!(wrap_to_width("", 10), [""]);
    assert_eq!(wrap_to_width("短い", 10), ["短い"]);
}

#[test]
fn help_layout_drops_the_action_names_before_the_description() {
    // Keys 3 wide, action 9, description 30 (in English or Japanese).
    for description in [
        "Open it in the other pane now.",
        "反対のペインでフォルダを開く。",
    ] {
        let rows = [
            help_row("a b", "move_down", description),
            help_row("1-9", "", "Repeat"),
        ];
        // 3 + 2 + 9 + 2 + 30
        assert_eq!(help_layout(&rows, 46), HelpLayout::Full);
        assert_eq!(help_layout(&rows, 45), HelpLayout::FullWrapped);
        assert_eq!(help_layout(&rows, 16 + 20), HelpLayout::FullWrapped);
        assert_eq!(help_layout(&rows, 35), HelpLayout::NoAction);
        assert_eq!(help_layout(&rows, 34), HelpLayout::Wrapped);
        assert_eq!(help_layout(&rows, 5 + 20), HelpLayout::Wrapped);
        assert_eq!(help_layout(&rows, 24), HelpLayout::Stacked);
    }
    assert_eq!(help_layout(&[], 10), HelpLayout::Full);
    // The commands' rows (`[[commands]]`) count as action names.
    let rows = [help_row("", crate::external::HELP_ACTION, "deploy")];
    assert_eq!(help_layout(&rows, 2 + 12 + 2 + 6), HelpLayout::Full);
    assert_eq!(help_layout(&rows, 2 + 12 + 2 + 5), HelpLayout::NoAction);
}

#[test]
fn help_items_lay_the_columns_out() {
    let rows = [
        help_row("j Down", "move_down", "Move down"),
        help_row("<", "open_other_here", "Open the other pane's folder here"),
        help_row("1-9", "", "次のキーを繰り返す（5j）"),
    ];
    assert_eq!(
        help_text(help_items(&rows, 60), 60),
        [
            "j Down  move_down        Move down",
            "<       open_other_here  Open the other pane's folder here",
            "1-9                      次のキーを繰り返す（5j）",
        ]
    );
    assert_eq!(
        help_text(help_items(&rows, 45), 45),
        [
            "j Down  move_down        Move down",
            "<       open_other_here  Open the other",
            "                         pane's folder here",
            "1-9                      次のキーを繰り返す（",
            "                         5j）",
        ]
    );
    assert_eq!(
        help_text(help_items(&rows, 41), 41),
        [
            "j Down  Move down",
            "<       Open the other pane's folder here",
            "1-9     次のキーを繰り返す（5j）",
        ]
    );
    assert_eq!(
        help_text(help_items(&rows, 30), 30),
        [
            "j Down  Move down",
            "<       Open the other pane's",
            "        folder here",
            "1-9     次のキーを繰り返す（5j",
            "        ）",
        ]
    );
    assert_eq!(
        help_text(help_items(&rows, 20), 20),
        [
            "j Down",
            "  Move down",
            "<",
            "  Open the other",
            "  pane's folder here",
            "1-9",
            "  次のキーを繰り返す",
            "  （5j）",
        ]
    );
}
