//! Arrays, ranges and multiranges: their structure, and the literal syntax PostgreSQL uses for
//! them in text form.

use std::fmt::{self, Write};

use super::Value;

/// One dimension of an array: how many elements, and the index of the first one (1 unless the
/// array was built with explicit bounds, as in `'[0:2]={1,2,3}'`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ArrayDim {
    /// Number of elements along this dimension.
    pub len: usize,
    /// Index of the first element.
    pub lower_bound: i32,
}

/// An array of any number of dimensions. The elements are stored flat, in row-major order;
/// any of them can be [`Value::Null`].
#[derive(Clone, Debug, PartialEq)]
pub struct Array {
    dims: Vec<ArrayDim>,
    elements: Vec<Value>,
}

impl Array {
    /// An array with these dimensions and elements, if the number of elements is the product
    /// of the dimension lengths. An empty array has no dimensions.
    pub fn new(dims: Vec<ArrayDim>, elements: Vec<Value>) -> Option<Array> {
        let count = dims
            .iter()
            .try_fold(1_usize, |count, dim| count.checked_mul(dim.len))?;
        let count = if dims.is_empty() { 0 } else { count };
        let no_empty_dims = dims.iter().all(|dim| dim.len > 0);
        (count == elements.len() && no_empty_dims).then_some(Array { dims, elements })
    }

    /// A one-dimensional array indexed from 1.
    pub fn from_elements(elements: Vec<Value>) -> Array {
        let dims = if elements.is_empty() {
            Vec::new()
        } else {
            vec![ArrayDim {
                len: elements.len(),
                lower_bound: 1,
            }]
        };
        Array { dims, elements }
    }

    /// The dimensions, outermost first. Empty for an empty array.
    pub fn dims(&self) -> &[ArrayDim] {
        &self.dims
    }

    /// The elements in row-major order.
    pub fn elements(&self) -> &[Value] {
        &self.elements
    }

    /// Writes the array literal: `{1,2,NULL}`, `{{1,2},{3,4}}`, with the bounds in front when
    /// one isn't 1 (`[0:1]={a,b}`). `element` writes an element's text form, which is quoted
    /// when needed.
    pub(super) fn write_text<W: Write>(
        &self,
        out: &mut W,
        element: &mut impl FnMut(&Value, &mut String) -> fmt::Result,
    ) -> fmt::Result {
        if self.dims.is_empty() {
            return out.write_str("{}");
        }
        if self.dims.iter().any(|dim| dim.lower_bound != 1) {
            for dim in &self.dims {
                let upper = i64::from(dim.lower_bound) + dim.len as i64 - 1;
                write!(out, "[{}:{upper}]", dim.lower_bound)?;
            }
            out.write_char('=')?;
        }
        let mut scratch = String::new();
        self.write_level(out, 0, &mut 0, element, &mut scratch)
    }

    fn write_level<W: Write>(
        &self,
        out: &mut W,
        level: usize,
        next: &mut usize,
        element: &mut impl FnMut(&Value, &mut String) -> fmt::Result,
        scratch: &mut String,
    ) -> fmt::Result {
        out.write_char('{')?;
        for i in 0..self.dims[level].len {
            if i != 0 {
                out.write_char(',')?;
            }
            if level + 1 < self.dims.len() {
                self.write_level(out, level + 1, next, element, scratch)?;
            } else {
                match &self.elements[*next] {
                    Value::Null => out.write_str("NULL")?,
                    value => {
                        scratch.clear();
                        element(value, scratch)?;
                        write_array_element(out, scratch)?;
                    }
                }
                *next += 1;
            }
        }
        out.write_char('}')
    }
}

/// Whitespace as PostgreSQL's array parser sees it.
fn is_array_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0B' | '\x0C')
}

/// An element in an array literal, quoted when it is empty, is `NULL` in any case, or contains
/// braces, quotes, backslashes, the delimiter or whitespace.
fn write_array_element<W: Write>(out: &mut W, text: &str) -> fmt::Result {
    let quote = text.is_empty()
        || text.eq_ignore_ascii_case("NULL")
        || text
            .chars()
            .any(|c| matches!(c, '{' | '}' | '"' | '\\' | ',') || is_array_space(c));
    write_escaped(out, text, quote, |c| matches!(c, '"' | '\\'), '\\')
}

/// A range bound, quoted when it is empty or contains quotes, backslashes, parentheses,
/// brackets, commas or whitespace. Quotes and backslashes are doubled, as PostgreSQL does.
fn write_range_bound<W: Write>(out: &mut W, text: &str) -> fmt::Result {
    let quote = text.is_empty()
        || text
            .chars()
            .any(|c| matches!(c, '"' | '\\' | '(' | ')' | '[' | ']' | ',') || is_array_space(c));
    write_escaped(out, text, quote, |c| matches!(c, '"' | '\\'), '\0')
}

/// Writes `text`, in double quotes if `quote`. Characters that `needs_escape` get `escape`
/// written before them, or are doubled when `escape` is `'\0'`.
fn write_escaped<W: Write>(
    out: &mut W,
    text: &str,
    quote: bool,
    needs_escape: impl Fn(char) -> bool,
    escape: char,
) -> fmt::Result {
    if !quote {
        return out.write_str(text);
    }
    out.write_char('"')?;
    let mut rest = text;
    while let Some(at) = rest.find(&needs_escape) {
        out.write_str(&rest[..at])?;
        let c = rest[at..].chars().next().ok_or(fmt::Error)?;
        out.write_char(if escape == '\0' { c } else { escape })?;
        out.write_char(c)?;
        rest = &rest[at + c.len_utf8()..];
    }
    out.write_str(rest)?;
    out.write_char('"')
}

/// One end of a non-empty range.
#[derive(Clone, Debug, PartialEq)]
pub enum Bound {
    /// No limit on this side.
    Unbounded,
    /// The value belongs to the range: `[` or `]`.
    Inclusive(Box<Value>),
    /// The value is just outside the range: `(` or `)`.
    Exclusive(Box<Value>),
}

/// A range value: `empty`, or a lower and an upper bound.
#[derive(Clone, Debug, PartialEq)]
pub enum Range {
    /// The empty range.
    Empty,
    /// A range with two bounds, either of which can be unbounded.
    Bounded {
        /// The lower bound.
        lower: Bound,
        /// The upper bound.
        upper: Bound,
    },
}

impl Range {
    /// Writes the range literal: `empty`, `[1,10)`, `(,5]`, with bound values quoted when
    /// needed (`["2024-01-01 00:00:00",)`). `bound` writes a bound value's text form.
    pub(super) fn write_text<W: Write>(
        &self,
        out: &mut W,
        bound: &mut impl FnMut(&Value, &mut String) -> fmt::Result,
    ) -> fmt::Result {
        let (lower, upper) = match self {
            Range::Empty => return out.write_str("empty"),
            Range::Bounded { lower, upper } => (lower, upper),
        };
        let mut scratch = String::new();
        let mut side = |out: &mut W, which: &Bound| -> fmt::Result {
            match which {
                Bound::Unbounded => Ok(()),
                Bound::Inclusive(value) | Bound::Exclusive(value) => {
                    scratch.clear();
                    bound(value, &mut scratch)?;
                    write_range_bound(out, &scratch)
                }
            }
        };
        out.write_char(if matches!(lower, Bound::Inclusive(_)) {
            '['
        } else {
            '('
        })?;
        side(out, lower)?;
        out.write_char(',')?;
        side(out, upper)?;
        out.write_char(if matches!(upper, Bound::Inclusive(_)) {
            ']'
        } else {
            ')'
        })
    }
}

/// An array literal split into its structure and the text of each element, before the elements
/// are read as their type. `None` elements are `NULL`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArrayLiteral {
    /// The dimensions, outermost first; empty for `{}`.
    pub dims: Vec<ArrayDim>,
    /// Each element's text, in row-major order.
    pub elements: Vec<Option<String>>,
}

/// Splits an array literal as PostgreSQL prints it, with `,` between elements: optional
/// explicit bounds (`[0:1]=`), nested braces, and elements that are bare, `NULL`, or quoted
/// with backslash escapes. Returns `None` for anything malformed or not rectangular.
pub fn parse_array_literal(text: &str) -> Option<ArrayLiteral> {
    let text = text.trim_matches(is_array_space);
    let (bounds, body) = match text.strip_prefix('[') {
        Some(_) => {
            let (bounds, body) = text.split_once('=')?;
            (
                Some(parse_bounds(bounds)?),
                body.trim_start_matches(is_array_space),
            )
        }
        None => (None, text),
    };
    let mut parser = ArrayParser {
        chars: body.chars().peekable(),
    };
    let top = parser.list()?;
    parser.skip_space();
    if parser.chars.next().is_some() {
        return None;
    }
    let mut lens = Vec::new();
    let mut elements = Vec::new();
    if !top.is_empty() {
        let mut node = &top;
        loop {
            lens.push(node.len());
            match node.first() {
                Some(Node::List(inner)) => node = inner,
                _ => break,
            }
        }
        flatten(&top, &lens, &mut elements)?;
    }
    let dims: Vec<ArrayDim> = match bounds {
        Some(bounds) => {
            if bounds.len() != lens.len() {
                return None;
            }
            bounds
                .into_iter()
                .zip(&lens)
                .map(|((lower, upper), &len)| {
                    let expected = usize::try_from(i64::from(upper) - i64::from(lower) + 1).ok()?;
                    (expected == len).then_some(ArrayDim {
                        len,
                        lower_bound: lower,
                    })
                })
                .collect::<Option<_>>()?
        }
        None => lens
            .into_iter()
            .map(|len| ArrayDim {
                len,
                lower_bound: 1,
            })
            .collect(),
    };
    Some(ArrayLiteral { dims, elements })
}

/// Checks that `nodes` is rectangular with these dimension lengths and collects its elements.
fn flatten(nodes: &[Node], lens: &[usize], out: &mut Vec<Option<String>>) -> Option<()> {
    let (&len, inner_lens) = lens.split_first()?;
    if nodes.len() != len {
        return None;
    }
    for node in nodes {
        match (node, inner_lens.is_empty()) {
            (Node::Element(element), true) => out.push(element.clone()),
            (Node::List(inner), false) => flatten(inner, inner_lens, out)?,
            _ => return None,
        }
    }
    Some(())
}

/// `[lo:hi][lo:hi]` into pairs.
fn parse_bounds(text: &str) -> Option<Vec<(i32, i32)>> {
    let mut bounds = Vec::new();
    let mut rest = text.trim_end_matches(is_array_space);
    while let Some(after) = rest.strip_prefix('[') {
        let (inner, tail) = after.split_once(']')?;
        let (lower, upper) = inner.split_once(':')?;
        bounds.push((lower.trim().parse().ok()?, upper.trim().parse().ok()?));
        rest = tail;
    }
    (rest.is_empty() && !bounds.is_empty()).then_some(bounds)
}

enum Node {
    Element(Option<String>),
    List(Vec<Node>),
}

struct ArrayParser<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
}

impl ArrayParser<'_> {
    fn skip_space(&mut self) {
        while self.chars.next_if(|&c| is_array_space(c)).is_some() {}
    }

    /// One `{...}`. Only the outermost list may be empty.
    fn list(&mut self) -> Option<Vec<Node>> {
        self.skip_space();
        self.chars.next_if_eq(&'{')?;
        let mut nodes = Vec::new();
        self.skip_space();
        if self.chars.next_if_eq(&'}').is_some() {
            return Some(nodes);
        }
        loop {
            self.skip_space();
            if self.chars.peek() == Some(&'{') {
                let inner = self.list()?;
                if inner.is_empty() {
                    return None;
                }
                nodes.push(Node::List(inner));
            } else {
                nodes.push(Node::Element(self.element()?));
            }
            self.skip_space();
            match self.chars.next()? {
                ',' => {}
                '}' => return Some(nodes),
                _ => return None,
            }
        }
    }

    /// A quoted or bare element. A bare `NULL` (any case) is `None`.
    fn element(&mut self) -> Option<Option<String>> {
        let mut value = String::new();
        if self.chars.next_if_eq(&'"').is_some() {
            loop {
                match self.chars.next()? {
                    '"' => return Some(Some(value)),
                    '\\' => value.push(self.chars.next()?),
                    c => value.push(c),
                }
            }
        }
        // Bare text runs to the next `,` or `}`; trailing whitespace that isn't escaped is
        // dropped.
        let mut escaped = false;
        let mut kept = 0;
        while let Some(&c) = self.chars.peek() {
            match c {
                ',' | '}' => break,
                '{' | '"' => return None,
                _ => {}
            }
            self.chars.next();
            if c == '\\' {
                value.push(self.chars.next()?);
                escaped = true;
                kept = value.len();
            } else {
                value.push(c);
                if !is_array_space(c) {
                    kept = value.len();
                }
            }
        }
        value.truncate(kept);
        if value.is_empty() {
            return None;
        }
        if !escaped && value.eq_ignore_ascii_case("NULL") {
            return Some(None);
        }
        Some(Some(value))
    }
}

/// A range literal split into its bounds' text, before the bounds are read as their type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RangeLiteral {
    /// `empty`.
    Empty,
    /// Two bounds; `None` is unbounded.
    Bounded {
        /// The lower bound's text.
        lower: Option<String>,
        /// Whether the lower bound is inclusive (`[`).
        lower_inclusive: bool,
        /// The upper bound's text.
        upper: Option<String>,
        /// Whether the upper bound is inclusive (`]`).
        upper_inclusive: bool,
    },
}

/// Splits a range literal as PostgreSQL prints it: `empty`, or brackets around two bounds,
/// either of which may be missing (unbounded), bare, or quoted.
pub fn parse_range_literal(text: &str) -> Option<RangeLiteral> {
    let (range, rest) = parse_range_prefix(text.trim())?;
    rest.trim().is_empty().then_some(range)
}

/// Splits a multirange literal as PostgreSQL prints it: `{}` or `{[1,3),[5,7)}`.
pub fn parse_multirange_literal(text: &str) -> Option<Vec<RangeLiteral>> {
    let inner = text.trim().strip_prefix('{')?.strip_suffix('}')?.trim();
    let mut ranges = Vec::new();
    let mut rest = inner;
    while !rest.is_empty() {
        let (range, tail) = parse_range_prefix(rest)?;
        ranges.push(range);
        let tail = tail.trim_start();
        rest = match tail.strip_prefix(',') {
            Some(next) => next.trim_start(),
            None if tail.is_empty() => tail,
            None => return None,
        };
        if tail.starts_with(',') && rest.is_empty() {
            return None;
        }
    }
    Some(ranges)
}

/// Reads one range at the start of `text`; returns it and the rest.
fn parse_range_prefix(text: &str) -> Option<(RangeLiteral, &str)> {
    if text
        .get(..5)
        .is_some_and(|word| word.eq_ignore_ascii_case("empty"))
    {
        return Some((RangeLiteral::Empty, &text[5..]));
    }
    let lower_inclusive = match text.chars().next()? {
        '[' => true,
        '(' => false,
        _ => return None,
    };
    let (lower, rest) = parse_range_bound(&text[1..])?;
    let rest = rest.strip_prefix(',')?;
    let (upper, rest) = parse_range_bound(rest)?;
    let upper_inclusive = match rest.chars().next()? {
        ']' => true,
        ')' => false,
        _ => return None,
    };
    Some((
        RangeLiteral::Bounded {
            lower,
            lower_inclusive,
            upper,
            upper_inclusive,
        },
        &rest[1..],
    ))
}

/// One bound, up to the `,` or closing bracket after it. Nothing at all is unbounded; quoted
/// parts may contain anything, with `""` or a backslash for a quote.
fn parse_range_bound(text: &str) -> Option<(Option<String>, &str)> {
    let mut value = String::new();
    let mut present = false;
    let mut chars = text.char_indices().peekable();
    while let Some(&(at, c)) = chars.peek() {
        match c {
            ',' | ')' | ']' => {
                return Some((present.then_some(value), &text[at..]));
            }
            '"' => {
                present = true;
                chars.next();
                loop {
                    let (_, c) = chars.next()?;
                    match c {
                        '"' if chars.next_if(|&(_, c)| c == '"').is_some() => value.push('"'),
                        '"' => break,
                        '\\' => value.push(chars.next()?.1),
                        c => value.push(c),
                    }
                }
            }
            '\\' => {
                present = true;
                chars.next();
                value.push(chars.next()?.1);
            }
            '(' | '[' => return None,
            c => {
                present = true;
                chars.next();
                value.push(c);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn dims(lens: &[(usize, i32)]) -> Vec<ArrayDim> {
        lens.iter()
            .map(|&(len, lower_bound)| ArrayDim { len, lower_bound })
            .collect()
    }

    fn strings(items: &[Option<&str>]) -> Vec<Option<String>> {
        items.iter().map(|i| i.map(str::to_owned)).collect()
    }

    #[test]
    fn splits_array_literals() {
        let parsed = parse_array_literal(r#"{1,NULL,"NULL","a\"b\\c",  x y  ,""}"#).unwrap();
        assert_eq!(parsed.dims, dims(&[(6, 1)]));
        assert_eq!(
            parsed.elements,
            strings(&[
                Some("1"),
                None,
                Some("NULL"),
                Some("a\"b\\c"),
                Some("x y"),
                Some("")
            ])
        );
        let nested = parse_array_literal("[0:1][-1:1]={{1,2,3},{4,5,6}}").unwrap();
        assert_eq!(nested.dims, dims(&[(2, 0), (3, -1)]));
        assert_eq!(nested.elements.len(), 6);
        assert_eq!(
            parse_array_literal("{}"),
            Some(ArrayLiteral {
                dims: Vec::new(),
                elements: Vec::new()
            })
        );
        assert_eq!(
            parse_array_literal(r"{a\,b}").unwrap().elements,
            strings(&[Some("a,b")])
        );
        assert_eq!(
            parse_array_literal(r"{nul\l}").unwrap().elements,
            strings(&[Some("null")])
        );
    }

    #[test]
    fn rejects_malformed_array_literals() {
        for bad in [
            "",
            "{",
            "1,2",
            "{1,2",
            "{{1,2},{3}}",
            "{{1,2},3}",
            "{1,{2}}",
            "{1,,2}",
            "{1}x",
            "{{}}",
            "[1:3]={1,2}",
            "[1:2][1:2]={1,2}",
            "[1:2={1,2}",
            "[a:b]={1}",
            "{\"a}",
            "{a\"b\"}",
        ] {
            assert_eq!(parse_array_literal(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn array_shape_must_match_the_elements() {
        assert!(Array::new(dims(&[(2, 1), (2, 1)]), vec![Value::Null; 4]).is_some());
        assert!(Array::new(dims(&[(2, 1)]), vec![Value::Null; 3]).is_none());
        assert!(Array::new(dims(&[(0, 1)]), Vec::new()).is_none());
        assert!(Array::new(Vec::new(), Vec::new()).is_some());
        assert!(Array::new(Vec::new(), vec![Value::Null]).is_none());
        let array = Array::from_elements(vec![Value::Bool(true)]);
        assert_eq!(array.dims(), dims(&[(1, 1)]));
        assert_eq!(array.elements(), [Value::Bool(true)]);
        assert!(Array::from_elements(Vec::new()).dims().is_empty());
    }

    #[test]
    fn splits_range_literals() {
        assert_eq!(parse_range_literal("empty"), Some(RangeLiteral::Empty));
        assert_eq!(parse_range_literal("EMPTY"), Some(RangeLiteral::Empty));
        assert_eq!(
            parse_range_literal(r#"["a""b","c\\d")"#),
            Some(RangeLiteral::Bounded {
                lower: Some("a\"b".into()),
                lower_inclusive: true,
                upper: Some("c\\d".into()),
                upper_inclusive: false,
            })
        );
        assert_eq!(
            parse_range_literal("(,5]"),
            Some(RangeLiteral::Bounded {
                lower: None,
                lower_inclusive: false,
                upper: Some("5".into()),
                upper_inclusive: true,
            })
        );
        assert_eq!(
            parse_range_literal(r#"("",)"#),
            Some(RangeLiteral::Bounded {
                lower: Some(String::new()),
                lower_inclusive: false,
                upper: None,
                upper_inclusive: false,
            })
        );
        for bad in [
            "", "[1,2", "1,2)", "[1;2)", "[1,2)x", "[(1,2)", "[\"1,2)", "[\\",
        ] {
            assert_eq!(parse_range_literal(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn splits_multirange_literals() {
        assert_eq!(parse_multirange_literal("{}"), Some(Vec::new()));
        let ranges = parse_multirange_literal("{[1,3),[5,7)}").unwrap();
        assert_eq!(ranges.len(), 2);
        for bad in ["", "{", "{[1,3)", "{[1,3),}", "{[1,3) [5,7)}", "[1,3)"] {
            assert_eq!(parse_multirange_literal(bad), None, "{bad:?}");
        }
    }

    fn text(value: &Value) -> String {
        value.to_text(&jiff::tz::TimeZone::UTC)
    }

    proptest! {
        #[test]
        fn array_literals_round_trip(
            items in proptest::collection::vec(proptest::option::of(".*"), 1..8),
            lower_bound in -5..5_i32,
        ) {
            let elements: Vec<Value> = items
                .iter()
                .map(|item| item.clone().map_or(Value::Null, Value::Text))
                .collect();
            let array = Array::new(dims(&[(elements.len(), lower_bound)]), elements).unwrap();
            let literal = parse_array_literal(&text(&Value::Array(array))).unwrap();
            prop_assert_eq!(literal.dims, dims(&[(items.len(), lower_bound)]));
            prop_assert_eq!(literal.elements, items);
        }

        #[test]
        fn range_literals_round_trip(
            lower in proptest::option::of(".*"),
            upper in proptest::option::of(".*"),
            lower_inclusive: bool,
            upper_inclusive: bool,
        ) {
            let bound = |text: &Option<String>, inclusive: bool| match text {
                None => Bound::Unbounded,
                Some(text) if inclusive => Bound::Inclusive(Box::new(Value::Text(text.clone()))),
                Some(text) => Bound::Exclusive(Box::new(Value::Text(text.clone()))),
            };
            let range = Range::Bounded {
                lower: bound(&lower, lower_inclusive),
                upper: bound(&upper, upper_inclusive),
            };
            let literal = parse_range_literal(&text(&Value::Range(range))).unwrap();
            prop_assert_eq!(literal, RangeLiteral::Bounded {
                lower_inclusive: lower_inclusive && lower.is_some(),
                upper_inclusive: upper_inclusive && upper.is_some(),
                lower,
                upper,
            });
        }
    }
}
