//! The size and modified-time columns of the file list (`L`).
//!
//! Pure helpers: formatting the values and deciding which columns fit in a
//! pane of a given width. Drawing them is in [`crate::ui`].

use ratatui::text::Span;
use std::time::{SystemTime, UNIX_EPOCH};
use unicode_segmentation::UnicodeSegmentation;

/// Display width of the size column (`1023K`).
pub const SIZE_WIDTH: usize = 5;
/// Display width of the date column (`11-30 09:56`).
pub const DATE_WIDTH: usize = 11;
/// Width kept for the name before any column is shown.
pub const NAME_MIN: usize = 16;

/// Which columns are shown in a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Columns {
    pub size: bool,
    pub date: bool,
}

impl Columns {
    /// The columns that fit next to a name in `avail` cells: the name keeps
    /// at least [`NAME_MIN`]; the date goes first, then the size.
    pub fn fit(avail: usize) -> Self {
        let size = NAME_MIN + 1 + SIZE_WIDTH;
        let both = size + 1 + DATE_WIDTH;
        Columns {
            size: avail >= size,
            date: avail >= both,
        }
    }

    /// Cells taken by the columns, with the space before each.
    pub fn width(self) -> usize {
        let mut w = 0;
        if self.size {
            w += 1 + SIZE_WIDTH;
        }
        if self.date {
            w += 1 + DATE_WIDTH;
        }
        w
    }
}

/// A size for people: bytes up to 1023, then `4.2K`, `13M`, ... (powers of
/// 1024, like `ls -h`). At most [`SIZE_WIDTH`] cells.
pub fn format_size(len: u64) -> String {
    const UNITS: [char; 6] = ['K', 'M', 'G', 'T', 'P', 'E'];
    if len < 1024 {
        return len.to_string();
    }
    let mut v = len as f64 / 1024.0;
    let mut unit = 0;
    while v >= 1024.0 && unit + 1 < UNITS.len() {
        v /= 1024.0;
        unit += 1;
    }
    if v < 9.95 {
        return format!("{v:.1}{}", UNITS[unit]);
    }
    let r = v.round();
    if r >= 1024.0 && unit + 1 < UNITS.len() {
        return format!("1.0{}", UNITS[unit + 1]);
    }
    format!("{r:.0}{}", UNITS[unit])
}

/// A point in time, broken down in the local time zone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

/// `t` in the local time zone (UTC where the time zone is not known).
pub fn local_time(t: SystemTime) -> Option<LocalTime> {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok()?,
        Err(e) => -i64::try_from(e.duration().as_secs()).ok()?,
    };
    to_local(secs)
}

#[cfg(unix)]
#[expect(
    clippy::cast_sign_loss,
    reason = "`localtime_r` gives the month, day, hour and minute in range"
)]
fn to_local(secs: i64) -> Option<LocalTime> {
    let t = libc::time_t::try_from(secs).ok()?;
    // SAFETY: `localtime_r` only writes to `tm`; all-zero is a valid `tm`.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `t` and `tm` are locals that outlive the call; the reentrant
    // `localtime_r` reads `t`, writes only into `tm` and keeps neither pointer.
    if unsafe { libc::localtime_r(&raw const t, &raw mut tm) }.is_null() {
        return None;
    }
    Some(LocalTime {
        year: tm.tm_year + 1900,
        month: (tm.tm_mon + 1) as u32,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
    })
}

#[cfg(not(unix))]
fn to_local(secs: i64) -> Option<LocalTime> {
    Some(utc(secs))
}

/// `secs` since the epoch, in UTC.
#[cfg_attr(
    all(unix, not(test)),
    expect(dead_code, reason = "unix has the time zone database")
)]
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the civil date parts are in range (day 1–31, month 1–12); the year of a file time fits in i32"
)]
fn utc(secs: i64) -> LocalTime {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (yoe + era * 400 + i64::from(month <= 2)) as i32;
    LocalTime {
        year,
        month,
        day,
        hour: (rem / 3600) as u32,
        minute: (rem % 3600 / 60) as u32,
    }
}

/// A short modified time: `11-30 09:56` in `this_year`, `2025-03-14`
/// otherwise. At most [`DATE_WIDTH`] cells.
pub fn format_date(t: LocalTime, this_year: i32) -> String {
    if t.year == this_year {
        format!("{:02}-{:02} {:02}:{:02}", t.month, t.day, t.hour, t.minute)
    } else {
        format!("{:04}-{:02}-{:02}", t.year, t.month, t.day)
    }
}

/// Below this many cells a long name is only cut at the end: too little
/// room to show both of its ends.
const MIDDLE_MIN: usize = 8;

/// The display width of one grapheme, as ratatui draws it: a grapheme with
/// a control character is not drawn at all.
fn grapheme_width(g: &str) -> usize {
    if g.contains(char::is_control) {
        0
    } else {
        Span::raw(g).width()
    }
}

/// The extension of a file name: from its last `.` (included), unless that
/// `.` only starts a dot file (`.bashrc` has none). `a.tar.gz` gives `.gz`.
fn extension(name: &str) -> Option<&str> {
    name.rfind('.').filter(|&i| i > 0).map(|i| &name[i..])
}

/// `name` shortened or padded to exactly `width` cells, so that the
/// columns after it stay aligned (#225).
///
/// A name that does not fit keeps both ends with `…` between them: the
/// start, and the end with the extension of a file (`is_dir`: folders have
/// none). The end gets a third of the room besides the extension. When
/// the pane is narrower than [`MIDDLE_MIN`] or the extension takes more
/// than half of `width`, the name is only cut at the end (`abcd…`).
/// Widths are counted in graphemes as drawn, so a wide character or an
/// emoji sequence is never split; one that would cross the edge is left
/// out and the gap filled with spaces.
/// Returns the (possibly shortened) name and the padding separately, so
/// that the name can be styled without styling the padding.
pub fn fit_name(name: &str, width: usize, is_dir: bool) -> (String, String) {
    let gs: Vec<(&str, usize)> = name
        .graphemes(true)
        .map(|g| (g, grapheme_width(g)))
        .collect();
    let full: usize = gs.iter().map(|&(_, w)| w).sum();
    if full <= width {
        return (name.to_string(), " ".repeat(width - full));
    }
    if width == 0 {
        return (String::new(), String::new());
    }
    // Cells for the kept ends, besides `…`.
    let room = width - 1;
    let ext = if is_dir {
        0
    } else {
        extension(name).map_or(0, |e| e.graphemes(true).map(grapheme_width).sum())
    };
    let tail_want = if width < MIDDLE_MIN || ext.saturating_mul(2) > width {
        0
    } else {
        ext + (room - ext) / 3
    };
    // The end first, then the start up to it: the two never overlap.
    let mut start = gs.len();
    let mut tail = 0;
    while let Some(&(_, w)) = start
        .checked_sub(1)
        .filter(|_| tail_want > 0)
        .and_then(|i| gs.get(i))
    {
        if tail + w > tail_want {
            break;
        }
        tail += w;
        start -= 1;
    }
    let mut head_end = 0;
    let mut head = 0;
    while let Some(&(_, w)) = gs.get(head_end).filter(|_| head_end < start) {
        if head + tail + w > room {
            break;
        }
        head += w;
        head_end += 1;
    }
    // A wide character that did not fit at the start may leave a cell the
    // end can still use.
    if tail_want > 0 {
        while let Some(&(_, w)) = start
            .checked_sub(1)
            .filter(|&i| i >= head_end)
            .and_then(|i| gs.get(i))
        {
            if head + tail + w > room {
                break;
            }
            tail += w;
            start -= 1;
        }
    }
    let mut out: String = gs
        .get(..head_end)
        .unwrap_or_default()
        .iter()
        .map(|&(g, _)| g)
        .collect();
    out.push('…');
    out.extend(gs.get(start..).unwrap_or_default().iter().map(|&(g, _)| g));
    (out, " ".repeat(room - head - tail))
}

/// `path` shortened to at most `width` cells by leaving out folders in
/// its middle (#255): `~/dev/…/src/ui`. The last folder name is always
/// kept whole when it fits, so rows of deep folders that share a long
/// start stay apart. Whole folders are kept from the end and the start in
/// turn, the start first: where the path begins (`~`, `/`, `host:`)
/// tells rows apart too. A last name too long for the row keeps `…/` and
/// is shortened by [`fit_name`]. Widths are counted as drawn, like
/// [`fit_name`]; `path` should already be made safe to show.
pub fn fit_path(path: &str, width: usize) -> String {
    let cells = |s: &str| -> usize { s.graphemes(true).map(grapheme_width).sum() };
    if cells(path) <= width {
        return path.to_string();
    }
    // Folders with the `/` before them: `~/a/b` is `~`, `/a`, `/b`.
    let mut parts: Vec<&str> = Vec::new();
    let mut from = 0;
    for (i, _) in path.match_indices('/').filter(|&(i, _)| i > 0) {
        parts.push(&path[from..i]);
        from = i;
    }
    parts.push(&path[from..]);
    let last = match parts.pop() {
        Some(last) if !parts.is_empty() => last,
        _ => return fit_name(path, width, true).0,
    };
    let mut used = cells(last);
    if used + 1 > width {
        let name = last.strip_prefix('/').unwrap_or(last);
        return match width.checked_sub(2) {
            Some(room) if room > 0 => format!("…/{}", fit_name(name, room, true).0),
            _ => fit_name(name, width, true).0,
        };
    }
    // `…`, and `/` after it once the start keeps a folder.
    used += 1;
    let (mut head, mut tail) = (0, parts.len());
    loop {
        let mut grew = false;
        if head < tail {
            let w = cells(parts[head]) + usize::from(head == 0);
            if used + w <= width {
                used += w;
                head += 1;
                grew = true;
            }
        }
        if let Some(w) = tail
            .checked_sub(1)
            .filter(|&i| i >= head)
            .map(|i| cells(parts[i]))
        {
            if used + w <= width {
                used += w;
                tail -= 1;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    let mut out = parts[..head].concat();
    if head > 0 {
        out.push('/');
    }
    out.push('…');
    out.extend(parts[tail..].iter().copied());
    out.push_str(last);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_short_and_readable() {
        assert_eq!(format_size(0), "0");
        assert_eq!(format_size(1023), "1023");
        assert_eq!(format_size(1024), "1.0K");
        assert_eq!(format_size(4300), "4.2K");
        assert_eq!(format_size(10_188), "9.9K");
        assert_eq!(format_size(10_239), "10K");
        assert_eq!(format_size(13 * 1024 * 1024), "13M");
        // Rounds up into the next unit instead of showing `1024K`.
        assert_eq!(format_size(1_048_575), "1.0M");
        assert_eq!(format_size(1024 * 1024 - 1024), "1023K");
        assert_eq!(format_size(5 * 1024u64.pow(4)), "5.0T");
        assert_eq!(format_size(u64::MAX), "16E");
        for n in [0, 999, 1023, 1024, 10_239, 1_047_552, 1_048_575, u64::MAX] {
            assert!(format_size(n).len() <= SIZE_WIDTH, "{n}");
        }
    }

    #[test]
    fn dates_show_the_time_this_year_and_the_year_otherwise() {
        let t = LocalTime {
            year: 2026,
            month: 11,
            day: 30,
            hour: 9,
            minute: 56,
        };
        assert_eq!(format_date(t, 2026), "11-30 09:56");
        assert_eq!(format_date(t, 2027), "2026-11-30");
        let t = LocalTime {
            year: 2025,
            month: 3,
            day: 4,
            hour: 0,
            minute: 5,
        };
        assert_eq!(format_date(t, 2026), "2025-03-04");
        assert_eq!(format_date(t, 2025), "03-04 00:05");
        assert!(format_date(t, 2025).len() <= DATE_WIDTH);
    }

    #[test]
    fn utc_breaks_down_epoch_seconds() {
        let t = |year, month, day, hour, minute| LocalTime {
            year,
            month,
            day,
            hour,
            minute,
        };
        assert_eq!(utc(0), t(1970, 1, 1, 0, 0));
        assert_eq!(utc(1_709_251_199), t(2024, 2, 29, 23, 59));
        assert_eq!(utc(1_796_032_560), t(2026, 11, 30, 9, 56));
        assert_eq!(utc(-60), t(1969, 12, 31, 23, 59));
    }

    #[test]
    fn local_time_of_now_is_plausible() {
        let now = local_time(SystemTime::now()).unwrap();
        assert!(now.year >= 2024);
        assert!((1..=12).contains(&now.month));
        assert!(local_time(UNIX_EPOCH - std::time::Duration::from_secs(1)).is_some());
    }

    #[test]
    fn columns_drop_the_date_then_the_size_when_narrow() {
        let none = Columns {
            size: false,
            date: false,
        };
        assert_eq!(Columns::fit(0), none);
        assert_eq!(Columns::fit(NAME_MIN + SIZE_WIDTH), none);
        let size = Columns::fit(NAME_MIN + 1 + SIZE_WIDTH);
        assert!(size.size && !size.date);
        assert_eq!(size.width(), 1 + SIZE_WIDTH);
        let both = Columns::fit(NAME_MIN + 2 + SIZE_WIDTH + DATE_WIDTH);
        assert!(both.size && both.date);
        assert_eq!(both.width(), 2 + SIZE_WIDTH + DATE_WIDTH);
        assert_eq!(none.width(), 0);
    }

    /// Cells of `s` as drawn.
    fn cells(s: &str) -> usize {
        s.graphemes(true).map(grapheme_width).sum()
    }

    fn fit(name: &str, width: usize) -> String {
        fit_name(name, width, false).0
    }

    #[test]
    fn narrow_names_are_cut_at_the_end_and_padded() {
        assert_eq!(fit_name("abc", 5, false), ("abc".into(), "  ".into()));
        assert_eq!(
            fit_name("abcdef", 5, false),
            ("abcd…".into(), String::new())
        );
        assert_eq!(fit_name("abcde", 5, false), ("abcde".into(), String::new()));
        // `あ` is two cells: `ああ` + `…` is 5; `あああ…` would be 7.
        assert_eq!(fit_name("あいうえ", 6, false), ("あい…".into(), " ".into()));
        assert_eq!(
            fit_name("あいうえ", 5, false),
            ("あい…".into(), String::new())
        );
        assert_eq!(
            fit_name("あいう", 6, false),
            ("あいう".into(), String::new())
        );
        assert_eq!(fit_name("abc", 0, false), (String::new(), String::new()));
        assert_eq!(fit("abcdefghij.txt", 1), "…");
        assert_eq!(fit("abcdefghij.txt", 3), "ab…");
        assert_eq!(fit("abcdefghij.txt", 7), "abcdef…");
    }

    #[test]
    fn long_names_keep_both_ends_and_the_extension() {
        // Exactly fits, then one cell short.
        assert_eq!(fit("report_final.xlsx", 17), "report_final.xlsx");
        assert_eq!(fit("report_final.xlsx", 16), "report_…nal.xlsx");
        assert_eq!(fit("report_final.xlsx", 12), "repo…al.xlsx");
        // The example of #225, in 20 cells.
        assert_eq!(
            fit("2026年度_営業報告書_最終版_修正.xlsx", 20),
            "2026年度_…_修正.xlsx"
        );
        // Only the last extension: `.gz` of `.tar.gz`.
        assert_eq!(fit("backup-2026-12-07.tar.gz", 16), "backup-2….tar.gz");
        // A dot file has no extension: the middle goes, two thirds kept
        // at the start.
        assert_eq!(fit(".bash_history_old", 10), ".bash_…old");
        assert_eq!(fit("Makefile.generated.local", 12), "Make…d.local");
        // No extension, and a folder whose name has a dot.
        assert_eq!(fit("abcdefghijklmnopqrstuvwxyz", 10), "abcdef…xyz");
        assert_eq!(fit_name("notes.v2.txt", 10, true).0, "notes.…txt");
        assert_eq!(fit_name("notes.v2.txt", 10, false).0, "note…2.txt");
    }

    #[test]
    fn a_long_extension_or_a_narrow_pane_falls_back_to_cutting_the_end() {
        // `.backup_of_last_week` is more than half of 20 cells.
        assert_eq!(fit("notes.backup_of_last_week", 20), "notes.backup_of_las…");
        // Below 8 cells there is no room for both ends.
        assert_eq!(fit("report_final.xlsx", 7), "report…");
        // `.xlsx` is more than half of 9 cells, not of 10.
        assert_eq!(fit("report_final.xlsx", 9), "report_f…");
        assert_eq!(fit("report_final.xlsx", 10), "rep…l.xlsx");
    }

    #[test]
    fn wide_and_combined_characters_are_never_split() {
        // A wide character that does not fit leaves a space, never half.
        let (name, pad) = fit_name("あいうえおかきくけこ.txt", 12, false);
        assert_eq!((name.as_str(), pad.as_str()), ("あい…こ.txt", " "));
        // `e` + U+0301 and a family emoji (ZWJ) stay whole.
        let e = "e\u{301}";
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        for name in [
            format!("{e}{e}{e}{e}{e}{e}{e}{e}{e}{e}{e}.txt"),
            format!("{family}{family}{family}{family}{family}{family}.png"),
        ] {
            for w in 0..20 {
                let out = fit(&name, w);
                let kept: Vec<&str> = out.split('…').flat_map(|p| p.graphemes(true)).collect();
                let all: Vec<&str> = name.graphemes(true).collect();
                assert!(kept.iter().all(|g| all.contains(g)), "{out:?} {w}");
            }
        }
    }

    #[test]
    fn the_result_is_always_exactly_the_width() {
        let names = [
            "",
            "a",
            "readme",
            ".bashrc",
            ".config.json",
            "a.b.c.d.e.f",
            "archive.tar.gz",
            "name.",
            "...",
            "2026年度_営業報告書_最終版_修正.xlsx",
            "写真.jpeg",
            "aあbいcうdえeお.md",
            "x.とても長い拡張子です",
            "e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}.txt",
            "\u{2764}\u{fe0f}\u{2764}\u{fe0f}\u{2764}\u{fe0f}\u{2764}\u{fe0f}.png",
            "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}x\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}.gif",
            "bell\u{7}in\u{7}the\u{7}name.txt",
        ];
        for name in names {
            for is_dir in [false, true] {
                for w in 0..40 {
                    let (out, pad) = fit_name(name, w, is_dir);
                    assert_eq!(cells(&out) + pad.len(), w, "{name:?} {w}");
                    assert!(pad.chars().all(|c| c == ' '));
                    if cells(name) <= w {
                        assert_eq!(out, name);
                    } else if w > 0 {
                        assert!(out.contains('…'), "{name:?} {w}");
                    }
                    // The extension is kept whenever the middle is cut.
                    if let Some(ext) = extension(name).filter(|_| !is_dir) {
                        if cells(name) > w && w >= MIDDLE_MIN && cells(ext) * 2 <= w {
                            assert!(out.ends_with(ext), "{name:?} {w} {out:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_path_that_fits_is_left_alone() {
        assert_eq!(fit_path("~/dev/kura", 10), "~/dev/kura");
        assert_eq!(fit_path("~/dev/kura", 40), "~/dev/kura");
    }

    #[test]
    fn a_long_path_loses_its_middle_and_keeps_its_last_folder() {
        let path = "~/dev/project/src/components/widgets/ui";
        assert_eq!(fit_path(path, 18), "~/dev/…/widgets/ui");
        assert_eq!(fit_path(path, 16), "~/…/widgets/ui");
        assert_eq!(fit_path(path, 10), "~/dev/…/ui");
        assert_eq!(fit_path(path, 9), "~/…/ui");
        assert_eq!(fit_path(path, 5), "…/ui");
        for w in 0..=cells(path) {
            let out = fit_path(path, w);
            assert!(cells(&out) <= w, "{out:?} {w}");
            if w >= cells("…/ui") {
                assert!(out.ends_with("/ui"), "{out:?} {w}");
            }
        }
        // Rows that only differ at the end stay apart.
        let a = fit_path("/home/me/dev/project/src/alpha", 12);
        let b = fit_path("/home/me/dev/project/src/beta", 12);
        assert!(a.ends_with("/alpha") && b.ends_with("/beta"), "{a} {b}");
        assert!(fit_path("host:/srv/data/logs/today", 14).starts_with("host:/"));
    }

    #[test]
    fn wide_names_are_counted_in_cells_and_never_split() {
        let path = "~/プロジェクト/資料/二〇二六年/会議";
        for w in 0..=cells(path) + 2 {
            let out = fit_path(path, w);
            assert!(cells(&out) <= w, "{out:?} {w}");
            if w >= cells("…/会議") {
                assert!(out.ends_with("/会議"), "{out:?} {w}");
            }
            // Only whole characters of the path are kept.
            assert!(out.chars().all(|c| c == '…' || path.contains(c)), "{out:?}");
        }
        assert_eq!(fit_path(path, 19), "~/…/二〇二六年/会議");
        assert_eq!(fit_path(path, 18), "~/…/会議");
    }

    #[test]
    fn a_last_name_longer_than_the_row_is_shortened_itself() {
        let path = "~/dev/a-very-long-folder-name-that-goes-on";
        for w in 0..=cells(path) {
            let out = fit_path(path, w);
            assert!(cells(&out) <= w, "{out:?} {w}");
        }
        let out = fit_path(path, 16);
        assert!(out.starts_with("…/a-very"), "{out}");
        assert!(out.ends_with("on"), "{out}");
    }
}
