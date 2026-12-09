//! What is selected in a results grid: a cursor cell and a range, a set of whole rows, or
//! everything. Positions are in the grid's shown order (after sorting and filtering).

use std::ops::Range;

/// A cell, by its shown row and its column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Cell {
    /// The row's position in the grid.
    pub row: usize,
    /// The column's index.
    pub column: usize,
}

impl Cell {
    /// The cell at `row` and `column`.
    pub fn new(row: usize, column: usize) -> Cell {
        Cell { row, column }
    }
}

/// What a selection covers besides its cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionKind {
    /// The rectangle between the anchor and the cursor.
    #[default]
    Cells,
    /// Whole rows, from the anchor's row to the cursor's.
    Rows,
    /// Every row and column, including rows that arrive later.
    All,
}

/// A move of the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// One row up.
    Up,
    /// One row down.
    Down,
    /// One column left.
    Left,
    /// One column right.
    Right,
    /// Up by this many rows.
    PageUp(usize),
    /// Down by this many rows.
    PageDown(usize),
    /// To the first column.
    RowStart,
    /// To the last column.
    RowEnd,
    /// To the first row.
    Top,
    /// To the last row.
    Bottom,
}

/// The selection of a grid: the anchor where it started, the cursor where it ends, and what it
/// covers. A single cell is a selection whose anchor is its cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    anchor: Cell,
    cursor: Cell,
    kind: SelectionKind,
}

impl Selection {
    /// Only `cell`.
    pub fn cell(cell: Cell) -> Selection {
        Selection {
            anchor: cell,
            cursor: cell,
            kind: SelectionKind::Cells,
        }
    }

    /// The cell the keyboard moves from.
    pub fn cursor(&self) -> Cell {
        self.cursor
    }

    /// Where the selection started.
    pub fn anchor(&self) -> Cell {
        self.anchor
    }

    /// What the selection covers.
    pub fn kind(&self) -> SelectionKind {
        self.kind
    }

    /// Moves the cursor in a grid of `rows` by `columns`. Without `extend`, the selection
    /// becomes the new cursor cell; with it, the range grows or shrinks from the anchor, and
    /// whole rows stay whole rows.
    pub fn apply(&mut self, motion: Motion, extend: bool, rows: usize, columns: usize) {
        if rows == 0 || columns == 0 {
            return;
        }
        let last_row = rows - 1;
        let last_column = columns - 1;
        let Cell { row, column } = self.clamped(rows, columns).cursor;
        let cursor = match motion {
            Motion::Up => Cell::new(row.saturating_sub(1), column),
            Motion::Down => Cell::new((row + 1).min(last_row), column),
            Motion::Left => Cell::new(row, column.saturating_sub(1)),
            Motion::Right => Cell::new(row, (column + 1).min(last_column)),
            Motion::PageUp(page) => Cell::new(row.saturating_sub(page.max(1)), column),
            Motion::PageDown(page) => {
                Cell::new(row.saturating_add(page.max(1)).min(last_row), column)
            }
            Motion::RowStart => Cell::new(row, 0),
            Motion::RowEnd => Cell::new(row, last_column),
            Motion::Top => Cell::new(0, column),
            Motion::Bottom => Cell::new(last_row, column),
        };
        if extend {
            if self.kind == SelectionKind::All {
                self.kind = SelectionKind::Cells;
            }
            self.cursor = cursor;
        } else {
            *self = Selection::cell(cursor);
        }
    }

    /// A click on `cell`: selects it, or with `extend` stretches the range from the anchor to it.
    pub fn click(&mut self, cell: Cell, extend: bool) {
        if extend {
            if self.kind == SelectionKind::All {
                self.kind = SelectionKind::Cells;
            }
            self.cursor = cell;
        } else {
            *self = Selection::cell(cell);
        }
    }

    /// A click on the number of `row`: selects the row, or with `extend` the rows from the
    /// anchor's to it.
    pub fn click_row(&mut self, row: usize, extend: bool) {
        let column = self.cursor.column;
        if !extend {
            self.anchor = Cell::new(row, column);
        }
        self.cursor = Cell::new(row, column);
        self.kind = SelectionKind::Rows;
    }

    /// Selects the whole rows the selection touches.
    pub fn select_rows(&mut self) {
        self.kind = SelectionKind::Rows;
    }

    /// Selects every cell, including rows that arrive later.
    pub fn select_all(&mut self) {
        self.kind = SelectionKind::All;
    }

    /// The same selection kept inside a grid of `rows` by `columns`, after rows were filtered
    /// out or the result was replaced.
    pub fn clamped(&self, rows: usize, columns: usize) -> Selection {
        let clamp = |cell: Cell| {
            Cell::new(
                cell.row.min(rows.saturating_sub(1)),
                cell.column.min(columns.saturating_sub(1)),
            )
        };
        Selection {
            anchor: clamp(self.anchor),
            cursor: clamp(self.cursor),
            kind: self.kind,
        }
    }

    /// The rows and columns the selection covers in a grid of `rows` by `columns`, or `None` in
    /// an empty grid.
    pub fn bounds(&self, rows: usize, columns: usize) -> Option<(Range<usize>, Range<usize>)> {
        if rows == 0 || columns == 0 {
            return None;
        }
        let Selection {
            anchor,
            cursor,
            kind,
        } = self.clamped(rows, columns);
        let span = |a: usize, b: usize| a.min(b)..a.max(b) + 1;
        Some(match kind {
            SelectionKind::Cells => (
                span(anchor.row, cursor.row),
                span(anchor.column, cursor.column),
            ),
            SelectionKind::Rows => (span(anchor.row, cursor.row), 0..columns),
            SelectionKind::All => (0..rows, 0..columns),
        })
    }

    /// Whether the selection covers `cell` in a grid of `rows` by `columns`.
    pub fn contains(&self, cell: Cell, rows: usize, columns: usize) -> bool {
        self.bounds(rows, columns)
            .is_some_and(|(row_range, column_range)| {
                row_range.contains(&cell.row) && column_range.contains(&cell.column)
            })
    }

    /// Whether the selection is one cell.
    pub fn is_single_cell(&self) -> bool {
        self.kind == SelectionKind::Cells && self.anchor == self.cursor
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const ROWS: usize = 100;
    const COLUMNS: usize = 5;

    fn moved(selection: &mut Selection, motion: Motion, extend: bool) -> Cell {
        selection.apply(motion, extend, ROWS, COLUMNS);
        selection.cursor()
    }

    #[test]
    fn the_cursor_moves_and_stops_at_the_edges() {
        let mut selection = Selection::default();
        assert_eq!(moved(&mut selection, Motion::Up, false), Cell::new(0, 0));
        assert_eq!(moved(&mut selection, Motion::Left, false), Cell::new(0, 0));
        assert_eq!(moved(&mut selection, Motion::Down, false), Cell::new(1, 0));
        assert_eq!(moved(&mut selection, Motion::Right, false), Cell::new(1, 1));
        assert_eq!(
            moved(&mut selection, Motion::RowEnd, false),
            Cell::new(1, 4)
        );
        assert_eq!(moved(&mut selection, Motion::Right, false), Cell::new(1, 4));
        assert_eq!(
            moved(&mut selection, Motion::RowStart, false),
            Cell::new(1, 0)
        );
        assert_eq!(
            moved(&mut selection, Motion::PageDown(30), false),
            Cell::new(31, 0)
        );
        assert_eq!(
            moved(&mut selection, Motion::PageUp(30), false),
            Cell::new(1, 0)
        );
        assert_eq!(
            moved(&mut selection, Motion::PageUp(30), false),
            Cell::new(0, 0)
        );
        assert_eq!(
            moved(&mut selection, Motion::PageDown(0), false),
            Cell::new(1, 0)
        );
        assert_eq!(
            moved(&mut selection, Motion::Bottom, false),
            Cell::new(99, 0)
        );
        assert_eq!(moved(&mut selection, Motion::Down, false), Cell::new(99, 0));
        assert_eq!(
            moved(&mut selection, Motion::PageDown(30), false),
            Cell::new(99, 0)
        );
        assert_eq!(moved(&mut selection, Motion::Top, false), Cell::new(0, 0));
        assert!(selection.is_single_cell());
    }

    #[test]
    fn extending_grows_a_range_from_the_anchor() {
        let mut selection = Selection::cell(Cell::new(5, 1));
        moved(&mut selection, Motion::Down, true);
        moved(&mut selection, Motion::Right, true);
        assert_eq!(selection.anchor(), Cell::new(5, 1));
        assert_eq!(selection.bounds(ROWS, COLUMNS), Some((5..7, 1..3)));
        assert!(selection.contains(Cell::new(6, 2), ROWS, COLUMNS));
        assert!(!selection.contains(Cell::new(7, 2), ROWS, COLUMNS));
        assert!(!selection.is_single_cell());
        // Back past the anchor: the range flips.
        moved(&mut selection, Motion::Top, true);
        moved(&mut selection, Motion::RowStart, true);
        assert_eq!(selection.bounds(ROWS, COLUMNS), Some((0..6, 0..2)));
        // A plain move collapses it.
        moved(&mut selection, Motion::Down, false);
        assert_eq!(selection.bounds(ROWS, COLUMNS), Some((1..2, 0..1)));
    }

    #[test]
    fn rows_stay_whole_and_all_covers_everything() {
        let mut selection = Selection::cell(Cell::new(3, 2));
        selection.select_rows();
        assert_eq!(selection.kind(), SelectionKind::Rows);
        moved(&mut selection, Motion::Down, true);
        assert_eq!(selection.bounds(ROWS, COLUMNS), Some((3..5, 0..5)));

        selection.select_all();
        assert_eq!(selection.bounds(ROWS, COLUMNS), Some((0..100, 0..5)));
        assert_eq!(
            selection.bounds(200, COLUMNS),
            Some((0..200, 0..5)),
            "later rows too"
        );
        // Extending from "all" starts a range at the anchor again.
        moved(&mut selection, Motion::Up, true);
        assert_eq!(selection.kind(), SelectionKind::Cells);

        selection.select_all();
        selection.click(Cell::new(9, 4), true);
        assert_eq!(selection.kind(), SelectionKind::Cells);
        assert_eq!(selection.bounds(ROWS, COLUMNS), Some((3..10, 2..5)));
    }

    #[test]
    fn clicks_select_cells_ranges_and_rows() {
        let mut selection = Selection::default();
        selection.click(Cell::new(4, 1), false);
        assert!(selection.is_single_cell());
        selection.click(Cell::new(2, 3), true);
        assert_eq!(selection.bounds(ROWS, COLUMNS), Some((2..5, 1..4)));
        selection.click_row(7, false);
        assert_eq!(selection.bounds(ROWS, COLUMNS), Some((7..8, 0..5)));
        selection.click_row(9, true);
        assert_eq!(selection.bounds(ROWS, COLUMNS), Some((7..10, 0..5)));
        assert_eq!(selection.cursor(), Cell::new(9, 3));
    }

    #[test]
    fn an_empty_grid_has_nothing_selected() {
        let mut selection = Selection::cell(Cell::new(10, 10));
        selection.apply(Motion::Down, false, 0, 3);
        assert_eq!(selection.cursor(), Cell::new(10, 10), "nothing to move in");
        assert_eq!(selection.bounds(0, 3), None);
        assert_eq!(selection.bounds(3, 0), None);
        assert!(!selection.contains(Cell::default(), 0, 0));
        // Rows filtered away: the selection is kept inside what is left.
        assert_eq!(selection.bounds(4, 2), Some((3..4, 1..2)));
        assert_eq!(selection.clamped(4, 2).cursor(), Cell::new(3, 1));
    }

    fn motion() -> impl Strategy<Value = Motion> {
        prop_oneof![
            Just(Motion::Up),
            Just(Motion::Down),
            Just(Motion::Left),
            Just(Motion::Right),
            (0usize..50).prop_map(Motion::PageUp),
            (0usize..50).prop_map(Motion::PageDown),
            Just(Motion::RowStart),
            Just(Motion::RowEnd),
            Just(Motion::Top),
            Just(Motion::Bottom),
        ]
    }

    proptest! {
        #[test]
        fn the_cursor_and_anchor_stay_in_the_grid_and_the_range_holds_both(
            moves in proptest::collection::vec((motion(), any::<bool>()), 0..40),
            rows in 1usize..60,
            columns in 1usize..8,
        ) {
            let mut selection = Selection::default();
            for (motion, extend) in moves {
                selection.apply(motion, extend, rows, columns);
                let Cell { row, column } = selection.cursor();
                prop_assert!(row < rows && column < columns);
                let (row_range, column_range) = selection.bounds(rows, columns).unwrap();
                prop_assert!(row_range.contains(&row) && column_range.contains(&column));
                let anchor = selection.anchor();
                prop_assert!(row_range.contains(&anchor.row) && column_range.contains(&anchor.column));
            }
        }
    }
}
