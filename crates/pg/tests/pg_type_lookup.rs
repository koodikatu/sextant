//! Result types the driver doesn't know (enums, domains, composites, extension types) are looked
//! up on the metadata session, on every supported major version: with `log_statement = 'all'`,
//! the user's session logs only the user's statements, and values decode exactly as with the
//! driver's own lookup on the same session.

// The checks below live in helper functions shared by the tests, which clippy doesn't count as
// test code; failing loudly with the SQL that failed is what they are for.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::pin::pin;
use std::sync::Arc;

use futures_util::TryStreamExt;
use sextant_core::edit::{NewValue, PendingEdits, RowId};
use sextant_core::query::Column;
use sextant_core::results::RowBuffer;
use sextant_core::schema::Oid;
use sextant_core::value::Value;
use sextant_pg::edit::{ApplyOptions, EditPlan};
use sextant_pg::sql::Script;
use sextant_pg::test_support::{self, TestDatabase, TestServer};
use sextant_pg::{Connection, Event, Outcome, RowDecoder, Runtime, Session};
use tokio_postgres::Client;
use tokio_postgres::types::ToSql;

/// A runtime and a connection to `db`. Keep the runtime as long as the connection.
async fn connect(db: &TestDatabase) -> (Runtime, Connection) {
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    (runtime, connection)
}

/// Types of every kind the driver doesn't know, and a table that uses them.
const SCHEMA: &str = "
CREATE EXTENSION citext;
CREATE EXTENSION hstore;
CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy');
CREATE DOMAIN positive AS int4 CHECK (VALUE > 0);
CREATE DOMAIN cheerful AS mood CHECK (VALUE <> 'sad');
CREATE DOMAIN scores AS int4[];
CREATE TYPE pair AS (feeling mood, score positive);
CREATE TYPE floatrange AS RANGE (subtype = float8);
CREATE TYPE moodrange AS RANGE (subtype = mood);
CREATE TABLE diary (id int4 PRIMARY KEY, feeling mood, note citext);
INSERT INTO diary VALUES (1, 'ok', 'Fine'), (2, 'happy', 'Great');
";

/// One expression of each kind, as the columns of one `SELECT`.
const EVERY_KIND: &str = "SELECT \
    'happy'::mood AS feeling, \
    ARRAY['sad', NULL, 'ok']::mood[] AS feelings, \
    7::positive AS score, \
    'ok'::cheerful AS cheer, \
    '{1,2}'::scores AS scores, \
    ROW('ok', 3)::pair AS pair, \
    ARRAY[ROW('sad', 1)::pair] AS pairs, \
    '[1.5,2.5)'::floatrange AS floats, \
    '[sad,happy]'::moodrange AS moods, \
    'MiXeD'::citext AS name, \
    ARRAY['a'::citext] AS names, \
    'a=>1'::hstore AS tags, \
    d AS row \
    FROM diary d WHERE d.id = 1";

/// Runs `sql` through the query engine and returns every event, through [`Event::Ended`].
async fn run(session: &Session, sql: &str) -> Vec<Event> {
    let mut execution = session.execute(Script::new(sql));
    let mut events = Vec::new();
    while let Some(event) = execution.next().await {
        events.push(event);
    }
    events
}

/// The columns and rows of the one statement of `sql`, which must complete.
async fn result(session: &Session, sql: &str) -> (Arc<[Column]>, Vec<Vec<Value>>) {
    let events = run(session, sql).await;
    let mut columns = None;
    let mut rows = Vec::new();
    for event in &events {
        match event {
            Event::Columns { columns: c, .. } => columns = Some(c.clone()),
            Event::Rows { rows: r, .. } => rows.extend(r.iter().cloned()),
            Event::Ended(Outcome::Completed) => {}
            Event::Ended(outcome) => panic!("{sql}: {outcome:?} after {events:?}"),
            _ => {}
        }
    }
    (columns.unwrap_or_else(|| panic!("{sql}: no columns")), rows)
}

/// What the query engine showed before the types were looked up elsewhere: the driver's own
/// lookup, on the session that runs `sql`, and the same decoders.
async fn with_drivers_lookup(client: &Client, sql: &str) -> (Vec<String>, Vec<Vec<Value>>) {
    let prepared = client.prepare(sql).await.unwrap();
    let decoder = RowDecoder::new(prepared.columns());
    let rows = client
        .query_raw_with_result_formats(
            &prepared,
            std::iter::empty::<&(dyn ToSql + Sync)>(),
            decoder.result_formats(),
        )
        .await
        .unwrap();
    let mut rows = pin!(rows);
    let mut values = Vec::new();
    while let Some(row) = rows.try_next().await.unwrap() {
        values.push(decoder.decode(&row));
    }
    let names = prepared
        .columns()
        .iter()
        .map(|column| column.type_().name().to_owned())
        .collect();
    (names, values)
}

fn type_names(columns: &[Column]) -> Vec<String> {
    columns
        .iter()
        .map(|column| column.type_name.clone())
        .collect()
}

#[tokio::test]
async fn the_users_session_logs_only_the_users_statements() {
    let server = TestServer::start_logging_statements(test_support::version().unwrap())
        .await
        .unwrap();
    let db = server.create_database().await.unwrap();
    db.connect()
        .await
        .unwrap()
        .batch_execute(SCHEMA)
        .await
        .unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();

    let (columns, rows) = result(user, EVERY_KIND).await;
    assert_eq!(rows[0][0], Value::Enum("happy".into()));
    assert_eq!(rows[0][2], Value::Int4(7));
    assert_eq!(rows[0][5], Value::Unknown("(ok,3)".into()));
    assert_eq!(rows[0][9], Value::Unknown("MiXeD".into()));
    // The server describes a domain's values as its base type's.
    assert_eq!(
        &type_names(&columns)[..4],
        ["mood", "_mood", "int4", "mood"]
    );
    // The second time, the session knows the types.
    result(user, EVERY_KIND).await;

    // Inline edits prepare their statements the same way.
    let select = "SELECT * FROM diary ORDER BY id";
    let (columns, rows) = result(user, select).await;
    let mut buffer = RowBuffer::new(columns.clone());
    buffer.push(rows);
    let target = connection
        .introspector()
        .edit_target(Oid(columns[0].table_oid.unwrap()))
        .await
        .unwrap();
    let mapping = sextant_core::edit::Mapping::new(&columns, target).unwrap();
    let keywords = connection.introspector().keywords().await.unwrap();
    let zone = user.time_zone();
    let mut edits = PendingEdits::default();
    let original = buffer.value(0, 1);
    edits.set(
        RowId::Fetched(0),
        1,
        NewValue::Text("sad".into()),
        original,
        &zone,
    );
    let plan = EditPlan::new(&mapping, &buffer, &edits, &keywords, &zone);
    user.apply_edits(&plan, ApplyOptions { commit: true })
        .await
        .unwrap();

    // Forgetting the types, as the user refreshes the schema, runs nothing; the next run looks
    // them up again on the metadata session.
    connection.forget_types();
    result(user, EVERY_KIND).await;

    let logged = server.logged_statements().await.unwrap();
    let on = |process_id: u32| -> Vec<String> {
        logged
            .iter()
            .filter(|statement| statement.process_id == process_id)
            .map(|statement| statement.sql.clone())
            .collect()
    };
    let mut expected = vec![
        EVERY_KIND.to_owned(),
        EVERY_KIND.to_owned(),
        select.to_owned(),
    ];
    expected.push("BEGIN".to_owned());
    expected.extend(plan.statements().iter().map(|s| s.sql.clone()));
    expected.push("COMMIT".to_owned());
    expected.push(EVERY_KIND.to_owned());
    assert_eq!(on(user.process_id()), expected);

    let lookups: Vec<String> = on(connection.metadata().process_id())
        .into_iter()
        .filter(|sql| sql.contains("pg_catalog.pg_type"))
        .collect();
    assert_eq!(
        lookups.len(),
        2,
        "the session remembers the types for the second run and the edit, and looks them up \
         again once they were forgotten: {lookups:?}"
    );
    assert_eq!(
        db.connect()
            .await
            .unwrap()
            .query_one("SELECT feeling::text FROM diary WHERE id = 1", &[])
            .await
            .unwrap()
            .get::<_, String>(0),
        "sad"
    );
}

#[tokio::test]
async fn values_decode_as_with_the_drivers_own_lookup() {
    let db = TestDatabase::create().await.unwrap();
    let setup = db.connect().await.unwrap();
    setup.batch_execute(SCHEMA).await.unwrap();
    let (_runtime, connection) = connect(&db).await;

    let (columns, rows) = result(connection.user(), EVERY_KIND).await;
    let (names, expected) = with_drivers_lookup(&setup, EVERY_KIND).await;
    assert_eq!(type_names(&columns), names);
    assert_eq!(rows, expected);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0][3],
        Value::Enum("ok".into()),
        "a domain decodes as its base type"
    );
    assert!(matches!(rows[0][1], Value::Array(_)), "{:?}", rows[0][1]);
    assert!(matches!(rows[0][8], Value::Range(_)), "{:?}", rows[0][8]);
}

#[tokio::test]
async fn enum_columns_carry_their_labels_in_sort_order() {
    let db = TestDatabase::create().await.unwrap();
    let setup = db.connect().await.unwrap();
    setup.batch_execute(SCHEMA).await.unwrap();
    // A label added later sorts where it was put, not last.
    setup
        .batch_execute("ALTER TYPE mood ADD VALUE 'meh' BEFORE 'ok'")
        .await
        .unwrap();
    setup
        .batch_execute(
            "CREATE TABLE days (id int4 PRIMARY KEY, cheer cheerful); \
             INSERT INTO days VALUES (1, 'ok');",
        )
        .await
        .unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    let in_order = Some(vec![
        "sad".to_owned(),
        "meh".to_owned(),
        "ok".to_owned(),
        "happy".to_owned(),
    ]);

    let (columns, _) = result(
        user,
        "SELECT d.feeling, y.cheer, d.feeling::cheerful AS cheered, ARRAY[d.feeling] AS feelings, \
         d.note, d.id FROM diary d JOIN days y USING (id)",
    )
    .await;
    let labels: Vec<_> = columns.iter().map(|c| c.enum_labels.clone()).collect();
    assert_eq!(
        labels,
        [
            in_order.clone(),
            in_order.clone(),
            in_order.clone(),
            None,
            None,
            None
        ],
        "an enum and a domain over one (as a table column and as a cast) carry the labels; \
         an array of enums, an extension type and a built-in type don't"
    );
    // The domain's table column still names its table, so it can be edited.
    assert!(columns[1].table_oid.is_some());

    // A type the metadata session can't see has no labels to offer.
    run(user, "BEGIN; CREATE TYPE fresh AS ENUM ('new')").await;
    let (columns, _) = result(user, "SELECT 'new'::fresh").await;
    assert_eq!(columns[0].enum_labels, None);
    run(user, "ROLLBACK").await;
}

#[tokio::test]
async fn a_type_the_metadata_session_cannot_see_yet_arrives_as_text() {
    let db = TestDatabase::create().await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    run(user, "BEGIN; CREATE TYPE fresh AS ENUM ('new')").await;

    // Created in the user's open transaction: the metadata session can't see it.
    let (columns, rows) = result(user, "SELECT 'new'::fresh").await;
    let oid = columns[0].type_oid;
    assert_eq!(columns[0].type_name, oid.to_string());
    assert_eq!(rows, [[Value::Unknown("new".into())]]);
    assert!(user.transaction().is_open());

    run(user, "COMMIT").await;
    let (columns, rows) = result(user, "SELECT 'new'::fresh").await;
    assert_eq!(columns[0].type_name, "fresh");
    assert_eq!(rows, [[Value::Enum("new".into())]]);
}

#[tokio::test]
async fn without_the_metadata_session_values_arrive_as_text() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    admin.batch_execute(SCHEMA).await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    let metadata = connection.metadata();
    let process_id = i32::try_from(metadata.process_id()).unwrap();
    admin
        .execute("SELECT pg_terminate_backend($1)", &[&process_id])
        .await
        .unwrap();
    metadata.lost().await;

    let (columns, rows) = result(connection.user(), "SELECT 'happy'::mood, '{ok}'::mood[]").await;
    assert_eq!(
        rows,
        [[
            Value::Unknown("happy".into()),
            Value::Unknown("{ok}".into())
        ]]
    );
    assert_eq!(columns[0].type_name, columns[0].type_oid.to_string());
}

#[tokio::test]
async fn canceling_while_the_types_are_looked_up_runs_nothing() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    admin.batch_execute(SCHEMA).await.unwrap();
    let (_runtime, connection) = connect(&db).await;

    // The metadata session waits for a lock the test holds, and the lookup waits behind it.
    admin
        .batch_execute("SELECT pg_advisory_lock(60)")
        .await
        .unwrap();
    let blocked = connection
        .metadata()
        .query_text("SELECT pg_advisory_lock_shared(60)");
    let mut execution = connection.user().execute(Script::new(
        "INSERT INTO diary VALUES (3, 'sad', 'Meh') RETURNING feeling",
    ));
    assert_eq!(
        execution.next().await,
        Some(Event::Started { statement: 0 })
    );
    execution.cancel();
    let mut events = Vec::new();
    while let Some(event) = execution.next().await {
        events.push(event);
    }
    assert_eq!(
        events.last(),
        Some(&Event::Ended(Outcome::Canceled)),
        "{events:?}"
    );

    admin
        .batch_execute("SELECT pg_advisory_unlock(60)")
        .await
        .unwrap();
    blocked.await.unwrap();
    let count: i64 = admin
        .query_one("SELECT count(*) FROM diary", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 2, "the statement never ran");
}

#[tokio::test]
async fn a_session_that_outlives_its_connection_shows_values_as_text() {
    let db = TestDatabase::create().await.unwrap();
    db.connect()
        .await
        .unwrap()
        .batch_execute(SCHEMA)
        .await
        .unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user().clone();

    // The metadata session closes with the connection, even while the user's session lives on.
    drop(connection);
    let (_, rows) = result(&user, "SELECT 'happy'::mood").await;
    assert_eq!(rows, [[Value::Unknown("happy".into())]]);
}

/// The labels of each column of `sql`'s result, on `session`.
async fn labels(session: &Session, sql: &str) -> Vec<Option<Vec<String>>> {
    let (columns, _) = result(session, sql).await;
    columns.iter().map(|c| c.enum_labels.clone()).collect()
}

/// `labels` as the owned list a column carries.
fn owned(labels: &[&str]) -> Option<Vec<String>> {
    Some(labels.iter().map(|label| (*label).to_owned()).collect())
}

/// Runs `sql` on `session` and checks that every statement completed.
async fn run_ok(session: &Session, sql: &str) -> Vec<Event> {
    let events = run(session, sql).await;
    assert_eq!(
        events.last(),
        Some(&Event::Ended(Outcome::Completed)),
        "{sql}: {events:?}"
    );
    events
}

#[tokio::test]
async fn labels_the_session_adds_or_renames_show_in_its_next_query() {
    let db = TestDatabase::create().await.unwrap();
    db.connect()
        .await
        .unwrap()
        .batch_execute(SCHEMA)
        .await
        .unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    let query = "SELECT feeling, feeling::cheerful AS cheer FROM diary ORDER BY id";
    let before = owned(&["sad", "ok", "happy"]);
    assert_eq!(labels(user, query).await, [before.clone(), before]);

    run_ok(user, "ALTER TYPE mood ADD VALUE 'meh' BEFORE 'ok'").await;
    let added = owned(&["sad", "meh", "ok", "happy"]);
    assert_eq!(
        labels(user, query).await,
        [added.clone(), added],
        "the new label, in its sort order, also through the domain over the enum"
    );

    run_ok(user, "ALTER TYPE mood RENAME VALUE 'happy' TO 'glad'").await;
    let (columns, rows) = result(user, query).await;
    assert_eq!(columns[0].enum_labels, owned(&["sad", "meh", "ok", "glad"]));
    assert_eq!(rows[1][0], Value::Enum("glad".into()));
}

#[tokio::test]
async fn labels_changed_in_a_transaction_show_once_it_commits() {
    let db = TestDatabase::create().await.unwrap();
    db.connect()
        .await
        .unwrap()
        .batch_execute(SCHEMA)
        .await
        .unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    let query = "SELECT 'sad'::mood";

    run_ok(user, "BEGIN; ALTER TYPE mood RENAME VALUE 'ok' TO 'fine'").await;
    assert_eq!(
        labels(user, query).await,
        [owned(&["sad", "ok", "happy"])],
        "the metadata session can't see the change before it commits"
    );
    user.commit().await.unwrap();
    assert_eq!(
        labels(user, query).await,
        [owned(&["sad", "fine", "happy"])]
    );

    // The same within one script, which ends the transaction itself.
    let events = run_ok(
        user,
        "BEGIN; ALTER TYPE mood ADD VALUE 'meh'; SELECT 'sad'::mood; COMMIT; \
         SELECT 'sad'::mood AS after",
    )
    .await;
    let last = events.iter().find_map(|event| match event {
        Event::Columns {
            statement: 4,
            columns,
        } => Some(columns[0].enum_labels.clone()),
        _ => None,
    });
    assert_eq!(last, Some(owned(&["sad", "fine", "happy", "meh"])));
}

#[tokio::test]
async fn labels_another_session_changes_show_once_the_types_are_forgotten() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    admin.batch_execute(SCHEMA).await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    let user = connection.user();
    let query = "SELECT feeling, feeling::cheerful AS cheer FROM diary ORDER BY id";
    let before = owned(&["sad", "ok", "happy"]);
    assert_eq!(labels(user, query).await, [before.clone(), before.clone()]);

    admin
        .batch_execute("ALTER TYPE mood RENAME VALUE 'ok' TO 'fine'")
        .await
        .unwrap();
    assert_eq!(labels(user, query).await, [before.clone(), before]);

    connection.forget_types();
    let (columns, rows) = result(user, query).await;
    let after = owned(&["sad", "fine", "happy"]);
    assert_eq!(columns[0].enum_labels, after);
    assert_eq!(columns[1].enum_labels, after);
    assert_eq!(rows[0][0], Value::Enum("fine".into()));

    // Forgetting leaves the user's open transaction alone.
    run_ok(user, "BEGIN; SELECT 1").await;
    admin
        .batch_execute("ALTER TYPE mood ADD VALUE 'meh' BEFORE 'fine'")
        .await
        .unwrap();
    connection.forget_types();
    assert_eq!(
        user.transaction(),
        sextant_core::transaction::TransactionState::InTransaction
    );
    assert_eq!(
        labels(user, "SELECT 'sad'::mood").await,
        [owned(&["sad", "meh", "fine", "happy"])]
    );
    user.rollback().await.unwrap();
}

#[tokio::test]
async fn labels_another_session_changes_show_after_reconnecting() {
    let db = TestDatabase::create().await.unwrap();
    let admin = db.connect().await.unwrap();
    admin.batch_execute(SCHEMA).await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    let query = "SELECT 'sad'::mood";
    let before = owned(&["sad", "ok", "happy"]);
    assert_eq!(
        labels(connection.user(), query).await,
        std::slice::from_ref(&before)
    );

    admin
        .batch_execute("ALTER TYPE mood RENAME VALUE 'ok' TO 'fine'")
        .await
        .unwrap();
    assert_eq!(
        labels(connection.user(), query).await,
        [before],
        "the session remembers the type it found (ADR 0021)"
    );

    let reconnected = connection.reconnect().await.unwrap();
    assert_eq!(
        labels(reconnected.user(), query).await,
        [owned(&["sad", "fine", "happy"])]
    );
}
