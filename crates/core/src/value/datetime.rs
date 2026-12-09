//! Dates, times and intervals: PostgreSQL's own representation, and its text form with the
//! default `DateStyle` (`ISO, MDY`) and `IntervalStyle` (`postgres`).
//!
//! The types keep the numbers PostgreSQL stores (days and microseconds since 2000-01-01), so
//! every value the server can hold fits, including dates far outside the range of common date
//! libraries and the special values `infinity` and `-infinity`. The calendar is the proleptic
//! Gregorian one, as in PostgreSQL; years before 1 AD are printed with ` BC`.

use std::fmt::{self, Write};
use std::str::FromStr;

use jiff::tz::TimeZone;

const USECS_PER_SEC: i64 = 1_000_000;
const USECS_PER_MINUTE: i64 = 60 * USECS_PER_SEC;
const USECS_PER_HOUR: i64 = 60 * USECS_PER_MINUTE;
const USECS_PER_DAY: i64 = 24 * USECS_PER_HOUR;
/// Days from the Unix epoch (1970-01-01) to PostgreSQL's (2000-01-01).
const PG_EPOCH_DAYS: i64 = 10_957;
const PG_EPOCH_UNIX_USECS: i64 = PG_EPOCH_DAYS * USECS_PER_DAY;

/// Why text is not a date, time or interval in PostgreSQL's text form.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a {0} in PostgreSQL's text form")]
pub struct ParseDateTimeError(&'static str);

/// A `date`: days since 2000-01-01, or `±infinity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date(i32);

impl Date {
    /// `-infinity`, before every other date.
    pub const NEG_INFINITY: Date = Date(i32::MIN);
    /// `infinity`, after every other date.
    pub const INFINITY: Date = Date(i32::MAX);

    /// The date `days` after 2000-01-01, PostgreSQL's representation. `i32::MIN` and
    /// `i32::MAX` are `-infinity` and `infinity`.
    pub const fn from_pg_days(days: i32) -> Date {
        Date(days)
    }

    /// Days since 2000-01-01.
    pub const fn pg_days(self) -> i32 {
        self.0
    }

    /// The date with this year, month and day. `year` is astronomical: 0 is 1 BC, -1 is 2 BC.
    pub fn from_ymd(year: i32, month: u8, day: u8) -> Option<Date> {
        let days = days_from_civil(i64::from(year), month, day)? - PG_EPOCH_DAYS;
        let days = i32::try_from(days).ok()?;
        (days != i32::MIN && days != i32::MAX).then_some(Date(days))
    }

    /// The astronomical year, month and day, or `None` for the infinities.
    pub fn ymd(self) -> Option<(i32, u8, u8)> {
        if self.is_infinite() {
            return None;
        }
        let (year, month, day) = civil_from_days(i64::from(self.0) + PG_EPOCH_DAYS);
        Some((i32::try_from(year).ok()?, month, day))
    }

    /// Whether this is `infinity` or `-infinity`.
    pub const fn is_infinite(self) -> bool {
        self.0 == i32::MIN || self.0 == i32::MAX
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Date::INFINITY => f.write_str("infinity"),
            Date::NEG_INFINITY => f.write_str("-infinity"),
            Date(days) => {
                let (year, month, day) = civil_from_days(i64::from(days) + PG_EPOCH_DAYS);
                write_ymd(f, year, month, day)?;
                write_era(f, year)
            }
        }
    }
}

impl FromStr for Date {
    type Err = ParseDateTimeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const WHAT: ParseDateTimeError = ParseDateTimeError("date");
        match text {
            "infinity" => return Ok(Date::INFINITY),
            "-infinity" => return Ok(Date::NEG_INFINITY),
            _ => {}
        }
        let (text, bc) = strip_era(text);
        let days = parse_ymd(text, bc).ok_or(WHAT)?;
        Date::from_ymd_days(days).ok_or(WHAT)
    }
}

impl Date {
    fn from_ymd_days(unix_days: i64) -> Option<Date> {
        let days = i32::try_from(unix_days - PG_EPOCH_DAYS).ok()?;
        (days != i32::MIN && days != i32::MAX).then_some(Date(days))
    }
}

/// A `time` without time zone: microseconds since midnight, from `00:00:00` to `24:00:00`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time(i64);

impl Time {
    /// `24:00:00`, the largest time PostgreSQL accepts.
    pub const MAX: Time = Time(USECS_PER_DAY);

    /// The time `micros` microseconds after midnight, if that is at most 24 hours.
    pub const fn from_micros(micros: i64) -> Option<Time> {
        if micros >= 0 && micros <= USECS_PER_DAY {
            Some(Time(micros))
        } else {
            None
        }
    }

    /// Microseconds since midnight.
    pub const fn micros(self) -> i64 {
        self.0
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_time_of_day(f, self.0)
    }
}

impl FromStr for Time {
    type Err = ParseDateTimeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        parse_time_of_day(text)
            .and_then(Time::from_micros)
            .ok_or(ParseDateTimeError("time"))
    }
}

/// A `time with time zone`: a time of day and a fixed UTC offset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TimeTz {
    /// The time of day.
    pub time: Time,
    /// The UTC offset in seconds, positive east of Greenwich (`+02` is 7200). PostgreSQL's own
    /// representation counts the other way.
    pub offset_seconds: i32,
}

impl fmt::Display for TimeTz {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_time_of_day(f, self.time.0)?;
        write_offset(f, self.offset_seconds)
    }
}

impl FromStr for TimeTz {
    type Err = ParseDateTimeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const WHAT: ParseDateTimeError = ParseDateTimeError("time with time zone");
        let at = text.rfind(['+', '-']).ok_or(WHAT)?;
        let time = parse_time_of_day(&text[..at])
            .and_then(Time::from_micros)
            .ok_or(WHAT)?;
        let offset_seconds = parse_offset(&text[at..]).ok_or(WHAT)?;
        Ok(TimeTz {
            time,
            offset_seconds,
        })
    }
}

/// A `timestamp` without time zone: microseconds since 2000-01-01 00:00:00, or `±infinity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    /// `-infinity`.
    pub const NEG_INFINITY: Timestamp = Timestamp(i64::MIN);
    /// `infinity`.
    pub const INFINITY: Timestamp = Timestamp(i64::MAX);

    /// The timestamp `micros` after 2000-01-01 00:00:00, PostgreSQL's representation.
    /// `i64::MIN` and `i64::MAX` are `-infinity` and `infinity`.
    pub const fn from_pg_micros(micros: i64) -> Timestamp {
        Timestamp(micros)
    }

    /// Microseconds since 2000-01-01 00:00:00.
    pub const fn pg_micros(self) -> i64 {
        self.0
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Timestamp::INFINITY => f.write_str("infinity"),
            Timestamp::NEG_INFINITY => f.write_str("-infinity"),
            Timestamp(micros) => write_date_time(f, i128::from(micros), None),
        }
    }
}

impl FromStr for Timestamp {
    type Err = ParseDateTimeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const WHAT: ParseDateTimeError = ParseDateTimeError("timestamp");
        match text {
            "infinity" => return Ok(Timestamp::INFINITY),
            "-infinity" => return Ok(Timestamp::NEG_INFINITY),
            _ => {}
        }
        let (text, bc) = strip_era(text);
        let (date, time) = text.split_once(' ').ok_or(WHAT)?;
        let micros = local_micros(date, time, bc).ok_or(WHAT)?;
        finite_micros(micros).map(Timestamp).ok_or(WHAT)
    }
}

/// A `timestamp with time zone`: an instant, as microseconds since 2000-01-01 00:00:00 UTC, or
/// `±infinity`. It is shown in a time zone, normally the session's ([`TimestampTz::write_text`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TimestampTz(i64);

impl TimestampTz {
    /// `-infinity`.
    pub const NEG_INFINITY: TimestampTz = TimestampTz(i64::MIN);
    /// `infinity`.
    pub const INFINITY: TimestampTz = TimestampTz(i64::MAX);

    /// The instant `micros` after 2000-01-01 00:00:00 UTC, PostgreSQL's representation.
    /// `i64::MIN` and `i64::MAX` are `-infinity` and `infinity`.
    pub const fn from_pg_micros(micros: i64) -> TimestampTz {
        TimestampTz(micros)
    }

    /// Microseconds since 2000-01-01 00:00:00 UTC.
    pub const fn pg_micros(self) -> i64 {
        self.0
    }

    /// The UTC offset of `time_zone` at this instant, in seconds east of Greenwich. Instants
    /// outside the range the time zone rules cover (years beyond ±9999) use the offset at the
    /// nearest end of that range.
    pub fn offset_in(self, time_zone: &TimeZone) -> i32 {
        let min = i128::from(jiff::Timestamp::MIN.as_microsecond());
        let max = i128::from(jiff::Timestamp::MAX.as_microsecond());
        let unix = (i128::from(self.0) + i128::from(PG_EPOCH_UNIX_USECS)).clamp(min, max);
        let instant = i64::try_from(unix)
            .ok()
            .and_then(|unix| jiff::Timestamp::from_microsecond(unix).ok())
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        time_zone.to_offset(instant).seconds()
    }

    /// Writes the text form in `time_zone`, as PostgreSQL does when that is the session's
    /// `TimeZone`: local date and time, then the UTC offset (`2024-03-01 12:00:00+01`).
    pub fn write_text<W: Write>(self, out: &mut W, time_zone: &TimeZone) -> fmt::Result {
        match self {
            TimestampTz::INFINITY => out.write_str("infinity"),
            TimestampTz::NEG_INFINITY => out.write_str("-infinity"),
            TimestampTz(micros) => {
                let offset = self.offset_in(time_zone);
                let local = i128::from(micros) + i128::from(offset) * i128::from(USECS_PER_SEC);
                write_date_time(out, local, Some(offset))
            }
        }
    }

    /// The text form in `time_zone` (see [`TimestampTz::write_text`]).
    pub fn to_text(self, time_zone: &TimeZone) -> String {
        let mut text = String::new();
        // Writing to a String can't fail.
        let _ = self.write_text(&mut text, time_zone);
        text
    }
}

/// Reads PostgreSQL's text form, which always carries the UTC offset, so no time zone is
/// needed: `2024-03-01 12:00:00+01` is 11:00 UTC.
impl FromStr for TimestampTz {
    type Err = ParseDateTimeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const WHAT: ParseDateTimeError = ParseDateTimeError("timestamp with time zone");
        match text {
            "infinity" => return Ok(TimestampTz::INFINITY),
            "-infinity" => return Ok(TimestampTz::NEG_INFINITY),
            _ => {}
        }
        let (text, bc) = strip_era(text);
        let (date, time) = text.split_once(' ').ok_or(WHAT)?;
        let at = time.rfind(['+', '-']).ok_or(WHAT)?;
        let offset = parse_offset(&time[at..]).ok_or(WHAT)?;
        let local = local_micros(date, &time[..at], bc).ok_or(WHAT)?;
        let utc = local - i128::from(offset) * i128::from(USECS_PER_SEC);
        finite_micros(utc).map(TimestampTz).ok_or(WHAT)
    }
}

/// An `interval`: months, days and microseconds, kept apart as PostgreSQL does, because a month
/// isn't a fixed number of days and a day isn't always 24 hours.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Interval {
    /// Months (a year is 12).
    pub months: i32,
    /// Days.
    pub days: i32,
    /// Microseconds.
    pub micros: i64,
}

impl Interval {
    /// `infinity`, PostgreSQL 17 and later.
    pub const INFINITY: Interval = Interval {
        months: i32::MAX,
        days: i32::MAX,
        micros: i64::MAX,
    };
    /// `-infinity`, PostgreSQL 17 and later.
    pub const NEG_INFINITY: Interval = Interval {
        months: i32::MIN,
        days: i32::MIN,
        micros: i64::MIN,
    };
}

/// PostgreSQL's `postgres` interval style: `1 year 2 mons -3 days +04:05:06.5`.
impl fmt::Display for Interval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Interval::INFINITY {
            return f.write_str("infinity");
        }
        if *self == Interval::NEG_INFINITY {
            return f.write_str("-infinity");
        }
        let mut is_zero = true;
        let mut is_before = false;
        let parts = [
            (i64::from(self.months / 12), "year"),
            (i64::from(self.months % 12), "mon"),
            (i64::from(self.days), "day"),
        ];
        for (value, unit) in parts {
            if value == 0 {
                continue;
            }
            let space = if is_zero { "" } else { " " };
            let plus = if is_before && value > 0 { "+" } else { "" };
            let plural = if value == 1 { "" } else { "s" };
            write!(f, "{space}{plus}{value} {unit}{plural}")?;
            is_before = value < 0;
            is_zero = false;
        }
        let micros = self.micros;
        if is_zero || micros != 0 {
            let hours = micros / USECS_PER_HOUR;
            let minutes = micros % USECS_PER_HOUR / USECS_PER_MINUTE;
            let seconds = micros % USECS_PER_MINUTE / USECS_PER_SEC;
            let fraction = micros % USECS_PER_SEC;
            let space = if is_zero { "" } else { " " };
            let sign = if micros < 0 {
                "-"
            } else if is_before {
                "+"
            } else {
                ""
            };
            write!(
                f,
                "{space}{sign}{:02}:{:02}:{:02}",
                hours.unsigned_abs(),
                minutes.unsigned_abs(),
                seconds.unsigned_abs()
            )?;
            write_fraction(f, fraction.unsigned_abs())?;
        }
        Ok(())
    }
}

/// Reads the `postgres` interval style, as [`Interval`]'s `Display` writes it.
impl FromStr for Interval {
    type Err = ParseDateTimeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        const WHAT: ParseDateTimeError = ParseDateTimeError("interval");
        match text {
            "infinity" => return Ok(Interval::INFINITY),
            "-infinity" => return Ok(Interval::NEG_INFINITY),
            _ => {}
        }
        let mut tokens = text.split(' ').peekable();
        let (mut years, mut months, mut days) = (0_i64, 0_i64, 0_i64);
        let mut micros = 0_i64;
        // The units must come in this order, each at most once.
        let mut next_unit = 0;
        let mut any = false;
        while let Some(token) = tokens.next() {
            any = true;
            if token.contains(':') {
                if tokens.peek().is_some() {
                    return Err(WHAT);
                }
                let (negative, time) = match token.as_bytes().first() {
                    Some(b'-') => (true, &token[1..]),
                    Some(b'+') => (false, &token[1..]),
                    _ => (false, token),
                };
                let magnitude = parse_clock(time, None).ok_or(WHAT)?;
                let signed = if negative { -magnitude } else { magnitude };
                micros = i64::try_from(signed).map_err(|_| WHAT)?;
                break;
            }
            let value: i64 = token.parse().map_err(|_| WHAT)?;
            let unit = match tokens.next().ok_or(WHAT)? {
                "year" | "years" => 1,
                "mon" | "mons" => 2,
                "day" | "days" => 3,
                _ => return Err(WHAT),
            };
            if unit <= next_unit {
                return Err(WHAT);
            }
            next_unit = unit;
            match unit {
                1 => years = value,
                2 => months = value,
                _ => days = value,
            }
        }
        if !any {
            return Err(WHAT);
        }
        let months = years
            .checked_mul(12)
            .and_then(|m| m.checked_add(months))
            .and_then(|m| i32::try_from(m).ok())
            .ok_or(WHAT)?;
        let days = i32::try_from(days).map_err(|_| WHAT)?;
        Ok(Interval {
            months,
            days,
            micros,
        })
    }
}

/// Splits a trailing ` BC` off.
fn strip_era(text: &str) -> (&str, bool) {
    match text.strip_suffix(" BC") {
        Some(rest) => (rest, true),
        None => (text, false),
    }
}

fn write_era<W: Write>(out: &mut W, astronomical_year: i64) -> fmt::Result {
    if astronomical_year <= 0 {
        out.write_str(" BC")?;
    }
    Ok(())
}

fn write_ymd<W: Write>(out: &mut W, astronomical_year: i64, month: u8, day: u8) -> fmt::Result {
    let year = if astronomical_year > 0 {
        astronomical_year
    } else {
        1 - astronomical_year
    };
    write!(out, "{year:04}-{month:02}-{day:02}")
}

/// `HH:MM:SS` and the fraction without trailing zeros.
fn write_time_of_day<W: Write>(out: &mut W, micros: i64) -> fmt::Result {
    let hours = micros / USECS_PER_HOUR;
    let minutes = micros % USECS_PER_HOUR / USECS_PER_MINUTE;
    let seconds = micros % USECS_PER_MINUTE / USECS_PER_SEC;
    write!(out, "{hours:02}:{minutes:02}:{seconds:02}")?;
    write_fraction(out, (micros % USECS_PER_SEC).unsigned_abs())
}

fn write_fraction<W: Write>(out: &mut W, micros: u64) -> fmt::Result {
    if micros == 0 {
        return Ok(());
    }
    let mut digits = [b'0'; 6];
    let mut rest = micros;
    for digit in digits.iter_mut().rev() {
        *digit = b'0' + (rest % 10) as u8;
        rest /= 10;
    }
    let end = digits.iter().rposition(|&d| d != b'0').map_or(0, |i| i + 1);
    out.write_char('.')?;
    for &digit in &digits[..end] {
        out.write_char(char::from(digit))?;
    }
    Ok(())
}

/// A UTC offset the way PostgreSQL prints it: `+02`, `-03:30` or `+01:39:49`.
fn write_offset<W: Write>(out: &mut W, offset_seconds: i32) -> fmt::Result {
    let sign = if offset_seconds < 0 { '-' } else { '+' };
    let total = offset_seconds.unsigned_abs();
    let (hours, minutes, seconds) = (total / 3600, total / 60 % 60, total % 60);
    write!(out, "{sign}{hours:02}")?;
    if seconds != 0 {
        write!(out, ":{minutes:02}:{seconds:02}")
    } else if minutes != 0 {
        write!(out, ":{minutes:02}")
    } else {
        Ok(())
    }
}

/// A date and time from microseconds since 2000-01-01, with the offset if there is one, then
/// ` BC` for years before 1 AD.
fn write_date_time<W: Write>(out: &mut W, micros: i128, offset: Option<i32>) -> fmt::Result {
    let day_length = i128::from(USECS_PER_DAY);
    let days = i64::try_from(micros.div_euclid(day_length)).map_err(|_| fmt::Error)?;
    let time = i64::try_from(micros.rem_euclid(day_length)).map_err(|_| fmt::Error)?;
    let (year, month, day) = civil_from_days(days + PG_EPOCH_DAYS);
    write_ymd(out, year, month, day)?;
    out.write_char(' ')?;
    write_time_of_day(out, time)?;
    if let Some(offset) = offset {
        write_offset(out, offset)?;
    }
    write_era(out, year)
}

/// Parses `YYYY-MM-DD` into days since 1970-01-01. `bc` marks a year before 1 AD.
fn parse_ymd(text: &str, bc: bool) -> Option<i64> {
    let mut parts = text.splitn(3, '-');
    let year = parse_digits(parts.next()?, 1, 9)?;
    let month = u8::try_from(parse_digits(parts.next()?, 2, 2)?).ok()?;
    let day = u8::try_from(parse_digits(parts.next()?, 2, 2)?).ok()?;
    if year == 0 {
        return None;
    }
    let year = if bc { 1 - year } else { year };
    days_from_civil(year, month, day)
}

/// `date` and `time` into microseconds since 2000-01-01, as a local date and time.
fn local_micros(date: &str, time: &str, bc: bool) -> Option<i128> {
    let days = parse_ymd(date, bc)? - PG_EPOCH_DAYS;
    let time = parse_time_of_day(time)?;
    if time >= USECS_PER_DAY {
        return None;
    }
    Some(i128::from(days) * i128::from(USECS_PER_DAY) + i128::from(time))
}

/// A finite timestamp's microseconds: in range and not one of the values for `±infinity`.
fn finite_micros(micros: i128) -> Option<i64> {
    i64::try_from(micros)
        .ok()
        .filter(|&micros| micros != i64::MIN && micros != i64::MAX)
}

/// `HH:MM:SS[.ffffff]` into microseconds since midnight; `24:00:00` is allowed.
fn parse_time_of_day(text: &str) -> Option<i64> {
    let micros = parse_clock(text, Some(2))?;
    i64::try_from(micros)
        .ok()
        .filter(|&micros| micros <= USECS_PER_DAY)
}

/// `H:MM:SS[.ffffff]` into microseconds. `hour_digits` fixes the number of hour digits; `None`
/// allows any number, as in intervals.
fn parse_clock(text: &str, hour_digits: Option<usize>) -> Option<i128> {
    let mut parts = text.splitn(3, ':');
    let hours = match hour_digits {
        Some(n) => parse_digits(parts.next()?, n, n)?,
        None => parse_digits(parts.next()?, 1, 18)?,
    };
    let minutes = parse_digits(parts.next()?, 2, 2)?;
    let seconds = parts.next()?;
    let (seconds, fraction) = match seconds.split_once('.') {
        Some((seconds, fraction)) => (seconds, Some(fraction)),
        None => (seconds, None),
    };
    let seconds = parse_digits(seconds, 2, 2)?;
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    let mut micros = 0;
    if let Some(fraction) = fraction {
        let digits = parse_digits(fraction, 1, 6)?;
        micros = digits * 10_i64.pow(6 - fraction.len() as u32);
    }
    Some(
        i128::from(hours) * i128::from(USECS_PER_HOUR)
            + i128::from(minutes * USECS_PER_MINUTE + seconds * USECS_PER_SEC + micros),
    )
}

/// `±HH[:MM[:SS]]` into seconds east of Greenwich.
fn parse_offset(text: &str) -> Option<i32> {
    let (negative, rest) = match text.as_bytes().first()? {
        b'+' => (false, &text[1..]),
        b'-' => (true, &text[1..]),
        _ => return None,
    };
    let mut parts = rest.splitn(3, ':');
    let hours = parse_digits(parts.next()?, 2, 2)?;
    let minutes = parts.next().map_or(Some(0), |m| parse_digits(m, 2, 2))?;
    let seconds = parts.next().map_or(Some(0), |s| parse_digits(s, 2, 2))?;
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    let total = i32::try_from(hours * 3600 + minutes * 60 + seconds).ok()?;
    Some(if negative { -total } else { total })
}

/// An unsigned decimal number of `min..=max` ASCII digits.
fn parse_digits(text: &str, min: usize, max: usize) -> Option<i64> {
    if text.len() < min || text.len() > max || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn is_leap_year(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i64, month: u8) -> u8 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 of a proleptic Gregorian date with an astronomical year, or `None`
/// if the month or day doesn't exist. Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: u8, day: u8) -> Option<i64> {
    if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_from_march = (i64::from(month) + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    Some(era * 146_097 + day_of_era - 719_468)
}

/// The proleptic Gregorian date, with an astronomical year, `days` after 1970-01-01. Howard
/// Hinnant's `civil_from_days`.
fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_from_march + 2) / 5 + 1) as u8;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    } as u8;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn zone(name: &str) -> TimeZone {
        TimeZone::posix(name).unwrap()
    }

    #[test]
    fn dates_print_like_postgres() {
        let cases = [
            (Date::from_pg_days(0), "2000-01-01"),
            (Date::from_pg_days(-1), "1999-12-31"),
            (Date::from_pg_days(59), "2000-02-29"),
            (Date::INFINITY, "infinity"),
            (Date::NEG_INFINITY, "-infinity"),
        ];
        for (date, text) in cases {
            assert_eq!(date.to_string(), text);
            assert_eq!(text.parse::<Date>(), Ok(date));
        }
        let bc = Date::from_ymd(0, 12, 31).unwrap();
        assert_eq!(bc.to_string(), "0001-12-31 BC");
        assert_eq!(bc.ymd(), Some((0, 12, 31)));
        let first_ad = Date::from_ymd(1, 1, 1).unwrap();
        assert_eq!(first_ad.pg_days() - bc.pg_days(), 1);
        assert_eq!(
            Date::from_ymd(-4713, 11, 24).unwrap().to_string(),
            "4714-11-24 BC"
        );
        assert_eq!(
            Date::from_ymd(5_874_897, 12, 31).unwrap().to_string(),
            "5874897-12-31"
        );
        assert_eq!(Date::INFINITY.ymd(), None);
    }

    #[test]
    fn rejects_dates_that_do_not_exist() {
        for bad in [
            "2023-02-29",
            "2000-13-01",
            "2000-00-10",
            "2000-01-32",
            "0000-01-01",
            "2000-1-01",
            "2000-01",
            "x",
            "",
            "99999999999-01-01",
        ] {
            assert!(bad.parse::<Date>().is_err(), "{bad:?}");
        }
        assert_eq!(Date::from_ymd(2023, 2, 29), None);
        assert_eq!(Date::from_ymd(i32::MAX, 1, 1), None);
    }

    #[test]
    fn times_print_like_postgres() {
        let cases = [
            (0, "00:00:00"),
            (1, "00:00:00.000001"),
            (45_296_500_000, "12:34:56.5"),
            (USECS_PER_DAY, "24:00:00"),
        ];
        for (micros, text) in cases {
            let time = Time::from_micros(micros).unwrap();
            assert_eq!(time.to_string(), text);
            assert_eq!(text.parse::<Time>(), Ok(time));
            assert_eq!(time.micros(), micros);
        }
        assert_eq!(Time::from_micros(-1), None);
        assert_eq!(Time::from_micros(USECS_PER_DAY + 1), None);
        for bad in [
            "24:00:01",
            "12:60:00",
            "12:00:60",
            "1:00:00",
            "12:00",
            "12:00:00.1234567",
        ] {
            assert!(bad.parse::<Time>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn times_with_zones_print_like_postgres() {
        let cases = [
            (0, 0, "00:00:00+00"),
            (3_600_000_000, 19_800, "01:00:00+05:30"),
            (3_600_000_000, -12_600, "01:00:00-03:30"),
            (0, 5_989, "00:00:00+01:39:49"),
        ];
        for (micros, offset_seconds, text) in cases {
            let value = TimeTz {
                time: Time::from_micros(micros).unwrap(),
                offset_seconds,
            };
            assert_eq!(value.to_string(), text);
            assert_eq!(text.parse::<TimeTz>(), Ok(value));
        }
        for bad in ["01:00:00", "01:00:00+5", "01:00:00+05:60", "25:00:00+00"] {
            assert!(bad.parse::<TimeTz>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn timestamps_print_like_postgres() {
        let noon = 12 * USECS_PER_HOUR;
        let cases = [
            (Timestamp::from_pg_micros(0), "2000-01-01 00:00:00"),
            (Timestamp::from_pg_micros(-1), "1999-12-31 23:59:59.999999"),
            (
                Timestamp::from_pg_micros(noon + 500_000),
                "2000-01-01 12:00:00.5",
            ),
            (Timestamp::INFINITY, "infinity"),
            (Timestamp::NEG_INFINITY, "-infinity"),
        ];
        for (value, text) in cases {
            assert_eq!(value.to_string(), text);
            assert_eq!(text.parse::<Timestamp>(), Ok(value));
        }
        let bc: Timestamp = "0044-03-15 12:00:00 BC".parse().unwrap();
        assert_eq!(bc.to_string(), "0044-03-15 12:00:00 BC");
        assert_eq!(
            bc.pg_micros(),
            (i64::from(Date::from_ymd(-43, 3, 15).unwrap().pg_days())) * USECS_PER_DAY + noon
        );
        for bad in ["2000-01-01", "2000-01-01 24:00:00", "2000-01-01T00:00:00"] {
            assert!(bad.parse::<Timestamp>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn timestamps_with_time_zones_print_in_the_given_zone() {
        let instant = TimestampTz::from_pg_micros(0);
        assert_eq!(instant.to_text(&TimeZone::UTC), "2000-01-01 00:00:00+00");
        assert_eq!(
            instant.to_text(&zone("<+0530>-05:30")),
            "2000-01-01 05:30:00+05:30"
        );
        assert_eq!(
            instant.to_text(&zone("EST5EDT,M3.2.0,M11.1.0")),
            "1999-12-31 19:00:00-05"
        );
        let summer: TimestampTz = "2000-07-01 12:00:00+00".parse().unwrap();
        assert_eq!(
            summer.to_text(&zone("EST5EDT,M3.2.0,M11.1.0")),
            "2000-07-01 08:00:00-04"
        );
        assert_eq!(TimestampTz::INFINITY.to_text(&TimeZone::UTC), "infinity");
        assert_eq!(
            TimestampTz::NEG_INFINITY.to_text(&TimeZone::UTC),
            "-infinity"
        );
        assert_eq!(
            "2000-01-01 05:30:00+05:30".parse::<TimestampTz>(),
            Ok(instant)
        );
        assert_eq!("infinity".parse(), Ok(TimestampTz::INFINITY));
        assert_eq!("-infinity".parse(), Ok(TimestampTz::NEG_INFINITY));
        let bc: TimestampTz = "0001-12-31 23:00:00+00 BC".parse().unwrap();
        assert_eq!(bc.to_text(&TimeZone::UTC), "0001-12-31 23:00:00+00 BC");
        for bad in ["2000-01-01 00:00:00", "2000-01-01 00:00:00+0", "2000-01-01"] {
            assert!(bad.parse::<TimestampTz>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn far_away_instants_use_the_offset_at_the_end_of_the_rules() {
        let zone = zone("EST5EDT,M3.2.0,M11.1.0");
        let far = "200000-01-01 00:00:00+00".parse::<TimestampTz>().unwrap();
        assert_eq!(far.offset_in(&zone), -5 * 3600);
        assert_eq!(far.to_text(&zone), "199999-12-31 19:00:00-05");
        let ancient = "4000-01-01 00:00:00+00 BC".parse::<TimestampTz>().unwrap();
        assert_eq!(ancient.offset_in(&TimeZone::UTC), 0);
    }

    #[test]
    fn intervals_print_in_the_postgres_style() {
        let hour = USECS_PER_HOUR;
        let cases = [
            ((0, 0, 0), "00:00:00"),
            (
                (14, 3, 4 * hour + 5 * 60_000_000 + 6_500_000),
                "1 year 2 mons 3 days 04:05:06.5",
            ),
            ((12, 1, 0), "1 year 1 day"),
            ((-14, -3, -hour), "-1 years -2 mons -3 days -01:00:00"),
            ((-1, 3, 0), "-1 mons +3 days"),
            ((0, -3, hour), "-3 days +01:00:00"),
            ((0, 0, -1), "-00:00:00.000001"),
            ((0, 0, 100 * hour), "100:00:00"),
            ((1, 0, 0), "1 mon"),
            ((24, 0, 0), "2 years"),
            ((i32::MAX, i32::MAX, i64::MAX), "infinity"),
            ((i32::MIN, i32::MIN, i64::MIN), "-infinity"),
        ];
        for ((months, days, micros), text) in cases {
            let value = Interval {
                months,
                days,
                micros,
            };
            assert_eq!(value.to_string(), text);
            assert_eq!(text.parse::<Interval>(), Ok(value), "{text}");
        }
        for bad in [
            "",
            "1",
            "1 week",
            "1 day 1 year",
            "1 day 1 day",
            "01:00:00 1 day",
            "1 day 01:00",
            "x days",
            "178956971 years",
        ] {
            assert!(bad.parse::<Interval>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn calendar_matches_known_days() {
        assert_eq!(days_from_civil(1970, 1, 1), Some(0));
        assert_eq!(days_from_civil(2000, 1, 1), Some(PG_EPOCH_DAYS));
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert!(is_leap_year(2000) && is_leap_year(2024) && !is_leap_year(1900));
    }

    proptest! {
        #[test]
        fn dates_round_trip(days in i32::MIN + 1..i32::MAX) {
            let date = Date::from_pg_days(days);
            prop_assert_eq!(date.to_string().parse::<Date>(), Ok(date));
            let (year, month, day) = date.ymd().unwrap();
            prop_assert_eq!(Date::from_ymd(year, month, day), Some(date));
        }

        #[test]
        fn times_round_trip(micros in 0..=USECS_PER_DAY, offset_seconds in -57_599..57_600) {
            let time = Time::from_micros(micros).unwrap();
            prop_assert_eq!(time.to_string().parse::<Time>(), Ok(time));
            let with_zone = TimeTz { time, offset_seconds };
            prop_assert_eq!(with_zone.to_string().parse::<TimeTz>(), Ok(with_zone));
        }

        #[test]
        fn timestamps_round_trip(micros in i64::MIN + 1..i64::MAX) {
            let value = Timestamp::from_pg_micros(micros);
            prop_assert_eq!(value.to_string().parse::<Timestamp>(), Ok(value));
        }

        #[test]
        fn timestamps_with_time_zones_round_trip(
            micros in -211_813_488_000_000_000_i64..9_214_646_400_000_000_000,
            offset_seconds in -57_599..57_600_i32,
        ) {
            let value = TimestampTz::from_pg_micros(micros);
            let zone = TimeZone::fixed(jiff::tz::Offset::from_seconds(offset_seconds).unwrap());
            prop_assert_eq!(value.to_text(&zone).parse::<TimestampTz>(), Ok(value));
        }

        #[test]
        fn intervals_round_trip(months: i32, days: i32, micros: i64) {
            let value = Interval { months, days, micros };
            prop_assert_eq!(value.to_string().parse::<Interval>(), Ok(value));
        }
    }
}
