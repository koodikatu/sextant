//! Inline row editing against a real server, on every supported major version: which results
//! can be edited, the generated SQL for every supported type, and applying changes in one
//! transaction that rolls back completely when one row fails.

// The checks below live in helper functions shared by the tests, which clippy doesn't count as
// test code; failing loudly with what failed is what they are for.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sextant_core::edit::{Mapping, NewValue, NotEditable, PendingEdits, RelationKind, RowId};
use sextant_core::query::Column;
use sextant_core::results::RowBuffer;
use sextant_core::schema::Oid;
use sextant_core::transaction::TransactionState;
use sextant_core::value::Value;
use sextant_pg::ddl::Keywords;
use sextant_pg::edit::{ApplyOptions, EditError, EditPlan};
use sextant_pg::sql::Script;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{Connection, Event, Outcome, QueryError, Runtime, Session};
use tokio_postgres::{Client, SimpleQueryMessage};

const COMMIT: ApplyOptions = ApplyOptions { commit: true };

async fn connect(db: &TestDatabase) -> (Runtime, Connection) {
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    (runtime, connection)
}

/// Runs `sql` on `session` and returns its columns and rows, as the results grid gets them.
async fn fetch(session: &Session, sql: &str) -> (Arc<[Column]>, RowBuffer) {
    let mut execution = session.execute(Script::new(sql));
    let mut buffer = None;
    while let Some(event) = execution.next().await {
        match event {
            Event::Columns { columns, .. } => buffer = Some(RowBuffer::new(columns)),
            Event::Rows { rows, .. } => buffer.as_mut().unwrap().push(rows),
            Event::Ended(Outcome::Completed) => {}
            Event::Ended(outcome) => panic!("{sql}: {outcome:?}"),
            _ => {}
        }
    }
    let buffer = buffer.unwrap_or_else(|| panic!("{sql}: no rows"));
    (buffer.shared_columns(), buffer)
}

/// Runs `sql` to the end on `session`.
async fn run(session: &Session, sql: &str) {
    session.query_text(sql).await.unwrap();
}

/// How `sql`'s result maps onto its table, loaded the way the grid loads it.
async fn mapping(connection: &Connection, columns: &[Column]) -> Result<Mapping, NotEditable> {
    let table = sextant_core::edit::source_table(columns)?;
    let target = connection
        .introspector()
        .edit_target(Oid(table))
        .await
        .unwrap();
    Mapping::new(columns, target)
}

async fn keywords(connection: &Connection) -> Keywords {
    connection.introspector().keywords().await.unwrap()
}

/// Every row of `sql`, each value in the server's text form, from another connection.
async fn text_rows(client: &Client, sql: &str) -> Vec<Vec<Option<String>>> {
    client
        .simple_query(sql)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"))
        .into_iter()
        .filter_map(|message| match message {
            SimpleQueryMessage::Row(row) => Some(
                (0..row.len())
                    .map(|i| row.get(i).map(str::to_owned))
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

/// Every type the value model knows, and some it shows as text only, with a value that
/// exercises its text form, and a second one to change it to.
const TYPES: &[(&str, &str, &str)] = &[
    ("boolean", "true", "false"),
    ("smallint", "-32768", "32767"),
    ("integer", "7", "-2147483648"),
    ("bigint", "9223372036854775807", "-1"),
    ("numeric", "12345678901234567890.000000001", "NaN"),
    ("real", "3.4028235e+38", "-Infinity"),
    ("double precision", "0.1", "NaN"),
    ("text", "it's \"quoted\"\nand multi-line", ""),
    ("character varying(20)", "plain", "with\ttab"),
    ("character(3)", "ab", "xyz"),
    ("bytea", "\\x00ff10", "\\x"),
    ("date", "2024-02-29", "infinity"),
    ("time", "23:59:59.999999", "00:00:00"),
    ("time with time zone", "12:00:00+05:30", "00:00:01-08"),
    ("timestamp", "2024-02-29 12:34:56.789", "-infinity"),
    (
        "timestamp with time zone",
        "2000-01-01 00:00:00+00",
        "1999-12-31 23:00:00-05",
    ),
    ("interval", "1 year 2 mons -3 days 04:05:06.7", "-00:00:01"),
    (
        "uuid",
        "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
        "00000000-0000-0000-0000-000000000000",
    ),
    ("json", "{\"b\": [1, 2], \"a\": null}", "[]"),
    ("jsonb", "{\"a\": {\"b\": \"c'd\"}}", "\"text\""),
    ("integer[]", "{1,NULL,3}", "{}"),
    (
        "text[]",
        "{\"a b\",\"c,d\",NULL,\"\\\"q\\\"\"}",
        "{{x,y},{z,w}}",
    ),
    ("jsonb[]", "{\"{\\\"a\\\": 1}\",null}", "{}"),
    ("mood", "happy", "sad"),
    ("int4range", "[1,10)", "empty"),
    ("tstzrange", "[2024-01-01 00:00:00+00,)", "(,)"),
    ("int4multirange", "{[1,3),[5,7)}", "{}"),
    ("inet", "192.0.2.1/24", "::1"),
    ("cidr", "10.0.0.0/8", "2001:db8::/32"),
    ("macaddr", "08:00:2b:01:02:03", "ff:ff:ff:ff:ff:ff"),
    ("point", "(1.5,-2)", "(0,0)"),
    ("pair", "(1,\"x y\")", "(,)"),
    ("positive", "5", "1"),
    ("money", "$1,234.56", "-$0.01"),
    ("tsvector", "'a' 'fat':2 'rat':3", ""),
    ("bit varying(8)", "1011", ""),
];

#[tokio::test]
async fn the_generated_sql_is_correct_for_every_supported_type() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    let other = db.connect().await.unwrap();
    run(
        user,
        "CREATE TYPE mood AS ENUM ('happy', 'sad');
         CREATE TYPE pair AS (n int, s text);
         CREATE DOMAIN positive AS int CHECK (VALUE > 0);
         SET lc_monetary = 'C'",
    )
    .await;
    let columns: Vec<String> = TYPES
        .iter()
        .enumerate()
        .map(|(i, (ty, _, _))| format!("c{i} {ty}"))
        .collect();
    run(
        user,
        &format!(
            "CREATE TABLE every_type (id int PRIMARY KEY, {})",
            columns.join(", ")
        ),
    )
    .await;
    let literal = |text: &str| format!("'{}'", text.replace('\'', "''"));
    let values = |pick: fn(&(&'static str, &'static str, &'static str)) -> &'static str| {
        TYPES
            .iter()
            .map(|t| format!("{}::{}", literal(pick(t)), t.0))
            .collect::<Vec<_>>()
            .join(", ")
    };
    run(
        user,
        &format!(
            "INSERT INTO every_type VALUES (1, {}), (2, {})",
            values(|t| t.1),
            values(|t| t.2)
        ),
    )
    .await;
    let (columns, rows) = fetch(user, "SELECT * FROM every_type ORDER BY id").await;
    let mapping = mapping(&connection, &columns).await.unwrap();
    let keywords = keywords(&connection).await;
    let zone = user.time_zone();
    let row_text = |row: usize| -> Vec<Option<String>> {
        let row = rows.row(row).unwrap();
        (1..columns.len())
            .map(|c| {
                let value = row.value(c).unwrap();
                (!value.is_null()).then(|| value.to_text(&zone))
            })
            .collect()
    };

    // Row 1 takes row 2's values, a new row takes row 1's, and a third one only NULLs: each
    // value goes through its text form and the column type's input function.
    let mut edits = PendingEdits::default();
    let second = row_text(1);
    for (offset, value) in second.iter().enumerate() {
        let value = value.clone().map_or(NewValue::Null, NewValue::Text);
        let column = offset + 1;
        let original = rows.value(0, column);
        assert!(edits.set(RowId::Fetched(0), column, value, original, &zone));
    }
    let copy = edits.add_row();
    edits.set(copy, 0, NewValue::Text("3".into()), None, &zone);
    for (offset, value) in row_text(0).iter().enumerate() {
        let value = value.clone().map_or(NewValue::Null, NewValue::Text);
        edits.set(copy, offset + 1, value, None, &zone);
    }
    let nulls = edits.add_row();
    edits.set(nulls, 0, NewValue::Text("4".into()), None, &zone);
    for column in 1..columns.len() {
        edits.set(nulls, column, NewValue::Null, None, &zone);
    }
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords, &zone);
    assert_eq!(plan.statements().len(), 3);
    let applied = user.apply_edits(&plan, COMMIT).await.unwrap();
    assert!(applied.committed);
    assert_eq!(user.transaction(), TransactionState::Idle);

    let all = |id: i32| format!("SELECT * FROM every_type WHERE id = {id}");
    let one = text_rows(&other, &all(1)).await;
    let two = text_rows(&other, &all(2)).await;
    let three = text_rows(&other, &all(3)).await;
    assert_eq!(one[0][1..], two[0][1..], "row 1 now holds row 2's values");
    let (_, before) = fetch(user, "SELECT * FROM every_type WHERE id = 3").await;
    assert_eq!(before.len(), 1);
    // The copy holds row 1's original values: compare with the values fetched at the start.
    let fetched_one: Vec<Option<String>> = row_text(0);
    let three_now: Vec<Option<String>> = (1..columns.len())
        .map(|c| {
            let value = before.value(0, c).unwrap();
            (!value.is_null()).then(|| value.to_text(&zone))
        })
        .collect();
    assert_eq!(three_now, fetched_one);
    assert_eq!(three.len(), 1);
    let four = text_rows(&other, &all(4)).await;
    assert!(four[0][1..].iter().all(Option::is_none), "{four:?}");

    // The returned rows hold the values as the table has them, in the result's columns.
    assert_eq!(plan.returning().len(), columns.len());
    let returned = applied.rows[0].as_ref().unwrap();
    assert_eq!(returned[0], Value::Int4(1));
    for (c, value) in returned.iter().enumerate().skip(1) {
        let text = (!value.is_null()).then(|| value.to_text(&zone));
        assert_eq!(text, second[c - 1], "{}", TYPES[c - 1].0);
    }
}

#[tokio::test]
async fn a_failing_row_rolls_back_everything_and_is_named() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    run(
        user,
        "CREATE TABLE items (id int PRIMARY KEY, name text NOT NULL, qty int CHECK (qty >= 0));
         INSERT INTO items VALUES (1, 'a', 1), (2, 'b', 2), (3, 'c', 3)",
    )
    .await;
    let (columns, rows) = fetch(user, "SELECT id, name, qty FROM items ORDER BY id").await;
    let mapping = mapping(&connection, &columns).await.unwrap();
    let keywords = keywords(&connection).await;
    let zone = user.time_zone();
    let before = text_rows(
        &db.connect().await.unwrap(),
        "SELECT * FROM items ORDER BY id",
    )
    .await;

    let mut edits = PendingEdits::default();
    edits.delete([RowId::Fetched(0)]);
    edits.set(
        RowId::Fetched(1),
        1,
        NewValue::Text("renamed".into()),
        rows.value(1, 1),
        &zone,
    );
    // Breaks the check constraint.
    edits.set(
        RowId::Fetched(2),
        2,
        NewValue::Text("-1".into()),
        rows.value(2, 2),
        &zone,
    );
    let added = edits.add_row();
    edits.set(added, 0, NewValue::Text("9".into()), None, &zone);
    edits.set(added, 1, NewValue::Text("new".into()), None, &zone);
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords, &zone);
    let failure = user.apply_edits(&plan, COMMIT).await.unwrap_err();
    assert_eq!(failure.statement, Some(2), "the delete, then two updates");
    assert_eq!(plan.statements()[2].row, RowId::Fetched(2));
    match &failure.error {
        EditError::Query(QueryError::Server(server)) => assert_eq!(server.code, "23514"),
        other => panic!("{other:?}"),
    }
    assert_eq!(user.transaction(), TransactionState::Idle);
    let after = text_rows(
        &db.connect().await.unwrap(),
        "SELECT * FROM items ORDER BY id",
    )
    .await;
    assert_eq!(after, before, "nothing changed");

    // A value the column type can't read fails on its row too.
    let mut edits = PendingEdits::default();
    edits.set(
        RowId::Fetched(1),
        2,
        NewValue::Text("many".into()),
        rows.value(1, 2),
        &zone,
    );
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords, &zone);
    let failure = user.apply_edits(&plan, COMMIT).await.unwrap_err();
    assert_eq!(failure.statement, Some(0));
    match &failure.error {
        EditError::Query(QueryError::Server(server)) => assert_eq!(server.code, "22P02"),
        other => panic!("{other:?}"),
    }

    // A row deleted since it was fetched is reported, and nothing is changed either.
    run(user, "DELETE FROM items WHERE id = 3").await;
    let mut edits = PendingEdits::default();
    edits.set(
        RowId::Fetched(0),
        1,
        NewValue::Text("x".into()),
        rows.value(0, 1),
        &zone,
    );
    edits.delete([RowId::Fetched(2)]);
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords, &zone);
    let failure = user.apply_edits(&plan, COMMIT).await.unwrap_err();
    assert_eq!(failure.statement, Some(0), "the delete runs first");
    assert_eq!(failure.error, EditError::RowNotFound);
    let names = text_rows(
        &db.connect().await.unwrap(),
        "SELECT name FROM items WHERE id = 1",
    )
    .await;
    assert_eq!(names, [[Some("a".to_owned())]]);

    // The session is fine afterwards.
    let (_, rows) = fetch(user, "SELECT 1").await;
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn changes_join_an_open_transaction_under_a_savepoint() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    run(
        user,
        "CREATE TABLE notes (id int PRIMARY KEY, body text UNIQUE);
         INSERT INTO notes VALUES (1, 'one'), (2, 'two')",
    )
    .await;
    let (columns, rows) = fetch(user, "SELECT * FROM notes ORDER BY id").await;
    let mapping = mapping(&connection, &columns).await.unwrap();
    let keywords = keywords(&connection).await;
    let zone = user.time_zone();
    let other = db.connect().await.unwrap();

    run(user, "BEGIN; INSERT INTO notes VALUES (3, 'three')").await;
    let mut edits = PendingEdits::default();
    edits.set(
        RowId::Fetched(0),
        1,
        NewValue::Text("uno".into()),
        rows.value(0, 1),
        &zone,
    );
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords, &zone);
    let applied = user.apply_edits(&plan, COMMIT).await.unwrap();
    assert!(!applied.committed, "the user's block decides");
    assert_eq!(user.transaction(), TransactionState::InTransaction);

    // A failure takes back only its own changes: the user's insert and the first edit stay.
    let mut edits = PendingEdits::default();
    edits.set(
        RowId::Fetched(1),
        1,
        NewValue::Text("dos".into()),
        rows.value(1, 1),
        &zone,
    );
    let added = edits.add_row();
    edits.set(added, 0, NewValue::Text("4".into()), None, &zone);
    edits.set(added, 1, NewValue::Text("three".into()), None, &zone);
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords, &zone);
    let failure = user.apply_edits(&plan, COMMIT).await.unwrap_err();
    assert_eq!(failure.statement, Some(1));
    assert_eq!(user.transaction(), TransactionState::InTransaction);
    assert_eq!(
        text_rows(&other, "SELECT body FROM notes ORDER BY id").await,
        [[Some("one".to_owned())], [Some("two".to_owned())]],
        "nothing is committed yet"
    );
    user.commit().await.unwrap();
    assert_eq!(
        text_rows(&other, "SELECT body FROM notes ORDER BY id").await,
        [
            [Some("uno".to_owned())],
            [Some("two".to_owned())],
            [Some("three".to_owned())]
        ]
    );

    // With manual commit, the changes wait in a transaction of their own.
    let mut edits = PendingEdits::default();
    edits.delete([RowId::Fetched(1)]);
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords, &zone);
    let applied = user
        .apply_edits(&plan, ApplyOptions { commit: false })
        .await
        .unwrap();
    assert!(!applied.committed);
    assert_eq!(applied.rows, [None]);
    assert_eq!(user.transaction(), TransactionState::InTransaction);
    assert_eq!(
        text_rows(&other, "SELECT count(*) FROM notes").await,
        [[Some("3".to_owned())]]
    );
    user.rollback().await.unwrap();

    // In a failed block, nothing runs.
    run(user, "BEGIN").await;
    let mut execution = user.execute(Script::new("SELECT nope"));
    while execution.next().await.is_some() {}
    assert_eq!(user.transaction(), TransactionState::Failed);
    let failure = user.apply_edits(&plan, COMMIT).await.unwrap_err();
    assert_eq!(failure.statement, None);
    assert_eq!(user.transaction(), TransactionState::Failed);
    user.rollback().await.unwrap();
}

#[tokio::test]
async fn results_are_editable_only_when_one_table_and_its_key_are_shown() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    run(
        user,
        r#"CREATE TABLE "Mixed Case" (a int NOT NULL, b int NOT NULL, c text UNIQUE,
                                     d int GENERATED ALWAYS AS (a * 2) STORED,
                                     e int GENERATED ALWAYS AS IDENTITY,
                                     f int GENERATED BY DEFAULT AS IDENTITY,
                                     UNIQUE (a, b) INCLUDE (c));
           CREATE UNIQUE INDEX partial ON "Mixed Case" (c) WHERE c <> '';
           CREATE TABLE keyless (x int);
           CREATE TABLE parts (id int, region text, PRIMARY KEY (id, region))
               PARTITION BY LIST (region);
           CREATE TABLE parts_north PARTITION OF parts FOR VALUES IN ('north');
           CREATE VIEW mixed_view AS SELECT * FROM "Mixed Case";
           CREATE MATERIALIZED VIEW snapshot AS SELECT 1 AS id;
           INSERT INTO "Mixed Case" (a, b, c) VALUES (1, 2, 'x');
           INSERT INTO parts VALUES (1, 'north')"#,
    )
    .await;
    let check = async |sql: &str| {
        let (columns, _) = fetch(user, sql).await;
        mapping(&connection, &columns).await
    };

    let mixed = check(r#"SELECT b, a, c, d, e, f, a + 1 AS more FROM "Mixed Case""#)
        .await
        .unwrap();
    assert_eq!(
        mixed.key().columns,
        [1, 2],
        "the unique key, without its INCLUDE column"
    );
    assert_eq!(mixed.key_columns(), [1, 0]);
    let editable: Vec<bool> = (0..7).map(|c| mixed.is_editable(c)).collect();
    assert_eq!(editable, [true, true, true, false, false, true, false]);

    assert_eq!(
        check(r#"SELECT a, c FROM "Mixed Case""#).await,
        Err(NotEditable::KeyNotShown {
            table: "public.Mixed Case".into(),
            columns: vec!["a".into(), "b".into()]
        }),
        "c is unique but nullable, and the partial index can't find a row"
    );
    assert_eq!(
        check("SELECT * FROM keyless").await,
        Err(NotEditable::NoKey {
            table: "public.keyless".into()
        })
    );
    assert_eq!(
        check("SELECT * FROM mixed_view").await,
        Err(NotEditable::NotATable {
            table: "public.mixed_view".into(),
            kind: RelationKind::View
        })
    );
    assert!(matches!(
        check("SELECT * FROM snapshot").await,
        Err(NotEditable::NotATable {
            kind: RelationKind::MaterializedView,
            ..
        })
    ));
    assert_eq!(
        check(r#"SELECT m.a, k.x FROM "Mixed Case" m, keyless k"#).await,
        Err(NotEditable::SeveralTables)
    );
    assert_eq!(check("SELECT 1 AS one").await, Err(NotEditable::NoTable));
    let parts = check("SELECT * FROM parts").await.unwrap();
    assert_eq!(parts.target().kind, RelationKind::PartitionedTable);
    assert!(parts.key().primary);

    // A table that is gone loads as nothing.
    let (columns, _) = fetch(user, "SELECT * FROM keyless").await;
    run(user, "DROP TABLE keyless").await;
    assert_eq!(
        mapping(&connection, &columns).await,
        Err(NotEditable::TableGone)
    );

    // Names that need quotes are quoted in the generated SQL, and the edit applies.
    let (columns, rows) = fetch(user, r#"SELECT a, b, c FROM "Mixed Case""#).await;
    let mapping = mapping(&connection, &columns).await.unwrap();
    let zone = user.time_zone();
    let mut edits = PendingEdits::default();
    edits.set(
        RowId::Fetched(0),
        2,
        NewValue::Text("y".into()),
        rows.value(0, 2),
        &zone,
    );
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords(&connection).await, &zone);
    assert!(
        plan.statements()[0]
            .sql
            .starts_with(r#"UPDATE public."Mixed Case" SET c = $1"#)
    );
    user.apply_edits(&plan, COMMIT).await.unwrap();
}

#[tokio::test]
async fn read_only_connections_refuse_changes_on_the_server() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, writer) = connect(&db).await;
    run(
        writer.user(),
        "CREATE TABLE t (id int PRIMARY KEY, v text); INSERT INTO t VALUES (1, 'a')",
    )
    .await;
    let runtime = Runtime::new().unwrap();
    let mut params = db.connect_params();
    params.read_only = true;
    let reader = runtime.connect(params).await.unwrap();
    let user = reader.user();
    let (columns, rows) = fetch(user, "SELECT * FROM t").await;
    let mapping = mapping(&reader, &columns).await.unwrap();
    let zone = user.time_zone();
    let mut edits = PendingEdits::default();
    edits.set(
        RowId::Fetched(0),
        1,
        NewValue::Text("b".into()),
        rows.value(0, 1),
        &zone,
    );
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords(&reader).await, &zone);
    let failure = user.apply_edits(&plan, COMMIT).await.unwrap_err();
    assert_eq!(failure.statement, Some(0));
    match failure.error {
        EditError::Query(QueryError::Server(server)) => assert_eq!(server.code, "25006"),
        other => panic!("{other:?}"),
    }
    assert_eq!(user.transaction(), TransactionState::Idle);
}

#[tokio::test]
async fn canceling_a_blocked_apply_rolls_it_back() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    run(
        user,
        "CREATE TABLE t (id int PRIMARY KEY, v text); INSERT INTO t VALUES (1, 'a'), (2, 'b')",
    )
    .await;
    let (columns, rows) = fetch(user, "SELECT * FROM t ORDER BY id").await;
    let mapping = mapping(&connection, &columns).await.unwrap();
    let zone = user.time_zone();
    // Another session holds row 2.
    let locker = db.connect().await.unwrap();
    locker
        .batch_execute("BEGIN; SELECT * FROM t WHERE id = 2 FOR UPDATE")
        .await
        .unwrap();

    let mut edits = PendingEdits::default();
    edits.set(
        RowId::Fetched(0),
        1,
        NewValue::Text("x".into()),
        rows.value(0, 1),
        &zone,
    );
    edits.set(
        RowId::Fetched(1),
        1,
        NewValue::Text("y".into()),
        rows.value(1, 1),
        &zone,
    );
    let plan = EditPlan::new(&mapping, &rows, &edits, &keywords(&connection).await, &zone);
    let applying = user.apply_edits(&plan, COMMIT);
    // Wait until the update of row 2 waits for the lock.
    let watcher = db.connect().await.unwrap();
    let pid = i32::try_from(user.process_id()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(
            Instant::now() < deadline,
            "the update never waited for the lock"
        );
        let waiting: bool = watcher
            .query_one(
                "SELECT count(*) > 0 FROM pg_stat_activity \
                 WHERE pid = $1 AND wait_event_type = 'Lock'",
                &[&pid],
            )
            .await
            .unwrap()
            .get(0);
        if waiting {
            break;
        }
        tokio::task::yield_now().await;
    }
    applying.cancel();
    let failure = applying.await.unwrap_err();
    assert_eq!(failure.statement, Some(1));
    assert_eq!(failure.error, EditError::Query(QueryError::Canceled));
    assert_eq!(user.transaction(), TransactionState::Idle);
    locker.batch_execute("ROLLBACK").await.unwrap();
    assert_eq!(
        text_rows(&watcher, "SELECT v FROM t ORDER BY id").await,
        [[Some("a".to_owned())], [Some("b".to_owned())]]
    );
    // The session runs the next statement normally: no late cancel hits it.
    let (_, rows) = fetch(user, "SELECT v FROM t WHERE id = 2").await;
    assert_eq!(rows.value(0, 0), Some(&Value::Text("b".into())));
}
