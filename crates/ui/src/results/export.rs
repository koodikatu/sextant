//! Exporting a result to a file: CSV, JSON or SQL `INSERT` statements.
//!
//! "Export results…" opens one small dialog ([`ExportDialog`]) with the format, its two or
//! three options, which rows, and the file. The export runs in the background while the
//! results panel shows its progress and a way to cancel it, and a notification says where the
//! file went. Its model, [`ExportForm`], and the export itself are tested without a window.
//!
//! An export writes either the rows fetched into the grid, in the order and with the filter
//! shown, or every row of the query, which then runs again on the same connection and streams
//! straight to the file. Only a query that only reads runs again
//! ([`sextant_pg::sql::safety::only_reads`]).

mod dialog;
mod form;
mod job;

use std::rc::Rc;

use gpui_kit::App;
use sextant_pg::sql::Script;

use super::source::ScriptEvents;

pub use dialog::{ExportDialog, open_dialog};
pub use form::{
    ExportChoices, ExportForm, ExportProblem, ExportRequest, ExportRows, FormatKind,
    MAX_BATCH_ROWS, ResultInfo, file_stem_for_table,
};
pub use job::{CHUNK_ROWS, ExportEnd, ExportFailure, ExportSource, Progress, run};

/// Runs `script`, a statement of the results shown, again on the connection it ran on, and
/// returns its events. `None` when that connection is closed.
pub type Rerun = Rc<dyn Fn(Script, &mut App) -> Option<Box<dyn ScriptEvents>>>;
