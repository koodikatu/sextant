//! Sorting and filtering fetched rows on the client.

use std::cmp::Ordering;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};

use crate::value::{Array, Bound, Inet, Range, TimeZone, Value};

use super::RowBuffer;

/// How often a long sort or filter checks whether it was abandoned, in rows.
const CHECK_EVERY: usize = 4096;

/// Which way a column is sorted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SortDirection {
    /// Smallest first, `NULL`s last, as `ORDER BY ... ASC`.
    Ascending,
    /// Largest first, `NULL`s first, as `ORDER BY ... DESC`.
    Descending,
}

/// Sort the rows by one column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SortKey {
    /// The column's index.
    pub column: usize,
    /// Which way.
    pub direction: SortDirection,
}

/// Keeps the rows that have a value containing a text, ignoring case.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowFilter {
    text: String,
    needle: String,
}

impl RowFilter {
    /// A filter for `text`; `None` when `text` is empty or only spaces, which filters nothing.
    pub fn new(text: &str) -> Option<RowFilter> {
        let trimmed = text.trim();
        (!trimmed.is_empty()).then(|| RowFilter {
            text: trimmed.to_owned(),
            needle: trimmed.to_lowercase(),
        })
    }

    /// The text the filter looks for, trimmed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether `value`'s text form contains the filter text, ignoring case. `NULL` contains
    /// nothing.
    fn matches(&self, value: &Value, time_zone: &TimeZone, scratch: &mut Scratch) -> bool {
        match value {
            Value::Null => false,
            Value::Text(text) | Value::Json(text) | Value::Jsonb(text) | Value::Enum(text) => {
                contains_ignoring_case(text, &self.needle, &mut scratch.lowered)
            }
            other => {
                scratch.text.clear();
                // Writing to a String can't fail.
                let _ = other.write_text(&mut scratch.text, time_zone);
                contains_ignoring_case(&scratch.text, &self.needle, &mut scratch.lowered)
            }
        }
    }
}

/// Buffers reused across cells while filtering.
#[derive(Default)]
struct Scratch {
    text: String,
    lowered: String,
}

fn contains_ignoring_case(haystack: &str, needle: &str, lowered: &mut String) -> bool {
    if haystack.is_ascii() && needle.is_ascii() {
        return haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle.as_bytes()));
    }
    lowered.clear();
    lowered.extend(haystack.chars().flat_map(char::to_lowercase));
    lowered.contains(needle)
}

/// The order rows are shown in: the order they arrived, or the rows a sort or filter picked,
/// by their index in the [`RowBuffer`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RowOrder {
    /// Every row, in the order the server sent them.
    #[default]
    Natural,
    /// These rows, in this order.
    Picked(Arc<[u32]>),
}

impl RowOrder {
    /// How many rows are shown, out of the `fetched` rows of the buffer.
    pub fn len(&self, fetched: usize) -> usize {
        match self {
            RowOrder::Natural => fetched,
            RowOrder::Picked(rows) => rows.len(),
        }
    }

    /// The buffer index of the row shown at `position`, or `None` past the end.
    pub fn row(&self, position: usize, fetched: usize) -> Option<usize> {
        match self {
            RowOrder::Natural => (position < fetched).then_some(position),
            RowOrder::Picked(rows) => rows.get(position).map(|&row| row as usize),
        }
    }

    /// The same order after the buffer rows `removed` (sorted, without repeats) were taken out
    /// and the rows after them moved up: removed rows leave it, the others keep their place.
    pub fn without_rows(&self, removed: &[usize]) -> RowOrder {
        match self {
            RowOrder::Natural => RowOrder::Natural,
            RowOrder::Picked(rows) => RowOrder::Picked(
                rows.iter()
                    .filter_map(|&row| {
                        let index = row as usize;
                        let before = removed.partition_point(|&r| r < index);
                        let gone = removed.get(before) == Some(&index);
                        // Fewer rows than before: the new index fits in 32 bits too.
                        (!gone).then(|| row - before as u32)
                    })
                    .collect(),
            ),
        }
    }
}

/// The rows of `rows` that pass `filter`, sorted by `sort`. Rows that compare equal keep the
/// order they arrived in. Returns `None` if `abandoned` is set before the work is done, which
/// lets a caller stop a computation whose result it no longer needs.
pub fn order_rows(
    rows: &RowBuffer,
    sort: Option<SortKey>,
    filter: Option<&RowFilter>,
    time_zone: &TimeZone,
    abandoned: &AtomicBool,
) -> Option<RowOrder> {
    if sort.is_none() && filter.is_none() {
        return Some(RowOrder::Natural);
    }
    let is_abandoned = || abandoned.load(AtomicOrdering::Relaxed);
    let mut picked: Vec<u32> = Vec::with_capacity(rows.len());
    let mut scratch = Scratch::default();
    for (index, row) in rows.rows().enumerate() {
        if index % CHECK_EVERY == 0 && is_abandoned() {
            return None;
        }
        let keep = filter.is_none_or(|filter| {
            row.values()
                .any(|value| filter.matches(value, time_zone, &mut scratch))
        });
        if keep {
            // The buffer never holds more rows than fit in a u32 (see the fetch limit).
            picked.push(u32::try_from(index).unwrap_or(u32::MAX));
        }
    }
    if let Some(SortKey { column, direction }) = sort {
        if is_abandoned() {
            return None;
        }
        let values: Vec<&Value> = rows.column_values(column).collect();
        let null = Value::Null;
        // Each row next to its value, so comparing reads one array instead of chasing indexes.
        // The row number breaks ties, which keeps the sort stable without a merge sort's
        // buffer.
        let mut keyed: Vec<(&Value, u32)> = picked
            .iter()
            .map(|&row| (values.get(row as usize).copied().unwrap_or(&null), row))
            .collect();
        keyed.sort_unstable_by(|(a, a_row), (b, b_row)| {
            let order = compare_values(a, b);
            match direction {
                SortDirection::Ascending => order,
                SortDirection::Descending => order.reverse(),
            }
            .then(a_row.cmp(b_row))
        });
        picked = keyed.into_iter().map(|(_, row)| row).collect();
    }
    if is_abandoned() {
        return None;
    }
    Some(RowOrder::Picked(picked.into()))
}

/// Compares two values the way `ORDER BY` does for most types: numbers by value, text by code
/// point (not by the database's collation), dates and times chronologically, `NULL` after
/// everything else. Values of different types order by type.
pub fn compare_values(a: &Value, b: &Value) -> Ordering {
    use Value::*;
    match (a, b) {
        (Null, Null) => Ordering::Equal,
        (Null, _) => Ordering::Greater,
        (_, Null) => Ordering::Less,
        (Bool(a), Bool(b)) => a.cmp(b),
        (Int2(_) | Int4(_) | Int8(_), Int2(_) | Int4(_) | Int8(_)) => integer(a).cmp(&integer(b)),
        (Numeric(a), Numeric(b)) => a.total_cmp(b),
        (Float4(a), Float4(b)) => compare_floats(f64::from(*a), f64::from(*b)),
        (Float8(a), Float8(b)) => compare_floats(*a, *b),
        (Text(a), Text(b))
        | (Json(a), Json(b))
        | (Jsonb(a), Jsonb(b))
        | (Enum(a), Enum(b))
        | (Unknown(a), Unknown(b)) => a.cmp(b),
        (Bytea(a), Bytea(b)) => a.cmp(b),
        (Date(a), Date(b)) => a.cmp(b),
        (Time(a), Time(b)) => a.cmp(b),
        // The time in UTC first, then the offset (east of Greenwich first), as PostgreSQL does.
        (TimeTz(a), TimeTz(b)) => timetz_key(a).cmp(&timetz_key(b)),
        (Timestamp(a), Timestamp(b)) => a.cmp(b),
        (TimestampTz(a), TimestampTz(b)) => a.cmp(b),
        (Interval(a), Interval(b)) => interval_span(a).cmp(&interval_span(b)),
        (Uuid(a), Uuid(b)) => a.cmp(b),
        (Array(a), Array(b)) => compare_arrays(a, b),
        (Range(a), Range(b)) => compare_ranges(a, b),
        (Multirange(a), Multirange(b)) => a
            .iter()
            .zip(b)
            .map(|(a, b)| compare_ranges(a, b))
            .find(|order| order.is_ne())
            .unwrap_or_else(|| a.len().cmp(&b.len())),
        (Inet(a), Inet(b)) | (Cidr(a), Cidr(b)) => compare_inet(a, b),
        (MacAddr(a), MacAddr(b)) => a.0.cmp(&b.0),
        (MacAddr8(a), MacAddr8(b)) => a.0.cmp(&b.0),
        _ => type_rank(a).cmp(&type_rank(b)),
    }
}

fn integer(value: &Value) -> i64 {
    match value {
        Value::Int2(v) => i64::from(*v),
        Value::Int4(v) => i64::from(*v),
        Value::Int8(v) => *v,
        _ => 0,
    }
}

/// Floats as PostgreSQL orders them: `NaN` after every number and equal to itself, `-0` equal
/// to `0`.
fn compare_floats(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
    }
}

fn timetz_key(value: &crate::value::TimeTz) -> (i64, i32) {
    let utc = value.time.micros() - i64::from(value.offset_seconds) * 1_000_000;
    (utc, -value.offset_seconds)
}

/// An interval's length for ordering, as PostgreSQL computes it: a month is 30 days and a day
/// 24 hours.
fn interval_span(interval: &crate::value::Interval) -> i128 {
    const DAY: i128 = 86_400_000_000;
    i128::from(interval.months) * 30 * DAY
        + i128::from(interval.days) * DAY
        + i128::from(interval.micros)
}

/// Arrays element by element, then the shorter first.
fn compare_arrays(a: &Array, b: &Array) -> Ordering {
    a.elements()
        .iter()
        .zip(b.elements())
        .map(|(a, b)| compare_values(a, b))
        .find(|order| order.is_ne())
        .unwrap_or_else(|| a.elements().len().cmp(&b.elements().len()))
}

/// Ranges: empty first, then by lower bound (unbounded first), then by upper bound
/// (unbounded last).
fn compare_ranges(a: &Range, b: &Range) -> Ordering {
    match (a, b) {
        (Range::Empty, Range::Empty) => Ordering::Equal,
        (Range::Empty, _) => Ordering::Less,
        (_, Range::Empty) => Ordering::Greater,
        (
            Range::Bounded {
                lower: a_lower,
                upper: a_upper,
            },
            Range::Bounded {
                lower: b_lower,
                upper: b_upper,
            },
        ) => compare_bounds(a_lower, b_lower, true)
            .then_with(|| compare_bounds(a_upper, b_upper, false)),
    }
}

fn compare_bounds(a: &Bound, b: &Bound, lower: bool) -> Ordering {
    let unbounded = if lower {
        Ordering::Less
    } else {
        Ordering::Greater
    };
    match (a, b) {
        (Bound::Unbounded, Bound::Unbounded) => Ordering::Equal,
        (Bound::Unbounded, _) => unbounded,
        (_, Bound::Unbounded) => unbounded.reverse(),
        (
            Bound::Inclusive(a_value) | Bound::Exclusive(a_value),
            Bound::Inclusive(b_value) | Bound::Exclusive(b_value),
        ) => {
            compare_values(a_value, b_value).then_with(|| {
                // At the same value, an inclusive lower bound starts earlier and an inclusive
                // upper bound ends later.
                let a_inclusive = matches!(a, Bound::Inclusive(_));
                let b_inclusive = matches!(b, Bound::Inclusive(_));
                let order = b_inclusive.cmp(&a_inclusive);
                if lower { order } else { order.reverse() }
            })
        }
    }
}

/// Addresses: IPv4 before IPv6, then by address, then by prefix length.
fn compare_inet(a: &Inet, b: &Inet) -> Ordering {
    let family = |inet: &Inet| u8::from(inet.addr().is_ipv6());
    family(a)
        .cmp(&family(b))
        .then_with(|| a.addr().cmp(&b.addr()))
        .then_with(|| a.bits().cmp(&b.bits()))
}

/// The order of values of different types, which a well-formed result never mixes in one
/// column.
fn type_rank(value: &Value) -> u8 {
    match value {
        Value::Bool(_) => 0,
        Value::Int2(_) | Value::Int4(_) | Value::Int8(_) => 1,
        Value::Numeric(_) => 2,
        Value::Float4(_) => 3,
        Value::Float8(_) => 4,
        Value::Text(_) => 5,
        Value::Bytea(_) => 6,
        Value::Date(_) => 7,
        Value::Time(_) => 8,
        Value::TimeTz(_) => 9,
        Value::Timestamp(_) => 10,
        Value::TimestampTz(_) => 11,
        Value::Interval(_) => 12,
        Value::Uuid(_) => 13,
        Value::Json(_) => 14,
        Value::Jsonb(_) => 15,
        Value::Array(_) => 16,
        Value::Enum(_) => 17,
        Value::Range(_) => 18,
        Value::Multirange(_) => 19,
        Value::Inet(_) => 20,
        Value::Cidr(_) => 21,
        Value::MacAddr(_) => 22,
        Value::MacAddr8(_) => 23,
        Value::Unknown(_) => 24,
        Value::Null => 25,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::Column;
    use crate::value::{Interval, TimeTz};
    use proptest::prelude::*;

    fn buffer(rows: Vec<Vec<Value>>) -> RowBuffer {
        let width = rows.first().map_or(0, Vec::len);
        let columns: Arc<[Column]> = (0..width)
            .map(|i| Column {
                name: format!("c{i}"),
                type_oid: 0,
                type_name: String::new(),
                table_oid: None,
                column_id: None,
                enum_labels: None,
            })
            .collect();
        let mut buffer = RowBuffer::new(columns);
        // Two chunks, so ordering works across them.
        let mut rows = rows;
        let tail = rows.split_off(rows.len() / 2);
        buffer.push(rows);
        buffer.push(tail);
        buffer
    }

    fn order(rows: &RowBuffer, sort: Option<SortKey>, filter: Option<&str>) -> Vec<usize> {
        let filter = filter.and_then(RowFilter::new);
        let order = order_rows(
            rows,
            sort,
            filter.as_ref(),
            &TimeZone::UTC,
            &AtomicBool::new(false),
        )
        .unwrap();
        (0..order.len(rows.len()))
            .map(|i| order.row(i, rows.len()).unwrap())
            .collect()
    }

    fn by(column: usize, direction: SortDirection) -> Option<SortKey> {
        Some(SortKey { column, direction })
    }

    fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    #[test]
    fn an_order_follows_removed_rows() {
        let picked = RowOrder::Picked(vec![4, 0, 2, 5, 1].into());
        assert_eq!(
            picked.without_rows(&[1, 2]),
            RowOrder::Picked(vec![2, 0, 3].into())
        );
        assert_eq!(picked.without_rows(&[]), picked);
        assert_eq!(RowOrder::Natural.without_rows(&[0]), RowOrder::Natural);
    }

    #[test]
    fn without_sort_or_filter_rows_keep_their_order() {
        let rows = buffer(vec![vec![Value::Int4(2)], vec![Value::Int4(1)]]);
        let natural = order_rows(&rows, None, None, &TimeZone::UTC, &AtomicBool::new(false));
        assert_eq!(natural, Some(RowOrder::Natural));
        assert_eq!(RowOrder::Natural.len(2), 2);
        assert_eq!(RowOrder::Natural.row(1, 2), Some(1));
        assert_eq!(RowOrder::Natural.row(2, 2), None);
        assert_eq!(RowOrder::default(), RowOrder::Natural);
    }

    #[test]
    fn sorting_puts_nulls_last_ascending_and_first_descending_and_is_stable() {
        let rows = buffer(vec![
            vec![Value::Int4(3), text("a")],
            vec![Value::Null, text("b")],
            vec![Value::Int8(1), text("c")],
            vec![Value::Int4(3), text("d")],
            vec![Value::Int2(-7), text("e")],
        ]);
        assert_eq!(
            order(&rows, by(0, SortDirection::Ascending), None),
            [4, 2, 0, 3, 1]
        );
        assert_eq!(
            order(&rows, by(0, SortDirection::Descending), None),
            [1, 0, 3, 2, 4]
        );
        assert_eq!(
            order(&rows, by(1, SortDirection::Descending), None),
            [4, 3, 2, 1, 0]
        );
        // A column past the last one sorts nothing out of order.
        assert_eq!(
            order(&rows, by(9, SortDirection::Ascending), None),
            [0, 1, 2, 3, 4]
        );
    }

    #[test]
    fn the_filter_ignores_case_matches_any_column_and_never_null() {
        let rows = buffer(vec![
            vec![text("Alpha"), Value::Int4(10)],
            vec![text("beta"), Value::Null],
            vec![Value::Null, Value::Int4(210)],
            vec![text("ÄRGER"), Value::Int4(5)],
            vec![Value::Jsonb("{\"k\": \"Ärger\"}".into()), Value::Int4(6)],
        ]);
        assert_eq!(order(&rows, None, Some("ALP")), [0]);
        assert_eq!(order(&rows, None, Some(" 10 ")), [0, 2]);
        assert_eq!(order(&rows, None, Some("är")), [3, 4]);
        assert_eq!(order(&rows, None, Some("null")), Vec::<usize>::new());
        assert_eq!(order(&rows, None, Some("   ")), [0, 1, 2, 3, 4]);
        assert_eq!(
            order(&rows, by(1, SortDirection::Descending), Some("a")),
            [1, 0]
        );
        assert_eq!(RowFilter::new("  x ").unwrap().text(), "x");
        assert!(RowFilter::new("").is_none());
    }

    #[test]
    fn abandoned_work_returns_nothing() {
        let rows = buffer(vec![vec![Value::Int4(1)], vec![Value::Int4(2)]]);
        let abandoned = AtomicBool::new(true);
        assert_eq!(
            order_rows(
                &rows,
                by(0, SortDirection::Ascending),
                None,
                &TimeZone::UTC,
                &abandoned
            ),
            None
        );
    }

    #[test]
    fn values_compare_like_order_by() {
        use Ordering::*;
        let cases = [
            (Value::Bool(false), Value::Bool(true), Less),
            (Value::Int2(5), Value::Int8(4), Greater),
            (
                Value::Numeric("10.5".parse().unwrap()),
                Value::Numeric("9.75".parse().unwrap()),
                Greater,
            ),
            (
                Value::Float8(f64::NAN),
                Value::Float8(f64::INFINITY),
                Greater,
            ),
            (Value::Float4(f32::NAN), Value::Float4(f32::NAN), Equal),
            (Value::Float8(-0.0), Value::Float8(0.0), Equal),
            (Value::Float8(1.0), Value::Float8(f64::NAN), Less),
            (text("B"), text("a"), Less),
            (Value::Bytea(vec![1, 2]), Value::Bytea(vec![1, 3]), Less),
            (
                Value::Date("2024-01-02".parse().unwrap()),
                Value::Date("2023-12-31".parse().unwrap()),
                Greater,
            ),
            (
                Value::Time("10:00:00".parse().unwrap()),
                Value::Time("09:00:00".parse().unwrap()),
                Greater,
            ),
            (
                Value::Timestamp("2024-01-01 00:00:00".parse().unwrap()),
                Value::Timestamp("2024-01-01 00:00:01".parse().unwrap()),
                Less,
            ),
            (
                Value::TimestampTz("2024-01-01 00:00:00+02".parse().unwrap()),
                Value::TimestampTz("2023-12-31 23:00:00+00".parse().unwrap()),
                Less,
            ),
            (
                Value::Interval("1 mon".parse().unwrap()),
                Value::Interval("29 days".parse().unwrap()),
                Greater,
            ),
            (
                Value::Interval("1 mon".parse().unwrap()),
                Value::Interval("30 days".parse().unwrap()),
                Equal,
            ),
            (
                Value::Interval(Interval::NEG_INFINITY),
                Value::Interval(Interval::default()),
                Less,
            ),
            (
                Value::Uuid("00000000-0000-0000-0000-000000000002".parse().unwrap()),
                Value::Uuid("00000000-0000-0000-0000-000000000001".parse().unwrap()),
                Greater,
            ),
            (Value::Json("[1]".into()), Value::Json("[2]".into()), Less),
            (Value::Enum("b".into()), Value::Enum("a".into()), Greater),
            (
                Value::Unknown("(1,2)".into()),
                Value::Unknown("(1,2)".into()),
                Equal,
            ),
            (
                Value::Inet(Inet::parse("10.0.0.1").unwrap()),
                Value::Inet(Inet::parse("::1").unwrap()),
                Less,
            ),
            (
                Value::Cidr(Inet::parse("10.0.0.0/8").unwrap()),
                Value::Cidr(Inet::parse("10.0.0.0/16").unwrap()),
                Less,
            ),
            (
                Value::MacAddr("08:00:2b:01:02:03".parse().unwrap()),
                Value::MacAddr("08:00:2b:01:02:04".parse().unwrap()),
                Less,
            ),
            (
                Value::MacAddr8("08:00:2b:01:02:03:04:05".parse().unwrap()),
                Value::MacAddr8("08:00:2b:01:02:03:04:05".parse().unwrap()),
                Equal,
            ),
            (Value::Int4(1), text("1"), Less),
            (Value::Null, Value::Int4(1), Greater),
            (Value::Int4(1), Value::Null, Less),
            (Value::Null, Value::Null, Equal),
        ];
        for (a, b, expected) in cases {
            assert_eq!(compare_values(&a, &b), expected, "{a:?} vs {b:?}");
            assert_eq!(compare_values(&b, &a), expected.reverse(), "{b:?} vs {a:?}");
        }
    }

    #[test]
    fn times_with_time_zones_compare_in_utc_then_by_offset() {
        let timetz = |t: &str| Value::TimeTz(t.parse::<TimeTz>().unwrap());
        // 12:00+02 is 10:00 UTC, before 11:00+00.
        assert_eq!(
            compare_values(&timetz("12:00:00+02"), &timetz("11:00:00+00")),
            Ordering::Less
        );
        // Same instant: the zone further east sorts first.
        assert_eq!(
            compare_values(&timetz("12:00:00+02"), &timetz("10:00:00+00")),
            Ordering::Less
        );
        assert_eq!(
            compare_values(&timetz("10:00:00+00"), &timetz("10:00:00+00")),
            Ordering::Equal
        );
    }

    #[test]
    fn arrays_and_ranges_compare_element_by_element_and_bound_by_bound() {
        let array = |values: &[i32]| {
            Value::Array(Array::from_elements(
                values.iter().map(|&v| Value::Int4(v)).collect(),
            ))
        };
        assert_eq!(
            compare_values(&array(&[1, 2]), &array(&[1, 3])),
            Ordering::Less
        );
        assert_eq!(
            compare_values(&array(&[1, 2]), &array(&[1])),
            Ordering::Greater
        );
        assert_eq!(compare_values(&array(&[]), &array(&[])), Ordering::Equal);

        let inclusive = |v: i32| Bound::Inclusive(Box::new(Value::Int4(v)));
        let exclusive = |v: i32| Bound::Exclusive(Box::new(Value::Int4(v)));
        let range = |lower, upper| Range::Bounded { lower, upper };
        let ordered = [
            Range::Empty,
            range(Bound::Unbounded, inclusive(5)),
            range(inclusive(1), exclusive(5)),
            range(inclusive(1), inclusive(5)),
            range(inclusive(1), Bound::Unbounded),
            range(exclusive(1), exclusive(5)),
            range(inclusive(2), exclusive(3)),
        ];
        for (i, a) in ordered.iter().enumerate() {
            for (j, b) in ordered.iter().enumerate() {
                assert_eq!(
                    compare_values(&Value::Range(a.clone()), &Value::Range(b.clone())),
                    i.cmp(&j),
                    "{a:?} vs {b:?}"
                );
            }
        }
        let multi = |ranges: Vec<Range>| Value::Multirange(ranges);
        assert_eq!(
            compare_values(
                &multi(vec![range(inclusive(1), exclusive(2))]),
                &multi(vec![range(inclusive(1), exclusive(2)), Range::Empty])
            ),
            Ordering::Less
        );
        assert_eq!(
            compare_values(
                &multi(vec![range(inclusive(3), exclusive(4))]),
                &multi(vec![range(inclusive(1), exclusive(2))])
            ),
            Ordering::Greater
        );
    }

    proptest! {
        #[test]
        fn sorted_integers_match_a_plain_sort(values in proptest::collection::vec(proptest::option::of(-1000i64..1000), 1..60)) {
            let rows = buffer(values.iter().map(|v| vec![v.map_or(Value::Null, Value::Int8)]).collect());
            let sorted: Vec<Option<i64>> = order(&rows, by(0, SortDirection::Ascending), None)
                .into_iter()
                .map(|i| values[i])
                .collect();
            let mut expected: Vec<Option<i64>> = values.iter().copied().filter(Option::is_some).collect();
            expected.sort();
            expected.extend(values.iter().filter(|v| v.is_none()));
            prop_assert_eq!(sorted, expected);
        }

        #[test]
        fn filtering_keeps_exactly_the_matching_rows(values in proptest::collection::vec("[a-cA-C]{0,4}", 1..40), needle in "[a-c]{1,2}") {
            let rows = buffer(values.iter().map(|v| vec![text(v)]).collect());
            let kept = order(&rows, None, Some(&needle));
            let expected: Vec<usize> = values
                .iter()
                .enumerate()
                .filter(|(_, v)| v.to_lowercase().contains(&needle))
                .map(|(i, _)| i)
                .collect();
            prop_assert_eq!(kept, expected);
        }
    }
}
