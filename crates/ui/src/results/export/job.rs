//! Running an export: rows from the grid's buffer, or from the query run again, written to a
//! file away from the UI thread.
//!
//! The rows go through in pieces: a piece of the fetched rows, or one batch of a running query
//! (at most [`DEFAULT_BATCH_ROWS`](sextant_pg::sql::DEFAULT_BATCH_ROWS) rows or 1 MiB, ADR
//! 0013). Each piece is written by a background task while the next one waits: the query engine
//! holds back the next batch until this one is written, so an export of any size takes the
//! memory of a few batches, and the UI thread never writes.

use std::cell::{Cell, RefCell};
use std::io;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{AppContext as _, AsyncApp};
use sextant_core::query::Column;
use sextant_core::results::{ExportFormat, ExportWriter, RowBuffer};
use sextant_core::value::TimeZone;
use sextant_pg::complete::quote_identifier;
use sextant_pg::{Event, Outcome, QueryError};

use super::super::source::ScriptEvents;

/// How many fetched rows a background task writes before the progress is shown.
pub const CHUNK_ROWS: usize = 10_000;

/// Where an export takes its rows from.
pub enum ExportSource {
    /// Rows of the grid's buffer: `positions` are their indexes, in the order to write them.
    Fetched {
        /// The fetched rows.
        rows: RowBuffer,
        /// The rows to write, by index into `rows`.
        positions: Vec<usize>,
    },
    /// The events of the query, running again. Its first result is written.
    Query(Box<dyn ScriptEvents>),
}

/// How an export ended.
#[derive(Clone, Debug, PartialEq)]
pub enum ExportEnd {
    /// Every row was written.
    Done {
        /// How many.
        rows: u64,
    },
    /// The user canceled it.
    Canceled,
    /// It failed.
    Failed(ExportFailure),
}

/// Why an export failed.
#[derive(Clone, Debug, PartialEq)]
pub enum ExportFailure {
    /// The file could not be written; the text is the system's reason.
    Write(String),
    /// The query failed, or could not run.
    Query(QueryError),
    /// The query returned no rows to write: it isn't a query.
    NoResult,
}

/// An export's progress, shared by the export and the panel that shows it.
#[derive(Default)]
pub struct Progress {
    written: Cell<u64>,
    canceled: Cell<bool>,
    cancel_query: RefCell<Option<Box<dyn Fn()>>>,
}

impl Progress {
    /// How many rows are written so far.
    pub fn written(&self) -> u64 {
        self.written.get()
    }

    /// Whether the export was canceled.
    pub fn is_canceled(&self) -> bool {
        self.canceled.get()
    }

    /// Cancels the export: it stops after the piece it writes, and a running query gets a
    /// cancel request at once.
    pub fn cancel(&self) {
        self.canceled.set(true);
        if let Some(cancel) = self.cancel_query.borrow().as_ref() {
            cancel();
        }
    }
}

/// Writes the rows of `source` in `format` to the writer `open` creates, with timestamps with
/// time zone in `time_zone`, reporting each piece written to `progress` and calling `notify`.
///
/// The file is opened, written and finished on background tasks.
pub async fn run<W, O>(
    source: ExportSource,
    format: ExportFormat,
    time_zone: TimeZone,
    open: O,
    progress: &Progress,
    notify: &dyn Fn(&mut AsyncApp),
    cx: &mut AsyncApp,
) -> ExportEnd
where
    W: io::Write + Send + 'static,
    O: FnOnce() -> io::Result<W> + Send + 'static,
{
    let target = Target {
        format,
        time_zone,
        progress,
        notify,
    };
    match source {
        ExportSource::Fetched { rows, positions } => {
            target.fetched(rows, positions, open, cx).await
        }
        ExportSource::Query(events) => target.query(events, open, cx).await,
    }
}

/// What every piece of an export needs.
struct Target<'a> {
    format: ExportFormat,
    time_zone: TimeZone,
    progress: &'a Progress,
    notify: &'a dyn Fn(&mut AsyncApp),
}

impl Target<'_> {
    async fn fetched<W, O>(
        &self,
        rows: RowBuffer,
        positions: Vec<usize>,
        open: O,
        cx: &mut AsyncApp,
    ) -> ExportEnd
    where
        W: io::Write + Send + 'static,
        O: FnOnce() -> io::Result<W> + Send + 'static,
    {
        let mut writer = match self.start(open, rows.columns(), cx).await {
            Ok(writer) => writer,
            Err(error) => return write_failed(&error),
        };
        let positions: Arc<[usize]> = positions.into();
        let mut done = 0;
        while done < positions.len() {
            if self.progress.is_canceled() {
                return ExportEnd::Canceled;
            }
            let end = (done + CHUNK_ROWS).min(positions.len());
            let (rows, positions) = (rows.clone(), positions.clone());
            let written = cx
                .background_spawn(async move {
                    for &position in positions.get(done..end).unwrap_or_default() {
                        if let Some(row) = rows.row(position) {
                            writer.write_row(row.values())?;
                        }
                    }
                    Ok::<_, io::Error>(writer)
                })
                .await;
            writer = match written {
                Ok(writer) => writer,
                Err(error) => return write_failed(&error),
            };
            done = end;
            self.report(writer.rows(), cx);
        }
        if self.progress.is_canceled() {
            return ExportEnd::Canceled;
        }
        finish(writer, cx).await
    }

    async fn query<W, O>(
        &self,
        mut events: Box<dyn ScriptEvents>,
        open: O,
        cx: &mut AsyncApp,
    ) -> ExportEnd
    where
        W: io::Write + Send + 'static,
        O: FnOnce() -> io::Result<W> + Send + 'static,
    {
        let cancel: Rc<dyn Fn()> = events.canceler().into();
        {
            let cancel = cancel.clone();
            *self.progress.cancel_query.borrow_mut() = Some(Box::new(move || cancel()));
        }
        if self.progress.is_canceled() {
            cancel();
        }
        let mut open = Some(open);
        let mut writer: Option<ExportWriter<W>> = None;
        // The first failure to write; once there is one, the query is canceled and its
        // remaining events are only read to the end.
        let mut failure: Option<ExportFailure> = None;
        let mut statement_error: Option<QueryError> = None;
        let mut outcome = None;
        // `Ended` is the last event of a script: the export doesn't wait for the stream to
        // close after it.
        while let Some(event) = events.next().await {
            if let Event::Ended(ended) = event {
                outcome = Some(ended);
                break;
            }
            if failure.is_some() || self.progress.is_canceled() {
                continue;
            }
            match event {
                Event::Columns { columns, .. } => {
                    if let Some(open) = open.take() {
                        match self.start(open, &columns, cx).await {
                            Ok(started) => writer = Some(started),
                            Err(error) => {
                                failure = Some(ExportFailure::Write(error.to_string()));
                                cancel();
                            }
                        }
                    }
                }
                Event::Rows { rows, .. } => {
                    if let Some(mut taken) = writer.take() {
                        let written = cx
                            .background_spawn(async move {
                                for row in &rows {
                                    taken.write_row(row)?;
                                }
                                Ok::<_, io::Error>(taken)
                            })
                            .await;
                        match written {
                            Ok(taken) => {
                                self.report(taken.rows(), cx);
                                writer = Some(taken);
                            }
                            Err(error) => {
                                failure = Some(ExportFailure::Write(error.to_string()));
                                cancel();
                            }
                        }
                    }
                }
                Event::Finished {
                    result: Err(failed),
                    ..
                } => statement_error = Some(failed.error),
                Event::Started { .. }
                | Event::Notice { .. }
                | Event::Finished { .. }
                | Event::Ended(_) => {}
            }
        }
        *self.progress.cancel_query.borrow_mut() = None;
        if let Some(failure) = failure {
            return ExportEnd::Failed(failure);
        }
        if self.progress.is_canceled() {
            return ExportEnd::Canceled;
        }
        match outcome {
            Some(Outcome::Completed) => match writer {
                Some(writer) => finish(writer, cx).await,
                None => ExportEnd::Failed(ExportFailure::NoResult),
            },
            Some(Outcome::Canceled) => ExportEnd::Canceled,
            Some(Outcome::Failed { .. }) => ExportEnd::Failed(ExportFailure::Query(
                statement_error.unwrap_or(QueryError::ConnectionLost),
            )),
            Some(Outcome::Interrupted(error)) => ExportEnd::Failed(ExportFailure::Query(error)),
            None => ExportEnd::Failed(ExportFailure::Query(QueryError::ConnectionLost)),
        }
    }

    /// Opens the file and writes what comes before the rows, in the background.
    async fn start<W, O>(
        &self,
        open: O,
        columns: &[Column],
        cx: &mut AsyncApp,
    ) -> io::Result<ExportWriter<W>>
    where
        W: io::Write + Send + 'static,
        O: FnOnce() -> io::Result<W> + Send + 'static,
    {
        let names: Vec<String> = columns.iter().map(|column| column.name.clone()).collect();
        let identifiers: Vec<String> = names
            .iter()
            .map(|name| quote_identifier(name).into_owned())
            .collect();
        let format = self.format.clone();
        let time_zone = self.time_zone.clone();
        cx.background_spawn(async move {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            ExportWriter::new(open()?, format, &names, Some(&identifiers), time_zone)
        })
        .await
    }

    fn report(&self, written: u64, cx: &mut AsyncApp) {
        self.progress.written.set(written);
        (self.notify)(cx);
    }
}

/// Writes what closes the format and flushes, in the background.
async fn finish<W>(writer: ExportWriter<W>, cx: &mut AsyncApp) -> ExportEnd
where
    W: io::Write + Send + 'static,
{
    let rows = writer.rows();
    match cx.background_spawn(async move { writer.finish() }).await {
        Ok(_) => ExportEnd::Done { rows },
        Err(error) => write_failed(&error),
    }
}

fn write_failed(error: &io::Error) -> ExportEnd {
    ExportEnd::Failed(ExportFailure::Write(error.to_string()))
}

#[cfg(test)]
mod tests;
