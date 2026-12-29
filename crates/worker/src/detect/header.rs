//! Which row of a block names the columns.

use data2dash_protocol::files::CellRange;

/// Rows at the top of a block that are looked at.
pub const HEAD_ROWS: usize = 20;

/// The header row of a block, from its first rows that are not empty, each with its number.
///
/// Titles come first: rows that fill less than half of the columns are passed over. The next row
/// is the header when all its values are texts, not numbers, dates or truth values, and at least
/// one row follows.
pub fn find(rows: &[(u32, Vec<Option<String>>)], range: CellRange) -> Option<u32> {
    let width = (range.last_column - range.first_column + 1) as usize;
    let (position, (number, cells)) = rows
        .iter()
        .take(HEAD_ROWS)
        .enumerate()
        .find(|(_, (_, cells))| filled(cells) * 2 >= width)?;
    let all_text = cells.iter().flatten().all(|cell| is_text(cell));
    (all_text && position + 1 < rows.len()).then_some(*number)
}

fn filled(cells: &[Option<String>]) -> usize {
    cells.iter().flatten().count()
}

fn is_text(cell: &str) -> bool {
    let cell = cell.trim();
    if cell.eq_ignore_ascii_case("true") || cell.eq_ignore_ascii_case("false") {
        return false;
    }
    // Numbers, dates and times hold only these characters and start with a digit or a sign.
    let starts_like_a_number =
        cell.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.'));
    !(starts_like_a_number
        && cell.chars().any(|c| c.is_ascii_digit())
        && cell
            .chars()
            .all(|c| c.is_ascii_digit() || " +-.,:/TZeE%".contains(c)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(rows: &[&[&str]]) -> Vec<(u32, Vec<Option<String>>)> {
        rows.iter()
            .zip(1..)
            .map(|(cells, number)| {
                let cells = cells
                    .iter()
                    .map(|cell| (!cell.is_empty()).then(|| (*cell).to_owned()))
                    .collect();
                (number, cells)
            })
            .collect()
    }

    fn header_of(rows: &[&[&str]]) -> Option<u32> {
        let range = CellRange {
            first_row: 1,
            last_row: u32::try_from(rows.len()).unwrap(),
            first_column: 1,
            last_column: u32::try_from(rows[0].len()).unwrap(),
        };
        find(&block(rows), range)
    }

    #[test]
    fn titles_are_passed_over_and_the_first_row_of_texts_is_the_header() {
        let rows: &[&[&str]] = &[
            &["Sales 2026", "", ""],
            &["region", "month", "total"],
            &["North", "2026-01-01", "10"],
        ];
        assert_eq!(header_of(rows), Some(2));
    }

    #[test]
    fn a_row_with_a_number_or_a_date_is_not_a_header() {
        assert_eq!(header_of(&[&["1", "An"], &["2", "Bình"]]), None);
        assert_eq!(header_of(&[&["An", "05/01/2026"], &["Bình", "x"]]), None);
        assert_eq!(header_of(&[&["name", "city"], &["An", "Huế"]]), Some(1));
        assert_eq!(header_of(&[&["name", "city"]]), None);
    }
}
