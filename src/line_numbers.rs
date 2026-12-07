//! Line numbers on the left of the file list (#228), like vim's `number`
//! and `relativenumber`: they tell how many rows a counted move (`12j`)
//! takes to get to an entry.
//!
//! Pure helpers: which number a row shows and how wide the column is.
//! Drawing them is in [`crate::ui`].

/// `[general] line_numbers`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineNumbers {
    /// The cursor row shows its own number (from 1), the others how far
    /// they are from it (the default).
    Relative,
    /// Every row shows its own number, from 1.
    Absolute,
    /// No numbers.
    Off,
}

/// The values of `[general] line_numbers`.
pub const CHOICES: &[&str] = &["relative", "absolute", "off"];

/// The column is at least this many digits wide, so that it does not
/// change width between 9 and 10 rows.
pub const MIN_DIGITS: usize = 2;

/// Cells the name needs beside the numbers: in a narrower pane the
/// numbers are left out.
pub const NAME_ROOM: usize = 8;

impl LineNumbers {
    /// The setting named `name` (one of [`CHOICES`]).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim() {
            "relative" => Some(Self::Relative),
            "absolute" => Some(Self::Absolute),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

/// The first row a list `height` rows high shows with the cursor on row
/// `cursor`: the list scrolls only as far as needed to show the cursor
/// at the bottom (how the file list is drawn, from no scrolling each time).
pub fn first_row(cursor: usize, height: usize) -> usize {
    cursor.saturating_sub(height.saturating_sub(1))
}

/// The number row `row` shows with the cursor on row `cursor`. With
/// [`LineNumbers::Relative`] it is the count of `j` (below) or `k`
/// (above) that gets there.
pub fn number(mode: LineNumbers, row: usize, cursor: usize) -> Option<usize> {
    match mode {
        LineNumbers::Off => None,
        LineNumbers::Absolute => Some(row.saturating_add(1)),
        LineNumbers::Relative if row == cursor => Some(row.saturating_add(1)),
        LineNumbers::Relative => Some(row.abs_diff(cursor)),
    }
}

/// Cells the column takes, the space after the number included: the
/// digits of the largest number shown on the rows `first..first + height`
/// of `len`, at least [`MIN_DIGITS`]. 0 without numbers or rows.
pub fn width(mode: LineNumbers, len: usize, cursor: usize, first: usize, height: usize) -> usize {
    let last = first.saturating_add(height).min(len);
    let largest = (first..last)
        .filter_map(|row| number(mode, row, cursor))
        .max();
    largest.map_or(0, |n| digits(n).max(MIN_DIGITS) + 1)
}

/// The text of a row's number in a column `width` cells wide: right
/// aligned, with a space after it.
pub fn label(n: usize, width: usize) -> String {
    format!("{n:>w$} ", w = width.saturating_sub(1))
}

fn digits(mut n: usize) -> usize {
    let mut d = 1;
    while n >= 10 {
        n /= 10;
        d += 1;
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_choice_is_a_setting() {
        for name in CHOICES {
            assert!(LineNumbers::from_name(name).is_some(), "{name}");
        }
        assert_eq!(LineNumbers::from_name("on"), None);
    }

    #[test]
    fn relative_numbers_count_the_rows_from_the_cursor() {
        let rel = |row| number(LineNumbers::Relative, row, 5);
        // The cursor row shows where it is, from 1.
        assert_eq!(rel(5), Some(6));
        // Above and below: how many rows away.
        assert_eq!(rel(4), Some(1));
        assert_eq!(rel(0), Some(5));
        assert_eq!(rel(6), Some(1));
        assert_eq!(rel(17), Some(12));
        // At the top, the cursor row is 1 and the next row also 1.
        assert_eq!(number(LineNumbers::Relative, 0, 0), Some(1));
        assert_eq!(number(LineNumbers::Relative, 1, 0), Some(1));
    }

    #[test]
    fn absolute_numbers_start_at_one_and_off_has_none() {
        for cursor in [0, 3, 9] {
            assert_eq!(number(LineNumbers::Absolute, 0, cursor), Some(1));
            assert_eq!(number(LineNumbers::Absolute, 9, cursor), Some(10));
            assert_eq!(number(LineNumbers::Off, 4, cursor), None);
        }
    }

    #[test]
    fn the_column_is_as_wide_as_the_largest_number_shown() {
        // Off or nothing shown: no column.
        assert_eq!(width(LineNumbers::Off, 50, 0, 0, 10), 0);
        assert_eq!(width(LineNumbers::Relative, 0, 0, 0, 10), 0);
        assert_eq!(width(LineNumbers::Absolute, 5, 0, 0, 0), 0);
        // At least two digits and the space.
        assert_eq!(width(LineNumbers::Absolute, 3, 0, 0, 10), 3);
        // Absolute: the last row shown decides; 99 / 100 is the edge.
        assert_eq!(width(LineNumbers::Absolute, 500, 98, 89, 10), 3);
        assert_eq!(width(LineNumbers::Absolute, 500, 99, 90, 10), 4);
        assert_eq!(width(LineNumbers::Absolute, 99, 98, 89, 20), 3);
        // Relative: the cursor's own number, or the farthest row shown.
        assert_eq!(width(LineNumbers::Relative, 500, 98, 89, 10), 3);
        assert_eq!(width(LineNumbers::Relative, 500, 99, 90, 10), 4);
        assert_eq!(width(LineNumbers::Relative, 500, 0, 0, 100), 3);
        assert_eq!(width(LineNumbers::Relative, 500, 0, 0, 101), 4);
    }

    #[test]
    fn labels_are_right_aligned_with_a_space_after() {
        assert_eq!(label(3, 3), " 3 ");
        assert_eq!(label(12, 3), "12 ");
        assert_eq!(label(7, 4), "  7 ");
        assert_eq!(digits(0), 1);
        assert_eq!(digits(9), 1);
        assert_eq!(digits(10), 2);
        assert_eq!(digits(usize::MAX), 20);
    }

    #[test]
    fn the_list_scrolls_only_to_show_the_cursor() {
        assert_eq!(first_row(0, 10), 0);
        assert_eq!(first_row(9, 10), 0);
        assert_eq!(first_row(10, 10), 1);
        assert_eq!(first_row(5, 0), 5);
        assert_eq!(first_row(5, 1), 5);
    }
}
