//! The query engine: runs a script's statements one after another on a session, and streams
//! what each returns as it arrives.
//!
//! [`Session::execute`] starts a script and returns an [`Execution`], whose [`Event`]s tell the
//! UI when each statement starts, its columns, its rows in batches, the notices it raised, and
//! how it finished. The script stops at the first statement that fails.
//!
//! # Bounded memory
//!
//! Rows flow from the server to the UI through bounded channels only: the driver's response
//! channel, then the execution's event channel, which holds a few batches. When the UI stops
//! reading, the engine stops reading the driver, the driver stops reading the socket, and the
//! server waits until there is room. So a result of any size takes a few megabytes at most,
//! and the first rows are passed on as soon as they arrive. See ADR 0013.
//!
//! # Cancelling
//!
//! [`Execution::cancel`] stops the script: the running statement gets a PostgreSQL cancel
//! request, and no further statement starts. Rows still on their way are read and dropped, so
//! the server, which may be waiting for room to send them, sees the cancel request.

use std::future::poll_fn;
use std::io::Cursor;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, Stream};
use sextant_core::query::{Column, Row, TextPosition};
use sextant_core::transaction::TransactionState;
use sextant_core::value::Value;
use tokio::sync::mpsc;
use tokio_postgres::types::{Kind, ToSql, Type};

use crate::error::{Notice, QueryError};
use crate::operation::{CancelHandle, Control};
use crate::session::{Notices, Place, Session};
use crate::sql::{Script, Statement, StatementKind, autocommit};
use crate::value::RowDecoder;

/// Events that fit in the channel before the engine waits for the UI to read them.
const EVENT_CAPACITY: usize = 4;
/// Most bytes of row data, as the server sent it, in one [`Event::Rows`]. A batch reaches it
/// with the row that crosses it.
const BATCH_BYTES: usize = 1 << 20;
/// Size of the pieces `COPY ... FROM STDIN` data is sent in.
const COPY_CHUNK: usize = 64 * 1024;

/// What happens while a script runs, in order. Every statement that starts has a
/// [`Event::Started`] and a [`Event::Finished`]; the last event is always [`Event::Ended`].
/// Statements are numbered by their index in [`Script::statements`].
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The statement started.
    Started {
        /// The statement's index.
        statement: usize,
    },
    /// The statement returns rows with these columns. Comes before its rows, also when there
    /// are none.
    Columns {
        /// The statement's index.
        statement: usize,
        /// The result's columns.
        columns: Arc<[Column]>,
    },
    /// The next rows of the statement's result.
    Rows {
        /// The statement's index.
        statement: usize,
        /// The rows, in the order the server sent them.
        rows: Vec<Row>,
    },
    /// The server sent a notice while the statement ran.
    Notice {
        /// The statement's index.
        statement: usize,
        /// The notice.
        notice: Notice,
    },
    /// The statement finished.
    Finished {
        /// The statement's index.
        statement: usize,
        /// How it went.
        result: Result<Completion, Failure>,
    },
    /// The script ended; no more events follow.
    Ended(Outcome),
}

/// A statement that ran to the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    /// How many rows it returned.
    pub rows: u64,
    /// The row count the server reported: rows inserted, updated, deleted, copied or selected.
    /// 0 for statements that report none, such as `CREATE TABLE`.
    pub rows_affected: u64,
    /// How long it took, from start to the last row.
    pub duration: Duration,
}

/// A statement that failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// Why. [`QueryError::Canceled`] when the script was canceled while the statement ran.
    pub error: QueryError,
    /// Where in the script the server located the error, if it did.
    pub position: Option<TextPosition>,
}

/// How a script ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Every statement ran.
    Completed,
    /// The statement with this index failed, and the statements after it did not run.
    Failed {
        /// The failed statement's index.
        statement: usize,
    },
    /// The script was canceled: before it started, while a statement ran, or between two.
    Canceled,
    /// The script could not start or go on: the connection was lost before it started, or
    /// the runtime stopped.
    Interrupted(QueryError),
}

/// How a script runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExecuteOptions {
    /// With auto-commit on (the default), each statement commits on its own unless the script
    /// opens a transaction block. With it off, a statement that starts while no block is open
    /// opens one first, as `psql` does with `AUTOCOMMIT` off: the changes wait for a
    /// [`Session::commit`]. Transaction control and the statements PostgreSQL refuses to run in a
    /// block, such as `VACUUM`, never get one.
    pub auto_commit: bool,
}

impl Default for ExecuteOptions {
    fn default() -> Self {
        Self { auto_commit: true }
    }
}

/// A running script. Read its events with [`Execution::next`] until [`Event::Ended`].
///
/// The engine waits while the UI doesn't read, which holds the session; keep reading, or
/// cancel. Dropping an `Execution` does not stop the script: it runs to the end and its events
/// are dropped.
#[must_use = "a script runs whether or not its events are read"]
pub struct Execution {
    events: mpsc::Receiver<Event>,
    handle: CancelHandle,
    ended: bool,
}

impl Execution {
    /// The next event; `None` after [`Event::Ended`]. Any executor can await it.
    pub async fn next(&mut self) -> Option<Event> {
        if self.ended {
            return None;
        }
        let event = self
            .events
            .recv()
            .await
            // The task is gone without saying how it ended: only the runtime stops it.
            .unwrap_or(Event::Ended(Outcome::Interrupted(
                QueryError::RuntimeStopped,
            )));
        self.ended = matches!(event, Event::Ended(_));
        Some(event)
    }

    /// Stops the script. See [`CancelHandle::cancel`].
    pub fn cancel(&self) {
        self.handle.cancel();
    }

    /// A handle that cancels this script, for code that doesn't hold the execution itself.
    pub fn cancel_handle(&self) -> CancelHandle {
        self.handle.clone()
    }
}

impl std::fmt::Debug for Execution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Execution")
            .field("handle", &self.handle)
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Runs the statements of `script`, one after another, on this session.
    ///
    /// Each statement runs on its own, as if sent alone: in the session's open transaction if
    /// there is one, else in a transaction of its own, so `VACUUM` and `CREATE DATABASE` work,
    /// and `BEGIN` and `COMMIT` in the script do what they say. The script waits for the
    /// session's turn, like any operation, and keeps it until it ends. The SQL is never
    /// logged.
    pub fn execute(&self, script: Script) -> Execution {
        self.execute_with(script, ExecuteOptions::default())
    }

    /// Runs the statements of `script` like [`Session::execute`], with `options`.
    pub fn execute_with(&self, script: Script, options: ExecuteOptions) -> Execution {
        let control = self.control();
        let (sender, events) = mpsc::channel(EVENT_CAPACITY);
        let session = self.clone();
        let task_control = control.clone();
        let place = self.queue();
        self.runtime().tokio().spawn(async move {
            let events = Events { sender };
            let outcome = session
                .run_script(&task_control, place, &script, options, &events)
                .await;
            events.send(Event::Ended(outcome)).await;
        });
        Execution {
            events,
            handle: CancelHandle::new(control),
            ended: false,
        }
    }

    async fn run_script(
        &self,
        control: &Control,
        place: Place,
        script: &Script,
        options: ExecuteOptions,
        events: &Events,
    ) -> Outcome {
        let turn = match self.begin(control, place).await {
            Ok(turn) => turn,
            Err(QueryError::Canceled) => return Outcome::Canceled,
            Err(err) => return Outcome::Interrupted(err),
        };
        tracing::debug!(statements = script.statements().len(), "running a script");
        let mut notices = self.listen_for_notices();
        let mut outcome = Outcome::Completed;
        for (index, statement) in script.statements().iter().enumerate() {
            if control.is_canceled() {
                outcome = Outcome::Canceled;
                break;
            }
            events.send(Event::Started { statement: index }).await;
            let started = Instant::now();
            let mut run = Run {
                index,
                events,
                control,
                notices: &mut notices,
                rows: 0,
                batch_rows: script.batch_rows(),
            };
            let result = match self.open_block(options, script.sql(statement)).await {
                Ok(()) => run.statement(self, script, statement).await,
                Err(err) => Err(StatementError::Driver(err)),
            };
            self.statement_ran(script.sql(statement)).await;
            // Notices raised at the very end are on their way.
            self.settled().await;
            run.forward_notices().await;
            let rows = run.rows;
            let result = match result {
                Ok(rows_affected) => Ok(Completion {
                    rows,
                    rows_affected,
                    duration: started.elapsed(),
                }),
                // A stopping runtime closes connections as it goes: whatever the error says,
                // the runtime stopped (see `RuntimeHandle`).
                Err(_) if self.runtime().is_stopped() => Err(Failure {
                    error: QueryError::RuntimeStopped,
                    position: None,
                }),
                Err(StatementError::Canceled) => Err(Failure {
                    error: QueryError::Canceled,
                    position: None,
                }),
                Err(StatementError::Driver(err)) => Err(failure(
                    QueryError::from_driver(&err, control.is_canceled()),
                    script,
                    statement,
                )),
            };
            let stop = match &result {
                Ok(_) => None,
                Err(failed) if failed.error == QueryError::Canceled => Some(Outcome::Canceled),
                Err(failed) if failed.error == QueryError::RuntimeStopped => {
                    Some(Outcome::Interrupted(QueryError::RuntimeStopped))
                }
                Err(_) => Some(Outcome::Failed { statement: index }),
            };
            events
                .send(Event::Finished {
                    statement: index,
                    result,
                })
                .await;
            if let Some(stop) = stop {
                outcome = stop;
                break;
            }
        }
        drop(notices);
        self.end(control, turn).await;
        tracing::debug!(outcome = outcome_category(&outcome), "script ended");
        outcome
    }
}

impl Session {
    /// With auto-commit off, opens a transaction block for `sql` if it needs one and none is
    /// open.
    async fn open_block(
        &self,
        options: ExecuteOptions,
        sql: &str,
    ) -> Result<(), tokio_postgres::Error> {
        if options.auto_commit || !autocommit::needs_begin(sql) {
            return Ok(());
        }
        // The previous statement's `ReadyForQuery` may still be on its way.
        self.answered().await;
        if self.transaction() == TransactionState::Idle {
            self.client().batch_execute("BEGIN").await?;
        }
        Ok(())
    }
}

/// A [`Failure`], with the server's error position mapped to the script.
fn failure(error: QueryError, script: &Script, statement: &Statement) -> Failure {
    let position = match &error {
        QueryError::Server(server) => server
            .position
            .map(|position| script.server_position(statement, position)),
        _ => None,
    };
    Failure { error, position }
}

/// A short, stable name for how a script ended, safe to log.
fn outcome_category(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Completed => "completed",
        Outcome::Failed { .. } => "failed",
        Outcome::Canceled => "canceled",
        Outcome::Interrupted(_) => "interrupted",
    }
}

/// The sending end of an execution's events.
struct Events {
    sender: mpsc::Sender<Event>,
}

impl Events {
    /// Sends an event, waiting for room. If the [`Execution`] was dropped, the event is too.
    async fn send(&self, event: Event) {
        let _ = self.sender.send(event).await;
    }

    /// Sends rows, unless the script is canceled before there is room for them: then they are
    /// dropped, so the engine can read on to the end of the result and the server sees the
    /// cancel request.
    async fn send_rows(&self, control: &Control, event: Event) {
        tokio::select! {
            biased;
            () = control.canceled() => {}
            _ = self.sender.send(event) => {}
        }
    }
}

/// One statement being run.
struct Run<'a> {
    index: usize,
    events: &'a Events,
    control: &'a Control,
    notices: &'a mut Notices,
    /// Rows returned so far.
    rows: u64,
    /// Most rows in one [`Event::Rows`].
    batch_rows: usize,
}

/// How a statement failed.
#[derive(Debug)]
enum StatementError {
    Driver(tokio_postgres::Error),
    /// The script was canceled after the statement was prepared, before it ran.
    Canceled,
}

impl From<tokio_postgres::Error> for StatementError {
    fn from(err: tokio_postgres::Error) -> Self {
        StatementError::Driver(err)
    }
}

/// No parameters: scripts are sent as they are.
fn no_params() -> std::iter::Empty<&'static (dyn ToSql + Sync)> {
    std::iter::empty()
}

impl Run<'_> {
    /// Runs the statement and returns the row count the server reported.
    async fn statement(
        &mut self,
        session: &Session,
        script: &Script,
        statement: &Statement,
    ) -> Result<u64, StatementError> {
        let client = session.client();
        let sql = script.sql(statement);
        match &statement.kind {
            StatementKind::Sql => {
                let prepared = session.prepare(self.control, sql).await?;
                if self.control.is_canceled() {
                    return Err(StatementError::Canceled);
                }
                if prepared.columns().is_empty() {
                    return Ok(client.execute_raw(&prepared, no_params()).await?);
                }
                let decoder = RowDecoder::new(prepared.columns());
                self.columns(prepared.columns().iter().map(column).collect())
                    .await;
                let rows = client
                    .query_raw_with_result_formats(&prepared, no_params(), decoder.result_formats())
                    .await?;
                let mut rows = pin!(rows);
                self.stream(rows.as_mut(), |row| {
                    (decoder.decode(&row), row.raw_size_bytes())
                })
                .await?;
                Ok(rows.rows_affected().unwrap_or(self.rows))
            }
            StatementKind::CopyFromStdin { .. } => {
                let data = script.copy_data(statement).unwrap_or_default();
                let sink = client.copy_in::<str, Cursor<Vec<u8>>>(sql).await?;
                let mut sink = pin!(sink);
                for chunk in data.as_bytes().chunks(COPY_CHUNK) {
                    sink.send(Cursor::new(chunk.to_vec())).await?;
                }
                Ok(sink.as_mut().finish().await?)
            }
            StatementKind::CopyToStdout => {
                let output = client.copy_out(sql).await?;
                self.columns(vec![copy_column()]).await;
                self.stream(pin!(output), |line| {
                    let size = line.len();
                    (vec![copy_line(&line)], size)
                })
                .await?;
                Ok(self.rows)
            }
        }
    }

    async fn columns(&mut self, columns: Vec<Column>) {
        self.events
            .send(Event::Columns {
                statement: self.index,
                columns: columns.into(),
            })
            .await;
    }

    /// Passes the result on in batches until it ends: everything that has arrived, up to a
    /// batch, as soon as it is there.
    async fn stream<S, T>(
        &mut self,
        mut items: Pin<&mut S>,
        mut decode: impl FnMut(T) -> (Row, usize),
    ) -> Result<(), tokio_postgres::Error>
    where
        S: Stream<Item = Result<T, tokio_postgres::Error>> + ?Sized,
    {
        loop {
            let (rows, end) = next_batch(items.as_mut(), self.batch_rows, &mut decode).await;
            self.forward_notices().await;
            if !rows.is_empty() {
                self.rows += rows.len() as u64;
                let event = Event::Rows {
                    statement: self.index,
                    rows,
                };
                self.events.send_rows(self.control, event).await;
            }
            if let Some(end) = end {
                return end;
            }
        }
    }

    /// Sends the notices that have arrived.
    async fn forward_notices(&mut self) {
        while let Some(notice) = self.notices.try_next() {
            let event = Event::Notice {
                statement: self.index,
                notice,
            };
            self.events.send(event).await;
        }
    }
}

/// Waits for the next item, then takes every item that is ready too, up to a batch. Returns
/// the batch, and how the stream ended if it did.
async fn next_batch<S, T>(
    mut items: Pin<&mut S>,
    batch_rows: usize,
    decode: &mut impl FnMut(T) -> (Row, usize),
) -> (Vec<Row>, Option<Result<(), tokio_postgres::Error>>)
where
    S: Stream<Item = Result<T, tokio_postgres::Error>> + ?Sized,
{
    let mut rows = Vec::new();
    let mut bytes = 0;
    let mut end = None;
    poll_fn(|cx| {
        while rows.len() < batch_rows && bytes < BATCH_BYTES {
            match items.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(item))) => {
                    let (row, size) = decode(item);
                    rows.push(row);
                    bytes += size;
                }
                Poll::Ready(Some(Err(err))) => {
                    end = Some(Err(err));
                    break;
                }
                Poll::Ready(None) => {
                    end = Some(Ok(()));
                    break;
                }
                Poll::Pending if rows.is_empty() => return Poll::Pending,
                Poll::Pending => break,
            }
        }
        Poll::Ready(())
    })
    .await;
    (rows, end)
}

/// A result column as the driver describes it.
fn column(column: &tokio_postgres::Column) -> Column {
    Column {
        name: column.name().to_owned(),
        type_oid: column.type_().oid(),
        type_name: column.type_().name().to_owned(),
        table_oid: column.table_oid(),
        column_id: column.column_id(),
        enum_labels: enum_labels(column.type_()),
    }
}

/// The labels of `ty`, in their sort order, when it is an enum or a domain over one. The type
/// lookup (ADR 0021) reads them from the catalog with the rest of the type.
fn enum_labels(ty: &Type) -> Option<Vec<String>> {
    match ty.kind() {
        Kind::Enum(labels) => Some(labels.clone()),
        Kind::Domain(base) => enum_labels(base),
        _ => None,
    }
}

/// The one column of `COPY ... TO STDOUT` output: each line, as text.
fn copy_column() -> Column {
    Column {
        name: "COPY".to_owned(),
        type_oid: Type::TEXT.oid(),
        type_name: Type::TEXT.name().to_owned(),
        table_oid: None,
        column_id: None,
        enum_labels: None,
    }
}

/// One line of `COPY ... TO STDOUT` output: the server sends a line at a time, ending in a
/// line break, which is left out.
fn copy_line(data: &[u8]) -> Value {
    let line = data.strip_suffix(b"\n").unwrap_or(data);
    Value::Text(String::from_utf8_lossy(line).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ServerError;

    #[test]
    fn copy_lines_lose_their_line_break_only() {
        assert_eq!(copy_line(b"1\tx\n"), Value::Text("1\tx".into()));
        assert_eq!(copy_line(b"a\r\n"), Value::Text("a\r".into()));
        assert_eq!(copy_line(b"no break"), Value::Text("no break".into()));
        assert_eq!(copy_column().type_name, "text");
        assert_eq!(copy_column().enum_labels, None);
    }

    #[test]
    fn enums_and_domains_over_them_carry_their_labels() {
        let labels = vec!["sad".to_owned(), "ok".to_owned(), "happy".to_owned()];
        let mood = Type::new(
            "mood".into(),
            70_000,
            Kind::Enum(labels.clone()),
            "public".into(),
        );
        let cheerful = Type::new(
            "cheerful".into(),
            70_001,
            Kind::Domain(mood.clone()),
            "public".into(),
        );
        let cheerier = Type::new(
            "cheerier".into(),
            70_002,
            Kind::Domain(cheerful.clone()),
            "public".into(),
        );
        let moods = Type::new(
            "_mood".into(),
            70_003,
            Kind::Array(mood.clone()),
            "public".into(),
        );
        let positive = Type::new(
            "positive".into(),
            70_004,
            Kind::Domain(Type::INT4),
            "public".into(),
        );
        assert_eq!(enum_labels(&mood), Some(labels.clone()));
        assert_eq!(enum_labels(&cheerful), Some(labels.clone()));
        assert_eq!(enum_labels(&cheerier), Some(labels));
        assert_eq!(
            enum_labels(&moods),
            None,
            "arrays of enums keep the text editor"
        );
        assert_eq!(enum_labels(&positive), None);
        assert_eq!(enum_labels(&Type::TEXT), None);
    }

    #[test]
    fn server_error_positions_map_to_the_script() {
        let script = Script::new("SELECT 1;\nSELECT nope;");
        let statement = &script.statements()[1];
        let server = ServerError {
            code: "42703".into(),
            severity: "ERROR".into(),
            message: "column \"nope\" does not exist".into(),
            detail: None,
            hint: None,
            position: Some(8),
            context: None,
        };
        let mapped = failure(
            QueryError::Server(Box::new(server.clone())),
            &script,
            statement,
        );
        let position = mapped.position.unwrap();
        assert_eq!((position.line, position.column), (1, 7));

        let without = ServerError {
            position: None,
            ..server
        };
        let unmapped = failure(QueryError::Server(Box::new(without)), &script, statement);
        assert_eq!(unmapped.position, None);
        assert_eq!(
            failure(QueryError::ConnectionLost, &script, statement).position,
            None
        );
    }

    #[test]
    fn outcome_categories_are_stable() {
        let categories: Vec<_> = [
            Outcome::Completed,
            Outcome::Failed { statement: 3 },
            Outcome::Canceled,
            Outcome::Interrupted(QueryError::RuntimeStopped),
        ]
        .iter()
        .map(outcome_category)
        .collect();
        assert_eq!(
            categories,
            ["completed", "failed", "canceled", "interrupted"]
        );
    }

    #[test]
    fn an_execution_whose_task_is_gone_ends_as_interrupted() {
        let (sender, events) = mpsc::channel(1);
        drop(sender);
        let mut execution = Execution {
            events,
            handle: CancelHandle::new(Control::for_test()),
            ended: false,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            assert_eq!(
                execution.next().await,
                Some(Event::Ended(Outcome::Interrupted(
                    QueryError::RuntimeStopped
                )))
            );
            assert_eq!(execution.next().await, None);
        });
        assert!(format!("{execution:?}").contains("ended: true"));
    }
}
