//! Values from the database, and how they are shown and copied.
//!
//! A [`Value`] holds any PostgreSQL value exactly: numerics keep every digit, timestamps keep
//! every microsecond, and types Sextant doesn't know keep the server's text. Every value has a
//! *text form*, exactly what PostgreSQL prints with its default settings (`DateStyle` ISO,
//! `IntervalStyle` postgres, `bytea_output` hex, `extra_float_digits` 1), so it reads back as
//! the same value when pasted into SQL. Copying uses the complete text form
//! ([`Value::to_text`]); the results grid uses [`Value::display`], which cuts long values
//! short.
//!
//! Turning the server's bytes into values is the `pg` crate's job; this module only knows
//! values.

mod array;
mod datetime;
mod float;
mod net;
mod numeric;

use std::fmt::{self, Write};

pub use array::{
    Array, ArrayDim, ArrayLiteral, Bound, Range, RangeLiteral, parse_array_literal,
    parse_multirange_literal, parse_range_literal,
};
pub use datetime::{Date, Interval, ParseDateTimeError, Time, TimeTz, Timestamp, TimestampTz};
pub use jiff::tz::TimeZone;
pub use net::{Inet, MacAddr, MacAddr8, ParseNetError, Uuid};
pub use numeric::{Numeric, ParseNumericError};

/// A value of any PostgreSQL type.
///
/// Domains are stored as their base type. Equality is structural, and like `f64`'s, a `NaN`
/// float is not equal to itself.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// SQL `NULL`.
    Null,
    /// `boolean`.
    Bool(bool),
    /// `smallint`.
    Int2(i16),
    /// `integer`.
    Int4(i32),
    /// `bigint`.
    Int8(i64),
    /// `numeric`, exact.
    Numeric(Numeric),
    /// `real`, including `NaN` and the infinities.
    Float4(f32),
    /// `double precision`, including `NaN` and the infinities.
    Float8(f64),
    /// `text`, `varchar`, `char(n)` and `name`.
    Text(String),
    /// `bytea`.
    Bytea(Vec<u8>),
    /// `date`.
    Date(Date),
    /// `time`.
    Time(Time),
    /// `time with time zone`.
    TimeTz(TimeTz),
    /// `timestamp`.
    Timestamp(Timestamp),
    /// `timestamp with time zone`.
    TimestampTz(TimestampTz),
    /// `interval`.
    Interval(Interval),
    /// `uuid`.
    Uuid(Uuid),
    /// `json`, as the text the server stored.
    Json(String),
    /// `jsonb`, as the server prints it.
    Jsonb(String),
    /// An array of any element type and number of dimensions.
    Array(Array),
    /// A value of an enum type: its label.
    Enum(String),
    /// A range of any subtype.
    Range(Range),
    /// A multirange: its ranges, in order.
    Multirange(Vec<Range>),
    /// `inet`.
    Inet(Inet),
    /// `cidr`.
    Cidr(Inet),
    /// `macaddr`.
    MacAddr(MacAddr),
    /// `macaddr8`.
    MacAddr8(MacAddr8),
    /// A value of a type Sextant doesn't decode (extension types such as PostGIS, geometric
    /// types, composites...): the server's text form.
    Unknown(String),
}

impl Value {
    /// Whether this is SQL `NULL`.
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// Writes the complete text form; timestamps with time zone are shown in `time_zone`.
    /// `NULL` is written as `NULL`.
    pub fn write_text<W: Write>(&self, out: &mut W, time_zone: &TimeZone) -> fmt::Result {
        match self {
            Value::Null => out.write_str("NULL"),
            Value::Bool(value) => out.write_str(if *value { "t" } else { "f" }),
            Value::Int2(value) => write!(out, "{value}"),
            Value::Int4(value) => write!(out, "{value}"),
            Value::Int8(value) => write!(out, "{value}"),
            Value::Numeric(value) => out.write_str(value.as_str()),
            Value::Float4(value) => float::write_f32(out, *value),
            Value::Float8(value) => float::write_f64(out, *value),
            Value::Text(text)
            | Value::Json(text)
            | Value::Jsonb(text)
            | Value::Enum(text)
            | Value::Unknown(text) => out.write_str(text),
            Value::Bytea(bytes) => write_bytea(out, bytes),
            Value::Date(value) => write!(out, "{value}"),
            Value::Time(value) => write!(out, "{value}"),
            Value::TimeTz(value) => write!(out, "{value}"),
            Value::Timestamp(value) => write!(out, "{value}"),
            Value::TimestampTz(value) => value.write_text(out, time_zone),
            Value::Interval(value) => write!(out, "{value}"),
            Value::Uuid(value) => write!(out, "{value}"),
            Value::Array(array) => array.write_text(out, &mut |element, text| {
                element.write_text(text, time_zone)
            }),
            Value::Range(range) => {
                range.write_text(out, &mut |bound, text| bound.write_text(text, time_zone))
            }
            Value::Multirange(ranges) => {
                out.write_char('{')?;
                for (i, range) in ranges.iter().enumerate() {
                    if i != 0 {
                        out.write_char(',')?;
                    }
                    range.write_text(out, &mut |bound, text| bound.write_text(text, time_zone))?;
                }
                out.write_char('}')
            }
            Value::Inet(value) => value.write_text(out, false),
            Value::Cidr(value) => value.write_text(out, true),
            Value::MacAddr(value) => write!(out, "{value}"),
            Value::MacAddr8(value) => write!(out, "{value}"),
        }
    }

    /// The complete text form, for copying: nothing is cut. See [`Value::write_text`].
    pub fn to_text(&self, time_zone: &TimeZone) -> String {
        let mut text = String::new();
        // Writing to a String can't fail.
        let _ = self.write_text(&mut text, time_zone);
        text
    }

    /// The text to show in a results grid cell: the text form, cut after
    /// [`DisplayContext::max_chars`] characters with `…` appended. Only the part that is shown
    /// is formatted, so a 100 MB value costs no more than a short one.
    pub fn display(&self, context: &DisplayContext) -> Rendered {
        let mut out = Truncating {
            text: String::new(),
            remaining: context.max_chars,
            truncated: false,
        };
        let _ = self.write_text(&mut out, &context.time_zone);
        let Truncating {
            mut text,
            truncated,
            ..
        } = out;
        if truncated {
            text.push('…');
        }
        Rendered {
            text,
            truncated,
            byte_len: match self {
                Value::Bytea(bytes) => Some(bytes.len()),
                _ => None,
            },
        }
    }
}

/// `bytea` in hex: `\x` and two lowercase digits per byte.
fn write_bytea<W: Write>(out: &mut W, bytes: &[u8]) -> fmt::Result {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.write_str("\\x")?;
    let mut buffer = [0_u8; 128];
    for chunk in bytes.chunks(buffer.len() / 2) {
        for (i, byte) in chunk.iter().enumerate() {
            buffer[2 * i] = HEX[usize::from(byte >> 4)];
            buffer[2 * i + 1] = HEX[usize::from(byte & 0xf)];
        }
        let hex = std::str::from_utf8(&buffer[..chunk.len() * 2]).map_err(|_| fmt::Error)?;
        out.write_str(hex)?;
    }
    Ok(())
}

/// How values are shown: in which time zone, and how much of a long value.
#[derive(Clone, Debug)]
pub struct DisplayContext {
    time_zone: TimeZone,
    max_chars: usize,
}

impl DisplayContext {
    /// How many characters of a value a grid cell shows unless told otherwise.
    pub const DEFAULT_MAX_CHARS: usize = 512;

    /// Shows timestamps with time zone in `time_zone`, normally the session's
    /// (`TimeZone` setting), and cuts values after [`DisplayContext::DEFAULT_MAX_CHARS`].
    pub fn new(time_zone: TimeZone) -> DisplayContext {
        DisplayContext {
            time_zone,
            max_chars: Self::DEFAULT_MAX_CHARS,
        }
    }

    /// Cuts values after `max_chars` characters instead.
    pub fn with_max_chars(mut self, max_chars: usize) -> DisplayContext {
        self.max_chars = max_chars;
        self
    }

    /// The time zone timestamps with time zone are shown in.
    pub fn time_zone(&self) -> &TimeZone {
        &self.time_zone
    }

    /// How many characters of a value are shown.
    pub fn max_chars(&self) -> usize {
        self.max_chars
    }
}

impl Default for DisplayContext {
    /// UTC, and the default length.
    fn default() -> Self {
        DisplayContext::new(TimeZone::UTC)
    }
}

/// A value as a grid cell shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rendered {
    /// The text to show, ending in `…` when it was cut.
    pub text: String,
    /// Whether the value is longer than what `text` shows. Copy uses [`Value::to_text`].
    pub truncated: bool,
    /// For `bytea`, the size in bytes, which the grid shows next to the hex.
    pub byte_len: Option<usize>,
}

/// A writer that keeps the first `remaining` characters and then refuses more, which stops
/// the formatting early.
struct Truncating {
    text: String,
    remaining: usize,
    truncated: bool,
}

impl Write for Truncating {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if s.is_empty() {
            return Ok(());
        }
        if self.truncated {
            return Err(fmt::Error);
        }
        match s.char_indices().nth(self.remaining) {
            None => {
                self.remaining -= s.chars().count();
                self.text.push_str(s);
                Ok(())
            }
            Some((cut, _)) => {
                self.text.push_str(&s[..cut]);
                self.remaining = 0;
                self.truncated = true;
                Err(fmt::Error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &Value) -> String {
        value.to_text(&TimeZone::UTC)
    }

    fn date(text: &str) -> Value {
        Value::Date(text.parse().unwrap())
    }

    #[test]
    fn scalars_have_postgres_text_forms() {
        let cases = [
            (Value::Null, "NULL"),
            (Value::Bool(true), "t"),
            (Value::Bool(false), "f"),
            (Value::Int2(-32768), "-32768"),
            (Value::Int4(42), "42"),
            (Value::Int8(i64::MAX), "9223372036854775807"),
            (
                Value::Numeric("12345678901234567890.000000001".parse().unwrap()),
                "12345678901234567890.000000001",
            ),
            (Value::Float4(1.5), "1.5"),
            (Value::Float8(1e100), "1e+100"),
            (Value::Text("héllo".into()), "héllo"),
            (Value::Bytea(vec![0, 1, 0xab, 0xff]), "\\x0001abff"),
            (Value::Bytea(Vec::new()), "\\x"),
            (date("2024-02-29"), "2024-02-29"),
            (Value::Time("12:00:00".parse().unwrap()), "12:00:00"),
            (Value::TimeTz("12:00:00+02".parse().unwrap()), "12:00:00+02"),
            (
                Value::Timestamp("2024-01-02 03:04:05.6".parse().unwrap()),
                "2024-01-02 03:04:05.6",
            ),
            (
                Value::TimestampTz("2024-01-02 03:04:05+02".parse().unwrap()),
                "2024-01-02 01:04:05+00",
            ),
            (
                Value::Interval("1 day 02:00:00".parse().unwrap()),
                "1 day 02:00:00",
            ),
            (
                Value::Uuid("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11".parse().unwrap()),
                "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
            ),
            (Value::Json("{\"a\": 1}".into()), "{\"a\": 1}"),
            (Value::Jsonb("{\"a\": 1}".into()), "{\"a\": 1}"),
            (Value::Enum("happy".into()), "happy"),
            (Value::Inet(Inet::parse("10.0.0.1").unwrap()), "10.0.0.1"),
            (
                Value::Cidr(Inet::parse("10.0.0.0/8").unwrap()),
                "10.0.0.0/8",
            ),
            (
                Value::MacAddr("08:00:2b:01:02:03".parse().unwrap()),
                "08:00:2b:01:02:03",
            ),
            (
                Value::MacAddr8("08:00:2b:01:02:03:04:05".parse().unwrap()),
                "08:00:2b:01:02:03:04:05",
            ),
            (Value::Unknown("(1,2)".into()), "(1,2)"),
        ];
        for (value, expected) in cases {
            assert_eq!(text(&value), expected, "{value:?}");
        }
        assert!(Value::Null.is_null());
        assert!(!Value::Int4(0).is_null());
    }

    #[test]
    fn arrays_quote_elements_like_postgres() {
        let array = Value::Array(Array::from_elements(vec![
            Value::Text("plain".into()),
            Value::Null,
            Value::Text("NULL".into()),
            Value::Text(String::new()),
            Value::Text("a b".into()),
            Value::Text("q\"b\\s".into()),
            Value::Text("{x,y}".into()),
            Value::Bytea(vec![1]),
        ]));
        assert_eq!(
            text(&array),
            r#"{plain,NULL,"NULL","","a b","q\"b\\s","{x,y}","\\x01"}"#
        );

        let matrix = Array::new(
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
            (1..=4).map(Value::Int4).collect(),
        )
        .unwrap();
        assert_eq!(text(&Value::Array(matrix)), "{{1,2},{3,4}}");

        let shifted = Array::new(
            vec![ArrayDim {
                len: 2,
                lower_bound: 0,
            }],
            vec![date("2024-01-01"), Value::Null],
        )
        .unwrap();
        assert_eq!(text(&Value::Array(shifted)), "[0:1]={2024-01-01,NULL}");
        assert_eq!(text(&Value::Array(Array::from_elements(Vec::new()))), "{}");

        let nested_ranges = Array::from_elements(vec![Value::Range(Range::Bounded {
            lower: Bound::Inclusive(Box::new(Value::Int4(1))),
            upper: Bound::Exclusive(Box::new(Value::Int4(5))),
        })]);
        assert_eq!(text(&Value::Array(nested_ranges)), r#"{"[1,5)"}"#);
    }

    #[test]
    fn ranges_quote_bounds_like_postgres() {
        let timestamp = |t: &str| Box::new(Value::Timestamp(t.parse().unwrap()));
        let cases = [
            (Range::Empty, "empty"),
            (
                Range::Bounded {
                    lower: Bound::Inclusive(Box::new(Value::Int4(1))),
                    upper: Bound::Exclusive(Box::new(Value::Int4(10))),
                },
                "[1,10)",
            ),
            (
                Range::Bounded {
                    lower: Bound::Unbounded,
                    upper: Bound::Inclusive(Box::new(Value::Int4(5))),
                },
                "(,5]",
            ),
            (
                Range::Bounded {
                    lower: Bound::Exclusive(timestamp("2024-01-01 00:00:00")),
                    upper: Bound::Unbounded,
                },
                r#"("2024-01-01 00:00:00",)"#,
            ),
            (
                Range::Bounded {
                    lower: Bound::Inclusive(Box::new(Value::Text("a\"b\\c".into()))),
                    upper: Bound::Inclusive(Box::new(Value::Text(String::new()))),
                },
                r#"["a""b\\c",""]"#,
            ),
        ];
        for (range, expected) in cases {
            assert_eq!(text(&Value::Range(range)), expected);
        }
        let multirange = Value::Multirange(vec![
            Range::Bounded {
                lower: Bound::Inclusive(Box::new(Value::Int4(1))),
                upper: Bound::Exclusive(Box::new(Value::Int4(3))),
            },
            Range::Bounded {
                lower: Bound::Inclusive(Box::new(Value::Int4(5))),
                upper: Bound::Unbounded,
            },
        ]);
        assert_eq!(text(&multirange), "{[1,3),[5,)}");
        assert_eq!(text(&Value::Multirange(Vec::new())), "{}");
    }

    #[test]
    fn timestamps_with_time_zones_display_in_the_session_zone() {
        let value = Value::TimestampTz("2024-07-01 12:00:00+00".parse().unwrap());
        let zone = TimeZone::posix("<+0545>-05:45").unwrap();
        let context = DisplayContext::new(zone.clone());
        assert_eq!(context.time_zone(), &zone);
        assert_eq!(value.display(&context).text, "2024-07-01 17:45:00+05:45");
        assert_eq!(value.to_text(&zone), "2024-07-01 17:45:00+05:45");
    }

    #[test]
    fn long_values_are_cut_for_display_but_complete_for_copy() {
        let context = DisplayContext::default().with_max_chars(5);
        assert_eq!(context.max_chars(), 5);
        let long = Value::Text("abcdéfgh".into());
        assert_eq!(
            long.display(&context),
            Rendered {
                text: "abcdé…".into(),
                truncated: true,
                byte_len: None,
            }
        );
        assert_eq!(text(&long), "abcdéfgh");

        let exact = Value::Text("abcdé".into());
        assert_eq!(exact.display(&context).text, "abcdé");
        assert!(!exact.display(&context).truncated);

        let array = Value::Array(Array::from_elements((1..=100).map(Value::Int4).collect()));
        assert_eq!(array.display(&context).text, "{1,2,…");
    }

    #[test]
    fn bytea_displays_as_hex_with_its_size() {
        let big = Value::Bytea(vec![0xab; 10 * 1024 * 1024]);
        let rendered = big.display(&DisplayContext::default().with_max_chars(8));
        assert_eq!(rendered.text, "\\xababab…");
        assert!(rendered.truncated);
        assert_eq!(rendered.byte_len, Some(10 * 1024 * 1024));

        let small = Value::Bytea(vec![1, 2]);
        let rendered = small.display(&DisplayContext::default());
        assert_eq!(rendered.text, "\\x0102");
        assert!(!rendered.truncated);
        assert_eq!(rendered.byte_len, Some(2));
        assert_eq!(text(&Value::Bytea(vec![7; 200])).len(), 402);
    }

    #[test]
    fn null_displays_as_the_keyword() {
        let rendered = Value::Null.display(&DisplayContext::default());
        assert_eq!(rendered.text, "NULL");
        assert_eq!(rendered.byte_len, None);
    }
}
