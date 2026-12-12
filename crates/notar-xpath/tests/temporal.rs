use std::cmp::Ordering;
use std::sync::Arc;

use notar_xpath::{Atomic, AtomicType, DateTime, Decimal, Duration, Error};
use proptest::prelude::*;

use AtomicType as T;

fn unbound(_: &str) -> Option<Arc<str>> {
    None
}

fn string(text: &str) -> Atomic {
    Atomic::String(text.into())
}

fn read(text: &str, target: AtomicType) -> Result<Atomic, Error> {
    string(text).cast(target, &unbound)
}

/// Prints `text` read as a `target`, and checks that the print reads back as the same value.
fn canonical(text: &str, target: AtomicType) -> String {
    let value = read(text, target).unwrap_or_else(|e| panic!("{text:?} {target:?}: {e}"));
    let form = value.to_string();
    assert_eq!(read(&form, target), Ok(value), "{text:?} printed {form:?}");
    form
}

#[test]
fn temporal_canonical_fixed() {
    for (text, target, form) in [
        ("2002-10-10", T::Date, "2002-10-10"),
        ("2002-10-10+13:00", T::Date, "2002-10-10+13:00"),
        ("2024-02-29", T::Date, "2024-02-29"),
        ("2000-02-29", T::Date, "2000-02-29"),
        ("-0001-12-31Z", T::Date, "-0001-12-31Z"),
        ("0000-01-01", T::Date, "0000-01-01"),
        ("-0000-01-01", T::Date, "0000-01-01"),
        ("12345-01-01", T::Date, "12345-01-01"),
        ("2024-01-01+05:30", T::Date, "2024-01-01+05:30"),
        ("2024-01-01-00:00", T::Date, "2024-01-01Z"),
        ("2024-01-01+00:00", T::Date, "2024-01-01Z"),
        ("2024-01-01-14:00", T::Date, "2024-01-01-14:00"),
        (
            "2002-10-10T12:00:00-05:00",
            T::DateTime,
            "2002-10-10T12:00:00-05:00",
        ),
        ("2024-12-31T24:00:00", T::DateTime, "2025-01-01T00:00:00"),
        (
            "2024-02-28T24:00:00.000Z",
            T::DateTime,
            "2024-02-29T00:00:00Z",
        ),
        ("13:20:00-05:00", T::Time, "13:20:00-05:00"),
        ("24:00:00", T::Time, "00:00:00"),
        ("12:00:00.500", T::Time, "12:00:00.5"),
        ("12:00:00.000", T::Time, "12:00:00"),
        ("12:00:00.000000001", T::Time, "12:00:00.000000001"),
        ("12:00:00.1234567899", T::Time, "12:00:00.123456789"),
        ("P2Y6M5DT12H35M30S", T::Duration, "P2Y6M5DT12H35M30S"),
        ("P1Y13M", T::Duration, "P2Y1M"),
        ("P0Y1347M0D", T::Duration, "P112Y3M"),
        ("-P1347M", T::Duration, "-P112Y3M"),
        ("PT90M", T::Duration, "PT1H30M"),
        ("PT36H", T::Duration, "P1DT12H"),
        ("PT61.500S", T::Duration, "PT1M1.5S"),
        ("-P0D", T::Duration, "PT0S"),
        ("-PT0.5S", T::Duration, "-PT0.5S"),
        ("PT24H", T::DayTimeDuration, "P1D"),
        ("P3DT10H30M", T::DayTimeDuration, "P3DT10H30M"),
        ("-P0D", T::DayTimeDuration, "PT0S"),
        ("P0Y", T::YearMonthDuration, "P0M"),
        ("P20Y15M", T::YearMonthDuration, "P21Y3M"),
    ] {
        assert_eq!(canonical(text, target), form, "{text:?} {target:?}");
    }
}

/// An optional timezone in a spelling that writes a zero offset as digits.
fn zone() -> impl Strategy<Value = String> {
    prop::option::of(-840i32..=840).prop_map(|offset| match offset {
        Some(offset) => {
            let sign = if offset < 0 { '-' } else { '+' };
            let offset = offset.abs();
            format!("{sign}{:02}:{:02}", offset / 60, offset % 60)
        }
        None => String::new(),
    })
}

const MAX_COUNT: u32 = i32::MAX as u32;

proptest! {
    #[test]
    fn temporal_canonical_round_trip_date_time(
        year in any::<i32>(),
        (month, day) in (1u8..=12, 1u8..=28),
        (hour, minute, second) in (0u8..24, 0u8..60, 0u8..60),
        fraction in "[0-9]{1,12}",
        zone in zone(),
    ) {
        let sign = if year < 0 { "-" } else { "" };
        let date = format!("{sign}{:04}-{month:02}-{day:02}", year.unsigned_abs());
        let time = format!("{hour:02}:{minute:02}:{second:02}.{fraction}000");
        canonical(&format!("{date}{zone}"), T::Date);
        canonical(&format!("{date}T{time}{zone}"), T::DateTime);
        canonical(&format!("{time}{zone}"), T::Time);
    }

    #[test]
    fn temporal_canonical_round_trip_duration(
        sign in "-?",
        (years, months) in (0u32..100_000, 0u32..100_000),
        // Each count is at most `i32::MAX`, and so is the day count of the canonical form.
        days in 0u32..1_000_000_000,
        (hours, minutes, seconds) in (0..=MAX_COUNT, 0..=MAX_COUNT, 0..=MAX_COUNT),
        fraction in "[0-9]{1,12}",
    ) {
        let months = format!("{years}Y{months}M");
        let time = format!("{days}DT{hours}H{minutes}M{seconds}.{fraction}00S");
        canonical(&format!("{sign}P{months}{time}"), T::Duration);
        canonical(&format!("{sign}P{time}"), T::DayTimeDuration);
        canonical(&format!("{sign}P{months}"), T::YearMonthDuration);
    }
}

#[test]
fn temporal_lexical_refused() {
    for (text, target) in [
        ("2023-02-29", T::Date),
        ("1900-02-29", T::Date),
        ("-0001-02-29", T::Date),
        ("2024-13-01", T::Date),
        ("2024-00-01", T::Date),
        ("2024-01-00", T::Date),
        ("2024-04-31", T::Date),
        ("2024-01-01+14:01", T::Date),
        ("2024-01-01+15:00", T::Date),
        ("2024-01-01+01:60", T::Date),
        ("2024-01-01 Z", T::Date),
        ("2024-01-01z", T::Date),
        ("999-01-01", T::Date),
        ("01234-01-01", T::Date),
        ("+2024-01-01", T::Date),
        ("2024-1-01", T::Date),
        ("2024-01-01T00:00:00", T::Date),
        ("24:00:01", T::Time),
        ("24:00:00.1", T::Time),
        ("24:00:00.0000000001", T::Time),
        ("24:01:00", T::Time),
        ("25:00:00", T::Time),
        ("12:60:00", T::Time),
        ("12:00:60", T::Time),
        ("12:00:00.", T::Time),
        ("12:00", T::Time),
        ("2024-01-01", T::DateTime),
        ("2024-01-01T24:00:01", T::DateTime),
        ("2024-01-01 00:00:00", T::DateTime),
        ("P1Y2MT", T::Duration),
        ("PT", T::Duration),
        ("P", T::Duration),
        ("", T::Duration),
        ("PT1.S", T::Duration),
        ("PT.5S", T::Duration),
        ("PT1.S", T::DayTimeDuration),
        ("PT.5S", T::DayTimeDuration),
        ("P-1Y", T::Duration),
        ("+P1Y", T::Duration),
        ("P1M1Y", T::Duration),
        ("P1Y1Y", T::Duration),
        ("P1S", T::Duration),
        ("PT1D", T::Duration),
        ("P1.5Y", T::Duration),
        ("P1DT1H", T::YearMonthDuration),
        ("P1D", T::YearMonthDuration),
        ("PT1M", T::YearMonthDuration),
        ("P1Y", T::DayTimeDuration),
        ("P1M", T::DayTimeDuration),
        ("P0YT1H", T::DayTimeDuration),
    ] {
        let error = read(text, target).expect_err(text);
        assert_eq!(error.code(), Some("FORG0001"), "{text:?} {target:?}");
    }
}

#[test]
fn temporal_lexical_trims_xml_space() {
    for (text, target, form) in [
        (" 2024-01-01\n", T::Date, "2024-01-01"),
        (
            "\t2024-01-01T10:00:00Z\r",
            T::DateTime,
            "2024-01-01T10:00:00Z",
        ),
        (" 10:00:00 ", T::Time, "10:00:00"),
        (" P1D ", T::Duration, "P1D"),
    ] {
        assert_eq!(canonical(text, target), form, "{text:?}");
        let untyped = Atomic::UntypedAtomic(text.into()).cast(target, &unbound);
        assert_eq!(untyped, read(text, target), "{text:?}");
    }
}

const TEMPORAL: [AtomicType; 6] = [
    T::Date,
    T::DateTime,
    T::Time,
    T::Duration,
    T::DayTimeDuration,
    T::YearMonthDuration,
];

#[test]
fn temporal_prop_overflow_codes() {
    let long = "9".repeat(3000);
    for (text, target, code) in [
        ("2147483648-01-01", T::Date, "FODT0001"),
        ("-2147483649-01-01", T::Date, "FODT0001"),
        ("2147483647-12-31T24:00:00", T::DateTime, "FODT0001"),
        (&format!("{long}-01-01"), T::Date, "FODT0001"),
        (&format!("{long}-01-01T00:00:00"), T::DateTime, "FODT0001"),
        ("P2147483648M", T::YearMonthDuration, "FODT0002"),
        ("-P2147483648M", T::YearMonthDuration, "FODT0002"),
        ("-2147483648-01-01", T::Date, "FODT0001"),
        // A months total over `i32::MAX` is no value, whatever the sign.
        ("P178956971Y", T::Duration, "FORG0001"),
        ("P178956971Y", T::YearMonthDuration, "FORG0001"),
        ("P2147483647Y", T::YearMonthDuration, "FORG0001"),
        ("P178956970Y8M", T::YearMonthDuration, "FORG0001"),
        ("-P178956970Y8M", T::YearMonthDuration, "FORG0001"),
        // The canonical form would count more days than a duration takes.
        ("P2147483647DT24H", T::DayTimeDuration, "FODT0002"),
        ("-P2147483647DT24H", T::Duration, "FODT0002"),
        // No count of a duration's lexical form is over `i32::MAX`.
        ("-P2147483649M", T::Duration, "FODT0002"),
        ("PT2147483648S", T::DayTimeDuration, "FODT0002"),
        ("-PT2147483648S", T::DayTimeDuration, "FODT0002"),
        ("PT2147483648M", T::DayTimeDuration, "FODT0002"),
        ("PT2147483648H", T::DayTimeDuration, "FODT0002"),
        ("P2147483648D", T::DayTimeDuration, "FODT0002"),
        ("P2147483648Y", T::YearMonthDuration, "FODT0002"),
        ("PT200000000000S", T::DayTimeDuration, "FODT0002"),
        ("PT9223372036854775807S", T::DayTimeDuration, "FODT0002"),
        (
            "PT9223372036854775807.999999999S",
            T::DayTimeDuration,
            "FODT0002",
        ),
        ("PT9223372036854775808S", T::DayTimeDuration, "FODT0002"),
        ("-PT9223372036854775807S", T::DayTimeDuration, "FODT0002"),
        ("-PT9223372036854775808S", T::DayTimeDuration, "FODT0002"),
        ("-PT9223372036854775809S", T::DayTimeDuration, "FODT0002"),
        ("P106751991167300D", T::DayTimeDuration, "FODT0002"),
        (&format!("P{long}Y"), T::Duration, "FODT0002"),
        (&format!("PT{long}H"), T::DayTimeDuration, "FODT0002"),
        // A bad form is not an overflow, however large its numbers.
        (&format!("P{long}Yx"), T::Duration, "FORG0001"),
        (&format!("P{long}YT.S"), T::Duration, "FORG0001"),
        (&format!("{long}-13-01"), T::Date, "FORG0001"),
    ] {
        let error = read(text, target).expect_err(text);
        assert_eq!(error.code(), Some(code), "{text:.40} {target:?}");
    }
    for (text, target) in [
        ("2147483647-12-31", T::Date),
        ("-2147483647-01-01", T::Date),
        ("P2147483647M", T::YearMonthDuration),
        ("PT2147483647.999999999S", T::DayTimeDuration),
        ("-PT2147483647S", T::Duration),
        ("P1DT2147483647H", T::Duration),
        ("P2147483647DT23H59M59.999999999S", T::DayTimeDuration),
        ("-P2147483647DT23H59M59.999999999S", T::Duration),
        ("PT00000000002147483647S", T::DayTimeDuration),
        (&format!("12:00:00.{long}"), T::Time),
        (&format!("PT0.{long}S"), T::Duration),
        (&format!("P{}1Y", "0".repeat(3000)), T::Duration),
    ] {
        canonical(text, target);
    }
}

/// A value that reads back, or one of the three codes a string cast has.
fn check_string_cast(text: &str) -> Result<(), TestCaseError> {
    for target in TEMPORAL {
        match read(text, target) {
            Ok(value) => prop_assert_eq!(read(&value.to_string(), target), Ok(value)),
            Err(error) => prop_assert!(
                matches!(error.code(), Some("FORG0001" | "FODT0001" | "FODT0002")),
                "{text:?} {target:?}: {error:?}"
            ),
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn temporal_prop_arbitrary_text(text in any::<String>()) {
        check_string_cast(&text)?;
    }

    #[test]
    fn temporal_prop_near_lexical(text in "[-+PTYMDHSZ:. 0-9é]{0,30}") {
        check_string_cast(&text)?;
    }

    #[test]
    fn temporal_prop_shaped(
        text in "-?[0-9]{4,12}-[01][0-9]-[0-3][0-9](T[0-2][0-9]:[0-6][0-9]:[0-6][0-9](\\.[0-9]{1,12})?)?(Z|[+-][01][0-9]:[0-6][0-9])?\
                 |-?P([0-9]{1,25}Y)?([0-9]{1,25}M)?([0-9]{1,40}D)?(T([0-9]{1,25}H)?([0-9]{1,25}M)?([0-9]{1,40}(\\.[0-9]{1,12})?S)?)?",
    ) {
        check_string_cast(&text)?;
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn temporal_prop_long_digits(digits in "[0-9]{1000,3000}") {
        for text in [
            format!("{digits}-01-01"),
            format!("-{digits}-01-01T00:00:00Z"),
            format!("2024-01-01T00:00:00.{digits}"),
            format!("00:00:00.{digits}"),
            format!("P{digits}Y"),
            format!("P{digits}M"),
            format!("-P{digits}D"),
            format!("PT{digits}H"),
            format!("PT{digits}M"),
            format!("PT{digits}S"),
            format!("PT1.{digits}S"),
            digits.clone(),
        ] {
            check_string_cast(&text)?;
        }
    }
}

fn moment(text: &str, target: AtomicType) -> DateTime {
    match read(text, target) {
        Ok(Atomic::Date(value) | Atomic::DateTime(value) | Atomic::Time(value)) => value,
        other => panic!("{text:?} gave {other:?}"),
    }
}

fn span(text: &str, target: AtomicType) -> Duration {
    match read(text, target) {
        Ok(
            Atomic::Duration(value)
            | Atomic::DayTimeDuration(value)
            | Atomic::YearMonthDuration(value),
        ) => value,
        other => panic!("{text:?} gave {other:?}"),
    }
}

/// The error handed in for an implicit timezone nobody supplied.
const UNSET: Error = Error::ClockNotSupplied("eq");

/// `left` against `right`, checked from both sides.
fn assert_order(
    left: &str,
    right: &str,
    target: AtomicType,
    implicit: Option<i16>,
    expected: Ordering,
) {
    let (a, b) = (moment(left, target), moment(right, target));
    let context = format!("{left} against {right} under {implicit:?}");
    let implicit = implicit.ok_or(UNSET);
    assert_eq!(a.compare(&b, implicit), Ok(expected), "{context}");
    assert_eq!(b.compare(&a, implicit), Ok(expected.reverse()), "{context}");
}

#[test]
fn temporal_order_date_time() {
    use Ordering::{Equal, Greater, Less};
    for (left, right, target, expected) in [
        (
            "2024-01-01T23:00:00-02:00",
            "2024-01-02T01:00:00Z",
            T::DateTime,
            Equal,
        ),
        (
            "2024-01-01T00:00:00",
            "2024-01-01T00:00:00.000000001",
            T::DateTime,
            Less,
        ),
        ("2023-12-31", "2024-01-01", T::Date, Less),
        ("2024-02-29", "2024-03-01", T::Date, Less),
        ("-0001-12-31", "0000-01-01", T::Date, Less),
        ("-0002-12-31", "-0001-01-01", T::Date, Less),
        ("-2147483647-01-01Z", "2147483647-12-31Z", T::Date, Less),
        ("2004-12-25Z", "2004-12-25+07:00", T::Date, Greater),
        ("2004-12-25-12:00", "2004-12-26+12:00", T::Date, Equal),
        ("21:30:00+10:30", "06:00:00-05:00", T::Time, Equal),
        // On the reference date the first is on the next day in UTC.
        ("23:00:00-02:00", "01:00:00Z", T::Time, Greater),
        ("00:30:00+01:00", "00:00:00Z", T::Time, Less),
        ("24:00:00+01:00", "00:00:00+01:00", T::Time, Equal),
    ] {
        assert_order(left, right, target, None, expected);
    }
}

#[test]
fn temporal_order_implicit_timezone() {
    let (local, zoned) = ("2024-01-01T12:00:00", "2024-01-01T12:00:00+01:00");
    assert_order(local, zoned, T::DateTime, Some(60), Ordering::Equal);
    assert_order(local, zoned, T::DateTime, Some(0), Ordering::Greater);
    let (a, b) = (moment(local, T::DateTime), moment(zoned, T::DateTime));
    for result in [a.compare(&b, Err(UNSET)), b.compare(&a, Err(UNSET))] {
        assert_eq!(result, Err(UNSET));
    }
    // Two untimezoned values keep their order under any implicit timezone.
    assert_order("12:00:00", "13:00:00", T::Time, Some(-840), Ordering::Less);
}

#[test]
fn temporal_order_durations() {
    use Ordering::{Equal, Greater, Less};
    for (left, right, target, expected) in [
        ("PT1H", "PT61M", T::DayTimeDuration, Less),
        ("-P1D", "PT0S", T::DayTimeDuration, Less),
        ("PT0S", "PT0.000000001S", T::DayTimeDuration, Less),
        ("-PT1S", "-PT2S", T::DayTimeDuration, Greater),
        ("PT24H", "P1D", T::DayTimeDuration, Equal),
        ("P1Y", "P11M", T::YearMonthDuration, Greater),
        ("-P1M", "P0M", T::YearMonthDuration, Less),
        ("P1Y", "P12M", T::YearMonthDuration, Equal),
    ] {
        let order = span(left, target).cmp(&span(right, target));
        assert_eq!(order, expected, "{left} against {right}");
    }
    assert_eq!(span("P1Y", T::Duration), span("P12M", T::Duration));
    assert_eq!(span("PT24H", T::Duration), span("P1D", T::Duration));
    assert_ne!(span("P1M", T::Duration), span("P30D", T::Duration));
    assert_ne!(span("P1M", T::Duration), span("-P1M", T::Duration));
    // Across the subtypes.
    assert_eq!(span("P1Y", T::YearMonthDuration), span("P12M", T::Duration));
    assert_eq!(span("PT24H", T::DayTimeDuration), span("P1D", T::Duration));
    assert_eq!(
        span("P0M", T::YearMonthDuration),
        span("PT0S", T::DayTimeDuration)
    );
}

const DATE_TIME: &str = "(19|20)[0-9]{2}-0[1-9]-[01][1-9]T[01][0-9]:[0-5][0-9]:[0-5][0-9]\
                         (Z|[+-]0[0-9]:[0-5][0-9])?";

proptest! {
    #[test]
    fn temporal_order_one_instant_two_offsets(
        (year, month, day) in (1000u16..3000, 1u8..=12, 2i32..=27),
        minute_of_day in 0i32..1440,
        (first, second) in (-840i32..=840, -840i32..=840),
    ) {
        let write = |offset: i32| {
            let local = day * 1440 + minute_of_day + offset;
            let (day, hour, minute) = (local / 1440, local / 60 % 24, local % 60);
            let sign = if offset < 0 { '-' } else { '+' };
            let (zh, zm) = (offset.abs() / 60, offset.abs() % 60);
            let date = format!("{year}-{month:02}-{day:02}");
            moment(&format!("{date}T{hour:02}:{minute:02}:00{sign}{zh:02}:{zm:02}"), T::DateTime)
        };
        prop_assert_eq!(write(first).compare(&write(second), Err(UNSET)), Ok(Ordering::Equal));
    }

    /// `24:00:00` is the next day's midnight, across every month and year end.
    #[test]
    fn temporal_order_end_of_day(
        year in -2_000_000_000i32..2_000_000_000,
        (month, day) in (1u8..=12, prop::sample::select(vec![1u8, 28, 29, 30, 31])),
    ) {
        let sign = if year < 0 { "-" } else { "" };
        let date = format!("{sign}{:04}-{month:02}-{day:02}", year.unsigned_abs());
        prop_assume!(read(&date, T::Date).is_ok());
        let carried = moment(&format!("{date}T24:00:00Z"), T::DateTime);
        let shifted = moment(&format!("{date}T10:00:00-14:00"), T::DateTime);
        prop_assert_eq!(carried.compare(&shifted, Err(UNSET)), Ok(Ordering::Equal));
    }

    #[test]
    fn temporal_order_antisymmetric(
        left in DATE_TIME,
        right in DATE_TIME,
        implicit in prop::option::of(-840i16..=840),
    ) {
        let (a, b) = (moment(&left, T::DateTime), moment(&right, T::DateTime));
        let implicit = implicit.ok_or(UNSET);
        let reversed = b.compare(&a, implicit).map(Ordering::reverse);
        prop_assert_eq!(a.compare(&b, implicit), reversed);
    }
}

fn bound_p(prefix: &str) -> Option<Arc<str>> {
    (prefix == "p").then(|| "urn:p".into())
}

#[test]
fn temporal_cast_matrix() {
    const X: &str = "XPTY0004";
    const V: &str = "FORG0001";
    const N: &str = "FOCA0002";
    const P: &str = "FONS0004";
    const E20: &str = "100000000000000000000";
    const D: &str = "2024-05-06+02:00";
    const MIDNIGHT: &str = "2024-05-06T00:00:00+02:00";
    const DT: &str = "2024-05-06T07:08:09+02:00";
    const TM: &str = "07:08:09+02:00";
    const DUR: &str = "P1Y2M3DT4H";
    const NEG: &str = "-P1Y2M3DT4H";
    let targets = [
        T::String,
        T::Boolean,
        T::Decimal,
        T::Integer,
        T::Double,
        T::QName,
        T::AnyUri,
        T::UntypedAtomic,
        T::Date,
        T::DateTime,
        T::Time,
        T::Duration,
        T::DayTimeDuration,
        T::YearMonthDuration,
    ];
    let untyped = |t: &str| Atomic::UntypedAtomic(t.into());
    let uri = |t: &str| Atomic::AnyUri(t.into());
    let decimal = |t| Atomic::Decimal(Decimal::parse_decimal(t).unwrap());
    let integer = |t| Atomic::Integer(Decimal::parse_integer(t).unwrap());
    let qname = |t| string(t).cast(T::QName, &bound_p).unwrap();
    let value = |t, target| read(t, target).unwrap();
    // Per source the canonical form or the error code for each target.
    #[rustfmt::skip]
    let rows = [
        (value(D, T::Date),        [D,   X, X, X, X, X, X, D,   D, MIDNIGHT, X,  X,   X,         X]),
        (value(DT, T::DateTime),   [DT,  X, X, X, X, X, X, DT,  D, DT,       TM, X,   X,         X]),
        (value(TM, T::Time),       [TM,  X, X, X, X, X, X, TM,  X, X,        TM, X,   X,         X]),
        (value(DUR, T::Duration),  [DUR, X, X, X, X, X, X, DUR, X, X,        X,  DUR, "P3DT4H",  "P1Y2M"]),
        (value(NEG, T::Duration),  [NEG, X, X, X, X, X, X, NEG, X, X,        X,  NEG, "-P3DT4H", "-P1Y2M"]),
        (value("P3DT4H", T::DayTimeDuration),
            ["P3DT4H", X, X, X, X, X, X, "P3DT4H", X, X, X, "P3DT4H", "P3DT4H", "P0M"]),
        (value("P1Y", T::YearMonthDuration),
            ["P1Y",    X, X, X, X, X, X, "P1Y",    X, X, X, "P1Y",    "PT0S",   "P1Y"]),

        (string(" 2024-05-06 "),
            [" 2024-05-06 ", V, V, V, V, V, "2024-05-06", " 2024-05-06 ", "2024-05-06", V, V, V, V, V]),
        (untyped("P1M"),
            ["P1M",          V, V, V, V, "P1M", "P1M",    "P1M",          V, V, V, "P1M", V,    "P1M"]),
        (string(" 1 "),            [" 1 ",   "true",  "1",    "1",  "1",      V,     "1",     " 1 ",    V, V, V, V, V, V]),
        (string("a"),              ["a",     V,       V,      V,    V,        "a",   "a",     "a",      V, V, V, V, V, V]),
        (untyped("-1.5"),          ["-1.5",  V,       "-1.5", V,    "-1.5",   V,     "-1.5",  "-1.5",   V, V, V, V, V, V]),
        (untyped("q:a"),           ["q:a",   V,       V,      V,    V,        P,     "q:a",   "q:a",    V, V, V, V, V, V]),
        (Atomic::Boolean(true),    ["true",  "true",  "1",    "1",  "1",      X,     X,       "true",   X, X, X, X, X, X]),
        (Atomic::Boolean(false),   ["false", "false", "0",    "0",  "0",      X,     X,       "false",  X, X, X, X, X, X]),
        (decimal("2.5"),           ["2.5",   "true",  "2.5",  "2",  "2.5",    X,     X,       "2.5",    X, X, X, X, X, X]),
        (decimal("0"),             ["0",     "false", "0",    "0",  "0",      X,     X,       "0",      X, X, X, X, X, X]),
        (integer("-7"),            ["-7",    "true",  "-7",   "-7", "-7",     X,     X,       "-7",     X, X, X, X, X, X]),
        (integer("0"),             ["0",     "false", "0",    "0",  "0",      X,     X,       "0",      X, X, X, X, X, X]),
        (Atomic::Double(1e20),     ["1.0E20","true",  E20,    E20,  "1.0E20", X,     X,       "1.0E20", X, X, X, X, X, X]),
        (Atomic::Double(f64::NAN), ["NaN",   "false", N,      N,    "NaN",    X,     X,       "NaN",    X, X, X, X, X, X]),
        (qname("a"),               ["a",     X,       X,      X,    X,        "a",   X,       "a",      X, X, X, X, X, X]),
        (qname("p:a"),             ["p:a",   X,       X,      X,    X,        "p:a", X,       "p:a",    X, X, X, X, X, X]),
        (uri("urn:x"),             ["urn:x", X,       X,      X,    X,        X,     "urn:x", "urn:x",  X, X, X, X, X, X]),
        (uri("1"),                 ["1",     X,       X,      X,    X,        X,     "1",     "1",      X, X, X, X, X, X]),
    ];
    for (source, outcomes) in rows {
        for (target, expected) in targets.into_iter().zip(outcomes) {
            let result = source.cast(target, &bound_p);
            let context = format!("{source:?} as {target:?}");
            let castable = source.castable(target, &bound_p);
            assert_eq!(castable, result.is_ok(), "{context}");
            match result {
                Ok(value) => {
                    assert_eq!(value.atomic_type(), target, "{context}");
                    assert_eq!(value.to_string(), expected, "{context}");
                }
                Err(error) => assert_eq!(error.code(), Some(expected), "{context}"),
            }
        }
    }
}
