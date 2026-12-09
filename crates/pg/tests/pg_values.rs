//! Value decoding against a real server, on every supported major version: every supported
//! type is selected in both wire formats, compared with the server's own text form, and sent
//! back to the server, which must read it as the same value.

// The checks below live in helper functions shared by the tests, which clippy doesn't count as
// test code; failing loudly with the SQL that failed is what they are for.
#![allow(clippy::unwrap_used, clippy::panic)]

use futures_util::TryStreamExt;
use sextant_core::value::{TimeZone, TimestampTz, Value};
use sextant_pg::test_support::TestDatabase;
use sextant_pg::{Decoder, Format, RowDecoder, Runtime, resolve_time_zone};
use tokio_postgres::types::ToSql;
use tokio_postgres::{Client, SimpleQueryMessage};

/// No query parameters.
fn no_params() -> std::iter::Empty<&'static (dyn ToSql + Sync)> {
    std::iter::empty()
}

/// `text` as an SQL string literal.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The server's major version.
async fn server_major(client: &Client) -> i32 {
    let row = client
        .query_one("SELECT current_setting('server_version_num')::int", &[])
        .await
        .unwrap();
    row.get::<_, i32>(0) / 10_000
}

/// The time zone the session shows timestamps in.
async fn session_zone(client: &Client) -> TimeZone {
    let name: String = client
        .query_one("SELECT current_setting('TimeZone')", &[])
        .await
        .unwrap()
        .get(0);
    resolve_time_zone(&name).unwrap_or_else(|| panic!("cannot resolve time zone {name}"))
}

/// The first value of the first row of `sql`, run with the simple query protocol (text format).
async fn text_value(client: &Client, sql: &str) -> Option<String> {
    client
        .simple_query(sql)
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"))
        .into_iter()
        .find_map(|message| match message {
            SimpleQueryMessage::Row(row) => Some(row.get(0).map(str::to_owned)),
            _ => None,
        })
        .flatten()
}

/// Selects `literal` as `ty` and checks that:
///
/// - the binary format decodes to a known value whose text form is exactly the server's (its
///   output function, as the text format and `psql` show it);
/// - the text format decodes to the same value;
/// - the server reads that text form back as the same value.
async fn check(client: &Client, zone: &TimeZone, ty: &str, literal: &str) -> Value {
    let sql = format!("SELECT {}::{ty}", quote(literal));
    let row = client
        .query_one(&sql, &[])
        .await
        .unwrap_or_else(|err| panic!("{sql}: {err}"));
    let value = RowDecoder::new(row.columns()).decode(&row).remove(0);
    assert!(
        !matches!(value, Value::Unknown(_)),
        "{ty} {literal}: not decoded: {value:?}"
    );
    let server_text = text_value(client, &sql)
        .await
        .unwrap_or_else(|| panic!("{sql}: NULL"));
    assert_eq!(value.to_text(zone), server_text, "{ty} {literal}");

    let decoder = Decoder::new(row.columns()[0].type_());
    assert_eq!(decoder.format(), Format::Binary, "{ty}");
    let from_text = decoder.decode_text(Some(&server_text));
    // Debug output compares floats by their exact value, NaN included.
    assert_eq!(
        format!("{from_text:?}"),
        format!("{value:?}"),
        "{ty} {literal}: text format"
    );

    let echo = format!("SELECT {}::{ty}", quote(&value.to_text(zone)));
    assert_eq!(
        text_value(client, &echo).await.as_deref(),
        Some(server_text.as_str()),
        "{ty} {literal}: round trip"
    );
    value
}

async fn check_all(client: &Client, cases: &[(&str, &[&str])]) {
    let zone = session_zone(client).await;
    for (ty, literals) in cases {
        for literal in *literals {
            check(client, &zone, ty, literal).await;
        }
    }
}

#[tokio::test]
async fn numbers_and_booleans_round_trip() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    check_all(
        &client,
        &[
            ("boolean", &["true", "false"]),
            ("smallint", &["-32768", "0", "32767"]),
            ("integer", &["-2147483648", "7", "2147483647"]),
            ("bigint", &["-9223372036854775808", "9223372036854775807"]),
            (
                "numeric",
                &[
                    "0",
                    "-0.00",
                    "1.50",
                    "0.0001",
                    "0.000000001",
                    "9999.9999",
                    "10000",
                    "-12345.6789",
                    "1e-20",
                    "1e20",
                    "123456789012345678901234567890.123456789012345678901234567890",
                    "NaN",
                    "Infinity",
                    "-Infinity",
                ],
            ),
            (
                "real",
                &[
                    "0",
                    "-0",
                    "1.1",
                    "123456",
                    "1234567",
                    "0.0001",
                    "0.00001",
                    "3.4028235e+38",
                    "1e-45",
                    "-309857.125",
                    "NaN",
                    "Infinity",
                    "-Infinity",
                ],
            ),
            (
                "double precision",
                &[
                    "0",
                    "-0",
                    "0.1",
                    "123456789012345",
                    "1e15",
                    "1e100",
                    "1.7976931348623157e+308",
                    "5e-324",
                    "9007199254740993",
                    "3.141592653589793",
                    "NaN",
                    "-Infinity",
                ],
            ),
        ],
    )
    .await;
}

#[tokio::test]
async fn generated_numbers_match_the_servers_text() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    // A fixed seed keeps the values the same on every run.
    client
        .batch_execute(
            "SELECT setseed(0.42); \
             CREATE TABLE numbers AS \
             SELECT i, x, x::real AS r, \
                    round(((random() - 0.5) * 10 ^ (random() * 30))::numeric, \
                          (random() * 20)::int) AS n \
             FROM (SELECT i, (random() - 0.5) * 10 ^ (random() * 40 - 20) AS x \
                   FROM generate_series(1, 20000) i) t;",
        )
        .await
        .unwrap();
    let sql = "SELECT x, r, n FROM numbers ORDER BY i";
    let rows = client.query(sql, &[]).await.unwrap();
    let texts: Vec<_> = client
        .simple_query(sql)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|message| match message {
            SimpleQueryMessage::Row(row) => Some(
                (0..3)
                    .map(|i| row.get(i).map(str::to_owned))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .collect();
    assert_eq!(rows.len(), 20000);
    assert_eq!(texts.len(), 20000);
    let decoder = RowDecoder::new(rows[0].columns());
    // Known types are requested, and arrive, in binary.
    assert_eq!(decoder.formats(), [Format::Binary; 3]);
    for (row, text) in rows.iter().zip(&texts) {
        let values: Vec<_> = decoder
            .decode(row)
            .iter()
            .map(|value| Some(value.to_text(&TimeZone::UTC)))
            .collect();
        assert_eq!(&values, text);
    }
}

#[tokio::test]
async fn text_and_bytea_round_trip() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    check_all(
        &client,
        &[
            (
                "text",
                &[
                    "",
                    "hello",
                    "é ü 漢字 😀",
                    "line\nbreak\ttab",
                    "NULL",
                    "\"quoted\"",
                    "back\\slash",
                    "{1,2}",
                ],
            ),
            ("varchar(10)", &["abc"]),
            ("char(5)", &["ab"]),
            ("name", &["pg_class"]),
            ("bytea", &["\\x", "\\xdeadbeef", "\\x00ff"]),
        ],
    )
    .await;
    // A large value is complete when decoded, and cut only for display.
    let big = "x".repeat(1_000_000);
    let value = check(&client, &TimeZone::UTC, "text", &big).await;
    assert_eq!(value, Value::Text(big));
}

#[tokio::test]
async fn dates_and_times_round_trip() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    let mut intervals = vec![
        "0",
        "1 year 2 months 3 days 04:05:06.789",
        "-1 year -2 mons +3 days -04:05:06",
        "1 day -01:00:00",
        "1 mon -1 day",
        "100 hours",
        "-0.000001 seconds",
        "178000000 years",
    ];
    if server_major(&client).await >= 17 {
        intervals.extend(["infinity", "-infinity"]);
    }
    check_all(
        &client,
        &[
            (
                "date",
                &[
                    "2000-01-01",
                    "1999-12-31",
                    "2024-02-29",
                    "0001-01-01",
                    "0001-12-31 BC",
                    "4713-11-24 BC",
                    "5874897-12-31",
                    "infinity",
                    "-infinity",
                ],
            ),
            (
                "time",
                &["00:00:00", "12:34:56.789", "23:59:59.999999", "24:00:00"],
            ),
            (
                "time with time zone",
                &[
                    "00:00:00+00",
                    "12:34:56.5+05:30",
                    "23:59:59-03:30",
                    "12:00:00-15:59",
                ],
            ),
            (
                "timestamp",
                &[
                    "2000-01-01 00:00:00",
                    "1999-12-31 23:59:59.999999",
                    "2024-02-29 12:34:56.123456",
                    "0044-03-15 12:00:00 BC",
                    "4713-11-24 00:00:00 BC",
                    "294276-12-31 23:59:59.999999",
                    "infinity",
                    "-infinity",
                ],
            ),
            ("interval", &intervals),
        ],
    )
    .await;
}

#[tokio::test]
async fn timestamps_with_time_zones_show_in_the_session_time_zone() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    let instants = [
        "2000-01-01 00:00:00+00",
        "2024-01-15 12:00:00.5+00",
        "2024-07-15 12:00:00+00",
        "1970-01-01 00:00:00+00",
        "1800-06-01 00:00:00+00",
        "2100-07-01 00:00:00+00",
        "0044-03-15 12:00:00+00 BC",
        "infinity",
        "-infinity",
    ];
    let zones = [
        "SET TIME ZONE 'UTC'",
        "SET TIME ZONE 'America/St_Johns'",
        "SET TIME ZONE 'Asia/Kathmandu'",
        "SET TIME ZONE 'Europe/Helsinki'",
        "SET TIME ZONE 'Australia/Lord_Howe'",
        "SET TIME ZONE INTERVAL '+05:30' HOUR TO MINUTE",
        "SET TIME ZONE -7",
    ];
    for zone in zones {
        client.batch_execute(zone).await.unwrap();
        let session = session_zone(&client).await;
        for instant in instants {
            check(&client, &session, "timestamp with time zone", instant).await;
        }
    }
}

#[tokio::test]
async fn json_uuid_and_network_types_round_trip() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    check_all(
        &client,
        &[
            (
                "json",
                &[
                    "{\"b\": 1, \"a\": [1, 2.50, null]}",
                    "\"x\"",
                    "null",
                    " [1,  2] ",
                ],
            ),
            (
                "jsonb",
                &["{\"b\": 1, \"a\": [1, 2.50, null]}", "\"é\"", "null", "[]"],
            ),
            (
                "uuid",
                &[
                    "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
                    "00000000-0000-0000-0000-000000000000",
                ],
            ),
            (
                "inet",
                &[
                    "192.168.0.1",
                    "192.168.0.1/24",
                    "10.0.0.0/8",
                    "::1",
                    "::",
                    "2001:db8::1/64",
                    "::ffff:1.2.3.4",
                    "::1.2.3.4",
                    "fe80::",
                    "1:0:0:2:0:0:0:3",
                    "1:0:2:3:4:5:6:7",
                ],
            ),
            (
                "cidr",
                &[
                    "10.0.0.0/8",
                    "192.168.1.0/24",
                    "10.1.2.3/32",
                    "2001:db8::/32",
                    "::/0",
                ],
            ),
            ("macaddr", &["08:00:2b:01:02:03"]),
            ("macaddr8", &["08:00:2b:01:02:03:04:05"]),
        ],
    )
    .await;
}

#[tokio::test]
async fn arrays_round_trip() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    check_all(
        &client,
        &[
            (
                "integer[]",
                &[
                    "{}",
                    "{1,2,3}",
                    "{NULL}",
                    "{{1,2},{3,4}}",
                    "{{{1}},{{2}}}",
                    "[0:2]={1,NULL,3}",
                    "[-1:0][5:6]={{1,2},{3,4}}",
                ],
            ),
            (
                "text[]",
                &[r#"{"a b","NULL","",NULL,"x\"y","back\\slash","{}",plain}"#],
            ),
            ("numeric[]", &["{1.50,NaN,-0.001}"]),
            ("double precision[]", &["{NaN,Infinity,1.5,-0}"]),
            ("boolean[]", &["{t,f,NULL}"]),
            ("bytea[]", &["{\"\\\\x01\",\"\\\\x\"}"]),
            ("date[]", &["{2024-01-01,infinity,\"0001-01-01 BC\"}"]),
            (
                "timestamp with time zone[]",
                &["{\"2024-01-01 00:00:00+00\",-infinity}"],
            ),
            ("interval[]", &["{\"1 day\",\"-01:00:00\"}"]),
            ("jsonb[]", &["{\"{\\\"a\\\": 1}\",\"[]\"}"]),
            ("uuid[]", &["{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}"]),
            ("inet[]", &["{10.0.0.1,::1/64}"]),
            ("int4range[]", &["{\"[1,5)\",empty}"]),
        ],
    )
    .await;
}

#[tokio::test]
async fn ranges_and_multiranges_round_trip() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    check_all(
        &client,
        &[
            ("int4range", &["[1,10)", "empty", "(,5)", "[1,)", "(,)"]),
            ("int8range", &["[1,10]"]),
            ("numrange", &["[1.5,2.50]", "(,0)"]),
            ("daterange", &["[2024-01-01,2024-02-01)", "(2024-01-01,)"]),
            ("tsrange", &["[2024-01-01 00:00:00,2024-01-01 12:00:00)"]),
            ("tstzrange", &["[2024-01-01 00:00:00+00,infinity)"]),
            ("int4multirange", &["{}", "{[1,3),[5,7)}"]),
            ("nummultirange", &["{[1,2],(3,)}"]),
            ("datemultirange", &["{[2024-01-01,2024-01-05)}"]),
            ("tstzmultirange", &["{[2024-01-01 00:00:00+00,)}"]),
        ],
    )
    .await;
}

#[tokio::test]
async fn enums_domains_and_custom_ranges_round_trip() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    client
        .batch_execute(
            "CREATE TYPE mood AS ENUM ('sad', 'ok', 'with space'); \
             CREATE DOMAIN positive AS integer CHECK (VALUE > 0); \
             CREATE DOMAIN label AS text; \
             CREATE DOMAIN moment AS timestamp with time zone; \
             CREATE TYPE floatrange AS RANGE (subtype = double precision);",
        )
        .await
        .unwrap();
    check_all(
        &client,
        &[
            ("mood", &["sad", "with space"]),
            ("mood[]", &["{sad,\"with space\",NULL}"]),
            ("positive", &["42"]),
            ("positive[]", &["{1,2}"]),
            ("label", &["a label"]),
            ("moment", &["2024-01-01 00:00:00+00"]),
            ("floatrange", &["[1.5,2.5)", "empty"]),
        ],
    )
    .await;
    let zone = session_zone(&client).await;
    assert_eq!(
        check(&client, &zone, "positive", "42").await,
        Value::Int4(42)
    );
    assert_eq!(
        check(&client, &zone, "mood", "ok").await,
        Value::Enum("ok".into())
    );
}

/// Types Sextant doesn't decode are requested in text format and show the server's text form.
#[tokio::test]
async fn unknown_and_extension_types_show_their_text_form() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    client
        .batch_execute(
            "CREATE EXTENSION hstore; \
             CREATE EXTENSION citext; \
             CREATE TYPE pair AS (a integer, b text); \
             CREATE TYPE floatrange AS RANGE (subtype = double precision);",
        )
        .await
        .unwrap();
    let cases = [
        ("hstore", "a=>1, b=>\"x y\""),
        ("citext", "MiXeD"),
        ("pair", "(1,\"a b\")"),
        ("point", "(1,2)"),
        ("box", "(1,1),(0,0)"),
        ("box[]", "{(1,1),(0,0);(2,2),(1,1)}"),
        ("polygon", "((0,0),(1,1),(1,0))"),
        ("tsvector", "a fat cat"),
        ("money", "12.34"),
        ("bit(3)", "101"),
        ("xml", "<a>b</a>"),
        ("pg_lsn", "16/B374D848"),
        ("oid", "1259"),
        ("regclass", "pg_class"),
        ("int2vector", "1 2"),
        ("floatmultirange", "{[1,2)}"),
        ("hstore[]", "{\"a=>1\"}"),
    ];
    for (ty, literal) in cases {
        let sql = format!("SELECT {}::{ty}, NULL::{ty}", quote(literal));
        let server_text = text_value(&client, &sql).await.unwrap();

        let statement = client
            .prepare(&sql)
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"));
        let decoder = RowDecoder::new(statement.columns());
        assert_eq!(decoder.formats(), [Format::Text; 2], "{ty}");
        assert_eq!(
            decoder.columns()[0].decode_text(Some(&server_text)),
            Value::Unknown(server_text.clone()),
            "{ty}"
        );
        let rows: Vec<_> = client
            .query_raw_with_result_formats(&statement, no_params(), decoder.result_formats())
            .await
            .unwrap_or_else(|err| panic!("{sql}: {err}"))
            .try_collect()
            .await
            .unwrap();
        assert_eq!(
            decoder.decode(&rows[0]),
            [Value::Unknown(server_text), Value::Null],
            "{ty}"
        );
    }
}

#[tokio::test]
async fn nulls_of_every_type_decode_as_null() {
    let db = TestDatabase::create().await.unwrap();
    let client = db.connect().await.unwrap();
    let row = client
        .query_one(
            "SELECT NULL::int, NULL::numeric, NULL::text, NULL::timestamptz, NULL::jsonb, \
                    NULL::int[], NULL::int4range, NULL::uuid, NULL::inet",
            &[],
        )
        .await
        .unwrap();
    let values = RowDecoder::new(row.columns()).decode(&row);
    assert_eq!(values.len(), 9);
    assert!(values.iter().all(Value::is_null), "{values:?}");
}

#[tokio::test]
async fn sessions_follow_their_time_zone_setting() {
    let db = TestDatabase::create().await.unwrap();
    let runtime = Runtime::new().unwrap();
    let connection = runtime.connect(db.connect_params()).await.unwrap();
    let session = connection.user();
    let instant: TimestampTz = "2024-01-15 12:00:00+00".parse().unwrap();
    let server_text = |sql: &'static str| async move {
        let rows = session.query_text(sql).await.unwrap();
        rows[0][0].clone().unwrap()
    };

    let initial = server_text("SHOW TimeZone").await;
    assert_eq!(session.time_zone_name(), initial);

    for (set, name, offset) in [
        ("SET TIME ZONE 'Asia/Kathmandu'", "Asia/Kathmandu", 20_700),
        (
            "SET TIME ZONE INTERVAL '+05:30' HOUR TO MINUTE",
            "<+05:30>-05:30",
            19_800,
        ),
        (
            "SET TIME ZONE 'America/St_Johns'",
            "America/St_Johns",
            -12_600,
        ),
    ] {
        session.query_text(set).await.unwrap();
        // Visible as soon as the statement has finished.
        assert_eq!(session.time_zone_name(), name);
        let zone = session.time_zone();
        assert_eq!(instant.offset_in(&zone), offset, "{name}");
        assert_eq!(
            instant.to_text(&zone),
            server_text("SELECT '2024-01-15 12:00:00+00'::timestamptz::text").await,
            "{name}"
        );
    }
    // The metadata session has its own settings.
    assert_eq!(connection.metadata().time_zone_name(), initial);
}
