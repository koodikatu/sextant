use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::TestAppContext;
use sextant_core::query::Column;
use sextant_core::value::Value;
use sextant_pg::ServerError;

use super::*;

/// Events a test hands out one at a time, recording whether the script was canceled.
struct Scripted {
    events: std::collections::VecDeque<Event>,
    canceled: Rc<RefCell<bool>>,
}

impl ScriptEvents for Scripted {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Event>> + '_>> {
        let event = self.events.pop_front();
        Box::pin(async move { event })
    }

    fn canceler(&self) -> Box<dyn Fn()> {
        let canceled = self.canceled.clone();
        Box::new(move || *canceled.borrow_mut() = true)
    }
}

fn column() -> Arc<[Column]> {
    vec![Column {
        name: "n".into(),
        type_oid: 23,
        type_name: "int4".into(),
        table_oid: None,
        column_id: None,
        enum_labels: None,
    }]
    .into()
}

fn done(rows: u64, rows_affected: u64, millis: u64) -> Result<Completion, Failure> {
    Ok(Completion {
        rows,
        rows_affected,
        duration: Duration::from_millis(millis),
    })
}

fn server_failure(position: Option<TextPosition>) -> Failure {
    Failure {
        error: QueryError::Server(Box::new(ServerError {
            code: "42703".into(),
            severity: "ERROR".into(),
            message: "column \"nope\" does not exist".into(),
            detail: None,
            hint: None,
            position: Some(8),
            context: None,
        })),
        position,
    }
}

/// A model of a run of `text`, fed `events` with time moving 10 ms per event.
fn run(text: &str, events: &[Event]) -> (RunModel, Instant) {
    let start = Instant::now();
    let mut model = RunModel::new(&Script::new(text), start);
    let mut now = start;
    for event in events {
        now += Duration::from_millis(10);
        model.apply(event, now, || "14:03:12".into());
    }
    (model, now)
}

fn status(cx: &mut TestAppContext, model: &RunModel, now: Instant) -> String {
    cx.update(|cx| model.status(now, cx).to_string())
}

fn init(cx: &mut TestAppContext) {
    cx.update(crate::i18n::init);
}

#[gpui_kit::test]
fn a_run_goes_from_waiting_to_running_to_its_rows(cx: &mut TestAppContext) {
    init(cx);
    let (model, now) = run("SELECT 1", &[]);
    assert_eq!(model.phase(), &Phase::Waiting);
    assert_eq!(status(cx, &model, now), "Waiting for the session… 0 ms");

    let (model, now) = run(
        "SELECT 1",
        &[
            Event::Started { statement: 0 },
            Event::Columns {
                statement: 0,
                columns: column(),
            },
            Event::Rows {
                statement: 0,
                rows: vec![vec![Value::Int4(1)], vec![Value::Int4(2)]],
            },
        ],
    );
    assert_eq!(model.phase(), &Phase::Running { statement: 0 });
    assert!(!model.is_ended());
    assert_eq!(status(cx, &model, now), "Running · 2 rows so far · 30 ms");
    let later = now + Duration::from_millis(1470);
    assert_eq!(status(cx, &model, later), "Running · 2 rows so far · 1.5 s");
    let much_later = now + Duration::from_secs(125);
    assert_eq!(
        status(cx, &model, much_later),
        "Running · 2 rows so far · 2 min 5 s"
    );

    let (model, now) = run(
        "SELECT 1",
        &[
            Event::Started { statement: 0 },
            Event::Columns {
                statement: 0,
                columns: column(),
            },
            Event::Rows {
                statement: 0,
                rows: vec![vec![Value::Int4(1)]],
            },
            Event::Finished {
                statement: 0,
                result: done(1, 1, 20),
            },
            Event::Ended(Outcome::Completed),
        ],
    );
    assert!(model.is_ended());
    assert_eq!(
        model.elapsed(now + Duration::from_secs(9)),
        model.elapsed(now)
    );
    assert_eq!(status(cx, &model, now), "1 row in 50 ms · at 14:03:12");
}

#[gpui_kit::test]
fn statements_in_a_script_are_counted(cx: &mut TestAppContext) {
    init(cx);
    let text = "SELECT 1; UPDATE t SET x = 1; SELECT 3";
    let (model, now) = run(
        text,
        &[
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: done(1, 1, 1),
            },
            Event::Started { statement: 1 },
        ],
    );
    assert_eq!(status(cx, &model, now), "Running statement 2 of 3 · 30 ms");
    assert_eq!(model.statements().len(), 3);
    assert_eq!(&text[model.statements()[1].clone()], "UPDATE t SET x = 1");

    let (model, now) = run(
        text,
        &[
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: done(1, 1, 1),
            },
            Event::Ended(Outcome::Completed),
        ],
    );
    assert_eq!(
        status(cx, &model, now),
        "3 statements done in 30 ms · at 14:03:12"
    );
}

#[gpui_kit::test]
fn statements_without_rows_report_what_they_changed(cx: &mut TestAppContext) {
    init(cx);
    let finished = |affected| {
        run(
            "UPDATE t SET x = 1",
            &[
                Event::Started { statement: 0 },
                Event::Finished {
                    statement: 0,
                    result: done(0, affected, 1),
                },
                Event::Ended(Outcome::Completed),
            ],
        )
    };
    let (model, now) = finished(0);
    assert_eq!(status(cx, &model, now), "Done in 30 ms · at 14:03:12");
    let (model, now) = finished(1);
    assert_eq!(
        status(cx, &model, now),
        "1 row affected in 30 ms · at 14:03:12"
    );
    let (model, now) = finished(42);
    assert_eq!(
        status(cx, &model, now),
        "42 rows affected in 30 ms · at 14:03:12"
    );
    let (model, now) = run("SELECT 1", &[Event::Ended(Outcome::Completed)]);
    assert_eq!(status(cx, &model, now), "Nothing ran · at 14:03:12");
}

#[gpui_kit::test]
fn a_failed_statement_keeps_its_error_and_where_it_is(cx: &mut TestAppContext) {
    init(cx);
    let text = "SELECT 1;\nSELECT nope;\nSELECT 3;";
    let position = TextPosition {
        offset: text.find("nope").unwrap(),
        line: 1,
        column: 7,
    };
    let (model, now) = run(
        text,
        &[
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: done(1, 1, 1),
            },
            Event::Started { statement: 1 },
            Event::Finished {
                statement: 1,
                result: Err(server_failure(Some(position))),
            },
            Event::Ended(Outcome::Failed { statement: 1 }),
        ],
    );
    assert_eq!(
        status(cx, &model, now),
        "Statement 2 of 3 failed after 50 ms · at 14:03:12"
    );
    let error = model.error().unwrap();
    assert_eq!((error.statement, error.of), (1, 3));
    assert_eq!(&text[error.range.clone()], "SELECT nope");
    assert_eq!(error.position, Some(position));
    assert_eq!(error.server().unwrap().code, "42703");

    let (model, now) = run(
        "SELECT nope",
        &[
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: Err(server_failure(None)),
            },
            Event::Ended(Outcome::Failed { statement: 0 }),
        ],
    );
    assert_eq!(status(cx, &model, now), "Failed after 30 ms · at 14:03:12");
    let lost = StatementError {
        error: QueryError::ConnectionLost,
        ..model.error().unwrap().clone()
    };
    assert_eq!(lost.server(), None);
}

#[gpui_kit::test]
fn canceling_is_shown_until_the_script_ends_and_is_not_an_error(cx: &mut TestAppContext) {
    init(cx);
    let (mut model, now) = run("SELECT pg_sleep(60)", &[Event::Started { statement: 0 }]);
    model.request_cancel();
    assert_eq!(status(cx, &model, now), "Canceling… 10 ms");
    for event in [
        Event::Finished {
            statement: 0,
            result: Err(Failure {
                error: QueryError::Canceled,
                position: None,
            }),
        },
        Event::Ended(Outcome::Canceled),
    ] {
        model.apply(&event, now, || "14:03:12".into());
    }
    assert!(model.error().is_none(), "a cancel is not an error to show");
    assert_eq!(
        status(cx, &model, now),
        "Canceled after 10 ms · at 14:03:12"
    );
    // Canceling a script that ended changes nothing.
    model.request_cancel();
    assert_eq!(
        status(cx, &model, now),
        "Canceled after 10 ms · at 14:03:12"
    );
}

#[gpui_kit::test]
fn interrupted_runs_say_why(cx: &mut TestAppContext) {
    init(cx);
    let cases = [
        (
            QueryError::ConnectionLost,
            "Stopped: The connection to the server was lost. · at 14:03:12",
        ),
        (
            QueryError::RuntimeStopped,
            "Stopped: Sextant is shutting down. · at 14:03:12",
        ),
        (
            QueryError::Protocol("bad".into()),
            "Stopped: The server sent an unexpected response: bad · at 14:03:12",
        ),
        (
            QueryError::Canceled,
            "Stopped: The query was canceled. · at 14:03:12",
        ),
    ];
    for (error, expected) in cases {
        let (model, now) = run("SELECT 1", &[Event::Ended(Outcome::Interrupted(error))]);
        assert_eq!(status(cx, &model, now), expected);
    }
    let server = server_failure(None).error;
    assert_eq!(
        cx.update(|cx| error_message(&server, cx)).as_ref(),
        "column \"nope\" does not exist"
    );
}

#[gpui_kit::test]
fn durations_read_naturally(cx: &mut TestAppContext) {
    init(cx);
    let text =
        |millis| cx.update(|cx| duration_text(Duration::from_millis(millis), cx).to_string());
    assert_eq!(text(0), "0 ms");
    assert_eq!(text(999), "999 ms");
    assert_eq!(text(1000), "1.0 s");
    assert_eq!(text(59_999), "59.9 s");
    assert_eq!(text(60_000), "1 min 0 s");
    assert_eq!(text(3_725_000), "62 min 5 s");
}

#[gpui_kit::test]
async fn observed_events_reach_the_observer_and_the_reader(cx: &mut TestAppContext) {
    let canceled = Rc::new(RefCell::new(false));
    let seen = Rc::new(RefCell::new(Vec::new()));
    let observer = {
        let seen = seen.clone();
        move |event: &Event| seen.borrow_mut().push(event.clone())
    };
    let scripted = Scripted {
        events: [
            Event::Started { statement: 0 },
            Event::Ended(Outcome::Completed),
        ]
        .into(),
        canceled: canceled.clone(),
    };
    let mut observed = Observed::new(Box::new(scripted), observer, |_, _| {
        panic!("nothing is left to drain")
    });
    assert_eq!(observed.next().await, Some(Event::Started { statement: 0 }));
    assert_eq!(
        observed.next().await,
        Some(Event::Ended(Outcome::Completed))
    );
    observed.canceler()();
    assert!(*canceled.borrow(), "the canceler reaches the script");
    drop(observed);
    assert_eq!(seen.borrow().len(), 2);
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn events_left_when_the_reader_stops_are_still_observed(cx: &mut TestAppContext) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let observer = {
        let seen = seen.clone();
        move |event: &Event| seen.borrow_mut().push(event.clone())
    };
    let scripted = Scripted {
        events: [
            Event::Started { statement: 0 },
            Event::Finished {
                statement: 0,
                result: done(0, 0, 1),
            },
            Event::Ended(Outcome::Completed),
        ]
        .into(),
        canceled: Rc::default(),
    };
    let executor = cx.foreground_executor().clone();
    let mut observed = Observed::new(Box::new(scripted), observer, move |rest, observer| {
        executor.spawn(read_to_end(rest, observer)).detach();
    });
    assert_eq!(observed.next().await, Some(Event::Started { statement: 0 }));
    let held = observed.held();
    assert!(held.get(), "the reader holds the events");
    drop(observed);
    assert!(!held.get(), "the reader let go of them");
    cx.run_until_parked();
    assert_eq!(
        seen.borrow().last(),
        Some(&Event::Ended(Outcome::Completed)),
        "the rest was read after the reader stopped"
    );
    assert_eq!(seen.borrow().len(), 3);

    // A source that ends without saying how is over too.
    let empty = Scripted {
        events: Default::default(),
        canceled: Rc::default(),
    };
    let mut observed = Observed::new(
        Box::new(empty),
        |_: &Event| {},
        |_, _| panic!("an ended source is not drained"),
    );
    assert_eq!(observed.next().await, None);
}
