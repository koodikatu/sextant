//! Wire formats through the query engine's streaming path, on every supported major version:
//! columns of types Sextant doesn't decode arrive as the server's text form, exactly what `psql`
//! shows, also for types without a binary send function, and known types still arrive in
//! binary.

// The checks below live in helper functions shared by the tests, which clippy doesn't count as
// test code; failing loudly with the SQL that failed is what they are for.
#![allow(clippy::unwrap_used, clippy::panic)]

use sextant_core::value::{TimeZone, Value};
use sextant_pg::sql::Script;
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{Connection, Event, Outcome, Runtime, Session};
use tokio_postgres::{Client, SimpleQueryMessage};

/// A runtime and a connection to `db`. Keep the runtime as long as the connection.
async fn connect(db: &TestDatabase) -> (Runtime, Connection) {
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    (runtime, connection)
}

/// Runs `sql` through the query engine and returns every event, through [`Event::Ended`].
async fn run(session: &Session, sql: &str) -> Vec<Event> {
    let mut execution = session.execute(Script::new(sql));
    let mut events = Vec::new();
    while let Some(event) = execution.next().await {
        events.push(event);
    }
    events
}

/// The outcome of a script's events.
fn outcome(events: &[Event]) -> &Outcome {
    match events.last() {
        Some(Event::Ended(outcome)) => outcome,
        _ => panic!("no end: {events:?}"),
    }
}

/// The rows statement `index` returned, in order.
fn rows_of(events: &[Event], index: usize) -> Vec<Vec<Value>> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Rows { statement, rows } if *statement == index => Some(rows.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

/// The rows of `sql` as `psql` shows them: the server's text form, through the simple query
/// protocol.
async fn psql_rows(client: &Client, sql: &str) -> Vec<Vec<Option<String>>> {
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

/// Types Sextant has no decoder for: extension types, built-in types, composites, arrays and
/// rows of them, and types without a binary send function. Each is an SQL expression.
const UNDECODED: &[(&str, &str)] = &[
    ("hstore", "'a=>1, b=>\"x y\"'::hstore"),
    ("hstore[]", "ARRAY['a=>1'::hstore, NULL]"),
    ("citext", "'MiXeD Case'::citext"),
    ("composite", "ROW(1, 'a b', NULL)::pair"),
    (
        "composite[]",
        "ARRAY[ROW(1, 'x', '(0,1)')::pair, ROW(2, NULL, NULL)::pair]",
    ),
    ("table row", "(SELECT t FROM items t)"),
    ("record", "ROW(1, 'a,b', ARRAY[1, 2])"),
    ("domain over composite", "ROW(3, 'c', '(1,1)')::pair_domain"),
    ("point", "'(1.5,-2)'::point"),
    ("line", "'{1,2,3}'::line"),
    ("box", "'(1,1),(0,0)'::box"),
    ("box[]", "'{(1,1),(0,0);(2,2),(1,1)}'::box[]"),
    ("polygon", "'((0,0),(1,1),(1,0))'::polygon"),
    ("circle", "'<(1,2),3>'::circle"),
    ("money", "12.34::money"),
    ("tsvector", "to_tsvector('simple', 'a fat cat sat')"),
    ("tsquery", "'fat & (rat | cat)'::tsquery"),
    ("bit", "B'101'"),
    ("varbit", "B'1101'::bit varying"),
    ("xml", "'<a>b &amp; c</a>'::xml"),
    ("pg_lsn", "'16/B374D848'::pg_lsn"),
    ("oid", "1259::oid"),
    ("regclass", "'pg_class'::regclass"),
    ("int2vector", "'1 2'::int2vector"),
    ("\"char\"", "'x'::\"char\""),
    ("aclitem", "makeaclitem(10, 10, 'UPDATE', true)"),
    ("aclitem[]", "ARRAY[makeaclitem(10, 10, 'SELECT', false)]"),
];

/// Creates the extensions and types [`UNDECODED`] uses.
const SETUP: &str = "\
    CREATE EXTENSION hstore; \
    CREATE EXTENSION citext; \
    CREATE TYPE pair AS (a integer, b text, c point); \
    CREATE DOMAIN pair_domain AS pair; \
    CREATE TABLE items (id integer, tags hstore); \
    INSERT INTO items VALUES (1, 'k=>v');";

#[tokio::test]
async fn types_without_a_decoder_show_exactly_what_psql_shows() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    client.batch_execute(SETUP).await.unwrap();
    let (_runtime, connection) = connect(&db).await;

    // A second row of `NULL` of the same type.
    let statements: Vec<String> = UNDECODED
        .iter()
        .map(|(_, expr)| format!("SELECT v FROM (VALUES ({expr}), (NULL)) t (v)"))
        .collect();
    let events = run(connection.user(), &statements.join(";\n")).await;
    assert_eq!(outcome(&events), &Outcome::Completed, "{events:?}");

    for (index, ((name, _), sql)) in UNDECODED.iter().zip(&statements).enumerate() {
        let psql = psql_rows(&client, sql).await;
        let shown = psql[0][0].clone().unwrap();
        assert_eq!(psql[1][0], None, "{name}");
        assert_eq!(
            rows_of(&events, index),
            [vec![Value::Unknown(shown)], vec![Value::Null]],
            "{name}: {sql}"
        );
    }
}

#[tokio::test]
async fn a_type_without_a_binary_send_function_does_not_fail() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    let (_runtime, connection) = connect(&db).await;
    // `aclitem` has no binary send function: requested in binary, the whole query fails.
    let send = psql_rows(
        &client,
        "SELECT typsend::oid FROM pg_type WHERE oid = 'aclitem'::regtype",
    )
    .await;
    assert_eq!(send, [[Some("0".to_owned())]]);
    let sql = "SELECT relname, relacl FROM pg_class \
               WHERE relacl IS NOT NULL ORDER BY relname LIMIT 3";
    let binary = client.query(sql, &[]).await;
    assert!(binary.is_err(), "binary aclitem[] is refused");

    let events = run(connection.user(), sql).await;
    assert_eq!(outcome(&events), &Outcome::Completed, "{events:?}");
    let psql = psql_rows(&client, sql).await;
    assert_eq!(psql.len(), 3);
    let expected: Vec<Vec<Value>> = psql
        .into_iter()
        .map(|row| {
            vec![
                Value::Text(row[0].clone().unwrap()),
                Value::Unknown(row[1].clone().unwrap()),
            ]
        })
        .collect();
    assert_eq!(rows_of(&events, 0), expected);
}

/// Session settings that change the text form of known types, but not their binary form: a
/// value that arrived in binary decodes as its type, one that arrived as text in these styles
/// can't, and stays [`Value::Unknown`].
#[tokio::test]
async fn known_types_still_arrive_in_binary() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    client
        .batch_execute("CREATE EXTENSION hstore")
        .await
        .unwrap();
    let (_runtime, connection) = connect(&db).await;

    let events = run(
        connection.user(),
        "SET DateStyle = 'German';\n\
         SET IntervalStyle = 'sql_standard';\n\
         SET extra_float_digits = 0;\n\
         SELECT DATE '2024-01-15', INTERVAL '1 day 2 hours', 0.1::float8 + 0.2::float8, \
                'a=>1'::hstore, ARRAY[DATE '2024-01-15']",
    )
    .await;
    assert_eq!(outcome(&events), &Outcome::Completed, "{events:?}");
    let row = &rows_of(&events, 3)[0];
    assert_eq!(row[0], Value::Date("2024-01-15".parse().unwrap()));
    assert_eq!(row[1].to_text(&TimeZone::UTC), "1 day 02:00:00");
    assert_eq!(row[2], Value::Float8(0.1 + 0.2));
    assert_eq!(row[3], Value::Unknown("\"a\"=>\"1\"".to_owned()));
    assert_eq!(row[4].to_text(&TimeZone::UTC), "{2024-01-15}");
}

/// Text columns stream in batches like any other, mixed with binary ones.
#[tokio::test]
async fn text_columns_stream_with_binary_ones() {
    const COUNT: i32 = 25_000;
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    let (_runtime, connection) = connect(&db).await;

    let sql = format!(
        "SELECT i AS n, point(i, -i) AS p, i::money AS m, i::text AS t \
         FROM generate_series(1, {COUNT}) i ORDER BY n"
    );
    let events = run(connection.user(), &sql).await;
    assert_eq!(
        outcome(&events),
        &Outcome::Completed,
        "{:?}",
        events.iter().find(|e| matches!(e, Event::Finished { .. }))
    );
    let batches = events
        .iter()
        .filter(|event| matches!(event, Event::Rows { .. }))
        .count();
    assert!(batches > 1, "{batches} batches");

    let expected: Vec<Vec<Value>> = psql_rows(&client, &sql)
        .await
        .into_iter()
        .map(|row| {
            let [Some(i), Some(point), Some(money), Some(text)] = row.as_slice() else {
                panic!("{row:?}");
            };
            vec![
                Value::Int4(i.parse().unwrap()),
                Value::Unknown(point.clone()),
                Value::Unknown(money.clone()),
                Value::Text(text.clone()),
            ]
        })
        .collect();
    assert_eq!(expected.len(), COUNT as usize);
    assert_eq!(rows_of(&events, 0), expected);
}
