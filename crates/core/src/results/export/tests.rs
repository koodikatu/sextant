use std::io::{self, Write};

use proptest::prelude::*;

use super::*;
use crate::value::{Array, ArrayDim, Bound, Inet, Numeric, Range};

/// One row with a value of every type, and one with the special values: `NULL`, the empty
/// string, the floats and numerics with no SQL number, and text with every character that
/// needs quoting.
fn sample() -> (Vec<&'static str>, Vec<Vec<Value>>) {
    let names = vec![
        "bool",
        "int2",
        "int4",
        "int8",
        "numeric",
        "float4",
        "float8",
        "text",
        "bytea",
        "date",
        "time",
        "timetz",
        "timestamp",
        "timestamptz",
        "interval",
        "uuid",
        "json",
        "jsonb",
        "int_array",
        "text_matrix",
        "enum",
        "range",
        "multirange",
        "inet",
        "cidr",
        "macaddr",
        "macaddr8",
        "point",
    ];
    let int_range = |lower, upper| Range::Bounded {
        lower: Bound::Inclusive(Box::new(Value::Int4(lower))),
        upper: Bound::Exclusive(Box::new(Value::Int4(upper))),
    };
    let every_type = vec![
        Value::Bool(true),
        Value::Int2(-32768),
        Value::Int4(42),
        Value::Int8(i64::MAX),
        Value::Numeric("12345678901234567890.000000001".parse().unwrap()),
        Value::Float4(1.5),
        Value::Float8(1e100),
        Value::Text("O'Brien, \"Bob\"\r\nline 2\ttab|pipe;semi\\back".into()),
        Value::Bytea(vec![0xde, 0xad, 0x00, 0xff]),
        Value::Date("2024-02-29".parse().unwrap()),
        Value::Time("12:34:56.789".parse().unwrap()),
        Value::TimeTz("12:00:00+05:30".parse().unwrap()),
        Value::Timestamp("2024-01-02 03:04:05.6".parse().unwrap()),
        Value::TimestampTz("2024-07-01 12:00:00+00".parse().unwrap()),
        Value::Interval("1 year 2 mons 3 days 04:05:06".parse().unwrap()),
        Value::Uuid("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11".parse().unwrap()),
        Value::Json("{\"a\": [1, 2], \"b\": null}".into()),
        Value::Jsonb("{\"k\": \"v's\"}".into()),
        Value::Array(Array::from_elements(vec![
            Value::Int4(1),
            Value::Null,
            Value::Int4(3),
        ])),
        Value::Array(
            Array::new(
                vec![
                    ArrayDim {
                        len: 2,
                        lower_bound: 1,
                    },
                    ArrayDim {
                        len: 2,
                        lower_bound: 1,
                    },
                ],
                vec![
                    Value::Text("a b".into()),
                    Value::Text("NULL".into()),
                    Value::Text("q\"x".into()),
                    Value::Null,
                ],
            )
            .unwrap(),
        ),
        Value::Enum("happy".into()),
        Value::Range(int_range(1, 10)),
        Value::Multirange(vec![int_range(1, 3), int_range(5, 7)]),
        Value::Inet(Inet::parse("192.168.0.1/24").unwrap()),
        Value::Cidr(Inet::parse("10.0.0.0/8").unwrap()),
        Value::MacAddr("08:00:2b:01:02:03".parse().unwrap()),
        Value::MacAddr8("08:00:2b:01:02:03:04:05".parse().unwrap()),
        Value::Unknown("(1,2)".into()),
    ];
    let special = vec![
        Value::Null,
        Value::Int2(0),
        Value::Null,
        Value::Int8(i64::MIN),
        Value::Numeric(Numeric::NAN),
        Value::Float4(f32::NAN),
        Value::Float8(-0.0),
        Value::Text(String::new()),
        Value::Bytea(Vec::new()),
        Value::Date("infinity".parse().unwrap()),
        Value::Null,
        Value::Null,
        Value::Timestamp("-infinity".parse().unwrap()),
        Value::TimestampTz("0044-03-15 12:00:00+00 BC".parse().unwrap()),
        Value::Interval("-1 days".parse().unwrap()),
        Value::Null,
        Value::Json("\"just a string\"".into()),
        Value::Jsonb("[]".into()),
        Value::Array(Array::from_elements(Vec::new())),
        Value::Array(
            Array::new(
                vec![ArrayDim {
                    len: 2,
                    lower_bound: 0,
                }],
                vec![
                    Value::Float8(f64::INFINITY),
                    Value::Float8(f64::NEG_INFINITY),
                ],
            )
            .unwrap(),
        ),
        Value::Null,
        Value::Range(Range::Empty),
        Value::Multirange(Vec::new()),
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Null,
        Value::Unknown(String::new()),
    ];
    (names, vec![every_type, special])
}

fn export(format: ExportFormat) -> String {
    let (names, rows) = sample();
    export_rows(format, &names, &rows)
}

fn export_rows(format: ExportFormat, names: &[&str], rows: &[Vec<Value>]) -> String {
    let zone = TimeZone::posix("<+02>-02").unwrap();
    let mut writer = ExportWriter::new(Vec::new(), format, names, None, zone).unwrap();
    for row in rows {
        writer.write_row(row).unwrap();
    }
    assert_eq!(writer.rows(), rows.len() as u64);
    String::from_utf8(writer.finish().unwrap()).unwrap()
}

/// The text with each line ending made visible, since CSV ends lines in CRLF.
fn crlf(text: &str) -> String {
    text.replace("\r\n", "␍\n")
}

#[test]
fn csv_writes_every_type_in_its_postgres_text_form() {
    let csv = export(ExportFormat::Csv(CsvOptions::default()));
    insta::assert_snapshot!(crlf(&csv));
    assert!(csv.ends_with("\r\n"));
}

#[test]
fn csv_keeps_null_apart_from_the_empty_string() {
    let names = ["a", "b"];
    let rows = [vec![Value::Null, Value::Text(String::new())]];
    let csv = export_rows(ExportFormat::Csv(CsvOptions::default()), &names, &rows);
    assert_eq!(csv, "a,b\r\n,\"\"\r\n");
}

#[test]
fn csv_quotes_fields_holding_the_delimiter_it_uses() {
    let names = ["semi;colon", "tab\tbed", "pi|pe", "com,ma"];
    let rows = [vec![
        Value::Text("x;y".into()),
        Value::Text("x\ty".into()),
        Value::Text("x|y".into()),
        Value::Text("x,y".into()),
    ]];
    let with = |delimiter, header| {
        export_rows(
            ExportFormat::Csv(CsvOptions { delimiter, header }),
            &names,
            &rows,
        )
    };
    assert_eq!(
        with(CsvDelimiter::Semicolon, true),
        "\"semi;colon\";tab\tbed;pi|pe;com,ma\r\n\"x;y\";x\ty;x|y;x,y\r\n"
    );
    assert_eq!(
        with(CsvDelimiter::Tab, false),
        "x;y\t\"x\ty\"\tx|y\tx,y\r\n",
        "no header line"
    );
    assert_eq!(with(CsvDelimiter::Pipe, false), "x;y|x\ty|\"x|y\"|x,y\r\n");
    assert_eq!(
        CsvDelimiter::ALL.map(CsvDelimiter::char),
        [',', ';', '\t', '|']
    );
}

#[test]
fn json_arrays_keep_json_types_and_nest_arrays() {
    insta::assert_snapshot!(export(ExportFormat::Json(JsonStyle::Array)));
}

#[test]
fn json_lines_write_one_object_per_line() {
    let lines = export(ExportFormat::Json(JsonStyle::Lines));
    insta::assert_snapshot!(lines);
    let (names, _) = sample();
    for line in lines.lines() {
        let object: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(line).unwrap();
        assert_eq!(object.len(), names.len());
    }
}

#[test]
fn json_output_parses_with_the_values_it_should_have() {
    let json = export(ExportFormat::Json(JsonStyle::Array));
    let rows: Vec<serde_json::Map<String, serde_json::Value>> =
        serde_json::from_str(&json).unwrap();
    let first = &rows[0];
    assert_eq!(first["int8"], serde_json::json!(i64::MAX));
    assert_eq!(first["bool"], serde_json::json!(true));
    assert_eq!(first["float8"], serde_json::json!(1e100));
    assert_eq!(first["json"], serde_json::json!({"a": [1, 2], "b": null}));
    assert_eq!(first["int_array"], serde_json::json!([1, null, 3]));
    assert_eq!(
        first["text_matrix"],
        serde_json::json!([["a b", "NULL"], ["q\"x", null]])
    );
    assert_eq!(first["bytea"], serde_json::json!("\\xdead00ff"));
    assert_eq!(
        first["timestamptz"],
        serde_json::json!("2024-07-01 14:00:00+02")
    );
    let second = &rows[1];
    assert_eq!(second["bool"], serde_json::Value::Null);
    assert_eq!(second["numeric"], serde_json::json!("NaN"));
    assert_eq!(second["float4"], serde_json::json!("NaN"));
    assert_eq!(second["text"], serde_json::json!(""));
    assert_eq!(
        second["text_matrix"],
        serde_json::json!(["Infinity", "-Infinity"])
    );
    assert_eq!(second["int_array"], serde_json::json!([]));
}

#[test]
fn json_keys_stay_unique_when_column_names_repeat() {
    let names = ["id", "id", "id_2", "id"];
    let rows = [vec![
        Value::Int4(1),
        Value::Int4(2),
        Value::Int4(3),
        Value::Int4(4),
    ]];
    let lines = export_rows(ExportFormat::Json(JsonStyle::Lines), &names, &rows);
    assert_eq!(
        lines,
        "{\"id\": 1, \"id_3\": 2, \"id_2\": 3, \"id_4\": 4}\n"
    );
}

#[test]
fn an_empty_result_is_a_valid_file_in_every_format() {
    let names = ["a"];
    let none: [Vec<Value>; 0] = [];
    assert_eq!(
        export_rows(ExportFormat::Json(JsonStyle::Array), &names, &none),
        "[]\n"
    );
    assert_eq!(
        export_rows(ExportFormat::Json(JsonStyle::Lines), &names, &none),
        ""
    );
    assert_eq!(
        export_rows(ExportFormat::Csv(CsvOptions::default()), &names, &none),
        "a\r\n"
    );
    let insert = ExportFormat::Insert(InsertOptions {
        table: "t".into(),
        batch_rows: 10,
    });
    assert_eq!(export_rows(insert, &names, &none), "");
}

#[test]
fn insert_statements_quote_each_value_for_its_type() {
    insta::assert_snapshot!(export(ExportFormat::Insert(InsertOptions {
        table: "public.\"All Types\"".into(),
        batch_rows: 100,
    })));
}

#[test]
fn insert_statements_hold_at_most_the_batch_size() {
    let names = ["id", "Name"];
    let rows: Vec<Vec<Value>> = (1..=5)
        .map(|id| vec![Value::Int4(id), Value::Text(format!("n{id}"))])
        .collect();
    let batched = |batch_rows| {
        export_rows(
            ExportFormat::Insert(InsertOptions {
                table: "t".into(),
                batch_rows,
            }),
            &names,
            &rows,
        )
    };
    insta::assert_snapshot!(batched(2), @r#"
    INSERT INTO t ("id", "Name") VALUES
    (1, 'n1'),
    (2, 'n2');
    INSERT INTO t ("id", "Name") VALUES
    (3, 'n3'),
    (4, 'n4');
    INSERT INTO t ("id", "Name") VALUES
    (5, 'n5');
    "#);
    insta::assert_snapshot!(batched(1), @r#"
    INSERT INTO t ("id", "Name") VALUES (1, 'n1');
    INSERT INTO t ("id", "Name") VALUES (2, 'n2');
    INSERT INTO t ("id", "Name") VALUES (3, 'n3');
    INSERT INTO t ("id", "Name") VALUES (4, 'n4');
    INSERT INTO t ("id", "Name") VALUES (5, 'n5');
    "#);
    assert_eq!(batched(0), batched(1), "a batch holds at least one row");
    assert_eq!(batched(5).matches("INSERT").count(), 1);
}

#[test]
fn insert_statements_list_columns_as_given() {
    let format = ExportFormat::Insert(InsertOptions {
        table: "t".into(),
        batch_rows: 1,
    });
    let columns = ["id".to_owned(), "\"Name\"".to_owned()];
    let mut writer = ExportWriter::new(
        Vec::new(),
        format,
        &["id", "Name"],
        Some(&columns),
        TimeZone::UTC,
    )
    .unwrap();
    writer
        .write_row(&[Value::Int4(1), Value::Text("x".into())])
        .unwrap();
    let sql = String::from_utf8(writer.finish().unwrap()).unwrap();
    assert_eq!(sql, "INSERT INTO t (id, \"Name\") VALUES (1, 'x');\n");
}

#[test]
fn formats_have_their_file_extensions() {
    let insert = ExportFormat::Insert(InsertOptions {
        table: "t".into(),
        batch_rows: InsertOptions::DEFAULT_BATCH_ROWS,
    });
    let extensions = [
        ExportFormat::Csv(CsvOptions::default()),
        ExportFormat::Json(JsonStyle::Array),
        ExportFormat::Json(JsonStyle::Lines),
        insert,
    ]
    .map(|format| format.extension());
    assert_eq!(extensions, ["csv", "json", "jsonl", "sql"]);
    assert_eq!(JsonStyle::default(), JsonStyle::Array);
    assert_eq!(CsvDelimiter::default(), CsvDelimiter::Comma);
}

/// A writer that fails after `left` bytes.
struct Failing {
    left: usize,
}

impl Write for Failing {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Err(io::Error::other("disk full"));
        }
        let n = buf.len().min(self.left);
        self.left -= n;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn write_errors_are_reported() {
    let csv = ExportFormat::Csv(CsvOptions::default());
    let header = ExportWriter::new(
        Failing { left: 0 },
        csv.clone(),
        &["a"],
        None,
        TimeZone::UTC,
    );
    assert!(header.is_err(), "the header line can't be written");

    let mut writer =
        ExportWriter::new(Failing { left: 3 }, csv, &["a"], None, TimeZone::UTC).unwrap();
    let error = writer.write_row(&[Value::Int4(1)]).unwrap_err();
    assert_eq!(error.to_string(), "disk full");

    let json = ExportFormat::Json(JsonStyle::Array);
    let writer = ExportWriter::new(Failing { left: 1 }, json, &["a"], None, TimeZone::UTC).unwrap();
    assert!(
        writer.finish().is_err(),
        "the closing bracket can't be written"
    );
}

/// Counts what is written and drops it.
#[derive(Default)]
struct Counting {
    bytes: u64,
}

impl Write for Counting {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.bytes += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn ten_million_rows_are_written_in_the_memory_of_one() {
    let names = ["id", "label"];
    let format = ExportFormat::Csv(CsvOptions::default());
    let mut writer =
        ExportWriter::new(Counting::default(), format, &names, None, TimeZone::UTC).unwrap();
    let mut row = vec![Value::Int8(0), Value::Text("row".into())];
    let mut largest_line = 0;
    for id in 0..10_000_000_i64 {
        row[0] = Value::Int8(id);
        writer.write_row(&row).unwrap();
        largest_line = largest_line.max(writer.line.capacity());
    }
    assert_eq!(writer.rows(), 10_000_000);
    // Each row is written as soon as it is formatted: the writer keeps no more than the
    // longest line, however many rows go through it.
    assert!(largest_line <= 64, "{largest_line}");
    let counted = writer.finish().unwrap();
    assert!(counted.bytes > 100_000_000);
}

/// Text with the characters that need quoting in CSV, and others.
fn text() -> impl Strategy<Value = String> {
    proptest::collection::vec(
        prop_oneof![
            Just(','),
            Just(';'),
            Just('\t'),
            Just('|'),
            Just('"'),
            Just('\n'),
            Just('\r'),
            Just(' '),
            Just('é'),
            proptest::char::range('a', 'z'),
        ],
        0..12,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

proptest! {
    #[test]
    fn csv_round_trips_through_a_csv_parser(
        rows in proptest::collection::vec(
            proptest::collection::vec(proptest::option::of(text()), 3),
            0..8,
        ),
        delimiter in proptest::sample::select(CsvDelimiter::ALL.to_vec()),
        header in any::<bool>(),
    ) {
        let names = ["a,b", "c\"d", "e"];
        let values: Vec<Vec<Value>> = rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|cell| cell.clone().map_or(Value::Null, Value::Text))
                    .collect()
            })
            .collect();
        let csv = export_rows(
            ExportFormat::Csv(CsvOptions { delimiter, header }),
            &names,
            &values,
        );
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(delimiter.char() as u8)
            .has_headers(header)
            .flexible(false)
            .from_reader(csv.as_bytes());
        if header {
            let read = reader.headers().unwrap().clone();
            prop_assert_eq!(read.iter().collect::<Vec<_>>(), names.to_vec());
        }
        let parsed: Vec<Vec<String>> = reader
            .records()
            .map(|record| record.unwrap().iter().map(str::to_owned).collect())
            .collect();
        // The parser reads NULL, an empty field, as the empty string; the test above keeps
        // them apart.
        let expected: Vec<Vec<String>> = rows
            .iter()
            .map(|row| row.iter().map(|cell| cell.clone().unwrap_or_default()).collect())
            .collect();
        prop_assert_eq!(parsed, expected);
    }

    #[test]
    fn json_lines_round_trip_through_a_json_parser(
        rows in proptest::collection::vec((text(), any::<i64>(), any::<bool>()), 0..8),
    ) {
        let values: Vec<Vec<Value>> = rows
            .iter()
            .map(|(text, number, flag)| {
                vec![Value::Text(text.clone()), Value::Int8(*number), Value::Bool(*flag)]
            })
            .collect();
        let lines = export_rows(ExportFormat::Json(JsonStyle::Lines), &["t", "n", "b"], &values);
        let parsed: Vec<serde_json::Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let expected: Vec<serde_json::Value> = rows
            .iter()
            .map(|(text, number, flag)| serde_json::json!({"t": text, "n": number, "b": flag}))
            .collect();
        prop_assert_eq!(parsed, expected);
    }
}
