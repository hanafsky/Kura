//! The size and modified-time columns of the file list (`L`).
//!
//! Pure helpers: formatting the values and deciding which columns fit in a
//! pane of a given width. Drawing them is in [`crate::ui`].

use std::time::{SystemTime, UNIX_EPOCH};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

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

    pub fn any(self) -> bool {
        self.size || self.date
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

/// `name` cut or padded to exactly `width` cells. A cut name ends in `…`;
/// a wide character that would cross the edge is dropped, and the gap is
/// filled with spaces, so the columns after it stay aligned.
/// Returns the (possibly cut) name and the padding separately, so that the
/// name can be styled without styling the padding.
pub fn fit_name(name: &str, width: usize) -> (String, String) {
    let full = UnicodeWidthStr::width(name);
    if full <= width {
        return (name.to_string(), " ".repeat(width - full));
    }
    if width == 0 {
        return (String::new(), String::new());
    }
    let mut out = String::new();
    let mut used = 0;
    for c in name.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > width - 1 {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    used += 1;
    (out, " ".repeat(width - used))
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
        assert!(!none.any() && size.any());
    }

    #[test]
    fn names_are_cut_and_padded_by_display_width() {
        assert_eq!(fit_name("abc", 5), ("abc".into(), "  ".into()));
        assert_eq!(fit_name("abcdef", 5), ("abcd…".into(), String::new()));
        assert_eq!(fit_name("abcde", 5), ("abcde".into(), String::new()));
        // `あ` is two cells: `ああ` + `…` is 5; `あああ…` would be 7.
        assert_eq!(fit_name("あいうえ", 6), ("あい…".into(), " ".into()));
        assert_eq!(fit_name("あいうえ", 5), ("あい…".into(), String::new()));
        assert_eq!(fit_name("あいう", 6), ("あいう".into(), String::new()));
        assert_eq!(fit_name("abc", 0), (String::new(), String::new()));
        for w in 1..10 {
            let (name, pad) = fit_name("aあbいcう", w);
            assert_eq!(name.width() + pad.len(), w, "{w}");
        }
    }
}
