//! Exporting results to a file: CSV, JSON or SQL `INSERT` statements, written row by row.
//!
//! An [`ExportWriter`] writes to any [`io::Write`] the caller gives it, one row at a time, so a
//! result of any size is exported in the memory of one row: it keeps nothing but the line it is
//! writing. Opening the file, and reading the rows from a buffer or a running query, is the
//! caller's job.
//!
//! Values are written in full, in their PostgreSQL text form ([`Value::write_text`]), with
//! timestamps with time zone shown in the session's time zone, the UTC offset included. The
//! formats follow what PostgreSQL itself reads back:
//!
//! - **CSV** (RFC 4180): fields quoted when they hold the delimiter, a quote or a line break,
//!   quotes doubled, lines ending in CRLF. As `COPY ... CSV` writes them, `NULL` is an empty
//!   field and an empty string is `""`, so `COPY ... FROM ... CSV` reads both back.
//! - **JSON**: an array of objects, or JSON Lines (one object per line), keyed by column name.
//!   Values are written as in [copy](super::copy_text): numbers, booleans, `NULL` and `json`
//!   values keep their JSON types, arrays become JSON arrays, everything else is a string.
//! - **SQL `INSERT`**: statements of up to [`InsertOptions::batch_rows`] rows each. Numbers and
//!   booleans are bare, everything else is a quoted literal of its text form, which PostgreSQL
//!   reads back as the same value into columns of the same types.

use std::borrow::Cow;
use std::io;

use crate::value::{TimeZone, Value};

use super::copy::{write_field, write_json_object, write_sql_literal};
use super::json;

/// The formats results are exported in, with their options.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    /// Comma-separated values (RFC 4180).
    Csv(CsvOptions),
    /// JSON: an array of objects, or one object per line.
    Json(JsonStyle),
    /// SQL `INSERT` statements.
    Insert(InsertOptions),
}

impl ExportFormat {
    /// The file name extension for the format, without the dot: `csv`, `json`, `jsonl` or
    /// `sql`.
    pub fn extension(&self) -> &'static str {
        match self {
            ExportFormat::Csv(_) => "csv",
            ExportFormat::Json(JsonStyle::Array) => "json",
            ExportFormat::Json(JsonStyle::Lines) => "jsonl",
            ExportFormat::Insert(_) => "sql",
        }
    }
}

/// How CSV is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CsvOptions {
    /// What separates the fields of a line.
    pub delimiter: CsvDelimiter,
    /// Whether the first line holds the column names.
    pub header: bool,
}

impl Default for CsvOptions {
    /// Commas, with a header line.
    fn default() -> Self {
        CsvOptions {
            delimiter: CsvDelimiter::Comma,
            header: true,
        }
    }
}

/// The field delimiters CSV can be written with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CsvDelimiter {
    /// `,`, the standard.
    #[default]
    Comma,
    /// `;`, what spreadsheets expect where the comma is the decimal separator.
    Semicolon,
    /// A tab.
    Tab,
    /// `|`.
    Pipe,
}

impl CsvDelimiter {
    /// Every delimiter, in the order they are offered.
    pub const ALL: [CsvDelimiter; 4] = [
        CsvDelimiter::Comma,
        CsvDelimiter::Semicolon,
        CsvDelimiter::Tab,
        CsvDelimiter::Pipe,
    ];

    /// The delimiter's character.
    pub fn char(self) -> char {
        match self {
            CsvDelimiter::Comma => ',',
            CsvDelimiter::Semicolon => ';',
            CsvDelimiter::Tab => '\t',
            CsvDelimiter::Pipe => '|',
        }
    }
}

/// How JSON is laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum JsonStyle {
    /// One JSON array with an object per row.
    #[default]
    Array,
    /// JSON Lines: one object per line, nothing around them.
    Lines,
}

/// How SQL `INSERT` statements are written.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InsertOptions {
    /// The table to insert into, as it is written in SQL: `orders`, `sales."Orders"`. It is
    /// written as it is.
    pub table: String,
    /// The most rows one `INSERT` statement inserts (at least one).
    pub batch_rows: usize,
}

impl InsertOptions {
    /// How many rows an `INSERT` statement inserts unless told otherwise.
    pub const DEFAULT_BATCH_ROWS: usize = 100;
}

/// Writes rows to `W` in an [`ExportFormat`], one row at a time.
///
/// Create it with the columns, write each row with [`ExportWriter::write_row`], then call
/// [`ExportWriter::finish`], which writes what closes the format (the `]` of a JSON array, the
/// `;` of the last `INSERT`) and flushes. Give it a buffered writer: it writes each row with one
/// call.
#[derive(Debug)]
pub struct ExportWriter<W: io::Write> {
    out: W,
    format: ExportFormat,
    /// JSON keys: the column names, made unique.
    keys: Vec<Cow<'static, str>>,
    /// `INSERT INTO table (columns) VALUES`.
    insert_head: String,
    time_zone: TimeZone,
    rows: u64,
    /// Rows in the `INSERT` statement being written.
    in_statement: usize,
    /// The line being written, kept to reuse its memory.
    line: String,
    /// A value's text form, kept to reuse its memory.
    text: String,
}

impl<W: io::Write> ExportWriter<W> {
    /// A writer of rows with columns `names` to `out`, in `format`. Timestamps with time zone
    /// are written in `time_zone`. Writes the CSV header line, or the `[` of a JSON array, at
    /// once.
    ///
    /// `INSERT` statements list the columns as `column_sql` gives them: as SQL identifiers,
    /// quoted where needed (the `pg` crate's `quote_identifier`). Without it, each name is
    /// written in double quotes, which is always correct.
    pub fn new(
        out: W,
        format: ExportFormat,
        names: &[&str],
        column_sql: Option<&[String]>,
        time_zone: TimeZone,
    ) -> io::Result<ExportWriter<W>> {
        let keys = match format {
            ExportFormat::Json(_) => json::unique_keys(names)
                .into_iter()
                .map(|key| Cow::Owned(key.into_owned()))
                .collect(),
            _ => Vec::new(),
        };
        let insert_head = match &format {
            ExportFormat::Insert(options) => {
                let columns: Vec<Cow<'_, str>> = match column_sql {
                    Some(columns) => columns.iter().map(|c| Cow::Borrowed(c.as_str())).collect(),
                    None => names
                        .iter()
                        .map(|name| Cow::Owned(format!("\"{}\"", name.replace('"', "\"\""))))
                        .collect(),
                };
                format!(
                    "INSERT INTO {} ({}) VALUES",
                    options.table,
                    columns.join(", ")
                )
            }
            _ => String::new(),
        };
        let mut writer = ExportWriter {
            out,
            format,
            keys,
            insert_head,
            time_zone,
            rows: 0,
            in_statement: 0,
            line: String::new(),
            text: String::new(),
        };
        match writer.format {
            ExportFormat::Csv(options) if options.header => {
                let delimiter = options.delimiter.char();
                for (i, name) in names.iter().enumerate() {
                    if i != 0 {
                        writer.line.push(delimiter);
                    }
                    write_field(&mut writer.line, name, delimiter);
                }
                writer.line.push_str("\r\n");
            }
            ExportFormat::Json(JsonStyle::Array) => writer.line.push('['),
            _ => {}
        }
        writer.flush_line()?;
        Ok(writer)
    }

    /// Writes one row: a value for each column, in column order.
    pub fn write_row<'a>(&mut self, values: impl IntoIterator<Item = &'a Value>) -> io::Result<()> {
        self.format_row(values).map_err(io::Error::other)?;
        self.rows += 1;
        self.flush_line()
    }

    fn format_row<'a>(&mut self, values: impl IntoIterator<Item = &'a Value>) -> std::fmt::Result {
        let line = &mut self.line;
        match &self.format {
            ExportFormat::Csv(options) => {
                let delimiter = options.delimiter.char();
                for (i, value) in values.into_iter().enumerate() {
                    if i != 0 {
                        line.push(delimiter);
                    }
                    if !value.is_null() {
                        self.text.clear();
                        value.write_text(&mut self.text, &self.time_zone)?;
                        write_field(line, &self.text, delimiter);
                    }
                }
                line.push_str("\r\n");
            }
            ExportFormat::Json(style) => {
                if *style == JsonStyle::Array {
                    line.push_str(if self.rows == 0 { "\n  " } else { ",\n  " });
                }
                write_json_object(line, &self.keys, values, &self.time_zone)?;
                if *style == JsonStyle::Lines {
                    line.push('\n');
                }
            }
            ExportFormat::Insert(options) => {
                let one_per_statement = options.batch_rows <= 1;
                if one_per_statement {
                    line.push_str(&self.insert_head);
                    line.push(' ');
                } else if self.in_statement == 0 {
                    line.push_str(&self.insert_head);
                    line.push('\n');
                } else {
                    line.push_str(",\n");
                }
                line.push('(');
                for (i, value) in values.into_iter().enumerate() {
                    if i != 0 {
                        line.push_str(", ");
                    }
                    write_sql_literal(line, value, &self.time_zone)?;
                }
                line.push(')');
                self.in_statement += 1;
                if self.in_statement >= options.batch_rows.max(1) {
                    line.push_str(";\n");
                    self.in_statement = 0;
                }
            }
        }
        Ok(())
    }

    /// How many rows were written.
    pub fn rows(&self) -> u64 {
        self.rows
    }

    /// Writes what closes the format, flushes, and returns the writer.
    pub fn finish(mut self) -> io::Result<W> {
        match self.format {
            ExportFormat::Json(JsonStyle::Array) => {
                self.line
                    .push_str(if self.rows == 0 { "]\n" } else { "\n]\n" });
            }
            ExportFormat::Insert(_) if self.in_statement > 0 => self.line.push_str(";\n"),
            _ => {}
        }
        self.flush_line()?;
        self.out.flush()?;
        Ok(self.out)
    }

    fn flush_line(&mut self) -> io::Result<()> {
        if !self.line.is_empty() {
            self.out.write_all(self.line.as_bytes())?;
            self.line.clear();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
