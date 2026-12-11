//! The results panel: what a script returns, as it streams in, in a virtualized grid per
//! result.
//!
//! [`ResultsPanel`] reads a script's events ([`sextant_pg::Execution`]) and shows each result
//! set as a tab. Rows appear as they arrive; fetching pauses at the fetch limit, so memory
//! stays bounded, until the user fetches more or cancels. Everything in the grid works from
//! the keyboard: moving, selecting cells, ranges and rows, copying in several formats, sorting
//! and filtering the fetched rows, resizing columns and opening the cell viewer.
//!
//! A result that comes straight from one table with a key can be edited in place: changes are
//! staged and highlighted, reviewed as the exact SQL, and applied in one transaction (see
//! [`editing`]). A cell of an enum column is edited by picking one of the type's labels.

//!
//! A result can be exported to a file, as CSV, JSON or SQL `INSERT` statements: its fetched
//! rows, or all of them with the query run again (see [`export`]).

pub mod editing;
mod enum_picker;
pub mod export;
mod grid;
mod panel;
mod review;
mod selection;
mod set;
mod source;
#[cfg(test)]
pub(crate) mod tests;
mod viewer;

use gpui_kit::{App, actions};

pub use grid::ResultGrid;
pub use panel::{ResultsPanel, with_fetch_size};
pub use selection::{Cell, Motion, Selection, SelectionKind};
pub use set::{
    ApplyFailure, CopyJob, FetchState, MAX_ROWS, OrderDone, OrderJob, ResultSet, StagedCell,
};
pub use source::ScriptEvents;

use crate::commands::{self, CommandSpec};

/// The key context of the results panel. Its bindings apply while it has focus.
pub const KEY_CONTEXT: &str = "Results";

actions!(
    results,
    [
        /// Move the cursor one row up.
        MoveUp,
        /// Move the cursor one row down.
        MoveDown,
        /// Move the cursor one column left.
        MoveLeft,
        /// Move the cursor one column right.
        MoveRight,
        /// Move the cursor one page up.
        MovePageUp,
        /// Move the cursor one page down.
        MovePageDown,
        /// Move the cursor to the first column.
        MoveToRowStart,
        /// Move the cursor to the last column.
        MoveToRowEnd,
        /// Move the cursor to the first row.
        MoveToTop,
        /// Move the cursor to the last row.
        MoveToBottom,
        /// Extend the selection one row up.
        SelectUp,
        /// Extend the selection one row down.
        SelectDown,
        /// Extend the selection one column left.
        SelectLeft,
        /// Extend the selection one column right.
        SelectRight,
        /// Extend the selection one page up.
        SelectPageUp,
        /// Extend the selection one page down.
        SelectPageDown,
        /// Extend the selection to the first column.
        SelectToRowStart,
        /// Extend the selection to the last column.
        SelectToRowEnd,
        /// Extend the selection to the first row.
        SelectToTop,
        /// Extend the selection to the last row.
        SelectToBottom,
        /// Select the whole rows of the selection.
        SelectRows,
        /// Select every row and column.
        SelectAll,
        /// Copy the selection as tab-separated values, with the column names.
        CopyWithHeaders,
        /// Copy the selection as CSV.
        CopyAsCsv,
        /// Copy the selection as JSON.
        CopyAsJson,
        /// Copy the selection as SQL values.
        CopyAsSqlValues,
        /// Show the value under the cursor in full, in a dialog that also edits it when the cell
        /// can be edited.
        OpenCellViewer,
        /// Sort by the cursor's column: ascending, descending, then unsorted.
        SortByColumn,
        /// Move focus to the filter box, which shows only rows containing its text.
        FilterRows,
        /// Make the cursor's column wider.
        WidenColumn,
        /// Make the cursor's column narrower.
        NarrowColumn,
        /// Fit the cursor's column to its values.
        FitColumn,
        /// Show the next result.
        NextResult,
        /// Show the previous result.
        PreviousResult,
        /// Fetch more rows of a result that stopped at the fetch limit.
        FetchMore,
        /// Cancel the running query. The rows fetched so far stay.
        CancelQuery,
        /// Edit the value under the cursor in place.
        EditCell,
        /// Edit the value under the cursor in the value dialog, for long or multi-line values.
        /// It opens the same dialog as [`OpenCellViewer`].
        EditCellInEditor,
        /// Set the selected cells to NULL.
        SetCellNull,
        /// Add a new row after the others.
        AddRow,
        /// Delete the selected rows.
        DeleteRows,
        /// Discard the changes of the selected rows.
        DiscardRowChanges,
        /// Discard every change of the result.
        DiscardAllChanges,
        /// Review the SQL of the changes, then apply them.
        ReviewChanges,
        /// Export the result shown to a CSV, JSON or SQL file.
        ExportResults,
        /// Cancel the running export.
        CancelExport,
    ]
);

/// Registers the results panel's commands and their default shortcuts. Called by
/// [`crate::init`].
///
/// Plain copy is the app-wide `input::Copy` command (`secondary-c`): in the grid it copies the
/// selection as tab-separated values.
///
/// The grid has no text to edit, so plain arrows, `home`, `end` and the page keys move the
/// cursor, and `shift` extends the selection, as in a spreadsheet. `alt` with a letter or an
/// arrow works on the column; `escape` cancels a running query, or else a running export.
/// Editing follows spreadsheets too: `f2` edits the cell, `delete` deletes rows, and
/// `secondary-s` reviews the changes.
///
/// Exporting works wherever focus is in the workspace, so it is in the palette from the editor
/// too: `secondary-shift-e` opens the export dialog for the result shown.
pub(crate) fn init(cx: &mut App) {
    let command = |spec: CommandSpec| spec.context(KEY_CONTEXT);
    let anywhere = |spec: CommandSpec| spec.context(crate::workspace::KEY_CONTEXT);
    commands::register(
        cx,
        [
            anywhere(CommandSpec::new(ExportResults, |cx| {
                crate::t!(cx, "command-results-export")
            }))
            .default_keys(&["secondary-shift-e"]),
            anywhere(CommandSpec::new(CancelExport, |cx| {
                crate::t!(cx, "command-results-cancel-export")
            })),
            command(CommandSpec::new(MoveUp, |cx| {
                crate::t!(cx, "command-results-move-up")
            }))
            .default_keys(&["up"]),
            command(CommandSpec::new(MoveDown, |cx| {
                crate::t!(cx, "command-results-move-down")
            }))
            .default_keys(&["down"]),
            command(CommandSpec::new(MoveLeft, |cx| {
                crate::t!(cx, "command-results-move-left")
            }))
            .default_keys(&["left"]),
            command(CommandSpec::new(MoveRight, |cx| {
                crate::t!(cx, "command-results-move-right")
            }))
            .default_keys(&["right"]),
            command(CommandSpec::new(MovePageUp, |cx| {
                crate::t!(cx, "command-results-move-page-up")
            }))
            .default_keys(&["pageup"]),
            command(CommandSpec::new(MovePageDown, |cx| {
                crate::t!(cx, "command-results-move-page-down")
            }))
            .default_keys(&["pagedown"]),
            command(CommandSpec::new(MoveToRowStart, |cx| {
                crate::t!(cx, "command-results-move-to-row-start")
            }))
            .default_keys(&["home"]),
            command(CommandSpec::new(MoveToRowEnd, |cx| {
                crate::t!(cx, "command-results-move-to-row-end")
            }))
            .default_keys(&["end"]),
            command(CommandSpec::new(MoveToTop, |cx| {
                crate::t!(cx, "command-results-move-to-top")
            }))
            .default_keys(&["secondary-home", "secondary-up"]),
            command(CommandSpec::new(MoveToBottom, |cx| {
                crate::t!(cx, "command-results-move-to-bottom")
            }))
            .default_keys(&["secondary-end", "secondary-down"]),
            command(CommandSpec::new(SelectUp, |cx| {
                crate::t!(cx, "command-results-select-up")
            }))
            .default_keys(&["shift-up"]),
            command(CommandSpec::new(SelectDown, |cx| {
                crate::t!(cx, "command-results-select-down")
            }))
            .default_keys(&["shift-down"]),
            command(CommandSpec::new(SelectLeft, |cx| {
                crate::t!(cx, "command-results-select-left")
            }))
            .default_keys(&["shift-left"]),
            command(CommandSpec::new(SelectRight, |cx| {
                crate::t!(cx, "command-results-select-right")
            }))
            .default_keys(&["shift-right"]),
            command(CommandSpec::new(SelectPageUp, |cx| {
                crate::t!(cx, "command-results-select-page-up")
            }))
            .default_keys(&["shift-pageup"]),
            command(CommandSpec::new(SelectPageDown, |cx| {
                crate::t!(cx, "command-results-select-page-down")
            }))
            .default_keys(&["shift-pagedown"]),
            command(CommandSpec::new(SelectToRowStart, |cx| {
                crate::t!(cx, "command-results-select-to-row-start")
            }))
            .default_keys(&["shift-home"]),
            command(CommandSpec::new(SelectToRowEnd, |cx| {
                crate::t!(cx, "command-results-select-to-row-end")
            }))
            .default_keys(&["shift-end"]),
            command(CommandSpec::new(SelectToTop, |cx| {
                crate::t!(cx, "command-results-select-to-top")
            }))
            .default_keys(&["secondary-shift-home", "secondary-shift-up"]),
            command(CommandSpec::new(SelectToBottom, |cx| {
                crate::t!(cx, "command-results-select-to-bottom")
            }))
            .default_keys(&["secondary-shift-end", "secondary-shift-down"]),
            command(CommandSpec::new(SelectRows, |cx| {
                crate::t!(cx, "command-results-select-rows")
            }))
            .default_keys(&["shift-space"]),
            command(CommandSpec::new(SelectAll, |cx| {
                crate::t!(cx, "command-results-select-all")
            }))
            .default_keys(&["secondary-a"]),
            command(CommandSpec::new(CopyWithHeaders, |cx| {
                crate::t!(cx, "command-results-copy-with-headers")
            }))
            .default_keys(&["secondary-shift-c"]),
            command(CommandSpec::new(CopyAsCsv, |cx| {
                crate::t!(cx, "command-results-copy-as-csv")
            }))
            .default_keys(&["secondary-alt-c"]),
            command(CommandSpec::new(CopyAsJson, |cx| {
                crate::t!(cx, "command-results-copy-as-json")
            }))
            .default_keys(&["secondary-alt-j"]),
            command(CommandSpec::new(CopyAsSqlValues, |cx| {
                crate::t!(cx, "command-results-copy-as-sql-values")
            }))
            .default_keys(&["secondary-alt-v"]),
            command(CommandSpec::new(OpenCellViewer, |cx| {
                crate::t!(cx, "command-results-open-cell-viewer")
            }))
            .default_keys(&["enter", "shift-enter"]),
            command(CommandSpec::new(SortByColumn, |cx| {
                crate::t!(cx, "command-results-sort-by-column")
            }))
            .default_keys(&["alt-s"]),
            command(CommandSpec::new(FilterRows, |cx| {
                crate::t!(cx, "command-results-filter-rows")
            }))
            .default_keys(&["secondary-f"]),
            command(CommandSpec::new(WidenColumn, |cx| {
                crate::t!(cx, "command-results-widen-column")
            }))
            .default_keys(&["alt-right"]),
            command(CommandSpec::new(NarrowColumn, |cx| {
                crate::t!(cx, "command-results-narrow-column")
            }))
            .default_keys(&["alt-left"]),
            command(CommandSpec::new(FitColumn, |cx| {
                crate::t!(cx, "command-results-fit-column")
            }))
            .default_keys(&["alt-="]),
            command(CommandSpec::new(NextResult, |cx| {
                crate::t!(cx, "command-results-next-result")
            }))
            .default_keys(&["alt-pagedown"]),
            command(CommandSpec::new(PreviousResult, |cx| {
                crate::t!(cx, "command-results-previous-result")
            }))
            .default_keys(&["alt-pageup"]),
            command(CommandSpec::new(FetchMore, |cx| {
                crate::t!(cx, "command-results-fetch-more")
            }))
            .default_keys(&["alt-m"]),
            command(CommandSpec::new(CancelQuery, |cx| {
                crate::t!(cx, "command-results-cancel-query")
            }))
            .default_keys(&["escape"]),
            command(CommandSpec::new(EditCell, |cx| {
                crate::t!(cx, "command-results-edit-cell")
            }))
            .default_keys(&["f2"]),
            command(CommandSpec::new(EditCellInEditor, |cx| {
                crate::t!(cx, "command-results-edit-cell-in-editor")
            }))
            .default_keys(&["shift-f2"]),
            command(CommandSpec::new(SetCellNull, |cx| {
                crate::t!(cx, "command-results-set-null")
            }))
            .default_keys(&["shift-delete", "secondary-shift-backspace"]),
            command(CommandSpec::new(AddRow, |cx| {
                crate::t!(cx, "command-results-add-row")
            }))
            .default_keys(&["alt-insert", "alt-n"]),
            command(CommandSpec::new(DeleteRows, |cx| {
                crate::t!(cx, "command-results-delete-rows")
            }))
            .default_keys(&["delete", "secondary-backspace"]),
            command(CommandSpec::new(DiscardRowChanges, |cx| {
                crate::t!(cx, "command-results-discard-row-changes")
            }))
            .default_keys(&["alt-z"]),
            command(CommandSpec::new(DiscardAllChanges, |cx| {
                crate::t!(cx, "command-results-discard-all-changes")
            }))
            .default_keys(&["alt-shift-z"]),
            command(CommandSpec::new(ReviewChanges, |cx| {
                crate::t!(cx, "command-results-review-changes")
            }))
            .default_keys(&["secondary-s"]),
        ],
    );
}
