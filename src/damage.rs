//! Row-level damage tracking shared by Wayland rendering.

use crate::grid::Cell;

#[allow(clippy::too_many_arguments)]
pub(crate) fn collect_dirty_rows(
    cols: usize,
    rows: usize,
    cells: &[Cell],
    cursor: (usize, usize),
    cursor_visible: bool,
    previous: Option<(&[Cell], (usize, usize), bool)>,
    out: &mut Vec<usize>,
) {
    out.clear();
    let Some((previous_cells, previous_cursor, previous_cursor_visible)) = previous else {
        out.extend(0..rows);
        return;
    };
    if previous_cells.len() != cols.saturating_mul(rows) || cells.len() != cols.saturating_mul(rows)
    {
        out.extend(0..rows);
        return;
    }
    let cursor_changed = cursor != previous_cursor || cursor_visible != previous_cursor_visible;
    for row in 0..rows {
        let start = row * cols;
        let end = start + cols;
        let cells_differ = cells[start..end] != previous_cells[start..end];
        let cursor_affects = cursor_changed
            && ((cursor_visible && cursor.0 == row)
                || (previous_cursor_visible && previous_cursor.0 == row));
        if cells_differ || cursor_affects {
            out.push(row);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grid::{Attrs, Grid};

    #[test]
    fn damage_tracks_initial_full_changed_rows_and_cursor() {
        let mut grid = Grid::new(3, 4);
        let attrs = Attrs::new();
        for row in 0..4 {
            grid.set_cursor(row, 0);
            for ch in "abc".chars() {
                grid.put_char(ch, attrs, false);
            }
        }
        grid.set_cursor(0, 0);
        let mut out = Vec::new();
        collect_dirty_rows(3, 4, grid.cells(), grid.cursor(), false, None, &mut out);
        assert_eq!(out, vec![0, 1, 2, 3]);

        let previous = grid.cells().to_vec();
        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            grid.cursor(),
            false,
            Some((&previous, (0, 0), false)),
            &mut out,
        );
        assert!(out.is_empty());

        let mut changed = grid.clone();
        changed.set_cursor(1, 1);
        changed.put_char('Z', attrs, false);
        changed.set_cursor(0, 0);
        collect_dirty_rows(
            3,
            4,
            changed.cells(),
            changed.cursor(),
            false,
            Some((&previous, (0, 0), false)),
            &mut out,
        );
        assert_eq!(out, vec![1]);

        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            (2, 1),
            true,
            Some((&previous, (0, 0), true)),
            &mut out,
        );
        assert_eq!(out, vec![0, 2]);
        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            (0, 2),
            true,
            Some((&previous, (0, 0), true)),
            &mut out,
        );
        assert_eq!(out, vec![0]);
        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            (1, 0),
            false,
            Some((&previous, (1, 0), true)),
            &mut out,
        );
        assert_eq!(out, vec![1]);
        collect_dirty_rows(
            3,
            4,
            grid.cells(),
            grid.cursor(),
            false,
            Some((&previous[..3], (0, 0), false)),
            &mut out,
        );
        assert_eq!(out, vec![0, 1, 2, 3]);
    }
}
