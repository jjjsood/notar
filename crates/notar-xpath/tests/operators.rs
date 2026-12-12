//! Arithmetic, range, comparison and logic operators.

use notar_xml::Document;
use notar_xpath::{Atomic, AtomicType, DynamicContext, Error, Item, Node, Sequence, StaticContext};

fn atomic(text: &str, target: AtomicType) -> Atomic {
    Atomic::String(text.into())
        .cast(target, &|prefix| (prefix == "p").then(|| "urn:p".into()))
        .expect(text)
}

fn value<'d>(text: &str, target: AtomicType) -> Sequence<'d> {
    vec![Item::Atomic(atomic(text, target))]
}

/// The variables every expression here may read.
fn bindings<'d>() -> Vec<(&'static str, Sequence<'d>)> {
    use AtomicType as T;
    vec![
        ("i", value("7", T::Integer)),
        ("d", value("2.5", T::Decimal)),
        ("e", value("2.5", T::Double)),
        ("u", value("3", T::UntypedAtomic)),
        ("ten", value("10", T::UntypedAtomic)),
        ("bad", value("x", T::UntypedAtomic)),
        ("inf", value("INF", T::Double)),
        ("nan", value("NaN", T::Double)),
        ("t", value("true", T::Boolean)),
        ("f", value("false", T::Boolean)),
        ("utrue", value("1", T::UntypedAtomic)),
        ("uri", value("urn:x", T::AnyUri)),
        ("q", value("p:q", T::QName)),
        ("r", value("p:r", T::QName)),
        ("date", value("2024-01-01", T::Date)),
        ("later", value("2024-01-02", T::Date)),
        ("udate", value("2024-01-01", T::UntypedAtomic)),
        ("moment", value("2024-01-01T00:00:00", T::DateTime)),
        ("noon", value("12:00:00", T::Time)),
        ("night", value("23:00:00", T::Time)),
        ("local", value("2024-01-01T12:00:00", T::DateTime)),
        ("zoned", value("2024-01-01T12:00:00+01:00", T::DateTime)),
        ("utc", value("2024-01-01T12:00:00Z", T::DateTime)),
        ("month", value("P1M", T::YearMonthDuration)),
        ("year", value("P1Y", T::YearMonthDuration)),
        ("no_months", value("P0M", T::YearMonthDuration)),
        ("day", value("P1D", T::DayTimeDuration)),
        ("hour", value("PT1H", T::DayTimeDuration)),
        ("no_time", value("PT0S", T::DayTimeDuration)),
        ("span", value("P1M1D", T::Duration)),
        ("back_day", value("-P1D", T::DayTimeDuration)),
        ("back_month", value("-P1M", T::YearMonthDuration)),
        ("hours47", value("PT47H", T::DayTimeDuration)),
        ("seconds", value("PT1.5S", T::DayTimeDuration)),
        ("jan31", value("2024-01-31", T::Date)),
        ("jan31_common", value("2023-01-31", T::Date)),
        ("march31", value("2024-03-31", T::Date)),
        ("early", value("00:30:00", T::Time)),
        ("late", value("23:30:00", T::Time)),
        ("max_date", value("2147483647-12-31", T::Date)),
        ("min_date", value("-2147483647-01-01", T::Date)),
        ("max_months", value("P2147483647M", T::YearMonthDuration)),
        (
            "max_seconds",
            value("P2147483647DT23H59M59.999999999S", T::DayTimeDuration),
        ),
        (
            "two",
            [value("1", T::Integer), value("2", T::Integer)].concat(),
        ),
        ("empty", Vec::new()),
    ]
}

fn document(xml: &str) -> Document {
    notar_xml::parse(xml.as_bytes(), &notar_xml::Options::default()).expect(xml)
}

const XML: &str = r#"<a n="3" w="x"><b>4</b><c/></a>"#;

/// The element `a`, its attribute `n` and its children `b` and `c`, as `$a`, `$n`, `$b`, `$c`.
fn nodes<'d>(root: Node<'d>) -> [(&'static str, Sequence<'d>); 4] {
    let document = root.document();
    let at = |id| vec![Item::Node(root.at(id).expect("a node"))];
    let a = document.children(root.id()).next().expect("an element");
    let n = document.attributes(a).next().expect("an attribute");
    let mut children = document.children(a);
    let mut child = || at(children.next().expect("a child"));
    [("a", at(a)), ("n", at(n)), ("b", child()), ("c", child())]
}

/// Evaluates `text` with the variables of [`bindings`] and [`nodes`] bound in `context`.
fn evaluate<'d>(
    text: &str,
    fixture: &'d Document,
    context: &mut DynamicContext<'d>,
) -> Result<Sequence<'d>, Error> {
    let mut names = StaticContext::default();
    let root = context.add_document(fixture);
    for (name, value) in bindings().into_iter().chain(nodes(root)) {
        names.declare_variable(None, name);
        context.bind(None, name, value);
    }
    names.compile(text).expect(text).evaluate(context)
}

/// Each value as `value:Type`, or `!` and the error's code, its name where it has none.
fn shown(result: Result<Sequence, Error>) -> String {
    match result {
        Ok(items) => items
            .iter()
            .map(|item| match item {
                Item::Atomic(value) => format!("{value}:{:?}", value.atomic_type()),
                Item::Node(node) => format!("{node:?}"),
            })
            .collect::<Vec<_>>()
            .join(" "),
        Err(error) => match error.code() {
            Some(code) => format!("!{code}"),
            None => format!("!{error:?}"),
        },
    }
}

fn check(cases: &[(&str, &str)]) {
    let fixture = document(XML);
    for (text, expected) in cases {
        let mut context = DynamicContext::default();
        let result = shown(evaluate(text, &fixture, &mut context));
        assert_eq!(&result, expected, "{text}");
    }
}

/// `text` under `budget` steps.
fn within(text: &str, budget: u64) -> String {
    let fixture = document(XML);
    let mut context = DynamicContext::default();
    context.step_budget = budget;
    shown(evaluate(text, &fixture, &mut context))
}

const TRUE: &str = "true:Boolean";
const FALSE: &str = "false:Boolean";

mod arithmetic {
    use super::*;

    #[test]
    fn integers_stay_integers_except_under_div() {
        check(&[
            ("1 + 2", "3:Integer"),
            ("1 - 2", "-1:Integer"),
            ("2 * 3", "6:Integer"),
            ("1 div 3", "0.333333333333333333:Decimal"),
            ("4 div 2", "2:Decimal"),
            ("7 idiv 2", "3:Integer"),
            ("7 mod 2", "1:Integer"),
            ("1 + 2 * 3 - 4", "3:Integer"),
            ("10 - 4 - 3", "3:Integer"),
        ]);
    }

    #[test]
    fn operands_promote_to_the_wider_type() {
        check(&[
            ("$i + $d", "9.5:Decimal"),
            ("$d + $i", "9.5:Decimal"),
            ("$d + $d", "5:Decimal"),
            ("$i + $e", "9.5:Double"),
            ("$e + $i", "9.5:Double"),
            ("$d + $e", "5:Double"),
            ("$e + $d", "5:Double"),
            ("$i + $u", "10:Double"),
            ("$u + $i", "10:Double"),
            ("$d + $u", "5.5:Double"),
            ("$e - $u", "-0.5:Double"),
            ("$u + $u", "6:Double"),
            ("$d * $i", "17.5:Decimal"),
            ("$n + 1", "4:Double"),
            ("$b * $n", "12:Double"),
            ("1 * $a", "4:Double"),
            ("$bad - 1", "!FORG0001"),
        ]);
    }

    #[test]
    fn an_empty_operand_gives_empty_and_a_wrong_one_a_type_error() {
        check(&[
            ("() + 1", ""),
            ("1 * $empty", ""),
            ("-()", ""),
            ("+()", ""),
            ("1 + () + 2", ""),
            ("(1, 2) + 1", "!XPTY0004"),
            ("1 - $two", "!XPTY0004"),
            ("-$two", "!XPTY0004"),
            ("'1' + 1", "!XPTY0004"),
            ("1 mod 'a'", "!XPTY0004"),
            ("$t + 1", "!XPTY0004"),
            ("$date + 1", "!XPTY0004"),
            ("$date - $date", "PT0S:DayTimeDuration"),
            ("+'a'", "!XPTY0004"),
            ("-'a'", "!XPTY0004"),
        ]);
    }

    #[test]
    fn signs_flip_by_parity() {
        check(&[
            ("-7", "-7:Integer"),
            ("--7", "7:Integer"),
            ("- + - 2.5", "2.5:Decimal"),
            ("-0", "0:Integer"),
            ("-0e0", "-0:Double"),
            ("-$e", "-2.5:Double"),
            ("-$u", "-3:Double"),
            ("+$u", "3:Double"),
        ]);
    }

    #[test]
    fn idiv_truncates_and_mod_takes_the_dividends_sign() {
        check(&[
            ("-7 idiv 2", "-3:Integer"),
            ("7 idiv -2", "-3:Integer"),
            ("-7 idiv -2", "3:Integer"),
            ("5.5 idiv 2", "2:Integer"),
            ("-7e0 idiv 2", "-3:Integer"),
            ("5 idiv $inf", "0:Integer"),
            ("-5.5 mod 2", "-1.5:Decimal"),
            ("5 mod -2", "1:Integer"),
            ("-5e0 mod 2", "-1:Double"),
            ("5e0 mod -2", "1:Double"),
        ]);
    }

    #[test]
    fn a_zero_divisor() {
        check(&[
            ("1 div 0", "!FOAR0001"),
            ("1.0 div 0.0", "!FOAR0001"),
            ("1 idiv 0", "!FOAR0001"),
            ("1 mod 0", "!FOAR0001"),
            ("1.5 idiv 0.0", "!FOAR0001"),
            ("1.5 mod 0", "!FOAR0001"),
            ("1 div 0e0", "INF:Double"),
            ("-1 div 0e0", "-INF:Double"),
            ("1 div -0e0", "-INF:Double"),
            ("0e0 div 0", "NaN:Double"),
            ("1 mod 0e0", "NaN:Double"),
            ("1e0 idiv 0", "!FOAR0001"),
            ("1 idiv -0e0", "!FOAR0001"),
            ("$nan idiv 1", "!FOAR0002"),
            ("1 idiv $nan", "!FOAR0002"),
            ("$inf idiv 1", "!FOAR0002"),
            ("1e308 idiv 1e-308", "!FOAR0002"),
        ]);
    }

    #[test]
    fn a_result_over_the_digit_limit() {
        let big = "9".repeat(notar_xpath::MAX_DIGITS as usize);
        for text in [
            format!("{big} + 1"),
            format!("-{big} - 1"),
            format!("{big} * 10"),
            format!("{big}.0 * 10.0"),
            format!("{big} div 0.1"),
            format!("{big} idiv 0.1"),
        ] {
            check(&[(&text, "!FOAR0002")]);
        }
    }
}

mod temporal_arithmetic {
    use super::*;

    #[test]
    fn a_date_moves_by_a_duration() {
        check(&[
            ("$jan31 + $month", "2024-02-29:Date"),
            ("$jan31_common + $month", "2023-02-28:Date"),
            ("$month + $jan31", "2024-02-29:Date"),
            ("$march31 - $month", "2024-02-29:Date"),
            ("$march31 + $back_month", "2024-02-29:Date"),
            ("$jan31 - $year", "2023-01-31:Date"),
            ("$date - $month", "2023-12-01:Date"),
            ("$date + $day", "2024-01-02:Date"),
            ("$day + $date", "2024-01-02:Date"),
            ("$date + $back_day", "2023-12-31:Date"),
            ("$date - $back_day", "2024-01-02:Date"),
            // The time of day of the result is dropped.
            ("$date + $hours47", "2024-01-02:Date"),
            ("$date - $hours47", "2023-12-30:Date"),
            ("$date - $hour", "2023-12-31:Date"),
            ("$date + $month + $day", "2024-02-02:Date"),
            ("$date + $empty", ""),
        ]);
    }

    #[test]
    fn a_date_time_moves_by_a_duration() {
        check(&[
            ("$moment + $month", "2024-02-01T00:00:00:DateTime"),
            ("$moment - $month", "2023-12-01T00:00:00:DateTime"),
            ("$moment - $hour", "2023-12-31T23:00:00:DateTime"),
            ("$hour + $moment", "2024-01-01T01:00:00:DateTime"),
            ("$year + $moment", "2025-01-01T00:00:00:DateTime"),
            ("$moment + $seconds", "2024-01-01T00:00:01.5:DateTime"),
            ("$moment - $seconds", "2023-12-31T23:59:58.5:DateTime"),
            ("$zoned + $day", "2024-01-02T12:00:00+01:00:DateTime"),
            ("$zoned + $month", "2024-02-01T12:00:00+01:00:DateTime"),
            ("$utc - $hour", "2024-01-01T11:00:00Z:DateTime"),
        ]);
    }

    #[test]
    fn a_time_wraps_within_the_day() {
        check(&[
            ("$late + $hour", "00:30:00:Time"),
            ("$hour + $late", "00:30:00:Time"),
            ("$early - $hour", "23:30:00:Time"),
            ("$noon + $hours47", "11:00:00:Time"),
            ("$late + $max_seconds", "23:29:59.999999999:Time"),
        ]);
    }

    #[test]
    fn a_difference_is_a_day_time_duration() {
        check(&[
            ("$later - $date", "P1D:DayTimeDuration"),
            ("$date - $later", "-P1D:DayTimeDuration"),
            ("$march31 - $jan31", "P60D:DayTimeDuration"),
            ("$moment - $local", "-PT12H:DayTimeDuration"),
            ("$zoned - $utc", "-PT1H:DayTimeDuration"),
            ("$noon - $night", "-PT11H:DayTimeDuration"),
            ("$max_date - $max_date", "PT0S:DayTimeDuration"),
        ]);
    }

    #[test]
    fn durations_of_one_type_add_and_divide() {
        check(&[
            ("$month + $year", "P1Y1M:YearMonthDuration"),
            ("$month - $year", "-P11M:YearMonthDuration"),
            ("$day + $hour", "P1DT1H:DayTimeDuration"),
            ("$hour - $day", "-PT23H:DayTimeDuration"),
            ("$year div $month", "12:Decimal"),
            ("$month div $year", "0.08333333333333333333:Decimal"),
            ("$back_month div $month", "-1:Decimal"),
            ("$day div $hour", "24:Decimal"),
            ("$hour div $day", "0.04166666666666666667:Decimal"),
            ("$seconds div $back_day", "-0.00001736111111111111:Decimal"),
        ]);
    }

    #[test]
    fn a_duration_scales_by_a_number_taken_as_a_double() {
        check(&[
            ("$year * 1.5", "P1Y6M:YearMonthDuration"),
            ("1.5 * $year", "P1Y6M:YearMonthDuration"),
            ("$month * $i", "P7M:YearMonthDuration"),
            ("$i * $month", "P7M:YearMonthDuration"),
            ("$hour * $u", "PT3H:DayTimeDuration"),
            ("$u * $hour", "PT3H:DayTimeDuration"),
            ("$hour * $e", "PT2H30M:DayTimeDuration"),
            ("$seconds * 1.5", "PT2.25S:DayTimeDuration"),
            ("$hour div 7", "PT8M34.285714285S:DayTimeDuration"),
            ("$year div 5", "P2M:YearMonthDuration"),
            ("$year div -2.5", "-P5M:YearMonthDuration"),
        ]);
    }

    #[test]
    fn a_half_rounds_toward_positive_infinity() {
        check(&[
            ("$month * 2.5", "P3M:YearMonthDuration"),
            ("$month * -2.5", "-P2M:YearMonthDuration"),
            ("$back_month * 2.5", "-P2M:YearMonthDuration"),
            ("$back_month * -2.5", "P3M:YearMonthDuration"),
            ("$month div 2", "P1M:YearMonthDuration"),
            ("$month div -2", "P0M:YearMonthDuration"),
        ]);
    }

    #[test]
    fn zero_infinite_and_nan_factors() {
        check(&[
            ("$month * 0", "P0M:YearMonthDuration"),
            ("$day * -0e0", "PT0S:DayTimeDuration"),
            ("$month div $inf", "P0M:YearMonthDuration"),
            ("$day div -$inf", "PT0S:DayTimeDuration"),
            ("$day * $inf", "!FODT0002"),
            ("-$inf * $month", "!FODT0002"),
            ("$no_months * $inf", "!FODT0002"),
            ("$day div 0", "!FODT0002"),
            ("$month div 0e0", "!FODT0002"),
            ("$month div -0e0", "!FODT0002"),
            ("$day * $nan", "!FOCA0005"),
            ("$nan * $month", "!FOCA0005"),
            ("$day div $nan", "!FOCA0005"),
            ("$day * $bad", "!FORG0001"),
        ]);
    }

    #[test]
    fn results_past_the_supported_range() {
        check(&[
            ("$max_date + $day", "!FODT0001"),
            ("$max_date + $month", "!FODT0001"),
            ("$min_date - $day", "!FODT0001"),
            ("$min_date - $month", "!FODT0001"),
            ("$max_date + $max_seconds", "!FODT0001"),
            ("$max_months + $month", "!FODT0002"),
            ("$max_seconds + $hour", "!FODT0002"),
            ("$max_months * 2", "!FODT0002"),
            ("$max_seconds * 1.5", "!FODT0002"),
            ("$month * 1e300", "!FODT0002"),
            ("$day div 1e-300", "!FODT0002"),
        ]);
    }

    #[test]
    fn a_double_scales_seconds_as_its_shortest_decimal() {
        let second = "('PT1S' cast as xs:dayTimeDuration)";
        let back = "('-PT1S' cast as xs:dayTimeDuration)";
        let long = "('P12345DT0.123456789S' cast as xs:dayTimeDuration)";
        let seconds = "('PT49S' cast as xs:dayTimeDuration)";
        for (text, expected) in [
            (format!("{second} * 0.3e0"), "PT0.3S"),
            (format!("{second} * -0.3e0"), "-PT0.3S"),
            (format!("{second} * 0.0000000015e0"), "PT0.000000001S"),
            (format!("{back} * 0.0000000015e0"), "-PT0.000000001S"),
            (format!("{long} * 0.3e0"), "P3703DT12H0.037037036S"),
            // The reciprocal is a double too: 49 times 0.02040816326530612.
            (format!("{seconds} div 49"), "PT0.999999999S"),
        ] {
            check(&[(&text, &format!("{expected}:DayTimeDuration"))]);
        }
    }

    #[test]
    fn a_ratio_rounds_half_even_at_the_21st_place() {
        let over = |a: &str, unit: &str, b: &str| {
            format!("('{a}' cast as xs:{unit}) div ('{b}' cast as xs:{unit})")
        };
        // 200000000000 seconds, written with counts a duration takes.
        let seconds = |a| over(a, "dayTimeDuration", "P2314814DT19H33M20S");
        for (text, expected) in [
            (seconds("PT0.000000001S"), "0"),
            (seconds("PT0.000000003S"), "0.00000000000000000002"),
            (seconds("-PT0.000000003S"), "-0.00000000000000000002"),
            (seconds("PT0.000000005S"), "0.00000000000000000002"),
            (
                over("P1M", "yearMonthDuration", "P2097152M"),
                "0.00000047683715820312",
            ),
        ] {
            check(&[(&text, &format!("{expected}:Decimal"))]);
        }
    }

    #[test]
    fn a_step_past_the_symmetric_limits_overflows() {
        check(&[
            ("$min_date - $year", "!FODT0001"),
            (
                "('-2147483647-01-01T00:00:00Z' cast as xs:dateTime) \
                 - ('PT1S' cast as xs:dayTimeDuration)",
                "!FODT0001",
            ),
            (
                "('-P2147483647M' cast as xs:yearMonthDuration) - $month",
                "!FODT0002",
            ),
            ("$max_seconds + $max_seconds", "!FODT0002"),
            ("$back_day - $max_seconds", "!FODT0002"),
            (
                "('P2147483647D' cast as xs:dayTimeDuration) + $day",
                "!FODT0002",
            ),
            (
                "('-P2147483647D' cast as xs:dayTimeDuration) - $day",
                "!FODT0002",
            ),
            ("('PT1S' cast as xs:dayTimeDuration) * 1e18", "!FODT0002"),
            ("$max_date - $min_date", "!FODT0002"),
            (
                "('P2147483647D' cast as xs:dayTimeDuration) + ('PT23H' cast as xs:dayTimeDuration)",
                "P2147483647DT23H:DayTimeDuration",
            ),
        ]);
    }

    #[test]
    fn a_zero_duration_divisor() {
        check(&[
            ("$day div $no_time", "!FOAR0001"),
            ("$month div $no_months", "!FOAR0001"),
        ]);
    }

    #[test]
    fn pairs_the_operator_table_lacks() {
        for text in [
            "$date + $date",
            "$date - $moment",
            "$date - $noon",
            "$noon + $month",
            "$noon - $month",
            "$date + $span",
            "$span + $date",
            "$day - $date",
            "$date * 2",
            "$date + $u",
            "$u + $day",
            "$bad - $day",
            "$span + $span",
            "$span * 2",
            "$span div $span",
            "$day + $month",
            "$day - $month",
            "$day div $month",
            "$day * $day",
            "$month * $year",
            "$day * $month",
            "$month * $day",
            "1 div $day",
            "1 + $day",
            "$day + 1",
            "$day idiv 1",
            "$day mod $day",
            "'2' * $day",
            "$t * $day",
        ] {
            check(&[(text, "!XPTY0004")]);
        }
    }
}

mod implicit_timezone {
    use notar_xpath::Duration;

    use super::*;

    fn zone(text: &str) -> Duration {
        match atomic(text, AtomicType::Duration) {
            Atomic::Duration(value) => value,
            other => panic!("{other:?}"),
        }
    }

    fn under(timezone: Option<&str>, text: &str) -> Result<String, Error> {
        let fixture = document(XML);
        let mut context = DynamicContext::default();
        context.implicit_timezone = timezone.map(zone);
        evaluate(text, &fixture, &mut context).map(|result| shown(Ok(result)))
    }

    #[test]
    fn a_pair_of_one_kind_needs_none() {
        for (text, expected) in [
            ("$zoned eq $utc", FALSE),
            ("$zoned lt $utc", TRUE),
            ("$local eq $local", TRUE),
            ("$noon lt $night", TRUE),
            ("$zoned != $utc", TRUE),
            ("$zoned - $utc", "-PT1H:DayTimeDuration"),
            ("$local - $local", "PT0S:DayTimeDuration"),
            ("$noon - $night", "-PT11H:DayTimeDuration"),
            // Adding a duration reads no zone.
            ("$zoned + $hour", "2024-01-01T13:00:00+01:00:DateTime"),
            ("$local - $month", "2023-12-01T12:00:00:DateTime"),
        ] {
            assert_eq!(under(None, text).as_deref(), Ok(expected), "{text}");
            // A zone that is not needed is not checked.
            assert_eq!(
                under(Some("PT15H"), text).as_deref(),
                Ok(expected),
                "{text}"
            );
        }
    }

    #[test]
    fn a_mixed_pair_names_the_operator_when_none_is_supplied() {
        for (text, operator) in [
            ("$local eq $zoned", "eq"),
            ("$local ne $zoned", "ne"),
            ("$local lt $zoned", "lt"),
            ("$zoned le $local", "le"),
            ("$local gt $zoned", "gt"),
            ("$local ge $zoned", "ge"),
            ("$local = $zoned", "="),
            ("$local != $zoned", "!="),
            ("$local < $zoned", "<"),
            ("$local <= $zoned", "<="),
            ("$local > $zoned", ">"),
            ("$zoned >= $local", ">="),
            ("$local - $zoned", "-"),
            ("$zoned - $local", "-"),
        ] {
            let expected = Err(Error::ClockNotSupplied(operator));
            assert_eq!(under(None, text), expected, "{text}");
        }
    }

    #[test]
    fn the_supplied_zone_is_used() {
        for (timezone, expected) in [("PT1H", TRUE), ("PT0S", FALSE), ("-PT14H", FALSE)] {
            for text in ["$local eq $zoned", "$zoned = $local"] {
                let result = under(Some(timezone), text);
                assert_eq!(result.as_deref(), Ok(expected), "{timezone}: {text}");
            }
        }
    }

    #[test]
    fn the_supplied_zone_is_used_in_a_difference() {
        for (timezone, expected) in [("PT1H", "PT0S"), ("PT0S", "PT1H")] {
            let result = under(Some(timezone), "$local - $zoned");
            let expected = format!("{expected}:DayTimeDuration");
            assert_eq!(result, Ok(expected), "{timezone}");
        }
    }

    #[test]
    fn a_zone_out_of_range_is_an_error_when_needed() {
        for timezone in ["PT15H", "-PT14H1M", "PT30S", "PT0.5S", "P1M", "P30000D"] {
            for text in ["$local eq $zoned", "$local - $zoned"] {
                let error = under(Some(timezone), text).expect_err(timezone);
                assert_eq!(error, Error::InvalidTimezone, "{timezone}: {text}");
                assert_eq!(error.code(), Some("FODT0003"));
            }
        }
    }
}

mod range {
    use super::*;

    #[test]
    fn integers_in_order() {
        check(&[
            ("1 to 3", "1:Integer 2:Integer 3:Integer"),
            ("-1 to 1", "-1:Integer 0:Integer 1:Integer"),
            ("2 to 2", "2:Integer"),
            ("3 to 1", ""),
            ("() to 3", ""),
            ("1 to $empty", ""),
            ("$u to 4", "3:Integer 4:Integer"),
            ("2 to $n", "2:Integer 3:Integer"),
        ]);
    }

    #[test]
    fn operands_that_are_no_integers() {
        check(&[
            ("1.0 to 3", "!XPTY0004"),
            ("1 to 2e0", "!XPTY0004"),
            ("'1' to 2", "!XPTY0004"),
            ("1.5 to ()", "!XPTY0004"),
            ("$two to 3", "!XPTY0004"),
            ("$bad to 2", "!FORG0001"),
        ]);
    }

    #[test]
    fn a_range_over_the_budget_is_refused_whole() {
        let budget = notar_xpath::DEFAULT_STEP_BUDGET;
        for text in [
            "1 to 9223372036854775807",
            "1 to 99999999999999999999999999",
        ] {
            assert_eq!(within(text, budget), "!XPDY0130", "{text}");
        }
        // No memory holds it, whatever the budget.
        assert_eq!(within("1 to 9223372036854775807", u64::MAX), "!XPDY0130");
        assert_eq!(within("1 to 10", 5), "!XPDY0130");
        // The operator, its two operands and one step per item.
        assert_eq!(within("1 to 10", 12), "!XPDY0130");
        assert!(within("1 to 10", 13).ends_with("10:Integer"));
    }

    #[test]
    fn a_range_at_the_digit_limit() {
        let big = "9".repeat(notar_xpath::MAX_DIGITS as usize);
        let one = format!("{big} to {big}");
        check(&[(&one, &format!("{big}:Integer"))]);
        check(&[(&format!("-{big} to {big}"), "!XPDY0130")]);
    }
}

mod value_comparison {
    use super::*;

    #[test]
    fn numbers() {
        check(&[
            ("1 eq 1.0", TRUE),
            ("1 lt 1.5e0", TRUE),
            ("$d eq $e", TRUE),
            ("2 gt 1", TRUE),
            ("2 ge 2", TRUE),
            ("1 le 0", FALSE),
            ("1 ne 1", FALSE),
            ("$nan eq $nan", FALSE),
            ("$nan ne $nan", TRUE),
            ("$nan lt 1", FALSE),
            ("$nan ge 1", FALSE),
            ("-0e0 eq 0", TRUE),
        ]);
    }

    #[test]
    fn strings_booleans_and_names() {
        check(&[
            ("'a' lt 'b'", TRUE),
            ("'Z' lt 'a'", TRUE),
            ("'\u{10000}' gt '\u{ffff}'", TRUE),
            ("$uri eq 'urn:x'", TRUE),
            ("'urn:y' gt $uri", TRUE),
            ("$u eq '3'", TRUE),
            ("$n eq '3'", TRUE),
            ("$n eq $u", TRUE),
            ("$f lt $t", TRUE),
            ("$t eq $t", TRUE),
            ("$f ge $t", FALSE),
            ("$q eq $q", TRUE),
            ("$q eq $r", FALSE),
            ("$q ne $r", TRUE),
        ]);
    }

    #[test]
    fn temporal_values() {
        check(&[
            ("$date lt $later", TRUE),
            ("$date eq $date", TRUE),
            ("$moment le $moment", TRUE),
            ("$night gt $noon", TRUE),
            ("$month lt $year", TRUE),
            ("$day gt $hour", TRUE),
            ("$span eq $span", TRUE),
            ("$span ne $month", TRUE),
            ("$month eq $day", FALSE),
            ("$no_months eq $no_time", TRUE),
        ]);
    }

    #[test]
    fn incomparable_and_missing_operands() {
        check(&[
            ("() eq 1", ""),
            ("1 lt $empty", ""),
            ("$two eq 1", "!XPTY0004"),
            ("1 eq (1, 2)", "!XPTY0004"),
            ("'1' eq 1", "!XPTY0004"),
            ("$u eq 3", "!XPTY0004"),
            ("$t eq 1", "!XPTY0004"),
            ("$q lt $r", "!XPTY0004"),
            ("$q eq 'p:q'", "!XPTY0004"),
            ("$span lt $span", "!XPTY0004"),
            ("$month lt $day", "!XPTY0004"),
            ("$span le $month", "!XPTY0004"),
            ("$date eq $moment", "!XPTY0004"),
            ("$noon eq $date", "!XPTY0004"),
        ]);
    }
}

mod general_comparison {
    use super::*;

    #[test]
    fn any_pair_decides() {
        check(&[
            ("(1, 2) = (2, 3)", TRUE),
            ("(1, 2) != (1, 2)", TRUE),
            ("(1, 2) < (0, 2)", TRUE),
            ("3 > (4, 5)", FALSE),
            ("3 >= (4, 3)", TRUE),
            ("3 <= 2", FALSE),
            ("() = 1", FALSE),
            ("1 = ()", FALSE),
            ("() != ()", FALSE),
            ("2 = (1, 2, 'a')", TRUE),
            ("(1, 'a') = 3", "!XPTY0004"),
            ("'10' = 10.0", "!XPTY0004"),
        ]);
    }

    #[test]
    fn untyped_values_take_the_other_type() {
        check(&[
            ("$ten = 10.0", TRUE),
            ("10.0 = $ten", TRUE),
            ("$ten = '10'", TRUE),
            ("$ten = '10.0'", FALSE),
            ("$ten < '9'", TRUE),
            ("$ten < 9", FALSE),
            ("$ten = $ten", TRUE),
            ("$udate = $date", TRUE),
            ("$date = $udate", TRUE),
            ("$utrue = $t", TRUE),
            ("$n = 3", TRUE),
            ("$bad = 'x'", TRUE),
            ("$bad = 1", "!FORG0001"),
            ("$date = $bad", "!FORG0001"),
            ("$bad = $t", "!FORG0001"),
        ]);
    }

    #[test]
    fn each_pair_costs_a_step() {
        // The comparison, two sequences of three and nine pairs.
        assert_eq!(within("(1, 2, 3) = (4, 5, 6)", 18), FALSE);
        assert_eq!(within("(1, 2, 3) = (4, 5, 6)", 17), "!XPDY0130");
    }
}

mod node_comparison {
    use super::*;

    #[test]
    fn identity_and_document_order() {
        check(&[
            ("$a is $a", TRUE),
            ("$a is $b", FALSE),
            ("$a << $n", TRUE),
            ("$n << $b", TRUE),
            ("$b >> $n", TRUE),
            ("$b << $c", TRUE),
            ("$a >> $b", FALSE),
            ("$a << $a", FALSE),
            ("$a >> $a", FALSE),
            ("() is $a", ""),
            ("$a << ()", ""),
            ("1 is $a", "!XPTY0004"),
            ("$a >> 'a'", "!XPTY0004"),
            ("() is 1", "!XPTY0004"),
            ("($a, $b) is $a", "!XPTY0004"),
        ]);
    }

    #[test]
    fn documents_order_by_registration() {
        let documents = [document("<a/>"), document("<z/>")];
        for (first, second) in [(0, 1), (1, 0)] {
            let mut names = StaticContext::default();
            let mut context = DynamicContext::default();
            let mut roots = [None, None];
            roots[first] = Some(context.add_document(&documents[first]));
            roots[second] = Some(context.add_document(&documents[second]));
            for (name, root) in ["a", "z"].into_iter().zip(roots) {
                names.declare_variable(None, name);
                context.bind(None, name, vec![Item::Node(root.expect("registered"))]);
            }
            let answer = |text| shown(names.compile(text).expect(text).evaluate(&context));
            let expected = if first == 0 { TRUE } else { FALSE };
            assert_eq!(answer("$a << $z"), expected);
            assert_eq!(answer("$z >> $a"), expected);
            assert_eq!(answer("$a is $z"), FALSE);
        }
    }
}

mod logic {
    use super::*;

    #[test]
    fn operands_count_by_their_effective_boolean_value() {
        check(&[
            ("1 and 1", TRUE),
            ("1 and 0", FALSE),
            ("0 or ''", FALSE),
            ("'a' or 0", TRUE),
            ("() or $a", TRUE),
            ("() and 1", FALSE),
            ("$nan or 0e0", FALSE),
            ("($a, 1) and $t", TRUE),
            ("1 and 2 and 3", TRUE),
            ("1 and 0 and 1", FALSE),
            ("0 or 0 or 1", TRUE),
            ("0 or 1 and 0", FALSE),
        ]);
    }

    #[test]
    fn a_value_without_a_boolean_is_an_error_when_needed() {
        check(&[
            ("$two or 1", "!FORG0006"),
            ("0 or $two", "!FORG0006"),
            ("$two and 1", "!FORG0006"),
            ("1 and $two", "!FORG0006"),
            ("$date or 1", "!FORG0006"),
            ("0 and $two", FALSE),
            ("1 or $two", TRUE),
        ]);
    }
}
