//! Exact decimal numbers: PostgreSQL's `numeric`.

use std::fmt;
use std::str::FromStr;

/// The largest decimal exponent [`Numeric::from_str`] accepts, so that `1e999999999` can't
/// allocate gigabytes. PostgreSQL itself allows at most 131072 digits before the point.
const MAX_EXPONENT: i64 = 200_000;

/// A `numeric` value, exact: every digit PostgreSQL sent, never rounded through a float.
///
/// Finite values keep their scale, so `1.50` stays `1.50`. `numeric` also has `NaN` and, since
/// PostgreSQL 14, `Infinity` and `-Infinity`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Numeric(Repr);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Repr {
    NaN,
    Infinity,
    NegInfinity,
    /// The canonical text: `-?(0|[1-9][0-9]*)(\.[0-9]+)?`, never a negative zero.
    Finite(Box<str>),
}

/// Why text is not a `numeric`.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a numeric value")]
pub struct ParseNumericError;

impl Numeric {
    /// Not a number.
    pub const NAN: Numeric = Numeric(Repr::NaN);
    /// Positive infinity.
    pub const INFINITY: Numeric = Numeric(Repr::Infinity);
    /// Negative infinity.
    pub const NEG_INFINITY: Numeric = Numeric(Repr::NegInfinity);

    /// A finite number from its canonical text, as PostgreSQL prints it: an optional `-`, the
    /// integer digits without leading zeros (`0` for none) and optionally `.` and the fraction
    /// digits. Negative zero is not canonical: PostgreSQL never prints it.
    ///
    /// Returns `None` for any other text; [`Numeric::from_str`] accepts more spellings.
    pub fn finite(canonical: String) -> Option<Numeric> {
        is_canonical(&canonical).then(|| Numeric(Repr::Finite(canonical.into_boxed_str())))
    }

    /// The text form, exactly as PostgreSQL prints it: `NaN`, `Infinity`, `-Infinity` or the
    /// digits.
    pub fn as_str(&self) -> &str {
        match &self.0 {
            Repr::NaN => "NaN",
            Repr::Infinity => "Infinity",
            Repr::NegInfinity => "-Infinity",
            Repr::Finite(text) => text,
        }
    }

    /// Whether this is neither `NaN` nor an infinity.
    pub fn is_finite(&self) -> bool {
        matches!(self.0, Repr::Finite(_))
    }

    /// Whether this is `NaN`.
    pub fn is_nan(&self) -> bool {
        matches!(self.0, Repr::NaN)
    }
}

impl fmt::Display for Numeric {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Accepts what PostgreSQL's `numeric` input accepts: an optional sign, digits with an optional
/// point, an optional exponent (`1.5e3`), and `NaN`, `Infinity` or `inf` in any case. Surrounding
/// whitespace is ignored. The result is canonical, so `+007.50` becomes `7.50`.
impl FromStr for Numeric {
    type Err = ParseNumericError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim();
        let (negative, unsigned) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };
        if unsigned.eq_ignore_ascii_case("infinity") || unsigned.eq_ignore_ascii_case("inf") {
            return Ok(if negative {
                Numeric::NEG_INFINITY
            } else {
                Numeric::INFINITY
            });
        }
        if text.eq_ignore_ascii_case("nan") {
            return Ok(Numeric::NAN);
        }
        let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
            Some(at) => {
                let exponent: i64 = unsigned[at + 1..].parse().map_err(|_| ParseNumericError)?;
                if exponent.abs() > MAX_EXPONENT {
                    return Err(ParseNumericError);
                }
                (&unsigned[..at], exponent)
            }
            None => (unsigned, 0),
        };
        let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
        if integer.is_empty() && fraction.is_empty()
            || !all_digits(integer)
            || !all_digits(fraction)
        {
            return Err(ParseNumericError);
        }
        Ok(from_digits(negative, integer, fraction, exponent))
    }
}

/// Builds the canonical form of `±integer.fraction × 10^exponent`, keeping the scale the way
/// PostgreSQL does: `max(0, fraction digits − exponent)`.
fn from_digits(negative: bool, integer: &str, fraction: &str, exponent: i64) -> Numeric {
    let digits: String = [integer, fraction].concat();
    // Where the point goes in `digits`.
    let point = integer.len() as i64 + exponent;
    let (int_part, frac_part) = if point <= 0 {
        let zeros = "0".repeat(point.unsigned_abs() as usize);
        (String::new(), zeros + &digits)
    } else if point as usize >= digits.len() {
        let zeros = "0".repeat(point as usize - digits.len());
        (digits + &zeros, String::new())
    } else {
        let (int_part, frac_part) = digits.split_at(point as usize);
        (int_part.to_owned(), frac_part.to_owned())
    };
    let int_part = int_part.trim_start_matches('0');
    let is_zero = int_part.is_empty() && frac_part.bytes().all(|b| b == b'0');
    let mut text = String::with_capacity(int_part.len() + frac_part.len() + 3);
    if negative && !is_zero {
        text.push('-');
    }
    text.push_str(if int_part.is_empty() { "0" } else { int_part });
    if !frac_part.is_empty() {
        text.push('.');
        text.push_str(&frac_part);
    }
    Numeric(Repr::Finite(text.into_boxed_str()))
}

fn is_canonical(text: &str) -> bool {
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (integer, fraction) = match unsigned.split_once('.') {
        Some((integer, fraction)) if !fraction.is_empty() => (integer, Some(fraction)),
        Some(_) => return false,
        None => (unsigned, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(integer) || (integer.len() > 1 && integer.starts_with('0')) {
        return false;
    }
    if fraction.is_some_and(|f| !digits(f)) {
        return false;
    }
    let is_zero = integer == "0" && fraction.is_none_or(|f| f.bytes().all(|b| b == b'0'));
    !(is_zero && text.starts_with('-'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn parse(text: &str) -> Option<String> {
        text.parse::<Numeric>().ok().map(|n| n.as_str().to_owned())
    }

    #[test]
    fn parses_and_canonicalizes_postgres_spellings() {
        assert_eq!(parse("0").as_deref(), Some("0"));
        assert_eq!(parse("-1.50").as_deref(), Some("-1.50"));
        assert_eq!(parse(" +007.50 ").as_deref(), Some("7.50"));
        assert_eq!(parse(".5").as_deref(), Some("0.5"));
        assert_eq!(parse("5.").as_deref(), Some("5"));
        assert_eq!(parse("-0.000").as_deref(), Some("0.000"));
        assert_eq!(parse("1.5e3").as_deref(), Some("1500"));
        assert_eq!(parse("1.50e1").as_deref(), Some("15.0"));
        assert_eq!(parse("15E-3").as_deref(), Some("0.015"));
        assert_eq!(parse("-12e-1").as_deref(), Some("-1.2"));
        assert_eq!(parse("NaN").as_deref(), Some("NaN"));
        assert_eq!(parse("nan").as_deref(), Some("NaN"));
        assert_eq!(parse("inf").as_deref(), Some("Infinity"));
        assert_eq!(parse("-Infinity").as_deref(), Some("-Infinity"));
        for bad in [
            "", "-", ".", "1.2.3", "1e", "abc", "1e999999", "--1", "1 2", "-nan",
        ] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn finite_accepts_only_canonical_text() {
        for good in [
            "0",
            "-1",
            "10.00",
            "0.001",
            "-0.5",
            "123456789012345678901234567890",
        ] {
            assert_eq!(
                Numeric::finite(good.into())
                    .map(|n| n.to_string())
                    .as_deref(),
                Some(good)
            );
        }
        for bad in [
            "", "-0", "-0.00", "01", "1.", ".1", "+1", "1e3", "NaN", "1,5",
        ] {
            assert_eq!(Numeric::finite(bad.into()), None, "{bad:?}");
        }
    }

    #[test]
    fn special_values_are_not_finite() {
        assert!(Numeric::NAN.is_nan());
        assert!(!Numeric::NAN.is_finite());
        assert!(!Numeric::INFINITY.is_finite());
        assert!(!Numeric::NEG_INFINITY.is_nan());
        assert!(Numeric::finite("1".into()).is_some_and(|n| n.is_finite() && !n.is_nan()));
    }

    proptest! {
        #[test]
        fn canonical_text_round_trips(
            negative: bool,
            integer in "0|[1-9][0-9]{0,40}",
            fraction in proptest::option::of("[0-9]{1,40}"),
        ) {
            let mut text = String::new();
            let zero = integer == "0" && fraction.as_deref().is_none_or(|f| f.bytes().all(|b| b == b'0'));
            if negative && !zero {
                text.push('-');
            }
            text.push_str(&integer);
            if let Some(fraction) = &fraction {
                text.push('.');
                text.push_str(fraction);
            }
            let parsed: Numeric = text.parse().unwrap();
            prop_assert_eq!(parsed.as_str(), text.as_str());
            prop_assert_eq!(Numeric::finite(text.clone()), Some(parsed));
        }
    }
}
