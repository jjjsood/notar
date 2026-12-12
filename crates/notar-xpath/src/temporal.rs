//! The values of the date, time and duration types: XSD 1.1 lexical and canonical forms.

use std::cmp::Ordering;
use std::fmt;

use crate::{Decimal, Error};

const NANOS_PER_SECOND: u128 = 1_000_000_000;

const NANOS_PER_DAY: i128 = 86_400 * NANOS_PER_SECOND as i128;

/// The days of the 400 years after which the calendar repeats.
const DAYS_PER_ERA: i64 = 146_097;

/// The places of a ratio of two durations.
const RATIO_PLACES: u32 = 20;

/// The year, month and day an `xs:time` is on.
const TIME_DAY: (i32, u8, u8) = (1972, 12, 31);

/// The value of an `xs:date`, `xs:dateTime` or `xs:time`; seconds are held to nanoseconds.
///
/// An `xs:date` is at midnight, an `xs:time` is on 1972-12-31. `==` compares the fields as
/// written, timezone included; [`compare`](Self::compare) orders as XPath does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DateTime {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
    nanos: u32,
    /// Offset from UTC in minutes.
    timezone: Option<i16>,
}

impl DateTime {
    /// Hour 24 is stored as 0; the caller moves to the next day.
    fn new(
        (year, month, day): (i32, u8, u8),
        (hour, minute, second, nanos): (u8, u8, u8, u32),
        timezone: Option<i16>,
    ) -> Self {
        Self {
            year,
            month,
            day,
            hour: hour % 24,
            minute,
            second,
            nanos,
            timezone,
        }
    }

    /// Whether the value is written with a timezone.
    pub fn has_timezone(&self) -> bool {
        self.timezone.is_some()
    }

    /// The order of the two instants in UTC. `implicit_timezone`, in minutes from UTC, is that
    /// of a value without one; only a pair of one timezoned and one untimezoned value reads it,
    /// and returns its error where it holds one.
    pub fn compare(
        &self,
        other: &Self,
        implicit_timezone: Result<i16, Error>,
    ) -> Result<Ordering, Error> {
        let (a, b) = self.offsets(other, implicit_timezone)?;
        Ok(self.instant(a).cmp(&other.instant(b)))
    }

    /// The time from `other` to this value, with timezones as [`compare`](Self::compare)
    /// reads them.
    pub(crate) fn since(
        &self,
        other: &Self,
        implicit_timezone: Result<i16, Error>,
    ) -> Result<Duration, Error> {
        let (a, b) = self.offsets(other, implicit_timezone)?;
        Duration::bounded(0, self.instant(a) - other.instant(b))
    }

    /// The offsets at which to read the fields of this value and of `other`.
    fn offsets(
        &self,
        other: &Self,
        implicit_timezone: Result<i16, Error>,
    ) -> Result<(i16, i16), Error> {
        Ok(match (self.timezone, other.timezone) {
            (None, None) => (0, 0),
            (a, b) => {
                let zone = |own: Option<i16>| own.map_or(implicit_timezone, Ok);
                (zone(a)?, zone(b)?)
            }
        })
    }

    /// This value moved by `duration`, backwards for a `sign` of -1: first by the months, the
    /// day kept within the month reached, then by the days and time. The timezone stays.
    pub(crate) fn shifted(self, duration: Duration, sign: i8) -> Result<Self, Error> {
        let months = i64::from(self.year) * 12
            + i64::from(self.month - 1)
            + i64::from(sign) * i64::from(duration.months);
        let year = year_in_range(months.div_euclid(12))?;
        let month = months.rem_euclid(12) as u8 + 1;
        let moved = Self {
            year,
            month,
            day: self.day.min(days_in_month(year, month)),
            ..self
        };
        Self::at_instant(
            moved.instant(0) + i128::from(sign) * duration.nanos,
            self.timezone,
        )
    }

    /// The value whose [`instant`](Self::instant) at offset 0 is `instant`.
    fn at_instant(instant: i128, timezone: Option<i16>) -> Result<Self, Error> {
        let days = i64::try_from(instant.div_euclid(NANOS_PER_DAY))
            .map_err(|_| Error::DateTimeOverflow)?;
        let nanos = instant.rem_euclid(NANOS_PER_DAY);
        let seconds = (nanos / NANOS_PER_SECOND as i128) as u32;
        let of_era = days.rem_euclid(DAYS_PER_ERA);
        // Taking out the leap days before `of_era` leaves years of 365 days.
        let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        // Months counted from March, as in `instant`.
        let month = (5 * of_year + 2) / 153;
        let day = of_year - (153 * month + 2) / 5 + 1;
        let year = days.div_euclid(DAYS_PER_ERA) * 400 + year_of_era + i64::from(month >= 10);
        Ok(Self {
            year: year_in_range(year)?,
            month: ((month + 2) % 12 + 1) as u8,
            day: day as u8,
            hour: (seconds / 3600) as u8,
            minute: (seconds / 60 % 60) as u8,
            second: (seconds % 60) as u8,
            nanos: (nanos % NANOS_PER_SECOND as i128) as u32,
            timezone,
        })
    }

    /// Nanoseconds since the start of 0000-03-01 UTC, reading the fields at `offset` minutes.
    fn instant(&self, offset: i16) -> i128 {
        // Years counted from March put the leap day last.
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let month = i64::from(self.month + 9) % 12;
        let of_era = year.rem_euclid(400);
        let days = year.div_euclid(400) * DAYS_PER_ERA + of_era * 365 + of_era / 4 - of_era / 100
            + (153 * month + 2) / 5
            + i64::from(self.day)
            - 1;
        let minutes =
            (days * 24 + i64::from(self.hour)) * 60 + i64::from(self.minute) - i64::from(offset);
        let seconds = i128::from(minutes) * 60 + i128::from(self.second);
        seconds * NANOS_PER_SECOND as i128 + i128::from(self.nanos)
    }

    pub(crate) fn year(&self) -> i32 {
        self.year
    }

    pub(crate) fn month(&self) -> u8 {
        self.month
    }

    pub(crate) fn day(&self) -> u8 {
        self.day
    }

    pub(crate) fn hour(&self) -> u8 {
        self.hour
    }

    pub(crate) fn minute(&self) -> u8 {
        self.minute
    }

    /// The seconds with their fraction.
    pub(crate) fn seconds(&self) -> Decimal {
        Decimal::from_scaled(
            i128::from(self.second) * NANOS_PER_SECOND as i128 + i128::from(self.nanos),
            9,
        )
    }

    /// The offset from UTC in minutes.
    pub(crate) fn timezone(&self) -> Option<i16> {
        self.timezone
    }

    /// This value in `timezone`: `None` drops the value's own, a value without one keeps its fields
    /// and takes `timezone`, and a value with one moves to the same instant in `timezone`.
    pub(crate) fn in_timezone(self, timezone: Option<i16>) -> Result<Self, Error> {
        match (self.timezone, timezone) {
            (_, None) | (None, Some(_)) => Ok(Self { timezone, ..self }),
            (Some(own), Some(new)) => Self::at_instant(
                self.instant(own) + i128::from(new) * 60 * NANOS_PER_SECOND as i128,
                timezone,
            ),
        }
    }

    /// The day of this value with the time of day and timezone of `time`; both having a timezone
    /// and the two differing is [`TimezoneMismatch`](Error::TimezoneMismatch).
    pub(crate) fn with_time(self, time: Self) -> Result<Self, Error> {
        let timezone = match (self.timezone, time.timezone) {
            (Some(a), Some(b)) if a != b => return Err(Error::TimezoneMismatch),
            (a, b) => a.or(b),
        };
        Ok(Self {
            hour: time.hour,
            minute: time.minute,
            second: time.second,
            nanos: time.nanos,
            timezone,
            ..self
        })
    }

    /// This day at midnight, in the same timezone.
    pub(crate) fn date(self) -> Self {
        Self {
            hour: 0,
            minute: 0,
            second: 0,
            nanos: 0,
            ..self
        }
    }

    /// This time of day on the day every `xs:time` is on.
    pub(crate) fn time(self) -> Self {
        let (year, month, day) = TIME_DAY;
        Self {
            year,
            month,
            day,
            ..self
        }
    }

    pub(crate) fn write_date(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_day(f)?;
        self.write_timezone(f)
    }

    pub(crate) fn write_date_time(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_day(f)?;
        f.write_str("T")?;
        self.write_time(f)
    }

    pub(crate) fn write_time(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}:{:02}", self.hour, self.minute, self.second)?;
        write_fraction(self.nanos, f)?;
        self.write_timezone(f)
    }

    fn write_day(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sign = if self.year < 0 { "-" } else { "" };
        let year = self.year.unsigned_abs();
        write!(f, "{sign}{year:04}-{:02}-{:02}", self.month, self.day)
    }

    fn write_timezone(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.timezone {
            None => Ok(()),
            Some(0) => f.write_str("Z"),
            Some(offset) => {
                let sign = if offset < 0 { '-' } else { '+' };
                let offset = offset.unsigned_abs();
                write!(f, "{sign}{:02}:{:02}", offset / 60, offset % 60)
            }
        }
    }

    fn next_day(&mut self) -> Result<(), Error> {
        self.day += 1;
        if self.day > days_in_month(self.year, self.month) {
            self.day = 1;
            self.month += 1;
        }
        if self.month > 12 {
            self.month = 1;
            self.year = self.year.checked_add(1).ok_or(Error::DateTimeOverflow)?;
        }
        Ok(())
    }
}

/// A point and the digits of `nanos` without trailing zeros, nothing for zero.
fn write_fraction(nanos: u32, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    if nanos == 0 {
        return Ok(());
    }
    write!(f, ".{}", format!("{nanos:09}").trim_end_matches('0'))
}

/// The range of years is symmetric: `i32::MIN` is outside it, as a lexical year and as the
/// result of arithmetic.
fn year_in_range(year: i64) -> Result<i32, Error> {
    i32::try_from(year)
        .ok()
        .filter(|year| *year != i32::MIN)
        .ok_or(Error::DateTimeOverflow)
}

fn days_in_month(year: i32, month: u8) -> u8 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 => 28 + u8::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub(crate) fn parse_date(text: &str) -> Result<DateTime, Error> {
    let (text, timezone) = split_timezone(text)?;
    Ok(DateTime::new(date_fields(text)?, (0, 0, 0, 0), timezone))
}

pub(crate) fn parse_date_time(text: &str) -> Result<DateTime, Error> {
    let (text, timezone) = split_timezone(text)?;
    let (date, time) = text.split_once('T').ok_or(Error::InvalidValue)?;
    let date = date_fields(date)?;
    let time = time_fields(time)?;
    let mut value = DateTime::new(date, time, timezone);
    if time.0 == 24 {
        value.next_day()?;
    }
    Ok(value)
}

pub(crate) fn parse_time(text: &str) -> Result<DateTime, Error> {
    let (text, timezone) = split_timezone(text)?;
    Ok(DateTime::new(TIME_DAY, time_fields(text)?, timezone))
}

/// Splits off `Z` or `[+-]hh:mm`, at most 14 hours from UTC.
fn split_timezone(text: &str) -> Result<(&str, Option<i16>), Error> {
    if let Some(rest) = text.strip_suffix('Z') {
        return Ok((rest, Some(0)));
    }
    let bytes = text.as_bytes();
    let Some(at) = text
        .len()
        .checked_sub(6)
        .filter(|&at| matches!(bytes[at], b'+' | b'-') && bytes[at + 3] == b':')
    else {
        return Ok((text, None));
    };
    let (rest, zone) = text.split_at(at);
    let (hours, minutes) = (two_digits(&zone[1..3])?, two_digits(&zone[4..])?);
    let offset = i16::from(hours) * 60 + i16::from(minutes);
    if minutes > 59 || offset > 14 * 60 {
        return Err(Error::InvalidValue);
    }
    let sign = if zone.starts_with('-') { -1 } else { 1 };
    Ok((rest, Some(sign * offset)))
}

/// `-?yyyy-mm-dd`, the year of four digits or more and without a leading zero past four.
fn date_fields(text: &str) -> Result<(i32, u8, u8), Error> {
    let sign = usize::from(text.starts_with('-'));
    let (year, rest) = text[sign..].split_once('-').ok_or(Error::InvalidValue)?;
    let (month, day) = rest.split_once('-').ok_or(Error::InvalidValue)?;
    if !is_digits(year) || year.len() < 4 || year.len() > 4 && year.starts_with('0') {
        return Err(Error::InvalidValue);
    }
    let (month, day) = (two_digits(month)?, two_digits(day)?);
    if !(1..=12).contains(&month) {
        return Err(Error::InvalidValue);
    }
    let year = text[..sign + year.len()]
        .parse()
        .map_err(|_| Error::DateTimeOverflow)?;
    let year = year_in_range(year)?;
    if !(1..=days_in_month(year, month)).contains(&day) {
        return Err(Error::InvalidValue);
    }
    Ok((year, month, day))
}

/// `hh:mm:ss(.f+)?` or `24:00:00(.0+)?`; digits of the fraction past the ninth are dropped.
fn time_fields(text: &str) -> Result<(u8, u8, u8, u32), Error> {
    let (text, fraction) = match text.split_once('.') {
        Some((text, fraction)) => (text, Some(fraction)),
        None => (text, None),
    };
    let (hour, rest) = text.split_once(':').ok_or(Error::InvalidValue)?;
    let (minute, second) = rest.split_once(':').ok_or(Error::InvalidValue)?;
    let nanos = fraction.map_or(Ok(0), nanos)?;
    let (hour, minute, second) = (two_digits(hour)?, two_digits(minute)?, two_digits(second)?);
    let end_of_day = hour == 24
        && minute == 0
        && second == 0
        && fraction.is_none_or(|f| f.bytes().all(|b| b == b'0'));
    if hour > 23 && !end_of_day || minute > 59 || second > 59 {
        return Err(Error::InvalidValue);
    }
    Ok((hour, minute, second, nanos))
}

/// The digits after a decimal point as nanoseconds, truncated.
fn nanos(fraction: &str) -> Result<u32, Error> {
    if !is_digits(fraction) {
        return Err(Error::InvalidValue);
    }
    let digits = fraction.bytes().chain(std::iter::repeat(b'0')).take(9);
    Ok(digits.fold(0, |sum, digit| sum * 10 + u32::from(digit - b'0')))
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

fn two_digits(text: &str) -> Result<u8, Error> {
    match text.as_bytes() {
        [a @ b'0'..=b'9', b @ b'0'..=b'9'] => Ok((a - b'0') * 10 + (b - b'0')),
        _ => Err(Error::InvalidValue),
    }
}

/// The value of an `xs:duration` or of one of its two subtypes: months and nanoseconds, both of
/// one sign.
///
/// The order is that of `xs:dayTimeDuration` and of `xs:yearMonthDuration`, where one of the
/// two is zero; `xs:duration` itself is unordered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Duration {
    months: i32,
    nanos: i128,
}

impl Duration {
    /// This duration as a timezone, in minutes from UTC.
    pub(crate) fn timezone_minutes(self) -> Result<i16, Error> {
        let minute = 60 * NANOS_PER_SECOND as i128;
        i16::try_from(self.nanos / minute)
            .ok()
            .filter(|minutes| minutes.unsigned_abs() <= 14 * 60)
            .filter(|_| self.months == 0 && self.nanos % minute == 0)
            .ok_or(Error::InvalidTimezone)
    }

    /// The duration of `months` and `nanos`, which share a sign. Months and whole days are at
    /// most `i32::MAX` in either sign, so the canonical form of every duration reads back.
    fn bounded(months: i128, nanos: i128) -> Result<Self, Error> {
        if (nanos / NANOS_PER_DAY).unsigned_abs() > i32::MAX as u128 {
            return Err(Error::DurationOverflow);
        }
        // The range of months is symmetric, so that every duration can be negated.
        let months = i32::try_from(months).ok().filter(|m| *m != i32::MIN);
        Ok(Self {
            months: months.ok_or(Error::DurationOverflow)?,
            nanos,
        })
    }

    /// This duration plus `other`, or minus it for a `sign` of -1; both are of one subtype.
    pub(crate) fn plus(self, other: Self, sign: i8) -> Result<Self, Error> {
        let sign = i128::from(sign);
        Self::bounded(
            i128::from(self.months) + sign * i128::from(other.months),
            self.nanos + sign * other.nanos,
        )
    }

    /// This duration times `factor`, or divided by it. The months are computed as an
    /// `xs:double` and go to the nearest one, a half toward positive infinity. The nanoseconds are
    /// multiplied by the shortest decimal that reads back as `factor`, or as its reciprocal as a
    /// double, and cut toward zero: one second times `0.3e0` is `PT0.3S`.
    pub(crate) fn scaled(self, factor: f64, divide: bool) -> Result<Self, Error> {
        if factor.is_nan() {
            return Err(Error::NaNFactor);
        }
        let multiplier = if divide { factor.recip() } else { factor };
        if multiplier.is_infinite() {
            return Err(Error::DurationOverflow);
        }
        if multiplier == 0.0 {
            return Self::bounded(0, 0);
        }
        let months = f64::from(self.months);
        let months = if divide {
            months / factor
        } else {
            months * factor
        };
        let below = months.floor();
        let months = below + f64::from(u8::from(months - below >= 0.5));
        // `Display` writes that shortest decimal without an exponent, in under 350 characters.
        let multiplier = Decimal::parse_decimal(&multiplier.to_string())
            .expect("a finite double is within MAX_DIGITS");
        let nanos = Decimal::from_scaled(self.nanos, 0)
            .checked_mul(&multiplier)
            .ok()
            .and_then(|exact| exact.truncated_to_i128())
            .ok_or(Error::DurationOverflow)?;
        // The cast saturates, which stays out of range.
        Self::bounded(months as i128, nanos)
    }

    /// A timezone of `minutes` from UTC as an `xs:dayTimeDuration`.
    pub(crate) fn of_timezone(minutes: i16) -> Self {
        Self {
            months: 0,
            nanos: i128::from(minutes) * 60 * NANOS_PER_SECOND as i128,
        }
    }

    pub(crate) fn years(self) -> i32 {
        self.months / 12
    }

    pub(crate) fn months(self) -> i32 {
        self.months % 12
    }

    pub(crate) fn days(self) -> i128 {
        self.nanos / NANOS_PER_DAY
    }

    pub(crate) fn hours(self) -> i128 {
        self.nanos / (3600 * NANOS_PER_SECOND as i128) % 24
    }

    pub(crate) fn minutes(self) -> i128 {
        self.nanos / (60 * NANOS_PER_SECOND as i128) % 60
    }

    /// The seconds of the last minute, with their fraction.
    pub(crate) fn seconds(self) -> Decimal {
        Decimal::from_scaled(self.nanos % (60 * NANOS_PER_SECOND as i128), 9)
    }

    /// The time of this `xs:dayTimeDuration` over `count` items, the nanoseconds cut toward zero.
    pub(crate) fn mean_of(self, count: i64) -> Result<Self, Error> {
        Self::bounded(i128::from(self.months), self.nanos / i128::from(count))
    }

    /// The months of this `xs:yearMonthDuration` over those of `divisor`.
    pub(crate) fn months_over(self, divisor: Self) -> Result<Decimal, Error> {
        let months = |d: Self| Decimal::from(i64::from(d.months));
        Ok(months(self).checked_div_to(&months(divisor), RATIO_PLACES)?)
    }

    /// The seconds of this `xs:dayTimeDuration` over those of `divisor`.
    pub(crate) fn seconds_over(self, divisor: Self) -> Result<Decimal, Error> {
        let seconds = |d: Self| Decimal::from_scaled(d.nanos, 9);
        Ok(seconds(self).checked_div_to(&seconds(divisor), RATIO_PLACES)?)
    }

    /// Without the whole days: what moves a time of day.
    pub(crate) fn within_a_day(self) -> Self {
        Self {
            nanos: self.nanos % NANOS_PER_DAY,
            ..self
        }
    }

    /// Without the months.
    pub(crate) fn day_time(self) -> Self {
        Self { months: 0, ..self }
    }

    /// Without the days and time.
    pub(crate) fn year_month(self) -> Self {
        Self { nanos: 0, ..self }
    }

    /// The canonical form, with `zero` for a duration of no length.
    pub(crate) fn write(&self, zero: &str, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.months == 0 && self.nanos == 0 {
            return f.write_str(zero);
        }
        if self.months < 0 || self.nanos < 0 {
            f.write_str("-")?;
        }
        f.write_str("P")?;
        let months = self.months.unsigned_abs();
        write_part((months / 12).into(), 'Y', f)?;
        write_part((months % 12).into(), 'M', f)?;
        let nanos = self.nanos.unsigned_abs();
        let seconds = nanos / NANOS_PER_SECOND;
        let fraction = (nanos % NANOS_PER_SECOND) as u32;
        write_part(seconds / 86_400, 'D', f)?;
        if nanos.is_multiple_of(86_400 * NANOS_PER_SECOND) {
            return Ok(());
        }
        f.write_str("T")?;
        write_part(seconds / 3600 % 24, 'H', f)?;
        write_part(seconds / 60 % 60, 'M', f)?;
        if !seconds.is_multiple_of(60) || fraction != 0 {
            write!(f, "{}", seconds % 60)?;
            write_fraction(fraction, f)?;
            f.write_str("S")?;
        }
        Ok(())
    }
}

fn write_part(count: u128, designator: char, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    if count == 0 {
        return Ok(());
    }
    write!(f, "{count}{designator}")
}

/// `-?PnYnMnDTnHnMnS`; `years_months` and `days_time` say which components the type admits.
pub(crate) fn parse_duration(
    text: &str,
    years_months: bool,
    days_time: bool,
) -> Result<Duration, Error> {
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text),
    };
    let text = text.strip_prefix('P').ok_or(Error::InvalidValue)?;
    let (date, time) = match text.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    if time == Some("") || date.is_empty() && time.is_none() {
        return Err(Error::InvalidValue);
    }
    let [years, months, days] = components(date, ['Y', 'M', 'D'])?;
    let [hours, minutes, seconds] = components(time.unwrap_or(""), ['H', 'M', 'S'])?;
    if !years_months && (years.is_some() || months.is_some())
        || !days_time && (days.is_some() || time.is_some())
    {
        return Err(Error::InvalidValue);
    }
    let (seconds, fraction) = match seconds.map(|s| s.split_once('.').unwrap_or((s, "0"))) {
        Some((seconds, fraction)) => (Some(seconds), nanos(fraction)?),
        None => (None, 0),
    };
    // Every count is checked before one is read, so a bad form is never an overflow.
    let mut counts = [years, months, days, hours, minutes, seconds]
        .into_iter()
        .flatten();
    if !counts.all(is_digits) {
        return Err(Error::InvalidValue);
    }
    let months = total([(years, 12), (months, 1)])?;
    // Written counts that add up to too many months are a bad value, not an overflow.
    if months > i128::from(i32::MAX) {
        return Err(Error::InvalidValue);
    }
    let seconds = total([(days, 86_400), (hours, 3600), (minutes, 60), (seconds, 1)])?;
    let nanos = seconds * NANOS_PER_SECOND as i128 + i128::from(fraction);
    Duration::bounded(sign * months, sign * nanos)
}

/// The number before each of `designators`, which appear in this order or not at all.
fn components(mut text: &str, designators: [char; 3]) -> Result<[Option<&str>; 3], Error> {
    let mut found = [None; 3];
    for (slot, designator) in found.iter_mut().zip(designators) {
        if let Some((number, rest)) = text.split_once(designator) {
            *slot = Some(number);
            text = rest;
        }
    }
    if !text.is_empty() {
        return Err(Error::InvalidValue);
    }
    Ok(found)
}

/// The sum of each count times its unit.
fn total<const N: usize>(parts: [(Option<&str>, i128); N]) -> Result<i128, Error> {
    parts.into_iter().try_fold(0i128, |sum, (count, unit)| {
        let Some(count) = count else { return Ok(sum) };
        // `i32::MAX` is the largest count a lexical form takes, whatever the designator.
        let count: i32 = count.parse().map_err(|_| Error::DurationOverflow)?;
        Ok(sum + i128::from(count) * unit)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instant_reads_back_as_the_day_it_is() {
        // Two eras and the year 0 between them.
        let mut day = DateTime::new((-401, 1, 1), (23, 59, 59, 1), None);
        while day.year <= 401 {
            assert_eq!(DateTime::at_instant(day.instant(0), None), Ok(day));
            day.next_day().expect("a year within range");
        }
    }
}
