//! Copying rows as text: tab-separated, CSV, JSON or SQL values.

use std::borrow::Cow;
use std::fmt;

use crate::value::{TimeZone, Value};

use super::json;

/// The text formats rows are copied in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CopyFormat {
    /// Tab-separated values without a header: what spreadsheets paste into cells. One value
    /// alone is copied as its plain text form.
    Tsv,
    /// Tab-separated values with the column names as the first line.
    TsvWithHeader,
    /// Comma-separated values (RFC 4180, lines ending in `\n`) with a header line.
    Csv,
    /// A JSON array with an object per row, keyed by column name.
    Json,
    /// SQL value lists, one `(...)` per row separated by commas, for pasting into `VALUES` or
    /// `IN`. One value alone is copied as one literal.
    SqlValues,
}

/// The rows in `format`. `names` are the column names; each row gives its values in the same
/// order. Values are written in full, in their PostgreSQL text form, with timestamps with time
/// zone shown in `time_zone`.
///
/// In TSV and CSV, `NULL` is an empty field and an empty string is `""`, as `COPY ... CSV`
/// writes them, so the two stay apart. In JSON, numbers, booleans and `json` values keep their
/// JSON types, arrays become JSON arrays, and everything else is a string; a column name that
/// comes again gets a number (`id_2`), so no value is lost.
pub fn copy_text<'a, R, V>(
    format: CopyFormat,
    names: &[&str],
    rows: R,
    time_zone: &TimeZone,
) -> String
where
    R: IntoIterator<Item = V>,
    V: IntoIterator<Item = &'a Value>,
{
    let mut out = String::new();
    // Writing to a String can't fail.
    let _ = write_rows(&mut out, format, names, rows, time_zone);
    out
}

fn write_rows<'a, R, V>(
    out: &mut String,
    format: CopyFormat,
    names: &[&str],
    rows: R,
    time_zone: &TimeZone,
) -> fmt::Result
where
    R: IntoIterator<Item = V>,
    V: IntoIterator<Item = &'a Value>,
{
    let mut rows = rows.into_iter().peekable();
    match format {
        CopyFormat::Tsv | CopyFormat::TsvWithHeader | CopyFormat::Csv => {
            let separator = if format == CopyFormat::Csv { ',' } else { '\t' };
            let single = format == CopyFormat::Tsv && names.len() == 1;
            let mut first_line = true;
            if format != CopyFormat::Tsv {
                write_delimited(
                    out,
                    names.iter().map(|name| Field::Text(Cow::Borrowed(name))),
                    separator,
                )?;
                first_line = false;
            }
            while let Some(row) = rows.next() {
                if single && first_line && rows.peek().is_none() {
                    // One value alone: its plain text, nothing quoted.
                    for value in row {
                        if !value.is_null() {
                            value.write_text(out, time_zone)?;
                        }
                    }
                    return Ok(());
                }
                if !first_line {
                    out.push('\n');
                }
                first_line = false;
                let fields = row.into_iter().map(|value| match value {
                    Value::Null => Field::Null,
                    value => Field::Text(Cow::Owned(value.to_text(time_zone))),
                });
                write_delimited(out, fields, separator)?;
            }
            Ok(())
        }
        CopyFormat::Json => {
            let keys = json::unique_keys(names);
            out.push('[');
            let mut first = true;
            for row in rows {
                out.push_str(if first { "\n  " } else { ",\n  " });
                first = false;
                write_json_object(out, &keys, row, time_zone)?;
            }
            out.push_str(if first { "]" } else { "\n]" });
            Ok(())
        }
        CopyFormat::SqlValues => {
            let single = names.len() == 1;
            let mut first = true;
            while let Some(row) = rows.next() {
                if single && first && rows.peek().is_none() {
                    for value in row {
                        write_sql_literal(out, value, time_zone)?;
                    }
                    return Ok(());
                }
                if !first {
                    out.push_str(",\n");
                }
                first = false;
                out.push('(');
                for (i, value) in row.into_iter().enumerate() {
                    if i != 0 {
                        out.push_str(", ");
                    }
                    write_sql_literal(out, value, time_zone)?;
                }
                out.push(')');
            }
            Ok(())
        }
    }
}

/// One field of a delimited line.
pub(super) enum Field<'a> {
    Null,
    Text(Cow<'a, str>),
}

pub(super) fn write_delimited<'a>(
    out: &mut String,
    fields: impl Iterator<Item = Field<'a>>,
    separator: char,
) -> fmt::Result {
    for (i, field) in fields.enumerate() {
        if i != 0 {
            out.push(separator);
        }
        match field {
            Field::Null => {}
            Field::Text(text) => write_field(out, &text, separator),
        }
    }
    Ok(())
}

/// A delimited field, quoted when it is empty or holds the separator, a quote or a line break.
pub(super) fn write_field(out: &mut String, text: &str, separator: char) {
    let quote = text.is_empty()
        || text
            .chars()
            .any(|c| c == separator || c == '"' || c == '\n' || c == '\r');
    if quote {
        out.push('"');
        for c in text.chars() {
            if c == '"' {
                out.push('"');
            }
            out.push(c);
        }
        out.push('"');
    } else {
        out.push_str(text);
    }
}

/// A row as a JSON object, keyed by `keys`, all on one line.
pub(super) fn write_json_object<'a, W: fmt::Write>(
    out: &mut W,
    keys: &[Cow<'_, str>],
    row: impl IntoIterator<Item = &'a Value>,
    time_zone: &TimeZone,
) -> fmt::Result {
    out.write_char('{')?;
    for (i, value) in row.into_iter().enumerate() {
        if i != 0 {
            out.write_str(", ")?;
        }
        json::write_string(out, keys.get(i).map_or("", |key| key.as_ref()))?;
        out.write_str(": ")?;
        json::write_value(out, value, time_zone)?;
    }
    out.write_char('}')
}

/// A value as an SQL literal: numbers and booleans bare, everything else quoted with `'`
/// doubled, `NULL` as `NULL`. The floats and numerics SQL has no number for are quoted: `NaN`,
/// the infinities, and a float's negative zero, which a bare `-0` would turn into zero.
///
/// The quoted text is the value's text form, which PostgreSQL reads back as the same value in
/// a column of the value's type. Strings are standard (`standard_conforming_strings` on, the
/// default since PostgreSQL 9.1), so backslashes stay as they are.
pub(super) fn write_sql_literal(
    out: &mut String,
    value: &Value,
    time_zone: &TimeZone,
) -> fmt::Result {
    let bare_float =
        |number: f64| number.is_finite() && !(number == 0.0 && number.is_sign_negative());
    match value {
        Value::Null => out.push_str("NULL"),
        Value::Bool(value) => out.push_str(if *value { "TRUE" } else { "FALSE" }),
        Value::Int2(_) | Value::Int4(_) | Value::Int8(_) => value.write_text(out, time_zone)?,
        Value::Numeric(number) if number.is_finite() => out.push_str(number.as_str()),
        Value::Float4(number) if bare_float(f64::from(*number)) => {
            value.write_text(out, time_zone)?
        }
        Value::Float8(number) if bare_float(*number) => value.write_text(out, time_zone)?,
        other => {
            out.push('\'');
            for c in other.to_text(time_zone).chars() {
                if c == '\'' {
                    out.push('\'');
                }
                out.push(c);
            }
            out.push('\'');
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{Array, Numeric};

    fn sample() -> (Vec<&'static str>, Vec<Vec<Value>>) {
        let names = vec!["id", "name", "note", "price", "data", "at"];
        let rows = vec![
            vec![
                Value::Int4(1),
                Value::Text("O'Brien".into()),
                Value::Null,
                Value::Numeric("12.50".parse().unwrap()),
                Value::Jsonb("{\"a\": [1, 2]}".into()),
                Value::TimestampTz("2024-07-01 12:00:00+00".parse().unwrap()),
            ],
            vec![
                Value::Int8(2),
                Value::Text(String::new()),
                Value::Text("tab\there, \"quoted\"\nnext line".into()),
                Value::Numeric(Numeric::NAN),
                Value::Null,
                Value::Bool(true),
            ],
            vec![
                Value::Int2(3),
                Value::Bytea(vec![0xde, 0xad]),
                Value::Array(Array::from_elements(vec![
                    Value::Text("a b".into()),
                    Value::Null,
                ])),
                Value::Float8(f64::INFINITY),
                Value::Float4(1.5),
                Value::Date("2024-02-29".parse().unwrap()),
            ],
        ];
        (names, rows)
    }

    fn copy(format: CopyFormat) -> String {
        let (names, rows) = sample();
        let zone = TimeZone::posix("<+02>-02").unwrap();
        copy_text(format, &names, rows.iter().map(|row| row.iter()), &zone)
    }

    #[test]
    fn tsv_quotes_only_what_needs_it_and_keeps_null_apart_from_empty() {
        insta::assert_snapshot!(copy(CopyFormat::Tsv), @r#"
        1	O'Brien		12.50	"{""a"": [1, 2]}"	2024-07-01 14:00:00+02
        2	""	"tab	here, ""quoted""
        next line"	NaN		t
        3	\xdead	"{""a b"",NULL}"	Infinity	1.5	2024-02-29
        "#);
        assert!(
            copy(CopyFormat::TsvWithHeader).starts_with("id\tname\tnote\tprice\tdata\tat\n1\t")
        );
    }

    #[test]
    fn csv_has_a_header_and_quotes_commas() {
        insta::assert_snapshot!(copy(CopyFormat::Csv), @r#"
        id,name,note,price,data,at
        1,O'Brien,,12.50,"{""a"": [1, 2]}",2024-07-01 14:00:00+02
        2,"","tab	here, ""quoted""
        next line",NaN,,t
        3,\xdead,"{""a b"",NULL}",Infinity,1.5,2024-02-29
        "#);
    }

    #[test]
    fn json_keeps_json_types_and_embeds_json_values_and_arrays() {
        insta::assert_snapshot!(copy(CopyFormat::Json), @r#"
        [
          {"id": 1, "name": "O'Brien", "note": null, "price": 12.50, "data": {"a": [1, 2]}, "at": "2024-07-01 14:00:00+02"},
          {"id": 2, "name": "", "note": "tab\there, \"quoted\"\nnext line", "price": "NaN", "data": null, "at": true},
          {"id": 3, "name": "\\xdead", "note": ["a b", null], "price": "Infinity", "data": 1.5, "at": "2024-02-29"}
        ]
        "#);
        let repeated = copy_text(
            CopyFormat::Json,
            &["a", "a"],
            [[&Value::Int4(1), &Value::Int4(2)]],
            &TimeZone::UTC,
        );
        assert_eq!(repeated, "[\n  {\"a\": 1, \"a_2\": 2}\n]", "no key is lost");
        let none: Vec<Vec<&Value>> = Vec::new();
        assert_eq!(
            copy_text(CopyFormat::Json, &["a"], none, &TimeZone::UTC),
            "[]"
        );
    }

    #[test]
    fn sql_values_quote_text_and_leave_numbers_bare() {
        insta::assert_snapshot!(copy(CopyFormat::SqlValues), @r#"
        (1, 'O''Brien', NULL, 12.50, '{"a": [1, 2]}', '2024-07-01 14:00:00+02'),
        (2, '', 'tab	here, "quoted"
        next line', 'NaN', NULL, TRUE),
        (3, '\xdead', '{"a b",NULL}', 'Infinity', 1.5, '2024-02-29')
        "#);
    }

    #[test]
    fn one_value_alone_is_copied_plainly() {
        let one = |format, value: Value| copy_text(format, &["c"], [[&value]], &TimeZone::UTC);
        assert_eq!(
            one(CopyFormat::Tsv, Value::Text("a\tb\n\"c\"".into())),
            "a\tb\n\"c\""
        );
        assert_eq!(one(CopyFormat::Tsv, Value::Null), "");
        assert_eq!(one(CopyFormat::Tsv, Value::Bool(false)), "f");
        assert_eq!(
            one(CopyFormat::SqlValues, Value::Text("it's".into())),
            "'it''s'"
        );
        assert_eq!(one(CopyFormat::SqlValues, Value::Bool(false)), "FALSE");
        assert_eq!(one(CopyFormat::TsvWithHeader, Value::Int4(7)), "c\n7");
        assert_eq!(one(CopyFormat::Csv, Value::Text(String::new())), "c\n\"\"");
        // A single column of several rows is a column, not one value.
        let column = [[&Value::Text("a\tb".into())], [&Value::Null]];
        assert_eq!(
            copy_text(CopyFormat::Tsv, &["c"], column, &TimeZone::UTC),
            "\"a\tb\"\n"
        );
        let column = [[&Value::Int4(1)], [&Value::Int4(2)]];
        assert_eq!(
            copy_text(CopyFormat::SqlValues, &["c"], column, &TimeZone::UTC),
            "(1),\n(2)"
        );
    }

    #[test]
    fn special_floats_stay_strings_in_json_and_sql() {
        let values = [
            Value::Float4(f32::NAN),
            Value::Float8(f64::NEG_INFINITY),
            Value::Float8(-0.0),
        ];
        let json = copy_text(
            CopyFormat::Json,
            &["a", "b", "c"],
            [values.iter()],
            &TimeZone::UTC,
        );
        assert_eq!(
            json,
            "[\n  {\"a\": \"NaN\", \"b\": \"-Infinity\", \"c\": -0}\n]"
        );
        let sql = copy_text(
            CopyFormat::SqlValues,
            &["a", "b", "c"],
            [values.iter()],
            &TimeZone::UTC,
        );
        // A bare `-0` would be read as zero: negative zero is quoted, like the other floats
        // SQL has no number for.
        assert_eq!(sql, "('NaN', '-Infinity', '-0')");
    }
}
