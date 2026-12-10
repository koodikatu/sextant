//! The grid's scrollbars never cover the end of a result: scrolled to its end, with the wheel
//! or the keyboard, a result wider and taller than the panel shows its last column, the end of
//! its header and its last row clear of both scrollbars.

use gpui_kit::{Bounds, Pixels, ScrollDelta, TestAppContext, point, px};

use super::super::grid::{GRID_HSCROLL, GRID_TABLE, cell_id, header_id};
use super::*;
use crate::theme::scale;

/// The columns of the wide result, each wider than a tenth of the panel.
const COLUMNS: usize = 12;
/// The rows of the tall result, many more than the panel shows.
const ROWS: usize = 200;

/// Shows a finished result of `COLUMNS` text columns of long values and `ROWS` rows, with the
/// cursor on its first cell.
fn show_wide_result(ws: &Harness, cx: &mut TestAppContext) {
    let script = Script::default();
    ws.show(cx, &script);
    script.send(Event::Started { statement: 0 });
    script.send(Event::Columns {
        statement: 0,
        columns: (0..COLUMNS)
            .map(|c| column(&format!("column_{c}"), "text"))
            .collect(),
    });
    script.send(Event::Rows {
        statement: 0,
        rows: (0..ROWS)
            .map(|r| {
                (0..COLUMNS)
                    .map(|c| Value::Text(format!("row {r}, column {c}: a long value")))
                    .collect()
            })
            .collect(),
    });
    script.send(Event::Finished {
        statement: 0,
        result: done(ROWS as u64, ROWS as u64),
    });
    script.send(Event::Ended(Outcome::Completed));
    ws.render(cx);
    assert_eq!(ws.fetched(cx), ROWS);
}

/// Where the scrollbars are in the last frame.
struct Scrollbars {
    /// The table: its rows and header.
    table: Bounds<Pixels>,
    /// Where the vertical scrollbar, drawn over the trailing edge of the table, starts.
    vertical_starts: Pixels,
}

fn scrollbars(window: &mut gpui_kit::Window) -> Scrollbars {
    let table = window.find(GRID_TABLE).bounds();
    Scrollbars {
        table,
        vertical_starts: table.right() - scale::SIZE_SCROLLBAR,
    }
}

/// The bounds of the element `id`, if it was drawn in the last frame.
fn drawn(window: &mut gpui_kit::Window, id: gpui_kit::ElementId) -> Option<Bounds<Pixels>> {
    window
        .try_find(id)
        .filter(|element| element.visible())
        .map(|element| element.bounds())
}

/// Checks that `cell`, which must be drawn, ends before the vertical scrollbar.
fn assert_clear_of_the_vertical_scrollbar(ws: &Harness, cx: &mut TestAppContext, cell: Cell) {
    cx.update_window(ws.window, |_, window, _| {
        let bars = scrollbars(window);
        let bounds = drawn(window, cell_id(cell)).unwrap_or_else(|| panic!("{cell:?} is drawn"));
        assert!(
            bounds.right() <= bars.vertical_starts,
            "{cell:?} ends at {:?}, under the vertical scrollbar, which starts at {:?}",
            bounds.right(),
            bars.vertical_starts,
        );
        assert!(
            bounds.left() >= bars.table.left(),
            "{cell:?} starts in view"
        );
    })
    .unwrap();
}

/// Checks that the last column's header and drawn cells end before the vertical scrollbar,
/// and that the last row's drawn cells end before the horizontal one.
fn assert_the_end_is_clear_of_the_scrollbars(ws: &Harness, cx: &mut TestAppContext) {
    let (last_row, last_column) = (ROWS - 1, COLUMNS - 1);
    cx.update_window(ws.window, |_, window, _| {
        let bars = scrollbars(window);
        let header = drawn(window, header_id(last_column)).expect("the last header is drawn");
        assert!(
            header.right() <= bars.vertical_starts,
            "the last header ends at {:?}, under the vertical scrollbar, which starts at {:?}",
            header.right(),
            bars.vertical_starts,
        );
        let column: Vec<_> = (0..ROWS)
            .filter_map(|row| drawn(window, cell_id(Cell::new(row, last_column))))
            .collect();
        assert!(column.len() > 1, "the last column is drawn");
        for cell in &column {
            assert!(
                cell.right() <= bars.vertical_starts,
                "a cell of the last column ends at {:?}, under the vertical scrollbar, which \
                 starts at {:?}",
                cell.right(),
                bars.vertical_starts,
            );
        }

        // The horizontal scrollbar has a strip of its own, below the rows.
        let horizontal = window.find(GRID_HSCROLL).bounds();
        assert_eq!(horizontal.size.height, scale::SIZE_SCROLLBAR);
        assert!(
            horizontal.top() >= bars.table.bottom(),
            "the horizontal scrollbar starts at {:?}, over the rows, which end at {:?}",
            horizontal.top(),
            bars.table.bottom(),
        );
        let row: Vec<_> = (0..COLUMNS)
            .filter_map(|column| drawn(window, cell_id(Cell::new(last_row, column))))
            .collect();
        assert!(!row.is_empty(), "the last row is drawn");
        for cell in &row {
            assert!(
                cell.bottom() <= horizontal.top() && cell.bottom() <= bars.table.bottom(),
                "a cell of the last row ends at {:?}, under the horizontal scrollbar, which \
                 starts at {:?}",
                cell.bottom(),
                horizontal.top(),
            );
            assert!(cell.top() >= bars.table.top(), "the last row is in view");
        }
    })
    .unwrap();
}

#[gpui_kit::test]
async fn the_wheel_scrolls_the_last_column_and_row_clear_of_the_scrollbars(
    cx: &mut TestAppContext,
) {
    let ws = Harness::open(cx).await;
    show_wide_result(&ws, cx);
    // Far past the end on both axes, one axis at a time, as a wheel or a trackpad does.
    for delta in [point(px(-100_000.), px(0.)), point(px(0.), px(-100_000.))] {
        cx.update_window(ws.window, |_, window, cx| {
            window.scroll(GRID_TABLE, ScrollDelta::Pixels(delta), cx);
        })
        .unwrap();
        ws.render(cx);
    }
    assert_the_end_is_clear_of_the_scrollbars(&ws, cx);
}

#[gpui_kit::test]
async fn moving_the_cursor_keeps_its_cell_clear_of_the_scrollbars(cx: &mut TestAppContext) {
    let ws = Harness::open(cx).await;
    show_wide_result(&ws, cx);
    // Every column the cursor moves to is revealed clear of the vertical scrollbar, not only
    // the last one.
    for column in 1..COLUMNS {
        ws.press(cx, "right");
        assert_eq!(ws.cursor(cx), Cell::new(0, column));
        assert_clear_of_the_vertical_scrollbar(&ws, cx, Cell::new(0, column));
    }
    ws.press(cx, "home");
    ws.press(cx, "end");
    assert_clear_of_the_vertical_scrollbar(&ws, cx, Cell::new(0, COLUMNS - 1));
    ws.press(cx, "secondary-end");
    assert_eq!(ws.cursor(cx), Cell::new(ROWS - 1, COLUMNS - 1));
    assert_the_end_is_clear_of_the_scrollbars(&ws, cx);
}
