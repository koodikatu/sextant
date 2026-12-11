use std::collections::VecDeque;
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use gpui_kit::TestAppContext;
use sextant_core::query::Row;
use sextant_core::results::{CsvOptions, InsertOptions, JsonStyle};
use sextant_core::value::Value;
use sextant_pg::{Completion, Failure, ServerError};

use super::*;

fn column(name: &str) -> Column {
    Column {
        name: name.into(),
        type_oid: 0,
        type_name: "text".into(),
        table_oid: None,
        column_id: None,
        enum_labels: None,
    }
}

fn columns() -> Arc<[Column]> {
    vec![column("id"), column("Name")].into()
}

fn rows(range: std::ops::Range<i32>) -> Vec<Row> {
    range
        .map(|id| vec![Value::Int4(id), Value::Text(format!("n{id}"))])
        .collect()
}

/// A file in memory that the test reads after the export.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Shared {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().map(|bytes| bytes.clone()).unwrap_or_default()).unwrap()
    }
}

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .map_err(|_| io::Error::other("poisoned"))?
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A file that fails after `left` bytes.
struct Failing {
    left: usize,
}

impl Write for Failing {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Err(io::Error::other("no space left"));
        }
        let n = buf.len().min(self.left);
        self.left -= n;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A query whose events are all known in advance, or made on demand by `more`.
struct Scripted {
    events: VecDeque<Event>,
    more: Option<Box<dyn FnMut() -> Option<Event>>>,
    canceled: Rc<Cell<u32>>,
}

impl Scripted {
    fn new(events: Vec<Event>) -> (Scripted, Rc<Cell<u32>>) {
        let canceled = Rc::new(Cell::new(0));
        let scripted = Scripted {
            events: events.into(),
            more: None,
            canceled: canceled.clone(),
        };
        (scripted, canceled)
    }
}

impl ScriptEvents for Scripted {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Event>> + '_>> {
        let event = match self.events.pop_front() {
            Some(event) => Some(event),
            None => self.more.as_mut().and_then(|more| more()),
        };
        Box::pin(async move { event })
    }

    fn canceler(&self) -> Box<dyn Fn()> {
        let canceled = self.canceled.clone();
        Box::new(move || canceled.set(canceled.get() + 1))
    }
}

fn finished(rows: u64) -> Event {
    Event::Finished {
        statement: 0,
        result: Ok(Completion {
            rows,
            rows_affected: rows,
            duration: Duration::from_millis(5),
        }),
    }
}

/// The events of a query returning `batches` of rows.
fn query(batches: Vec<Vec<Row>>, outcome: Outcome) -> Vec<Event> {
    let count: usize = batches.iter().map(Vec::len).sum();
    let mut events = vec![
        Event::Started { statement: 0 },
        Event::Columns {
            statement: 0,
            columns: columns(),
        },
    ];
    events.extend(
        batches
            .into_iter()
            .map(|rows| Event::Rows { statement: 0, rows }),
    );
    if outcome == Outcome::Completed {
        events.push(finished(count as u64));
    }
    events.push(Event::Ended(outcome));
    events
}

async fn export<W: io::Write + Send + 'static>(
    cx: &mut TestAppContext,
    source: ExportSource,
    format: ExportFormat,
    file: W,
    progress: &Progress,
) -> ExportEnd {
    let notified = Cell::new(0);
    let notify = |_: &mut AsyncApp| notified.set(notified.get() + 1);
    let mut acx = cx.to_async();
    let end = run(
        source,
        format,
        TimeZone::UTC,
        move || Ok(file),
        progress,
        &notify,
        &mut acx,
    )
    .await;
    if let ExportEnd::Done { rows } = end
        && rows > 0
    {
        assert!(notified.get() > 0, "progress was shown");
    }
    end
}

fn fetched(count: i32) -> ExportSource {
    let mut buffer = RowBuffer::new(columns());
    buffer.push(rows(0..count));
    ExportSource::Fetched {
        rows: buffer,
        positions: (0..count as usize).rev().collect(),
    }
}

#[gpui_kit::test]
async fn fetched_rows_are_written_in_the_order_given(cx: &mut TestAppContext) {
    let file = Shared::default();
    let progress = Progress::default();
    let end = export(
        cx,
        fetched(3),
        ExportFormat::Csv(CsvOptions::default()),
        file.clone(),
        &progress,
    )
    .await;
    assert_eq!(end, ExportEnd::Done { rows: 3 });
    assert_eq!(progress.written(), 3);
    assert_eq!(file.text(), "id,Name\r\n2,n2\r\n1,n1\r\n0,n0\r\n");
}

#[gpui_kit::test]
async fn many_fetched_rows_are_written_in_pieces(cx: &mut TestAppContext) {
    let file = Shared::default();
    let progress = Progress::default();
    let count = CHUNK_ROWS as i32 * 2 + 5;
    let end = export(
        cx,
        fetched(count),
        ExportFormat::Json(JsonStyle::Lines),
        file.clone(),
        &progress,
    )
    .await;
    assert_eq!(end, ExportEnd::Done { rows: count as u64 });
    assert_eq!(file.text().lines().count(), count as usize);
}

#[gpui_kit::test]
async fn insert_statements_quote_column_names_only_where_needed(cx: &mut TestAppContext) {
    let file = Shared::default();
    let (events, _) = Scripted::new(query(vec![rows(1..3)], Outcome::Completed));
    let format = ExportFormat::Insert(InsertOptions {
        table: "people".into(),
        batch_rows: 10,
    });
    let end = export(
        cx,
        ExportSource::Query(Box::new(events)),
        format,
        file.clone(),
        &Progress::default(),
    )
    .await;
    assert_eq!(end, ExportEnd::Done { rows: 2 });
    assert_eq!(
        file.text(),
        "INSERT INTO people (id, \"Name\") VALUES\n(1, 'n1'),\n(2, 'n2');\n"
    );
}

#[gpui_kit::test]
async fn a_query_streams_every_batch_to_the_file(cx: &mut TestAppContext) {
    let file = Shared::default();
    let (events, canceled) = Scripted::new(query(
        vec![rows(0..2), rows(2..5), Vec::new()],
        Outcome::Completed,
    ));
    let progress = Progress::default();
    let end = export(
        cx,
        ExportSource::Query(Box::new(events)),
        ExportFormat::Csv(CsvOptions::default()),
        file.clone(),
        &progress,
    )
    .await;
    assert_eq!(end, ExportEnd::Done { rows: 5 });
    assert_eq!(file.text().lines().count(), 6);
    assert_eq!(canceled.get(), 0);
    // The query is done: canceling now does nothing to it.
    progress.cancel();
    assert_eq!(canceled.get(), 0);
}

#[gpui_kit::test]
async fn the_export_ends_with_the_script_without_waiting_for_its_stream_to_close(
    cx: &mut TestAppContext,
) {
    let file = Shared::default();
    let (mut events, _) = Scripted::new(query(vec![rows(0..2)], Outcome::Completed));
    // A stream that stays open after `Ended`, as a channel whose sender lives on does.
    let asked_after_end = Rc::new(Cell::new(false));
    let asked = asked_after_end.clone();
    events.more = Some(Box::new(move || {
        asked.set(true);
        None
    }));
    let end = export(
        cx,
        ExportSource::Query(Box::new(events)),
        ExportFormat::Csv(CsvOptions::default()),
        file.clone(),
        &Progress::default(),
    )
    .await;
    assert_eq!(end, ExportEnd::Done { rows: 2 });
    assert!(!asked_after_end.get(), "nothing is read after the end");
}

#[gpui_kit::test]
async fn ten_million_rows_stream_through_one_batch_at_a_time(cx: &mut TestAppContext) {
    const BATCH: i32 = 1000;
    const TOTAL: i32 = 10_000_000;
    let progress = Rc::new(Progress::default());
    let (mut events, _) = Scripted::new(vec![
        Event::Started { statement: 0 },
        Event::Columns {
            statement: 0,
            columns: vec![column("id")].into(),
        },
    ]);
    let produced = Rc::new(Cell::new(0_i32));
    let most_unwritten = Rc::new(Cell::new(0_u64));
    let (made, watched, unwritten) = (produced.clone(), progress.clone(), most_unwritten.clone());
    let mut ended = false;
    events.more = Some(Box::new(move || {
        // Rows given to the export that it hasn't written yet, when it asks for more.
        let pending = made.get() as u64 - watched.written();
        unwritten.set(unwritten.get().max(pending));
        let start = made.get();
        if start < TOTAL {
            made.set(start + BATCH);
            let rows = (start..start + BATCH)
                .map(|id| vec![Value::Int4(id)])
                .collect();
            Some(Event::Rows { statement: 0, rows })
        } else if !ended {
            ended = true;
            Some(Event::Ended(Outcome::Completed))
        } else {
            None
        }
    }));

    #[derive(Default)]
    struct Counting(u64);
    impl Write for Counting {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let end = export(
        cx,
        ExportSource::Query(Box::new(events)),
        ExportFormat::Csv(CsvOptions::default()),
        Counting::default(),
        &progress,
    )
    .await;
    assert_eq!(end, ExportEnd::Done { rows: TOTAL as u64 });
    assert_eq!(produced.get(), TOTAL);
    // Every batch was written before the next one was read: the export holds one batch.
    assert_eq!(most_unwritten.get(), 0);
}

#[gpui_kit::test]
async fn canceling_stops_writing_fetched_rows(cx: &mut TestAppContext) {
    let progress = Progress::default();
    progress.cancel();
    let end = export(
        cx,
        fetched(CHUNK_ROWS as i32 + 1),
        ExportFormat::Csv(CsvOptions::default()),
        Shared::default(),
        &progress,
    )
    .await;
    assert_eq!(end, ExportEnd::Canceled);
    assert!(progress.is_canceled());
    assert_eq!(progress.written(), 0);

    let none = export(
        cx,
        fetched(0),
        ExportFormat::Csv(CsvOptions::default()),
        Shared::default(),
        &progress,
    )
    .await;
    assert_eq!(none, ExportEnd::Canceled, "no rows, but still canceled");
}

#[gpui_kit::test]
async fn canceling_a_query_export_cancels_the_query(cx: &mut TestAppContext) {
    let progress = Rc::new(Progress::default());
    let (mut events, canceled) = Scripted::new(query(vec![rows(0..2)], Outcome::Canceled));
    // The user cancels when the first rows arrive.
    let on_rows = progress.clone();
    let queued: Vec<Event> = events.events.drain(..).collect();
    let mut queued: VecDeque<Event> = queued.into();
    events.more = Some(Box::new(move || {
        let event = queued.pop_front();
        if matches!(event, Some(Event::Rows { .. })) {
            on_rows.cancel();
        }
        event
    }));
    let end = export(
        cx,
        ExportSource::Query(Box::new(events)),
        ExportFormat::Csv(CsvOptions::default()),
        Shared::default(),
        &progress,
    )
    .await;
    assert_eq!(end, ExportEnd::Canceled);
    assert_eq!(canceled.get(), 1, "a cancel request went to the query");
    assert_eq!(
        progress.written(),
        0,
        "the rows that came with the cancel are dropped"
    );

    // Canceled before the query starts: it is canceled as soon as it is read.
    let early = Progress::default();
    early.cancel();
    let (events, canceled) = Scripted::new(query(vec![rows(0..2)], Outcome::Canceled));
    let end = export(
        cx,
        ExportSource::Query(Box::new(events)),
        ExportFormat::Csv(CsvOptions::default()),
        Shared::default(),
        &early,
    )
    .await;
    assert_eq!(end, ExportEnd::Canceled);
    assert_eq!(canceled.get(), 1);
}

#[gpui_kit::test]
async fn a_failing_file_stops_the_query(cx: &mut TestAppContext) {
    let (events, canceled) =
        Scripted::new(query(vec![rows(0..100), rows(100..200)], Outcome::Canceled));
    let end = export(
        cx,
        ExportSource::Query(Box::new(events)),
        ExportFormat::Csv(CsvOptions::default()),
        Failing { left: 20 },
        &Progress::default(),
    )
    .await;
    assert_eq!(
        end,
        ExportEnd::Failed(ExportFailure::Write("no space left".into()))
    );
    assert_eq!(canceled.get(), 1);

    let (events, canceled) = Scripted::new(query(vec![rows(0..1)], Outcome::Canceled));
    let end = export(
        cx,
        ExportSource::Query(Box::new(events)),
        ExportFormat::Csv(CsvOptions::default()),
        Failing { left: 0 },
        &Progress::default(),
    )
    .await;
    assert_eq!(
        end,
        ExportEnd::Failed(ExportFailure::Write("no space left".into())),
        "not even the header line"
    );
    assert_eq!(canceled.get(), 1);

    for left in [0, 20] {
        let end = export(
            cx,
            fetched(50),
            ExportFormat::Csv(CsvOptions::default()),
            Failing { left },
            &Progress::default(),
        )
        .await;
        assert_eq!(
            end,
            ExportEnd::Failed(ExportFailure::Write("no space left".into()))
        );
    }
    let end = export(
        cx,
        fetched(0),
        ExportFormat::Json(JsonStyle::Array),
        Failing { left: 1 },
        &Progress::default(),
    )
    .await;
    assert_eq!(
        end,
        ExportEnd::Failed(ExportFailure::Write("no space left".into())),
        "the closing bracket"
    );
}

#[gpui_kit::test]
async fn a_file_that_cannot_be_opened_fails_the_export(cx: &mut TestAppContext) {
    let mut acx = cx.to_async();
    let end = run(
        fetched(1),
        ExportFormat::Csv(CsvOptions::default()),
        TimeZone::UTC,
        || Err::<Shared, _>(io::Error::other("permission denied")),
        &Progress::default(),
        &|_| {},
        &mut acx,
    )
    .await;
    assert_eq!(
        end,
        ExportEnd::Failed(ExportFailure::Write("permission denied".into()))
    );
}

#[gpui_kit::test]
async fn query_failures_say_why(cx: &mut TestAppContext) {
    let error = QueryError::Server(Box::new(ServerError {
        code: "57014".into(),
        severity: "ERROR".into(),
        message: "canceling statement due to statement timeout".into(),
        detail: None,
        hint: None,
        position: None,
        context: None,
    }));
    let mut failed = query(vec![rows(0..1)], Outcome::Failed { statement: 0 });
    failed.insert(
        failed.len() - 1,
        Event::Finished {
            statement: 0,
            result: Err(Failure {
                error: error.clone(),
                position: None,
            }),
        },
    );
    let cases = [
        (failed, ExportEnd::Failed(ExportFailure::Query(error))),
        (
            vec![Event::Ended(Outcome::Interrupted(
                QueryError::ConnectionLost,
            ))],
            ExportEnd::Failed(ExportFailure::Query(QueryError::ConnectionLost)),
        ),
        (
            vec![
                Event::Started { statement: 0 },
                finished(0),
                Event::Ended(Outcome::Completed),
            ],
            ExportEnd::Failed(ExportFailure::NoResult),
        ),
        (vec![Event::Ended(Outcome::Canceled)], ExportEnd::Canceled),
        (
            vec![Event::Started { statement: 0 }],
            ExportEnd::Failed(ExportFailure::Query(QueryError::ConnectionLost)),
        ),
    ];
    for (events, expected) in cases {
        let (events, _) = Scripted::new(events);
        let end = export(
            cx,
            ExportSource::Query(Box::new(events)),
            ExportFormat::Csv(CsvOptions::default()),
            Shared::default(),
            &Progress::default(),
        )
        .await;
        assert_eq!(end, expected);
    }
    // The columns of a second result change nothing.
    let mut events = query(vec![rows(0..1)], Outcome::Completed);
    events.insert(
        2,
        Event::Columns {
            statement: 0,
            columns: vec![column("other")].into(),
        },
    );
    let (events, _) = Scripted::new(events);
    let file = Shared::default();
    let end = export(
        cx,
        ExportSource::Query(Box::new(events)),
        ExportFormat::Csv(CsvOptions::default()),
        file.clone(),
        &Progress::default(),
    )
    .await;
    assert_eq!(end, ExportEnd::Done { rows: 1 });
    assert_eq!(file.text(), "id,Name\r\n0,n0\r\n");
}
