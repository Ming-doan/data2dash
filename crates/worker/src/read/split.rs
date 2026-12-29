//! A sheet is cut at its empty rows and empty columns, again and again, until no block can be cut.

use data2dash_protocol::files::CellRange;

/// The blocks of the cells with a value, each given as row and column, from top to bottom and
/// from left to right.
pub fn blocks(cells: Vec<(u32, u32)>) -> Vec<CellRange> {
    let mut found = Vec::new();
    // A list instead of recursion, because a file can ask for any depth.
    let mut open = vec![cells];
    while let Some(mut block) = open.pop() {
        if let Some(parts) = cut(&mut block, |cell| cell.0) {
            open.extend(parts);
        } else if let Some(parts) = cut(&mut block, |cell| cell.1) {
            open.extend(parts);
        } else {
            found.extend(bounds(&block));
        }
    }
    found.sort_by_key(|range| (range.first_row, range.first_column));
    found
}

/// Cuts where a whole row or column, as `line` picks it, has no value.
fn cut(cells: &mut [(u32, u32)], line: fn(&(u32, u32)) -> u32) -> Option<Vec<Vec<(u32, u32)>>> {
    cells.sort_unstable_by_key(line);
    let parts: Vec<Vec<(u32, u32)>> = cells
        .chunk_by(|left, right| line(right) - line(left) <= 1)
        .map(<[_]>::to_vec)
        .collect();
    (parts.len() > 1).then_some(parts)
}

fn bounds(cells: &[(u32, u32)]) -> Option<CellRange> {
    let rows = cells.iter().map(|cell| cell.0);
    let columns = cells.iter().map(|cell| cell.1);
    Some(CellRange {
        first_row: rows.clone().min()?,
        last_row: rows.max()?,
        first_column: columns.clone().min()?,
        last_column: columns.max()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(rows: &[u32], columns: &[u32]) -> Vec<(u32, u32)> {
        rows.iter()
            .flat_map(|row| columns.iter().map(move |column| (*row, *column)))
            .collect()
    }

    fn range(first_row: u32, last_row: u32, first_column: u32, last_column: u32) -> CellRange {
        CellRange {
            first_row,
            last_row,
            first_column,
            last_column,
        }
    }

    #[test]
    fn empty_rows_and_columns_separate_blocks() {
        // A title, then two tables side by side, then one below them.
        let mut cells = filled(&[1], &[1]);
        cells.extend(filled(&[3, 4, 5], &[1, 2]));
        cells.extend(filled(&[3, 4], &[4, 5]));
        cells.extend(filled(&[8, 9], &[1, 2, 3]));
        assert_eq!(
            blocks(cells),
            [
                range(1, 1, 1, 1),
                range(3, 5, 1, 2),
                range(3, 4, 4, 5),
                range(8, 9, 1, 3),
            ]
        );
    }

    #[test]
    fn a_gap_inside_one_row_does_not_cut() {
        let cells = vec![(1, 1), (1, 2), (2, 1), (3, 1), (3, 2)];
        assert_eq!(blocks(cells), [range(1, 3, 1, 2)]);
    }
}
