//! `real` and `double precision` in PostgreSQL's text form.
//!
//! Since PostgreSQL 12, with the default `extra_float_digits = 1`, the server prints the
//! shortest digits that read back as the same number, found with the Ryu algorithm, in fixed
//! notation for moderate exponents and in scientific notation (`1e+100`, `1.5e-05`) otherwise.
//!
//! The `ryu` crate implements the same algorithm, including how it breaks ties between two
//! equally short candidates (to the even digit), with one difference: PostgreSQL never picks
//! digits that lie exactly halfway to the neighbouring float (it builds Ryu without
//! `STRICTLY_SHORTEST`, so `acceptBounds` is false), where `ryu` does when the float's
//! mantissa is even. This module detects that case exactly and then takes the shortest
//! correctly rounded digits strictly inside the interval, as PostgreSQL does.

use std::fmt::{self, Write};

/// Writes a `double precision` exactly as PostgreSQL prints it.
pub(crate) fn write_f64<W: Write>(out: &mut W, value: f64) -> fmt::Result {
    if let Some(special) = special(value.is_nan(), value.is_infinite(), value < 0.0) {
        return out.write_str(special);
    }
    let magnitude = value.abs();
    let mut decimal = Decimal::parse(ryu::Buffer::new().format_finite(magnitude))?;
    let parts = f64_parts(magnitude);
    if decimal.on_boundary(&parts) {
        decimal = strictly_inside(&decimal, &parts, 17, |precision| {
            let text = format!("{magnitude:.precision$e}");
            let reads_back = text.parse::<f64>().is_ok_and(|back| back == magnitude);
            (text, reads_back)
        })?;
    }
    // printf's `%g` switches to scientific notation from 10^15 on for doubles (DBL_DIG).
    decimal.write(out, value.is_sign_negative(), 15)
}

/// Writes a `real` exactly as PostgreSQL prints it.
pub(crate) fn write_f32<W: Write>(out: &mut W, value: f32) -> fmt::Result {
    if let Some(special) = special(value.is_nan(), value.is_infinite(), value < 0.0) {
        return out.write_str(special);
    }
    let magnitude = value.abs();
    let mut decimal = Decimal::parse(ryu::Buffer::new().format_finite(magnitude))?;
    let parts = f32_parts(magnitude);
    if decimal.on_boundary(&parts) {
        decimal = strictly_inside(&decimal, &parts, 9, |precision| {
            let text = format!("{magnitude:.precision$e}");
            let reads_back = text.parse::<f32>().is_ok_and(|back| back == magnitude);
            (text, reads_back)
        })?;
    }
    // FLT_DIG is 6.
    decimal.write(out, value.is_sign_negative(), 6)
}

fn special(nan: bool, infinite: bool, negative: bool) -> Option<&'static str> {
    match (nan, infinite, negative) {
        (true, _, _) => Some("NaN"),
        (_, true, false) => Some("Infinity"),
        (_, true, true) => Some("-Infinity"),
        _ => None,
    }
}

/// A positive float as exact binary parts: `mantissa × 2^exponent`, and whether the gap to
/// the next float down is half the gap up (at a power of two).
struct Parts {
    mantissa: u64,
    exponent: i32,
    narrow_below: bool,
}

fn f64_parts(value: f64) -> Parts {
    let bits = value.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i32;
    let fraction = bits & ((1 << 52) - 1);
    if biased == 0 {
        Parts {
            mantissa: fraction,
            exponent: -1074,
            narrow_below: false,
        }
    } else {
        Parts {
            mantissa: fraction | 1 << 52,
            exponent: biased - 1075,
            narrow_below: fraction == 0 && biased > 1,
        }
    }
}

fn f32_parts(value: f32) -> Parts {
    let bits = value.to_bits();
    let biased = ((bits >> 23) & 0xff) as i32;
    let fraction = u64::from(bits & ((1 << 23) - 1));
    if biased == 0 {
        Parts {
            mantissa: fraction,
            exponent: -149,
            narrow_below: false,
        }
    } else {
        Parts {
            mantissa: fraction | 1 << 23,
            exponent: biased - 150,
            narrow_below: fraction == 0 && biased > 1,
        }
    }
}

/// The shortest correctly rounded digits longer than `shortest` that read back as the float
/// and aren't on a boundary. `format(precision)` formats the float with `precision` digits
/// after the first and says whether that reads back.
fn strictly_inside(
    shortest: &Decimal,
    parts: &Parts,
    max_digits: usize,
    format: impl Fn(usize) -> (String, bool),
) -> Result<Decimal, fmt::Error> {
    for precision in shortest.digits.len()..max_digits {
        let (text, reads_back) = format(precision);
        let candidate = Decimal::parse(&text)?;
        if reads_back && !candidate.on_boundary(parts) {
            return Ok(candidate);
        }
    }
    Ok(shortest.clone())
}

/// Decimal digits without leading or trailing zeros, and the exponent of the first one:
/// `digits[0].digits[1..] × 10^exponent`. Zero has no digits.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Decimal {
    digits: String,
    exponent: i32,
}

impl Decimal {
    /// Reads an unsigned number such as `1.5e-7`, `0.0001` or `123.0`.
    fn parse(text: &str) -> Result<Decimal, fmt::Error> {
        let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
        let exponent: i32 = exponent.parse().map_err(|_| fmt::Error)?;
        let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let all = [integer, fraction].concat();
        let significant = all.trim_start_matches('0');
        let leading_zeros = (all.len() - significant.len()) as i32;
        let digits = significant.trim_end_matches('0').to_owned();
        let exponent = integer.len() as i32 + exponent - leading_zeros - 1;
        Ok(Decimal { digits, exponent })
    }

    /// Whether this decimal is exactly halfway between the float and a neighbour.
    fn on_boundary(&self, parts: &Parts) -> bool {
        let Ok(digits) = self.digits.parse::<u64>() else {
            return false;
        };
        let scale = self.exponent - (self.digits.len() as i32 - 1);
        let mantissa = u128::from(parts.mantissa);
        let above = decimal_equals(digits, scale, 2 * mantissa + 1, parts.exponent - 1);
        let below = if parts.narrow_below {
            decimal_equals(digits, scale, 4 * mantissa - 1, parts.exponent - 2)
        } else {
            mantissa > 0 && decimal_equals(digits, scale, 2 * mantissa - 1, parts.exponent - 1)
        };
        above || below
    }

    /// Writes the number like PostgreSQL: fixed notation when `-4 <= exponent < fixed_below`,
    /// scientific with a signed exponent of at least two digits otherwise.
    fn write<W: Write>(&self, out: &mut W, negative: bool, fixed_below: i32) -> fmt::Result {
        if negative {
            out.write_char('-')?;
        }
        let (digits, exponent) = (self.digits.as_str(), self.exponent);
        if digits.is_empty() {
            return out.write_char('0');
        }
        if (-4..fixed_below).contains(&exponent) {
            if exponent < 0 {
                out.write_str("0.")?;
                for _ in 0..(-exponent - 1) {
                    out.write_char('0')?;
                }
                out.write_str(digits)
            } else {
                let point = exponent as usize + 1;
                if digits.len() <= point {
                    out.write_str(digits)?;
                    for _ in digits.len()..point {
                        out.write_char('0')?;
                    }
                    Ok(())
                } else {
                    out.write_str(&digits[..point])?;
                    out.write_char('.')?;
                    out.write_str(&digits[point..])
                }
            }
        } else {
            out.write_str(&digits[..1])?;
            if digits.len() > 1 {
                out.write_char('.')?;
                out.write_str(&digits[1..])?;
            }
            let exponent_sign = if exponent < 0 { '-' } else { '+' };
            write!(out, "e{exponent_sign}{:02}", exponent.unsigned_abs())
        }
    }
}

/// Whether `digits × 10^scale` is exactly `odd × 2^exponent`, for an odd `odd`.
fn decimal_equals(digits: u64, scale: i32, odd: u128, exponent: i32) -> bool {
    if digits == 0 {
        return false;
    }
    let twos = digits.trailing_zeros() as i32;
    let rest = u128::from(digits >> twos);
    // 10^scale = 2^scale × 5^scale: the powers of two and the odd parts must both match.
    if twos + scale != exponent {
        return false;
    }
    let fives = |power: i32| 5_u128.checked_pow(power.unsigned_abs());
    if scale >= 0 {
        fives(scale).and_then(|f| rest.checked_mul(f)) == Some(odd)
    } else {
        fives(scale).and_then(|f| odd.checked_mul(f)) == Some(rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn f64_text(value: f64) -> String {
        let mut out = String::new();
        write_f64(&mut out, value).unwrap();
        out
    }

    fn f32_text(value: f32) -> String {
        let mut out = String::new();
        write_f32(&mut out, value).unwrap();
        out
    }

    #[test]
    fn doubles_print_like_postgres() {
        let cases = [
            (0.0, "0"),
            (-0.0, "-0"),
            (1.0, "1"),
            (-1.5, "-1.5"),
            (0.1, "0.1"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (1.5e-7, "1.5e-07"),
            (123456789012345.0, "123456789012345"),
            (1e15, "1e+15"),
            (1.25e15, "1.25e+15"),
            (1e100, "1e+100"),
            (f64::MAX, "1.7976931348623157e+308"),
            (f64::MIN_POSITIVE, "2.2250738585072014e-308"),
            (5e-324, "5e-324"),
            (std::f64::consts::PI, "3.141592653589793"),
            (100.0, "100"),
            (123.456, "123.456"),
            (1e21, "1e+21"),
            (9007199254740993.0, "9.007199254740992e+15"),
            // The 16-digit candidate lies exactly halfway to the next float down; PostgreSQL
            // doesn't accept it and prints 17 digits.
            (-1.901_521_097_179_036e17, "-1.9015210971790362e+17"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (value, text) in cases {
            assert_eq!(f64_text(value), text, "{value:e}");
        }
    }

    #[test]
    fn reals_print_like_postgres() {
        let cases = [
            (0.0, "0"),
            (-0.0, "-0"),
            (1.1, "1.1"),
            (123456.0, "123456"),
            (1234567.0, "1.234567e+06"),
            (0.0001, "0.0001"),
            (0.00001, "1e-05"),
            (f32::MAX, "3.4028235e+38"),
            // -309857.125 exactly: halfway between two shortest candidates, Ryu takes the even one.
            (-309_857.13, "-309857.12"),
            (1e-45, "1e-45"),
            (f32::NAN, "NaN"),
            (f32::NEG_INFINITY, "-Infinity"),
        ];
        for (value, text) in cases {
            assert_eq!(f32_text(value), text, "{value:e}");
        }
    }

    #[test]
    fn finds_decimals_exactly_halfway_between_floats() {
        // 0.5 = 1 × 2^-1, 1.5 = 3 × 2^-1, 10 = 5 × 2^1, 25 = 25 × 2^0.
        assert!(decimal_equals(5, -1, 1, -1));
        assert!(decimal_equals(15, -1, 3, -1));
        assert!(decimal_equals(1, 1, 5, 1));
        assert!(decimal_equals(25, 0, 25, 0));
        assert!(!decimal_equals(25, 0, 25, 1));
        assert!(!decimal_equals(15, -1, 5, -1));
        assert!(!decimal_equals(0, 0, 1, 0));
        assert!(!decimal_equals(1, 60, 1, 60), "5^60 overflows: never equal");

        // 2^24 as a real: the float below is 1 away, the one above 2.
        let parts = f32_parts(16_777_216.0);
        assert!(parts.narrow_below);
        let decimal = |text: &str| Decimal::parse(text).unwrap();
        assert!(decimal("16777215.5").on_boundary(&parts));
        assert!(decimal("16777217").on_boundary(&parts));
        assert!(!decimal("16777216").on_boundary(&parts));
        assert!(!decimal("12345678901234567890123").on_boundary(&parts));

        let tiny = f32_parts(f32::from_bits(1));
        assert_eq!(
            (tiny.mantissa, tiny.exponent, tiny.narrow_below),
            (1, -149, false)
        );
        let tiny = f64_parts(f64::from_bits(1));
        assert_eq!(
            (tiny.mantissa, tiny.exponent, tiny.narrow_below),
            (1, -1074, false)
        );
        assert!(!f64_parts(f64::MIN_POSITIVE).narrow_below);
        assert!(f64_parts(1.0).narrow_below);
    }

    #[test]
    fn keeps_the_shortest_digits_when_no_longer_ones_fit() {
        let shortest = Decimal::parse("1.5").unwrap();
        assert_eq!(
            shortest,
            Decimal {
                digits: "15".into(),
                exponent: 0
            }
        );
        let kept = strictly_inside(&shortest, &f64_parts(1.5), 17, |_| ("1.5".into(), false));
        assert_eq!(kept, Ok(shortest));
        assert_eq!(
            Decimal::parse("0.00120").unwrap(),
            Decimal {
                digits: "12".into(),
                exponent: -3
            }
        );
        assert!(Decimal::parse("1ex").is_err());
    }

    proptest! {
        #[test]
        fn doubles_read_back_to_the_same_bits(bits: u64) {
            let value = f64::from_bits(bits);
            let parsed: f64 = f64_text(value).parse().unwrap();
            if value.is_nan() {
                prop_assert!(parsed.is_nan());
            } else {
                prop_assert_eq!(parsed.to_bits(), value.to_bits());
            }
        }

        #[test]
        fn reals_read_back_to_the_same_bits(bits: u32) {
            let value = f32::from_bits(bits);
            let parsed: f32 = f32_text(value).parse().unwrap();
            if value.is_nan() {
                prop_assert!(parsed.is_nan());
            } else {
                prop_assert_eq!(parsed.to_bits(), value.to_bits());
            }
        }
    }
}
