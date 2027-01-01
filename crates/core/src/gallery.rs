//! Pure layout and selection math for the gallery (thumbnail grid) mode.
//!
//! Kept free of GPUI types so column counts, row ranges and arrow-key movement
//! can be unit-tested without a window.

/// Number of fixed-size tiles that fit on one row.
///
/// `padding` is applied on both sides of the grid; `gap` separates tiles.
/// Degenerate widths still yield one column so callers never divide by zero.
pub fn columns_for(available_width: f32, tile: f32, gap: f32, padding: f32) -> usize {
    if !available_width.is_finite() || tile <= 0.0 {
        return 1;
    }
    let inner = (available_width - 2.0 * padding).max(0.0);
    let columns = ((inner + gap.max(0.0)) / (tile + gap.max(0.0))).floor();
    if columns.is_finite() && columns >= 1.0 {
        columns as usize
    } else {
        1
    }
}

/// Number of grid rows needed for `len` items.
pub fn row_count(len: usize, columns: usize) -> usize {
    if len == 0 {
        return 0;
    }
    len.div_ceil(columns.max(1))
}

/// One keyboard navigation step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
}

/// Resolve a navigation step from `current` to an entry index in `0..len`.
///
/// Horizontal steps stop at the row edges instead of wrapping into another
/// row; vertical steps stay put when no item exists in that direction. Page
/// steps move by `visible_rows` rows and clamp to the list bounds.
pub fn move_selection(
    current: usize,
    step: Move,
    columns: usize,
    len: usize,
    visible_rows: usize,
) -> usize {
    if len == 0 {
        return 0;
    }
    let columns = columns.max(1);
    let current = current.min(len - 1);
    let column = current % columns;
    match step {
        Move::Left => {
            if column > 0 {
                current - 1
            } else {
                current
            }
        }
        Move::Right => {
            if column + 1 < columns && current + 1 < len {
                current + 1
            } else {
                current
            }
        }
        Move::Up => {
            if current >= columns {
                current - columns
            } else {
                current
            }
        }
        Move::Down => {
            let next = current + columns;
            if next < len { next } else { current }
        }
        Move::PageUp => current.saturating_sub(visible_rows.max(1) * columns),
        Move::PageDown => {
            let next = current + visible_rows.max(1) * columns;
            if next < len { next } else { len - 1 }
        }
        Move::Home => 0,
        Move::End => len - 1,
    }
}

/// Visible row range `[top, bottom)` with `overscan` rows on each side.
///
/// Always returns a valid, non-inverted slice of `0..rows`; a stale offset from
/// a taller previous folder is clamped instead of panicking when sliced.
pub fn visible_row_range(
    offset: f32,
    viewport_height: f32,
    row_height: f32,
    rows: usize,
    overscan: usize,
) -> (usize, usize) {
    if rows == 0 || row_height <= 0.0 {
        return (0, 0);
    }
    let (top, bottom) = if viewport_height > 0.0 && offset.is_finite() {
        let top = (offset.max(0.0) / row_height).floor() as usize;
        let bottom = ((offset.max(0.0) + viewport_height) / row_height).ceil() as usize;
        (top, bottom)
    } else {
        (0, rows)
    };
    let top = top.saturating_sub(overscan).min(rows);
    let bottom = (bottom + overscan).min(rows);
    (top.min(bottom), bottom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fit_tiles_with_padding_and_gaps() {
        // (600 - 36 + 14) / (132 + 14) = 3.96 -> 3 columns.
        assert_eq!(columns_for(600.0, 132.0, 14.0, 18.0), 3);
        // Enough for a fourth tile: (700 - 36 + 14) / 146 = 4.64 -> 4.
        assert_eq!(columns_for(700.0, 132.0, 14.0, 18.0), 4);
        // Narrow windows still get one column.
        assert_eq!(columns_for(120.0, 132.0, 14.0, 18.0), 1);
        // Degenerate input never divides by zero or returns zero columns.
        assert_eq!(columns_for(0.0, 132.0, 14.0, 18.0), 1);
        assert_eq!(columns_for(f32::NAN, 132.0, 14.0, 18.0), 1);
        assert_eq!(columns_for(500.0, 0.0, 14.0, 18.0), 1);
    }

    #[test]
    fn row_count_rounds_the_last_partial_row_up() {
        assert_eq!(row_count(0, 4), 0);
        assert_eq!(row_count(1, 4), 1);
        assert_eq!(row_count(4, 4), 1);
        assert_eq!(row_count(5, 4), 2);
        assert_eq!(row_count(5, 0), 5);
    }

    #[test]
    fn horizontal_moves_stop_at_row_edges() {
        // 4 columns, 10 entries.
        let at = |current, step| move_selection(current, step, 4, 10, 2);
        assert_eq!(at(0, Move::Left), 0);
        assert_eq!(at(0, Move::Right), 1);
        assert_eq!(at(3, Move::Right), 3);
        assert_eq!(at(3, Move::Left), 2);
        // Last partial row: only two entries remain.
        assert_eq!(at(8, Move::Right), 9);
        assert_eq!(at(9, Move::Right), 9);
        assert_eq!(at(9, Move::Left), 8);
    }

    #[test]
    fn vertical_moves_keep_the_column_and_stay_put_at_the_end() {
        let at = |current, step| move_selection(current, step, 4, 10, 2);
        assert_eq!(at(5, Move::Up), 1);
        assert_eq!(at(5, Move::Down), 9);
        assert_eq!(at(1, Move::Up), 1);
        // No row below entry 9 (partial last row has no third column).
        assert_eq!(at(9, Move::Down), 9);
        assert_eq!(at(9, Move::Up), 5);
    }

    #[test]
    fn page_and_boundary_moves_clamp_to_the_list() {
        let at = |current, step| move_selection(current, step, 4, 20, 2);
        assert_eq!(at(0, Move::PageDown), 8);
        assert_eq!(at(8, Move::PageUp), 0);
        // PageDown beyond the end lands on the last entry.
        assert_eq!(at(16, Move::PageDown), 19);
        assert_eq!(at(5, Move::Home), 0);
        assert_eq!(at(5, Move::End), 19);
        // Empty lists resolve to zero without panicking.
        assert_eq!(move_selection(0, Move::Right, 4, 0, 2), 0);
    }

    #[test]
    fn visible_rows_cover_the_viewport_with_overscan() {
        // 3 rows visible from row 2, plus one overscan row on each side.
        let (top, bottom) = visible_row_range(300.0, 900.0, 150.0, 20, 1);
        assert_eq!((top, bottom), (1, 9));
    }

    #[test]
    fn stale_scroll_offset_is_clamped() {
        let (top, bottom) = visible_row_range(10_000.0, 500.0, 150.0, 3, 1);
        assert!(top <= bottom);
        assert!(bottom <= 3);
        assert_eq!(visible_row_range(0.0, 0.0, 150.0, 0, 1), (0, 0));
        // First frame without layout feeds the top rows.
        let (top, bottom) = visible_row_range(0.0, 0.0, 150.0, 5, 2);
        assert_eq!((top, bottom), (0, 5));
    }
}
