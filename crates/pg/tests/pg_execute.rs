//! The query engine against a real server: scripts, streaming, errors with positions, notices,
//! `COPY` and cancellation. Runs against every supported major version.

use std::time::{Duration, Instant};

use sextant_core::value::{TimeZone, Value};
use sextant_pg::sql::Script;
use sextant_pg::test_support::{HoldingRelay, TestDatabase};
use sextant_pg::{Connection, Event, Execution, Failure, Outcome, QueryError, Runtime, Session};

/// How long a cancelled statement may take to end. Generous for slow CI machines; the point is
/// that it is far below the statement's 60 seconds.
const PROMPTLY: Duration = Duration::from_secs(10);

/// The engine's largest batch, unless a script asks for another size.
const BATCH_ROWS: usize = sextant_pg::sql::DEFAULT_BATCH_ROWS;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

/// A runtime and a connection to `db`. Keep the runtime as long as the connection.
async fn connect(db: &TestDatabase) -> TestResult<(Runtime, Connection)> {
    let runtime = Runtime::new()?;
    let connection = runtime.connect(db.connect_params()).await?;
    Ok((runtime, connection))
}

/// Every event of an execution, through [`Event::Ended`].
async fn events(mut execution: Execution) -> Vec<Event> {
    let mut events = Vec::new();
    while let Some(event) = execution.next().await {
        events.push(event);
    }
    events
}

async fn run(session: &Session, sql: &str) -> Vec<Event> {
    events(session.execute(Script::new(sql))).await
}

/// A value as `psql` would print it.
fn text(value: &Value) -> String {
    value.to_text(&TimeZone::UTC)
}

/// The events as lines that are easy to compare: one per row, nothing that depends on timing.
fn summary(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .flat_map(|event| match event {
            Event::Started { statement } => vec![format!("start {statement}")],
            Event::Columns { statement, columns } => {
                let columns: Vec<_> = columns
                    .iter()
                    .map(|c| format!("{} {}", c.name, c.type_name))
                    .collect();
                vec![format!("columns {statement}: {}", columns.join(", "))]
            }
            Event::Rows { statement, rows } => rows
                .iter()
                .map(|row| {
                    let values: Vec<_> = row.iter().map(text).collect();
                    format!("row {statement}: {}", values.join(" | "))
                })
                .collect(),
            Event::Notice { statement, notice } => {
                vec![format!(
                    "notice {statement}: {} {}",
                    notice.severity, notice.message
                )]
            }
            Event::Finished { statement, result } => vec![match result {
                Ok(done) => format!(
                    "ok {statement}: {} rows, {} affected",
                    done.rows, done.rows_affected
                ),
                Err(Failure {
                    error: QueryError::Server(err),
                    position,
                }) => match position {
                    Some(p) => {
                        format!("error {statement}: {} at {}:{}", err.code, p.line, p.column)
                    }
                    None => format!("error {statement}: {}", err.code),
                },
                Err(failure) => format!("error {statement}: {:?}", failure.error),
            }],
            Event::Ended(outcome) => vec![format!("ended {outcome:?}")],
        })
        .collect()
}

/// The rows of statement `index`, as text.
fn rows_of(events: &[Event], index: usize) -> Vec<Vec<String>> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Rows { statement, rows } if *statement == index => Some(rows),
            _ => None,
        })
        .flatten()
        .map(|row| row.iter().map(text).collect())
        .collect()
}

/// The server process of `session`.
async fn backend_pid(session: &Session) -> TestResult<i32> {
    let events = run(session, "SELECT pg_backend_pid()").await;
    let pid = rows_of(&events, 0).concat().concat();
    Ok(pid.parse()?)
}

/// Waits until the server process `pid` waits on `wait_event`. Polls the server's activity
/// view; gives up after a minute.
async fn wait_for(admin: &tokio_postgres::Client, pid: i32, wait_event: &str) -> TestResult<()> {
    let deadline = Instant::now() + Duration::from_secs(60);
    while Instant::now() < deadline {
        let waiting: bool = admin
            .query_one(
                "SELECT count(*) > 0 FROM pg_stat_activity \
                 WHERE pid = $1 AND state = 'active' AND wait_event = $2",
                &[&pid, &wait_event],
            )
            .await?
            .get(0);
        if waiting {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
    Err(format!("server process {pid} never waited on {wait_event}").into())
}

/// Whether the server process `pid` is still running a statement, rather than idle after it.
async fn is_active(admin: &tokio_postgres::Client, pid: i32) -> TestResult<bool> {
    Ok(admin
        .query_one(
            "SELECT count(*) > 0 FROM pg_stat_activity WHERE pid = $1 AND state = 'active'",
            &[&pid],
        )
        .await?
        .get(0))
}

/// Reads events until `stop` matches one, and returns them all.
async fn until(execution: &mut Execution, stop: impl Fn(&Event) -> bool) -> TestResult<Vec<Event>> {
    let mut seen = Vec::new();
    while let Some(event) = execution.next().await {
        let done = stop(&event);
        seen.push(event);
        if done {
            return Ok(seen);
        }
    }
    Err(format!("the execution ended first: {seen:?}").into())
}

#[tokio::test]
async fn runs_a_script_statement_by_statement() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    let events = run(
        connection.user(),
        "CREATE TABLE t (id int PRIMARY KEY, name text);\n\
         INSERT INTO t VALUES (1, 'a'), (2, NULL) RETURNING id;\n\
         UPDATE t SET name = 'b' WHERE id = 2;\n\
         SELECT id, name, id * 10 AS tens FROM t ORDER BY id;\n\
         SELECT 1 WHERE false",
    )
    .await;

    assert_eq!(
        summary(&events),
        [
            "start 0",
            "ok 0: 0 rows, 0 affected",
            "start 1",
            "columns 1: id int4",
            "row 1: 1",
            "row 1: 2",
            "ok 1: 2 rows, 2 affected",
            "start 2",
            "ok 2: 0 rows, 1 affected",
            "start 3",
            "columns 3: id int4, name text, tens int4",
            "row 3: 1 | a | 10",
            "row 3: 2 | b | 20",
            "ok 3: 2 rows, 2 affected",
            "start 4",
            "columns 4: ?column? int4",
            "ok 4: 0 rows, 0 affected",
            "ended Completed",
        ]
    );
}

#[tokio::test]
async fn results_carry_typed_values_and_column_origins() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    let events = run(
        connection.user(),
        "CREATE TYPE mood AS ENUM ('ok', 'happy');\n\
         CREATE TABLE people (id bigint, mood mood);\n\
         INSERT INTO people VALUES (7, 'happy');\n\
         SELECT p.id, p.mood, NULL::int AS nothing, 1.50::numeric AS price FROM people p",
    )
    .await;

    let Some(Event::Columns { columns, .. }) = events
        .iter()
        .find(|e| matches!(e, Event::Columns { statement: 3, .. }))
    else {
        panic!("{events:?}");
    };
    assert_eq!(columns[0].name, "id");
    assert_eq!(columns[0].type_name, "int8");
    assert_eq!(columns[1].type_name, "mood");
    assert!(columns[0].table_oid.is_some());
    assert_eq!(columns[1].column_id, Some(2));
    assert_eq!(columns[2].table_oid, None);
    let rows: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Rows { rows, .. } => Some(rows.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(
        rows,
        [vec![
            Value::Int8(7),
            Value::Enum("happy".into()),
            Value::Null,
            Value::Numeric("1.50".parse().unwrap()),
        ]]
    );
}

#[tokio::test]
async fn streams_every_row_of_a_large_result_in_batches() {
    const COUNT: usize = 300_000;
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    let events = run(
        connection.user(),
        &format!("SELECT g FROM generate_series(1, {COUNT}) g"),
    )
    .await;

    let batches: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::Rows { rows, .. } => Some(rows),
            _ => None,
        })
        .collect();
    assert!(batches.len() >= COUNT / BATCH_ROWS, "{}", batches.len());
    assert!(
        batches
            .iter()
            .all(|b| !b.is_empty() && b.len() <= BATCH_ROWS)
    );
    let values: Vec<_> = batches.into_iter().flatten().collect();
    assert_eq!(values.len(), COUNT);
    assert!(
        values
            .iter()
            .enumerate()
            .all(|(i, row)| row[..] == [Value::Int4(i32::try_from(i).unwrap() + 1)])
    );
    let Some(Event::Finished { result, .. }) = events.iter().rev().nth(1) else {
        panic!("{events:?}");
    };
    let done = result.as_ref().unwrap();
    assert_eq!(done.rows, COUNT as u64);
    assert_eq!(done.rows_affected, COUNT as u64);
    assert_eq!(events.last(), Some(&Event::Ended(Outcome::Completed)));
}

#[tokio::test]
async fn a_script_can_ask_for_smaller_batches() {
    const COUNT: usize = 5_000;
    const SIZE: usize = 7;
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    let script =
        Script::new(format!("SELECT g FROM generate_series(1, {COUNT}) g")).with_batch_rows(SIZE);
    let events = events(connection.user().execute(script)).await;
    let batches: Vec<usize> = events
        .iter()
        .filter_map(|e| match e {
            Event::Rows { rows, .. } => Some(rows.len()),
            _ => None,
        })
        .collect();
    assert!(
        batches.iter().all(|&len| (1..=SIZE).contains(&len)),
        "{batches:?}"
    );
    assert!(batches.len() >= COUNT / SIZE, "{}", batches.len());
    assert_eq!(batches.iter().sum::<usize>(), COUNT);
    assert_eq!(events.last(), Some(&Event::Ended(Outcome::Completed)));
}

#[tokio::test]
async fn a_huge_result_streams_at_once_and_waits_for_the_reader() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let pid = backend_pid(connection.user()).await.unwrap();

    // `generate_series` in the select list produces rows one at a time; in `FROM` the server
    // would build all of them before sending the first. The whole result is about a gigabyte:
    // far more than the socket and the engine's channels hold, so the server cannot finish it
    // before the reader has taken most of it.
    const TOTAL: usize = 10_000_000;
    let mut execution = connection.user().execute(Script::new(format!(
        "SELECT g, repeat('x', 100) FROM (SELECT generate_series(1, {TOTAL}) AS g) AS s"
    )));
    let first = until(&mut execution, |e| matches!(e, Event::Rows { .. }))
        .await
        .unwrap();
    let Some(Event::Rows { rows, .. }) = first.last() else {
        panic!("{first:?}");
    };
    assert_eq!(rows[0][0], Value::Int4(1));
    assert!(rows.len() <= BATCH_ROWS, "{} rows", rows.len());
    // The first rows are here while the server is still producing the result. Nothing here
    // depends on how fast the machine is: had the engine held the rows back until the result
    // was complete, the server would be idle by now.
    assert!(
        is_active(&admin, pid).await.unwrap(),
        "the server finished the result before the first rows arrived"
    );

    // Nobody reads: the server must end up waiting for room to send, rather than the rows
    // piling up in memory.
    wait_for(&admin, pid, "ClientWrite").await.unwrap();

    let canceled = Instant::now();
    execution.cancel();
    let rest = events(execution).await;
    assert!(canceled.elapsed() < PROMPTLY, "{:?}", canceled.elapsed());
    let received: usize = first
        .iter()
        .chain(&rest)
        .map(|e| match e {
            Event::Rows { rows, .. } => rows.len(),
            _ => 0,
        })
        .sum();
    assert!(received < 1_000_000, "{received} rows were buffered");
    assert_eq!(
        summary(&rest[rest.len() - 2..]),
        ["error 0: Canceled", "ended Canceled"]
    );

    // The session is in sync and usable.
    let events = run(connection.user(), "SELECT 'usable'").await;
    assert_eq!(rows_of(&events, 0), [["usable"]]);
}

#[tokio::test]
async fn error_positions_map_to_lines_and_columns_in_the_script() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    let events = run(
        connection.user(),
        "SELECT 1;\n\
         \n\
         -- the next statement fails\n\
         SELECT 'äöü' AS umlauts,\n       no_such_column\n\
         FROM pg_class;\n\
         SELECT 3;",
    )
    .await;
    assert_eq!(
        summary(&events),
        [
            "start 0",
            "columns 0: ?column? int4",
            "row 0: 1",
            "ok 0: 1 rows, 1 affected",
            "start 1",
            "error 1: 42703 at 4:7",
            "ended Failed { statement: 1 }",
        ]
    );

    // A syntax error, found before the statement runs.
    let script = "SELECT 1; SELECT 2;\n  SELEC 3;";
    let events = run(connection.user(), script).await;
    let Some(Event::Finished {
        result: Err(failure),
        ..
    }) = events.iter().rev().nth(1)
    else {
        panic!("{events:?}");
    };
    let position = failure.position.unwrap();
    assert_eq!((position.line, position.column), (1, 2));
    assert_eq!(position.offset, script.find("SELEC 3").unwrap());
}

#[tokio::test]
async fn errors_keep_detail_hint_and_context() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let server_error = |events: &[Event]| -> Box<sextant_pg::ServerError> {
        events
            .iter()
            .find_map(|e| match e {
                Event::Finished {
                    result:
                        Err(Failure {
                            error: QueryError::Server(err),
                            ..
                        }),
                    ..
                } => Some(err.clone()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{events:?}"))
    };

    let events = run(
        connection.user(),
        "CREATE TABLE u (id int PRIMARY KEY); INSERT INTO u VALUES (1), (1)",
    )
    .await;
    let err = server_error(&events);
    assert_eq!(err.code, "23505");
    assert_eq!(err.detail.as_deref(), Some("Key (id)=(1) already exists."));

    let events = run(connection.user(), "SELECT lower(1)").await;
    let err = server_error(&events);
    assert_eq!(err.code, "42883");
    assert!(
        err.hint
            .as_deref()
            .is_some_and(|h| h.contains("explicit type casts"))
    );
    assert_eq!(err.position, Some(8));

    let events = run(connection.user(), "DO $$ BEGIN PERFORM 1 / 0; END $$").await;
    let err = server_error(&events);
    assert_eq!(err.code, "22012");
    assert!(
        err.context
            .as_deref()
            .is_some_and(|c| c.contains("PL/pgSQL")),
        "{err:?}"
    );
    // The position is in a query the server made up, not in the script.
    assert_eq!(err.position, None);
}

#[tokio::test]
async fn notices_are_captured_with_their_statement() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    let events = run(
        connection.user(),
        "DO $$ BEGIN\n\
           RAISE NOTICE 'hello %', 42;\n\
           RAISE WARNING 'careful' USING HINT = 'look first';\n\
         END $$;\n\
         DROP TABLE IF EXISTS not_there;\n\
         SELECT 1;\n\
         CREATE FUNCTION noisy(i int) RETURNS int LANGUAGE plpgsql AS $$\n\
         BEGIN RAISE NOTICE 'row %', i; RETURN i; END $$;\n\
         SELECT noisy(g) FROM generate_series(1, 3) g;",
    )
    .await;

    let lines = summary(&events);
    let notices: Vec<_> = lines.iter().filter(|l| l.starts_with("notice")).collect();
    assert_eq!(
        notices,
        [
            "notice 0: NOTICE hello 42",
            "notice 0: WARNING careful",
            "notice 1: NOTICE table \"not_there\" does not exist, skipping",
            "notice 4: NOTICE row 1",
            "notice 4: NOTICE row 2",
            "notice 4: NOTICE row 3",
        ]
    );
    let finished_4 = lines.iter().position(|l| l.starts_with("ok 4")).unwrap();
    let last_notice = lines
        .iter()
        .rposition(|l| l.starts_with("notice 4"))
        .unwrap();
    assert!(last_notice < finished_4, "{lines:?}");
    let warning = events
        .iter()
        .find_map(|e| match e {
            Event::Notice { notice, .. } if notice.severity == "WARNING" => Some(notice),
            _ => None,
        })
        .unwrap();
    assert_eq!(warning.code, "01000");
    assert_eq!(warning.hint.as_deref(), Some("look first"));

    // Notices outside a script are dropped, and never reach the next one.
    let quiet = connection
        .user()
        .query_text("DO $$ BEGIN RAISE NOTICE 'unheard'; END $$");
    quiet.await.unwrap();
    let events = run(connection.user(), "SELECT 1").await;
    assert!(!summary(&events).iter().any(|l| l.starts_with("notice")));
}

#[tokio::test]
async fn canceling_stops_the_statement_and_the_rest_of_the_script() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let pid = backend_pid(connection.user()).await.unwrap();

    let mut execution = connection
        .user()
        .execute(Script::new("SELECT 1; SELECT pg_sleep(60); SELECT 3"));
    until(&mut execution, |e| *e == Event::Started { statement: 1 })
        .await
        .unwrap();
    wait_for(&admin, pid, "PgSleep").await.unwrap();

    let canceled = Instant::now();
    let handle = execution.cancel_handle();
    handle.cancel();
    assert!(handle.is_cancel_requested());
    let rest = events(execution).await;
    assert!(canceled.elapsed() < PROMPTLY, "{:?}", canceled.elapsed());
    assert_eq!(
        summary(&rest),
        [
            "columns 1: pg_sleep void",
            "error 1: Canceled",
            "ended Canceled"
        ]
    );

    let events = run(connection.user(), "SELECT 'usable'").await;
    assert_eq!(rows_of(&events, 0), [["usable"]]);
}

#[tokio::test]
async fn canceling_a_script_before_its_statement_reaches_the_server_still_stops_it() {
    let db = TestDatabase::create().await.unwrap();
    let relay = HoldingRelay::start(&db).await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(relay.connect_params(&db)).await.unwrap();

    // The first cancel request reaches the server while the statement waits in the relay.
    relay.hold();
    let mut execution = connection
        .user()
        .execute(Script::new("SELECT pg_sleep(60); SELECT 'never'"));
    until(&mut execution, |e| *e == Event::Started { statement: 0 })
        .await
        .unwrap();
    relay.holds_something().await;
    execution.cancel();
    relay.cancel_requests_delivered(1).await;
    relay.release();

    let rest = tokio::time::timeout(PROMPTLY, events(execution))
        .await
        .unwrap();
    // A later request stops the statement, whether it is still being prepared or already
    // sleeping, and the rest of the script never runs.
    let summary = summary(&rest);
    assert!(
        summary.contains(&"error 0: Canceled".to_owned()),
        "{summary:?}"
    );
    assert_eq!(summary.last().map(String::as_str), Some("ended Canceled"));
    assert!(!summary.contains(&"start 1".to_owned()), "{summary:?}");

    let events = run(connection.user(), "SELECT 'usable'").await;
    assert_eq!(rows_of(&events, 0), [["usable"]]);
}

#[tokio::test]
async fn a_script_canceled_while_it_waits_never_runs() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let pid = backend_pid(connection.user()).await.unwrap();

    let mut sleeping = connection
        .user()
        .execute(Script::new("SELECT pg_sleep(60)"));
    until(&mut sleeping, |e| *e == Event::Started { statement: 0 })
        .await
        .unwrap();
    wait_for(&admin, pid, "PgSleep").await.unwrap();
    let waiting = connection
        .user()
        .execute(Script::new("CREATE TABLE never_created (id int)"));
    waiting.cancel();
    assert_eq!(events(waiting).await, [Event::Ended(Outcome::Canceled)]);
    sleeping.cancel();
    events(sleeping).await;

    let exists: bool = admin
        .query_one("SELECT to_regclass('never_created') IS NOT NULL", &[])
        .await
        .unwrap()
        .get(0);
    assert!(!exists);
}

#[tokio::test]
async fn statements_run_as_if_sent_alone() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    // `VACUUM` and `CREATE INDEX CONCURRENTLY` refuse to run in a transaction block, and the
    // script's own transaction control works.
    let events = run(
        connection.user(),
        "CREATE TABLE kept (id int);\n\
         BEGIN;\n\
         CREATE TABLE rolled_back (id int);\n\
         ROLLBACK;\n\
         VACUUM kept;\n\
         CREATE INDEX CONCURRENTLY kept_id ON kept (id);\n\
         CREATE FUNCTION add_one(x int) RETURNS int LANGUAGE sql\n\
         BEGIN ATOMIC\n\
           SELECT x + 1;\n\
         END;\n\
         SELECT add_one(41), to_regclass('rolled_back') IS NULL",
    )
    .await;
    assert_eq!(
        events.last(),
        Some(&Event::Ended(Outcome::Completed)),
        "{events:?}"
    );
    assert_eq!(rows_of(&events, 7), [["42", "t"]]);
}

#[tokio::test]
async fn copy_from_stdin_loads_the_data_after_it_and_copy_to_stdout_returns_lines() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    let events = run(
        connection.user(),
        "CREATE TABLE c (id int, note text);\n\
         COPY c FROM STDIN;\n\
         1\tsemi;colon\n\
         2\t\\N\n\
         \\.\n\
         COPY c (id, note) FROM STDIN WITH (FORMAT csv);\n\
         3,\"quoted, comma\"\n\
         \\.\n\
         SELECT id, note FROM c ORDER BY id;\n\
         COPY (SELECT id, note FROM c ORDER BY id) TO STDOUT WITH (FORMAT csv);",
    )
    .await;
    assert_eq!(
        summary(&events),
        [
            "start 0",
            "ok 0: 0 rows, 0 affected",
            "start 1",
            "ok 1: 0 rows, 2 affected",
            "start 2",
            "ok 2: 0 rows, 1 affected",
            "start 3",
            "columns 3: id int4, note text",
            "row 3: 1 | semi;colon",
            "row 3: 2 | NULL",
            "row 3: 3 | quoted, comma",
            "ok 3: 3 rows, 3 affected",
            "start 4",
            "columns 4: COPY text",
            "row 4: 1,semi;colon",
            "row 4: 2,",
            "row 4: 3,\"quoted, comma\"",
            "ok 4: 3 rows, 3 affected",
            "ended Completed",
        ]
    );
}

#[tokio::test]
async fn copy_sends_large_data_in_pieces_and_reports_bad_data() {
    const LINES: usize = 20_000;
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    let mut script = String::from("CREATE TABLE big (id int, note text);\nCOPY big FROM STDIN;\n");
    for i in 0..LINES {
        script.push_str(&format!(
            "{i}\tsome text to make the data larger than one piece\n"
        ));
    }
    script.push_str("\\.\nSELECT count(*) FROM big");
    let events = run(connection.user(), &script).await;
    assert_eq!(rows_of(&events, 2), [[LINES.to_string()]]);

    let events = run(
        connection.user(),
        "COPY big FROM STDIN;\n1\tfine\nnot a number\tbad\n\\.\nSELECT 1",
    )
    .await;
    assert_eq!(
        summary(&events),
        ["start 0", "error 0: 22P02", "ended Failed { statement: 0 }"]
    );
}

#[tokio::test]
async fn an_empty_script_ends_at_once() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let events = run(connection.user(), "-- nothing to run\n;").await;
    assert_eq!(events, [Event::Ended(Outcome::Completed)]);
}

#[tokio::test]
async fn a_script_on_a_lost_session_is_interrupted() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let pid = backend_pid(connection.user()).await.unwrap();

    let lost = connection.user().lost();
    admin
        .execute("SELECT pg_terminate_backend($1)", &[&pid])
        .await
        .unwrap();
    lost.await;
    let events = run(connection.user(), "SELECT 1").await;
    assert_eq!(
        events,
        [Event::Ended(Outcome::Interrupted(
            QueryError::ConnectionLost
        ))]
    );
}

#[tokio::test]
async fn a_dropped_execution_still_runs_to_the_end() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();

    let execution = connection.user().execute(Script::new(
        "CREATE TABLE d (id int);\n\
         INSERT INTO d SELECT generate_series(1, 5000) RETURNING id;\n\
         DO $$ BEGIN RAISE NOTICE 'nobody listens'; END $$",
    ));
    drop(execution);
    // The next operation waits for the script's turn to end.
    let events = run(connection.user(), "SELECT count(*) FROM d").await;
    assert_eq!(rows_of(&events, 0), [["5000"]]);
}

#[tokio::test]
async fn a_stopped_runtime_ends_the_script_as_interrupted() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    let (runtime, connection) = connect(&db).await.unwrap();
    let pid = backend_pid(connection.user()).await.unwrap();

    let mut execution = connection
        .user()
        .execute(Script::new("SELECT pg_sleep(60); SELECT 2"));
    until(&mut execution, |e| *e == Event::Started { statement: 0 })
        .await
        .unwrap();
    wait_for(&admin, pid, "PgSleep").await.unwrap();
    drop(runtime);

    let rest = events(execution).await;
    assert_eq!(
        rest.last(),
        Some(&Event::Ended(Outcome::Interrupted(
            QueryError::RuntimeStopped
        ))),
        "{rest:?}"
    );
    // Whatever the statement saw as the runtime went down, it is reported as the runtime
    // stopping, not as a lost connection.
    for event in &rest {
        if let Event::Finished {
            result: Err(failure),
            ..
        } = event
        {
            assert_eq!(failure.error, QueryError::RuntimeStopped);
        }
    }
    let _ = admin
        .execute("SELECT pg_terminate_backend($1)", &[&pid])
        .await;
}

#[tokio::test]
async fn operations_run_in_the_order_they_were_started() {
    const COUNT: usize = 40;
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await.unwrap();
    let user = connection.user();
    run(user, "CREATE TABLE started (id serial, n int)").await;

    // Scripts and plain queries alike, started without waiting for each other.
    let mut scripts = Vec::new();
    let mut queries = Vec::new();
    for n in 0..COUNT {
        let sql = format!("INSERT INTO started (n) VALUES ({n})");
        if n % 2 == 0 {
            scripts.push(user.execute(Script::new(sql)));
        } else {
            queries.push(user.query_text(sql));
        }
    }
    for script in scripts {
        events(script).await;
    }
    for query in queries {
        query.await.unwrap();
    }

    let events = run(user, "SELECT n FROM started ORDER BY id").await;
    let order: Vec<usize> = rows_of(&events, 0)
        .iter()
        .map(|row| row[0].parse().unwrap())
        .collect();
    assert_eq!(order, (0..COUNT).collect::<Vec<_>>());
}
