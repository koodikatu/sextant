//! Fetched results on the client: the rows of a result in a columnar buffer, their order after
//! sorting and filtering, and the text forms they are copied as.
//!
//! Nothing here runs a query or draws a grid: the query engine fills a [`RowBuffer`], the
//! results grid shows it through a [`RowOrder`], copy turns a selection into text with
//! [`copy_text`], and export writes rows to a file with an [`ExportWriter`].

mod buffer;
mod copy;
mod export;
mod json;
mod order;

pub use buffer::{RowBuffer, RowRef};
pub use copy::{CopyFormat, copy_text};
pub use export::{CsvDelimiter, CsvOptions, ExportFormat, ExportWriter, InsertOptions, JsonStyle};
pub use json::pretty_json;
pub use order::{RowFilter, RowOrder, SortDirection, SortKey, compare_values, order_rows};
