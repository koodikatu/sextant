//! Decoding values from PostgreSQL's wire formats into [`Value`]s.
//!
//! A column's [`Decoder`] is built once from its type, then decodes every value of the column
//! in either wire format. Decoding never fails: a value that can't be read as its type, or a
//! type Sextant doesn't know, becomes [`Value::Unknown`] with the text the server sent. For
//! those types the server's text form is the only readable one, so [`Decoder::format`] asks
//! for the text format, and [`RowDecoder`] requests each column in its decoder's format. Binary
//! data of an unknown type can only be shown as hex.
//!
//! Domains are decoded as their base type. Text decoding expects PostgreSQL's default output
//! settings (`DateStyle` ISO, `IntervalStyle` postgres, `bytea_output` hex); text in another
//! style is kept as [`Value::Unknown`], still showing what the server sent.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use sextant_core::value::{
    Array, ArrayDim, Bound, Date, Inet, Interval, MacAddr, MacAddr8, Numeric, Range, RangeLiteral,
    Time, TimeTz, TimeZone, Timestamp, TimestampTz, Uuid, Value, parse_array_literal,
    parse_multirange_literal, parse_range_literal,
};
use tokio_postgres::types::{FromSql, Kind, Type};

/// The two wire formats a value can arrive in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// The type's output function: what `psql` shows.
    Text,
    /// The type's send function: compact and exact.
    Binary,
}

/// Decodes the values of one column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoder {
    plan: Plan,
}

/// How to read a type, worked out once per column.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Plan {
    Bool,
    Int2,
    Int4,
    Int8,
    Numeric,
    Float4,
    Float8,
    Text,
    Bytea,
    Date,
    Time,
    TimeTz,
    Timestamp,
    TimestampTz,
    Interval,
    Uuid,
    Json,
    Jsonb,
    Enum,
    Inet,
    Cidr,
    MacAddr,
    MacAddr8,
    Array(Box<Plan>),
    Range(Box<Plan>),
    Multirange(Box<Plan>),
    Unknown,
}

impl Decoder {
    /// The decoder for values of type `ty`, as the driver describes a result column.
    pub fn new(ty: &Type) -> Decoder {
        Decoder { plan: plan(ty) }
    }

    /// The format to request for this column: binary when every part of the type has a binary
    /// decoder, text otherwise (unknown and extension types, and arrays or ranges of them).
    pub fn format(&self) -> Format {
        if self.plan.reads_binary() {
            Format::Binary
        } else {
            Format::Text
        }
    }

    /// Decodes one value; `None` is SQL `NULL`. Never fails, see the module documentation.
    pub fn decode(&self, format: Format, raw: Option<&[u8]>) -> Value {
        let Some(raw) = raw else {
            return Value::Null;
        };
        match format {
            Format::Binary => self
                .plan
                .binary(raw)
                .unwrap_or_else(|| Value::Unknown(hex(raw))),
            Format::Text => {
                let text = String::from_utf8_lossy(raw);
                self.plan
                    .text(&text)
                    .unwrap_or_else(|| Value::Unknown(text.into_owned()))
            }
        }
    }

    /// Decodes one value in text format, as the simple query protocol returns it.
    pub fn decode_text(&self, text: Option<&str>) -> Value {
        self.decode(Format::Text, text.map(str::as_bytes))
    }
}

/// Decodes whole rows from the driver, each column in the format it was requested in.
///
/// Rows must be fetched with [`RowDecoder::result_formats`], through the driver's
/// `Client::query_raw_with_result_formats` (a patch in `third_party/tokio-postgres`): the plain
/// `query` methods request every column in binary.
#[derive(Clone, Debug)]
pub struct RowDecoder {
    columns: Vec<Decoder>,
    formats: Vec<Format>,
}

impl RowDecoder {
    /// Decoders for these result columns.
    pub fn new(columns: &[tokio_postgres::Column]) -> RowDecoder {
        let columns: Vec<Decoder> = columns
            .iter()
            .map(|column| Decoder::new(column.type_()))
            .collect();
        let formats = requested_formats(&columns);
        RowDecoder { columns, formats }
    }

    /// The decoder of each column.
    pub fn columns(&self) -> &[Decoder] {
        &self.columns
    }

    /// The format each column's values arrive in.
    pub fn formats(&self) -> &[Format] {
        &self.formats
    }

    /// The formats to request the columns in, as the driver takes them.
    pub fn result_formats(&self) -> impl ExactSizeIterator<Item = tokio_postgres::types::Format> {
        self.formats.iter().map(|format| match format {
            Format::Text => tokio_postgres::types::Format::Text,
            Format::Binary => tokio_postgres::types::Format::Binary,
        })
    }

    /// Decodes every value of `row`, which must have the columns this decoder was made for.
    pub fn decode(&self, row: &tokio_postgres::Row) -> Vec<Value> {
        self.columns
            .iter()
            .zip(&self.formats)
            .enumerate()
            .map(|(i, (decoder, format))| {
                let raw = row.try_get::<_, Raw<'_>>(i).map_or(None, |raw| raw.0);
                decoder.decode(*format, raw)
            })
            .collect()
    }
}

/// The wire format the query engine requests for each result column: its decoder's
/// [`Decoder::format`]. Known types arrive in binary, which is compact and exact; everything
/// else arrives as the server's text form, which is also the only format of a type without a
/// binary send function.
///
/// This is the one place that decides it (ADR 0013).
fn requested_formats(columns: &[Decoder]) -> Vec<Format> {
    columns.iter().map(Decoder::format).collect()
}

/// A value's bytes as they came from the server, whatever its type.
struct Raw<'a>(Option<&'a [u8]>);

impl<'a> FromSql<'a> for Raw<'a> {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(Some(raw)))
    }

    fn from_sql_null(_: &Type) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(None))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

/// The time zone a session's `TimeZone` setting names, for showing timestamps with time zone
/// as that session would.
///
/// PostgreSQL accepts IANA names (`Europe/Helsinki`), which are looked up in the system's time
/// zone database, and POSIX-style specifications (`<+05:30>-05:30`, `EST5EDT`), which is how
/// it reports offsets set with `SET TIME ZONE INTERVAL ...` or a number. Returns `None` for a
/// name neither covers.
pub fn resolve_time_zone(name: &str) -> Option<TimeZone> {
    let name = name.trim();
    if name.eq_ignore_ascii_case("UTC") || name.eq_ignore_ascii_case("GMT") {
        return Some(TimeZone::UTC);
    }
    TimeZone::get(name)
        .or_else(|_| TimeZone::posix(name))
        .ok()
        .or_else(|| TimeZone::posix(&plain_posix_names(name)?).ok())
}

/// Replaces each quoted zone abbreviation (`<+05:30>`) with a plain one. PostgreSQL quotes
/// offsets with colons in them, which POSIX doesn't allow inside the quotes; the abbreviation
/// doesn't change the offsets.
fn plain_posix_names(spec: &str) -> Option<String> {
    let mut out = String::with_capacity(spec.len());
    let mut rest = spec;
    while let Some(open) = rest.find('<') {
        let close = open + rest[open..].find('>')?;
        out.push_str(&rest[..open]);
        out.push_str("<ZZZ>");
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

fn plan(ty: &Type) -> Plan {
    match ty.kind() {
        Kind::Domain(base) => plan(base),
        Kind::Enum(_) => Plan::Enum,
        // Their text form is a space-separated list, not an array literal.
        Kind::Array(_) if *ty == Type::INT2_VECTOR || *ty == Type::OID_VECTOR => Plan::Unknown,
        Kind::Array(element) => Plan::Array(Box::new(plan(element))),
        Kind::Range(subtype) => Plan::Range(Box::new(plan(subtype))),
        Kind::Multirange(subtype) => Plan::Multirange(Box::new(plan(subtype))),
        Kind::Simple => simple_plan(ty),
        _ => Plan::Unknown,
    }
}

fn simple_plan(ty: &Type) -> Plan {
    match *ty {
        Type::BOOL => Plan::Bool,
        Type::INT2 => Plan::Int2,
        Type::INT4 => Plan::Int4,
        Type::INT8 => Plan::Int8,
        Type::NUMERIC => Plan::Numeric,
        Type::FLOAT4 => Plan::Float4,
        Type::FLOAT8 => Plan::Float8,
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => Plan::Text,
        Type::BYTEA => Plan::Bytea,
        Type::DATE => Plan::Date,
        Type::TIME => Plan::Time,
        Type::TIMETZ => Plan::TimeTz,
        Type::TIMESTAMP => Plan::Timestamp,
        Type::TIMESTAMPTZ => Plan::TimestampTz,
        Type::INTERVAL => Plan::Interval,
        Type::UUID => Plan::Uuid,
        Type::JSON => Plan::Json,
        Type::JSONB => Plan::Jsonb,
        Type::INET => Plan::Inet,
        Type::CIDR => Plan::Cidr,
        Type::MACADDR => Plan::MacAddr,
        Type::MACADDR8 => Plan::MacAddr8,
        _ => Plan::Unknown,
    }
}

impl Plan {
    fn reads_binary(&self) -> bool {
        match self {
            Plan::Unknown => false,
            Plan::Array(inner) | Plan::Range(inner) | Plan::Multirange(inner) => {
                inner.reads_binary()
            }
            _ => true,
        }
    }

    /// Reads the binary format; `None` if the bytes don't fit the type.
    fn binary(&self, raw: &[u8]) -> Option<Value> {
        Some(match self {
            Plan::Bool => match raw {
                [byte] => Value::Bool(*byte != 0),
                _ => return None,
            },
            Plan::Int2 => Value::Int2(i16::from_be_bytes(raw.try_into().ok()?)),
            Plan::Int4 => Value::Int4(i32::from_be_bytes(raw.try_into().ok()?)),
            Plan::Int8 => Value::Int8(i64::from_be_bytes(raw.try_into().ok()?)),
            Plan::Numeric => Value::Numeric(binary_numeric(raw)?),
            Plan::Float4 => Value::Float4(f32::from_be_bytes(raw.try_into().ok()?)),
            Plan::Float8 => Value::Float8(f64::from_be_bytes(raw.try_into().ok()?)),
            Plan::Text => Value::Text(utf8(raw)),
            Plan::Bytea => Value::Bytea(raw.to_vec()),
            Plan::Date => Value::Date(Date::from_pg_days(i32::from_be_bytes(raw.try_into().ok()?))),
            Plan::Time => Value::Time(Time::from_micros(i64::from_be_bytes(raw.try_into().ok()?))?),
            Plan::TimeTz => {
                let mut reader = Reader(raw);
                let time = Time::from_micros(reader.i64()?)?;
                // PostgreSQL counts seconds west of Greenwich.
                let offset_seconds = reader.i32()?.checked_neg()?;
                reader.end()?;
                Value::TimeTz(TimeTz {
                    time,
                    offset_seconds,
                })
            }
            Plan::Timestamp => Value::Timestamp(Timestamp::from_pg_micros(i64::from_be_bytes(
                raw.try_into().ok()?,
            ))),
            Plan::TimestampTz => Value::TimestampTz(TimestampTz::from_pg_micros(
                i64::from_be_bytes(raw.try_into().ok()?),
            )),
            Plan::Interval => {
                let mut reader = Reader(raw);
                let micros = reader.i64()?;
                let days = reader.i32()?;
                let months = reader.i32()?;
                reader.end()?;
                Value::Interval(Interval {
                    months,
                    days,
                    micros,
                })
            }
            Plan::Uuid => Value::Uuid(Uuid(raw.try_into().ok()?)),
            Plan::Json => Value::Json(utf8(raw)),
            Plan::Jsonb => match raw.split_first() {
                Some((1, json)) => Value::Jsonb(utf8(json)),
                _ => return None,
            },
            Plan::Enum => Value::Enum(utf8(raw)),
            Plan::Inet => Value::Inet(binary_inet(raw)?),
            Plan::Cidr => Value::Cidr(binary_inet(raw)?),
            Plan::MacAddr => Value::MacAddr(MacAddr(raw.try_into().ok()?)),
            Plan::MacAddr8 => Value::MacAddr8(MacAddr8(raw.try_into().ok()?)),
            Plan::Array(element) => Value::Array(binary_array(element, raw)?),
            Plan::Range(subtype) => {
                let mut reader = Reader(raw);
                let range = binary_range(subtype, &mut reader)?;
                reader.end()?;
                Value::Range(range)
            }
            Plan::Multirange(subtype) => {
                let mut reader = Reader(raw);
                let count = usize::try_from(reader.i32()?).ok()?;
                let mut ranges = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    let mut range = Reader(reader.value()??);
                    ranges.push(binary_range(subtype, &mut range)?);
                    range.end()?;
                }
                reader.end()?;
                Value::Multirange(ranges)
            }
            Plan::Unknown => return None,
        })
    }

    /// Reads the text format; `None` if the text isn't the type's default output.
    fn text(&self, text: &str) -> Option<Value> {
        Some(match self {
            Plan::Bool => match text {
                "t" => Value::Bool(true),
                "f" => Value::Bool(false),
                _ => return None,
            },
            Plan::Int2 => Value::Int2(text.parse().ok()?),
            Plan::Int4 => Value::Int4(text.parse().ok()?),
            Plan::Int8 => Value::Int8(text.parse().ok()?),
            Plan::Numeric => Value::Numeric(text.parse().ok()?),
            Plan::Float4 => Value::Float4(text.parse().ok()?),
            Plan::Float8 => Value::Float8(text.parse().ok()?),
            Plan::Text => Value::Text(text.to_owned()),
            Plan::Bytea => Value::Bytea(text_bytea(text)?),
            Plan::Date => Value::Date(text.parse().ok()?),
            Plan::Time => Value::Time(text.parse().ok()?),
            Plan::TimeTz => Value::TimeTz(text.parse().ok()?),
            Plan::Timestamp => Value::Timestamp(text.parse().ok()?),
            Plan::TimestampTz => Value::TimestampTz(text.parse().ok()?),
            Plan::Interval => Value::Interval(text.parse().ok()?),
            Plan::Uuid => Value::Uuid(text.parse().ok()?),
            Plan::Json => Value::Json(text.to_owned()),
            Plan::Jsonb => Value::Jsonb(text.to_owned()),
            Plan::Enum => Value::Enum(text.to_owned()),
            Plan::Inet => Value::Inet(Inet::parse(text).ok()?),
            Plan::Cidr => Value::Cidr(Inet::parse(text).ok()?),
            Plan::MacAddr => Value::MacAddr(text.parse().ok()?),
            Plan::MacAddr8 => Value::MacAddr8(text.parse().ok()?),
            // The element or subtype is unknown: its delimiter and quoting may differ (`box`
            // uses `;`), so the whole value stays as the server printed it.
            Plan::Array(element) if **element == Plan::Unknown => return None,
            Plan::Range(subtype) | Plan::Multirange(subtype) if **subtype == Plan::Unknown => {
                return None;
            }
            Plan::Array(element) => {
                let literal = parse_array_literal(text)?;
                let elements = literal
                    .elements
                    .iter()
                    .map(|item| match item {
                        None => Some(Value::Null),
                        Some(item) => element.text(item),
                    })
                    .collect::<Option<Vec<_>>>()?;
                Value::Array(Array::new(literal.dims, elements)?)
            }
            Plan::Range(subtype) => Value::Range(text_range(subtype, parse_range_literal(text)?)?),
            Plan::Multirange(subtype) => Value::Multirange(
                parse_multirange_literal(text)?
                    .into_iter()
                    .map(|range| text_range(subtype, range))
                    .collect::<Option<_>>()?,
            ),
            Plan::Unknown => return None,
        })
    }
}

fn utf8(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).into_owned()
}

/// Bytes as `\x` and hex, how [`Value::Unknown`] shows binary data it can't read.
fn hex(raw: &[u8]) -> String {
    Value::Bytea(raw.to_vec()).to_text(&TimeZone::UTC)
}

/// A cursor over binary data, in network byte order.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn i16(&mut self) -> Option<i16> {
        Some(i16::from_be_bytes(self.take(2)?.try_into().ok()?))
    }

    fn i32(&mut self) -> Option<i32> {
        Some(i32::from_be_bytes(self.take(4)?.try_into().ok()?))
    }

    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }

    /// A length-prefixed value; `Some(None)` is `NULL` (length -1).
    fn value(&mut self) -> Option<Option<&'a [u8]>> {
        match self.i32()? {
            -1 => Some(None),
            len => Some(Some(self.take(usize::try_from(len).ok()?)?)),
        }
    }

    /// Succeeds only if everything was read.
    fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

/// `numeric_send`: digit count, weight, sign, display scale, then base-10000 digits, most
/// significant first. The digit at index `i` is worth `10000^(weight - i)`.
fn binary_numeric(raw: &[u8]) -> Option<Numeric> {
    const POSITIVE: u16 = 0x0000;
    const NEGATIVE: u16 = 0x4000;
    const NAN: u16 = 0xC000;
    const INFINITY: u16 = 0xD000;
    const NEG_INFINITY: u16 = 0xF000;

    let mut reader = Reader(raw);
    let count = usize::try_from(reader.i16()?).ok()?;
    let weight = i64::from(reader.i16()?);
    let sign = reader.i16()? as u16;
    let scale = usize::try_from(reader.i16()?).ok()?;
    let digits = (0..count)
        .map(|_| reader.i16().filter(|digit| (0..10_000).contains(digit)))
        .collect::<Option<Vec<i16>>>()?;
    reader.end()?;
    let negative = match sign {
        POSITIVE => false,
        NEGATIVE => true,
        NAN => return Some(Numeric::NAN),
        INFINITY => return Some(Numeric::INFINITY),
        NEG_INFINITY => return Some(Numeric::NEG_INFINITY),
        _ => return None,
    };
    let digit = |index: i64| -> i16 {
        usize::try_from(index)
            .ok()
            .and_then(|i| digits.get(i).copied())
            .unwrap_or(0)
    };
    let mut text = String::with_capacity(4 * (count + 2) + scale);
    if negative {
        text.push('-');
    }
    let integer_start = text.len();
    for index in 0..=weight {
        push_group(&mut text, digit(index));
    }
    let leading_zeros = text[integer_start..]
        .bytes()
        .take_while(|&b| b == b'0')
        .count();
    text.drain(integer_start..integer_start + leading_zeros);
    if text.len() == integer_start {
        text.push('0');
    }
    if scale > 0 {
        text.push('.');
        let mut index = weight + 1;
        let mut remaining = scale;
        while remaining > 0 {
            let group_start = text.len();
            push_group(&mut text, digit(index));
            let take = remaining.min(4);
            text.truncate(group_start + take);
            remaining -= take;
            index += 1;
        }
    }
    // PostgreSQL prints zero without a sign.
    if negative && text[1..].bytes().all(|b| b == b'0' || b == b'.') {
        text.remove(0);
    }
    Numeric::finite(text)
}

/// Appends a base-10000 digit as four decimal digits.
fn push_group(text: &mut String, group: i16) {
    let group = group.unsigned_abs();
    for divisor in [1000, 100, 10, 1] {
        text.push(char::from(b'0' + (group / divisor % 10) as u8));
    }
}

/// `inet_send`: family, netmask length, whether it is a `cidr`, address length, address.
fn binary_inet(raw: &[u8]) -> Option<Inet> {
    const AF_INET: u8 = 2;
    const AF_INET6: u8 = 3;
    let mut reader = Reader(raw);
    let family = reader.u8()?;
    let bits = reader.u8()?;
    let _is_cidr = reader.u8()?;
    let len = usize::from(reader.u8()?);
    let bytes = reader.take(len)?;
    reader.end()?;
    let addr = match family {
        AF_INET => IpAddr::V4(Ipv4Addr::from(<[u8; 4]>::try_from(bytes).ok()?)),
        AF_INET6 => IpAddr::V6(Ipv6Addr::from(<[u8; 16]>::try_from(bytes).ok()?)),
        _ => return None,
    };
    Inet::new(addr, bits)
}

/// `array_send`: dimension count, a has-nulls flag, the element type, each dimension's length
/// and lower bound, then the length-prefixed elements.
fn binary_array(element: &Plan, raw: &[u8]) -> Option<Array> {
    let mut reader = Reader(raw);
    let dim_count = usize::try_from(reader.i32()?).ok()?;
    let _has_nulls = reader.i32()?;
    let _element_type = reader.i32()?;
    let mut dims = Vec::with_capacity(dim_count.min(6));
    for _ in 0..dim_count {
        let len = usize::try_from(reader.i32()?).ok()?;
        let lower_bound = reader.i32()?;
        dims.push(ArrayDim { len, lower_bound });
    }
    let count = if dims.is_empty() {
        0
    } else {
        dims.iter()
            .try_fold(1_usize, |n, dim| n.checked_mul(dim.len))?
    };
    // Every element takes at least its 4-byte length, which bounds a corrupt count.
    if count > reader.0.len() / 4 {
        return None;
    }
    let mut elements = Vec::with_capacity(count);
    for _ in 0..count {
        elements.push(match reader.value()? {
            None => Value::Null,
            Some(raw) => element.binary(raw)?,
        });
    }
    reader.end()?;
    Array::new(dims, elements)
}

/// `range_send`: a flags byte, then each finite bound, length-prefixed.
fn binary_range(subtype: &Plan, reader: &mut Reader<'_>) -> Option<Range> {
    const EMPTY: u8 = 0x01;
    const LOWER_INCLUSIVE: u8 = 0x02;
    const UPPER_INCLUSIVE: u8 = 0x04;
    const LOWER_INFINITE: u8 = 0x08;
    const UPPER_INFINITE: u8 = 0x10;
    const LOWER_NULL: u8 = 0x20;
    const UPPER_NULL: u8 = 0x40;

    let flags = reader.u8()?;
    if flags & EMPTY != 0 {
        return Some(Range::Empty);
    }
    let mut bound = |missing: u8, inclusive: u8| -> Option<Bound> {
        if flags & missing != 0 {
            return Some(Bound::Unbounded);
        }
        let value = Box::new(subtype.binary(reader.value()??)?);
        Some(if flags & inclusive != 0 {
            Bound::Inclusive(value)
        } else {
            Bound::Exclusive(value)
        })
    };
    let lower = bound(LOWER_INFINITE | LOWER_NULL, LOWER_INCLUSIVE)?;
    let upper = bound(UPPER_INFINITE | UPPER_NULL, UPPER_INCLUSIVE)?;
    Some(Range::Bounded { lower, upper })
}

fn text_range(subtype: &Plan, literal: RangeLiteral) -> Option<Range> {
    match literal {
        RangeLiteral::Empty => Some(Range::Empty),
        RangeLiteral::Bounded {
            lower,
            lower_inclusive,
            upper,
            upper_inclusive,
        } => {
            let bound = |text: Option<String>, inclusive: bool| -> Option<Bound> {
                let Some(text) = text else {
                    return Some(Bound::Unbounded);
                };
                let value = Box::new(subtype.text(&text)?);
                Some(if inclusive {
                    Bound::Inclusive(value)
                } else {
                    Bound::Exclusive(value)
                })
            };
            Some(Range::Bounded {
                lower: bound(lower, lower_inclusive)?,
                upper: bound(upper, upper_inclusive)?,
            })
        }
    }
}

/// `bytea` in hex output format: `\x` and pairs of hex digits.
fn text_bytea(text: &str) -> Option<Vec<u8>> {
    let hex = text.strip_prefix("\\x")?.as_bytes();
    if hex.len() % 2 != 0 {
        return None;
    }
    hex.chunks(2)
        .map(|pair| {
            let digit = |b: u8| char::from(b).to_digit(16);
            Some((digit(pair[0])? * 16 + digit(pair[1])?) as u8)
        })
        .collect()
}

#[cfg(test)]
mod tests;
