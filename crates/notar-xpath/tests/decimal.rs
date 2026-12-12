use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use notar_xpath::{Decimal, DecimalError, MAX_DIGITS, NumericKind};
use num_bigint::{BigInt, Sign};
use proptest::prelude::*;

fn dec(text: &str) -> Decimal {
    Decimal::parse_decimal(text).unwrap()
}

/// The decimal literal of `(-1)^negative * digits * 10^-scale`.
fn literal(negative: bool, digits: &str, scale: usize) -> String {
    let padded = format!("{digits:0>width$}", width = scale + 1);
    let (int, frac) = padded.split_at(padded.len() - scale);
    format!("{}{int}.{frac}", if negative { "-" } else { "" })
}

fn scaled(mantissa: i128, scale: u32) -> Decimal {
    dec(&literal(
        mantissa < 0,
        &mantissa.unsigned_abs().to_string(),
        scale as usize,
    ))
}

fn hash(value: &Decimal) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[test]
fn decimal_property_lexical() {
    for text in ["1.0", "1.00", "+1", "001.", "1", "01.000"] {
        let value = dec(text);
        assert_eq!(value, Decimal::from(1), "{text}");
        assert_eq!(hash(&value), hash(&Decimal::from(1)), "{text}");
        assert_eq!(value.to_string(), "1", "{text}");
    }
    for (text, canonical) in [
        ("-0.000", "0"),
        (".5", "0.5"),
        ("-.050", "-0.05"),
        ("+100.0100", "100.01"),
        ("100", "100"),
    ] {
        assert_eq!(dec(text).to_string(), canonical, "{text}");
    }
    for text in [
        "", "+", "-", ".", "1_000", "1e3", " 1", "1 ", "1.2.3", "--1", "1.-2", "INF", "\u{661}",
    ] {
        assert_eq!(
            Decimal::parse_decimal(text),
            Err(DecimalError::Lexical),
            "{text:?}"
        );
    }
    assert_eq!(Decimal::parse_integer("-007"), Ok(Decimal::from(-7)));
    for text in ["", "1.", "1.0", ".1", "1_000", "1e3"] {
        assert_eq!(
            Decimal::parse_integer(text),
            Err(DecimalError::Lexical),
            "{text:?}"
        );
    }
    assert_eq!(Decimal::from(i64::MIN).to_string(), "-9223372036854775808");
}

const SMALL: i128 = 999_999_999_999_999_999;

fn large() -> impl Strategy<Value = Decimal> {
    (any::<bool>(), "0|[1-9][0-9]{0,399}", 0..=300usize)
        .prop_map(|(negative, digits, scale)| dec(&literal(negative, &digits, scale)))
}

proptest! {
    #[test]
    fn decimal_property_ring(a in -SMALL..=SMALL, s in 0..=9u32, b in -SMALL..=SMALL, r in 0..=9u32) {
        let (x, y) = (scaled(a, s), scaled(b, r));
        let (a9, b9) = (a * 10i128.pow(9 - s), b * 10i128.pow(9 - r));
        prop_assert_eq!(x.checked_add(&y), Ok(scaled(a9 + b9, 9)));
        prop_assert_eq!(x.checked_sub(&y), Ok(scaled(a9 - b9, 9)));
        prop_assert_eq!(x.checked_mul(&y), Ok(scaled(a * b, s + r)));
    }

    #[test]
    fn decimal_property_ring_laws(a in large(), b in large()) {
        let sum = a.checked_add(&b).unwrap();
        prop_assert_eq!(sum.checked_sub(&b), Ok(a.clone()));
        prop_assert_eq!(b.checked_add(&a), Ok(sum));
        prop_assert_eq!(a.checked_mul(&b), b.checked_mul(&a));
        prop_assert_eq!(a.checked_mul(&Decimal::from(1)), Ok(a.clone()));
        prop_assert_eq!(-(-a.clone()), a.clone());
        prop_assert_eq!(a.checked_add(&-a.clone()), Ok(Decimal::from(0)));
    }

    #[test]
    fn decimal_property_order(a in -SMALL..=SMALL, s in 0..=9u32, b in -SMALL..=SMALL, r in 0..=9u32, zeros in 1..20usize) {
        let (x, y) = (scaled(a, s), scaled(b, r));
        let expected = (a * 10i128.pow(9 - s)).cmp(&(b * 10i128.pow(9 - r)));
        prop_assert_eq!(x.cmp(&y), expected);
        prop_assert_eq!(x == y, expected.is_eq());
        let text = literal(a < 0, &a.unsigned_abs().to_string(), s as usize);
        let padded = dec(&format!("{text}{}", "0".repeat(zeros)));
        prop_assert_eq!(&padded, &x);
        prop_assert_eq!(hash(&padded), hash(&x));
    }

    #[test]
    fn decimal_property_order_large(a in large(), b in large()) {
        let difference = a.checked_sub(&b).unwrap();
        prop_assert_eq!(a.cmp(&b), difference.cmp(&Decimal::from(0)));
        prop_assert_eq!(b.cmp(&a), a.cmp(&b).reverse());
    }
}

/// `(id, left, right, result)` as Saxon-HE 12.9 gives them.
type Row = (
    &'static str,
    &'static str,
    &'static str,
    Result<&'static str, DecimalError>,
);

/// An operand as XPath types the literal: an integer without a point, else a decimal.
fn operand(text: &str) -> (Decimal, NumericKind) {
    if text.contains('.') {
        (dec(text), NumericKind::Decimal)
    } else {
        (Decimal::parse_integer(text).unwrap(), NumericKind::Integer)
    }
}

const DIVISION: &[Row] = &[
    ("div-01", "1", "3", Ok("0.333333333333333333")),
    ("div-02", "2", "3", Ok("0.666666666666666667")),
    ("div-03", "-2", "3", Ok("-0.666666666666666667")),
    ("div-04", "-1", "3", Ok("-0.333333333333333333")),
    ("div-05", "10", "3", Ok("3.333333333333333333")),
    ("div-06", "1", "7", Ok("0.142857142857142857")),
    ("div-07", "22", "7", Ok("3.142857142857142857")),
    ("div-08", "1.0", "3", Ok("0.333333333333333333")),
    (
        "div-09",
        "1.00000000000000000000000",
        "3",
        Ok("0.333333333333333333"),
    ),
    ("div-10", "1000000", "3", Ok("333333.333333333333333333")),
    ("div-11", "1", "3000000", Ok("0.000000333333333333")),
    (
        "div-12",
        "1",
        "30000000000",
        Ok("0.0000000000333333333333333333"),
    ),
    (
        "div-13",
        "100000000000000000000",
        "3",
        Ok("33333333333333333333.333333333333333333"),
    ),
    (
        "div-14",
        "100000000000000000000000000000",
        "7",
        Ok("14285714285714285714285714285.714285714285714286"),
    ),
    ("div-15", "1", "4", Ok("0.25")),
    ("div-16", "1", "1024", Ok("0.0009765625")),
    ("div-17", "1", "1073741824", Ok("0.000000000931322575")),
    ("div-18", "1", "2147483648", Ok("0.000000000465661287")),
    (
        "div-19",
        "123456789012345678901234567890",
        "1",
        Ok("123456789012345678901234567890"),
    ),
    (
        "div-20",
        "1234567890123456785",
        "10",
        Ok("123456789012345678.5"),
    ),
    (
        "div-21",
        "1234567890123456795",
        "10",
        Ok("123456789012345679.5"),
    ),
    (
        "div-22",
        "-1234567890123456785",
        "10",
        Ok("-123456789012345678.5"),
    ),
    (
        "div-23",
        "0.5",
        "1000000000000000000",
        Ok("0.0000000000000000005"),
    ),
    (
        "div-24",
        "1.5",
        "1000000000000000000",
        Ok("0.0000000000000000015"),
    ),
    (
        "div-25",
        "2.5",
        "1000000000000000000",
        Ok("0.0000000000000000025"),
    ),
    (
        "div-26",
        "3.5",
        "1000000000000000000",
        Ok("0.0000000000000000035"),
    ),
    (
        "div-27",
        "-0.5",
        "1000000000000000000",
        Ok("-0.0000000000000000005"),
    ),
    (
        "div-28",
        "-1.5",
        "1000000000000000000",
        Ok("-0.0000000000000000015"),
    ),
    (
        "div-29",
        "-2.5",
        "1000000000000000000",
        Ok("-0.0000000000000000025"),
    ),
    (
        "div-30",
        "0.4",
        "1000000000000000000",
        Ok("0.0000000000000000004"),
    ),
    (
        "div-31",
        "0.6",
        "1000000000000000000",
        Ok("0.0000000000000000006"),
    ),
    (
        "div-32",
        "1",
        "2000000000000000000000",
        Ok("0.0000000000000000000005"),
    ),
    (
        "div-33",
        "1",
        "1000000000000000000000",
        Ok("0.000000000000000000001"),
    ),
    ("div-34", "0.3", "3", Ok("0.1")),
    ("div-35", "1", "0", Err(DecimalError::DivisionByZero)),
    ("div-36", "1.0", "0", Err(DecimalError::DivisionByZero)),
    ("div-37", "1", "0.0", Err(DecimalError::DivisionByZero)),
    ("div-41", "0", "0", Err(DecimalError::DivisionByZero)),
    ("probe-01", "1", "3", Ok("0.333333333333333333")),
    ("probe-02", "1", "30", Ok("0.033333333333333333")),
    ("probe-03", "1", "300", Ok("0.003333333333333333")),
    ("probe-04", "1", "3000", Ok("0.000333333333333333")),
    ("probe-05", "1", "30000", Ok("0.000033333333333333")),
    ("probe-06", "1", "300000", Ok("0.000003333333333333")),
    ("probe-07", "1", "3000000", Ok("0.000000333333333333")),
    ("probe-08", "1", "30000000", Ok("0.000000033333333333")),
    ("probe-09", "1", "300000000", Ok("0.000000003333333333")),
    (
        "probe-10",
        "1",
        "3000000000",
        Ok("0.000000000333333333333333333"),
    ),
    (
        "probe-11",
        "1",
        "30000000000",
        Ok("0.0000000000333333333333333333"),
    ),
    (
        "probe-12",
        "1",
        "300000000000",
        Ok("0.00000000000333333333333333333"),
    ),
    (
        "probe-13",
        "1",
        "3000000000000",
        Ok("0.000000000000333333333333333333"),
    ),
    (
        "probe-14",
        "1",
        "30000000000000",
        Ok("0.0000000000000333333333333333333"),
    ),
    (
        "probe-15",
        "1",
        "300000000000000",
        Ok("0.00000000000000333333333333333333"),
    ),
    (
        "probe-16",
        "1",
        "3000000000000000",
        Ok("0.000000000000000333333333333333333"),
    ),
    (
        "probe-17",
        "1",
        "30000000000000000",
        Ok("0.0000000000000000333333333333333333"),
    ),
    (
        "probe-18",
        "1",
        "300000000000000000",
        Ok("0.00000000000000000333333333333333333"),
    ),
    (
        "probe-19",
        "1",
        "3000000000000000000",
        Ok("0.000000000000000000333333333333333333"),
    ),
    (
        "probe-20",
        "1",
        "30000000000000000000",
        Ok("0.0000000000000000000333333333333333333"),
    ),
    (
        "probe-21",
        "1",
        "300000000000000000000",
        Ok("0.00000000000000000000333333333333333333"),
    ),
    (
        "probe-22",
        "1",
        "3000000000000000000000",
        Ok("0.000000000000000000000333333333333333333"),
    ),
    (
        "probe-23",
        "1",
        "30000000000000000000000",
        Ok("0.0000000000000000000000333333333333333333"),
    ),
    ("probe-24", "7", "3000000", Ok("0.000002333333333333")),
    (
        "probe-25",
        "7",
        "30000000000",
        Ok("0.0000000002333333333333333333"),
    ),
    (
        "probe-26",
        "1000000000000",
        "3",
        Ok("333333333333.333333333333333333"),
    ),
    (
        "probe-27",
        "1000000000000",
        "3000000000",
        Ok("333.333333333333333333"),
    ),
    ("probe-28", "123.456", "7", Ok("17.636571428571428571429")),
    (
        "probe-29",
        "123.456",
        "7000000000000",
        Ok("0.000000000017636571429"),
    ),
    ("probe-30", "0.0001", "3", Ok("0.0000333333333333333333")),
    (
        "probe-31",
        "0.0000000000000000000001",
        "3",
        Ok("0.0000000000000000000000333333333333333333"),
    ),
    (
        "probe-32",
        "1",
        "3.0000000000000000000000001",
        Ok("0.333333333333333333"),
    ),
    (
        "probe-33",
        "1",
        "0.0000000000000000003",
        Ok("3333333333333333333.333333333333333333"),
    ),
    ("edge-01", "1", "999999999", Ok("0.000000001000000001")),
    ("edge-02", "1", "1000000003", Ok("0.000000000999999997")),
    ("edge-03", "1", "1500000001", Ok("0.000000000666666666")),
    ("edge-04", "1", "999999937", Ok("0.000000001000000063")),
    ("edge-05", "1", "4000000000", Ok("0.00000000025")),
    ("edge-06", "1", "3000000000.5", Ok("0.000000000333333333")),
    (
        "edge-07",
        "1",
        "30000000000.0",
        Ok("0.0000000000333333333333333333"),
    ),
    (
        "edge-10",
        "3000000000",
        "7",
        Ok("428571428.571428571428571429"),
    ),
    (
        "edge-11",
        "3000000000",
        "7000000000",
        Ok("0.428571428571428571"),
    ),
    (
        "edge-12",
        "7",
        "3000000000",
        Ok("0.000000002333333333333333333"),
    ),
    (
        "edge-13",
        "7000000000",
        "3",
        Ok("2333333333.333333333333333333"),
    ),
    (
        "edge-14",
        "1",
        "-3000000000",
        Ok("-0.000000000333333333333333333"),
    ),
    (
        "edge-15",
        "-1",
        "3000000000",
        Ok("-0.000000000333333333333333333"),
    ),
    ("edge-23", "1", "3000000001", Ok("0.000000000333333333")),
    ("edge-24", "1", "3000000010", Ok("0.0000000003333333322")),
    ("edge-25", "1", "3000000100", Ok("0.00000000033333332222")),
    ("edge-26", "1", "3000001000", Ok("0.000000000333333222222")),
    (
        "edge-27",
        "1",
        "7000000000",
        Ok("0.000000000142857142857142857"),
    ),
    (
        "edge-28",
        "1",
        "6000000000",
        Ok("0.000000000166666666666666667"),
    ),
    ("edge-29", "0.1", "3000000000", Ok("0.0000000000333333333")),
    ("edge-30", "0.1", "3000000001", Ok("0.0000000000333333333")),
    ("edge-31", "1.5", "3000000000", Ok("0.0000000005")),
    (
        "edge-32",
        "2147483647",
        "3",
        Ok("715827882.333333333333333333"),
    ),
    ("edge-33", "1", "2147483647", Ok("0.000000000465661288")),
    ("edge-34", "1", "2147483648", Ok("0.000000000465661287")),
    ("edge-35", "1", "2147483649", Ok("0.000000000465661287")),
    ("edge-36", "1", "2500000000", Ok("0.0000000004")),
    ("edge-37", "1", "2500000001", Ok("0.0000000004")),
    ("tie-01", "1", "524288", Ok("0.000001907348632812")),
    ("tie-02", "-1", "524288", Ok("-0.000001907348632812")),
    ("tie-03", "3", "524288", Ok("0.000005722045898437")),
    ("tie-04", "-3", "524288", Ok("-0.000005722045898437")),
    ("tie-05", "5", "524288", Ok("0.000009536743164062")),
    ("tie-06", "7", "524288", Ok("0.000013351440429687")),
    ("tie-07", "1", "1048576", Ok("0.000000953674316406")),
    ("tie-08", "1", "262144", Ok("0.000003814697265625")),
    ("tie-09", "1.5", "524288", Ok("0.0000028610229492187")),
    ("tie-10", "1", "3.5", Ok("0.285714285714285714")),
    ("tie-11", "1", "2147483648", Ok("0.000000000465661287")),
    ("tie-12", "7", "8", Ok("0.875")),
    ("tie-13", "1", "1099511627776", Ok("0.000000000000909495")),
    ("tie-14", "10", "3.0", Ok("3.333333333333333333")),
];

#[test]
fn decimal_division_matches_saxon() {
    assert_eq!(DIVISION.len(), 113);
    let mut wrong = Vec::new();
    for &(id, a, b, expected) in DIVISION {
        let ((a, kind), (b, divisor_kind)) = (operand(a), operand(b));
        let actual = a.checked_div(kind, &b, divisor_kind).map(|q| q.to_string());
        if actual != expected.map(str::to_owned) {
            wrong.push(format!("{id}: {actual:?}, expected {expected:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

const TWO_31: i128 = 1 << 31;

/// A written operand `(kind, mantissa, scale)`: integers have scale 0, mantissas gather on
/// both sides of `2^31`, on powers of two (exact ties) and on trailing zeros.
fn written() -> impl Strategy<Value = (NumericKind, i128, u32)> {
    let mantissa = prop_oneof![
        -1000..1000i128,
        TWO_31 - 3..TWO_31 + 3,
        -TWO_31 - 3..-TWO_31 + 3,
        (18..45u32, any::<bool>()).prop_map(|(k, neg)| if neg { -1i128 << k } else { 1 << k }),
        -1_000_000_000_000_000..1_000_000_000_000_000i128,
    ];
    (any::<bool>(), mantissa, 0..=12u32, 0..=30u32).prop_map(|(integer, m, zeros, scale)| {
        let zeros = zeros.saturating_sub(6);
        let m = m * 10i128.pow(zeros);
        if integer {
            (NumericKind::Integer, m, 0)
        } else {
            (NumericKind::Decimal, m, scale)
        }
    })
}

/// The unscaled value and scale division works with.
fn effective(mantissa: i128, scale: u32, keep: bool) -> (BigInt, i64) {
    let (mut m, mut scale) = (mantissa, i64::from(scale));
    while !keep && m != 0 && m % 10 == 0 {
        m /= 10;
        scale -= 1;
    }
    (m.into(), if m == 0 { 0 } else { scale })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn decimal_property_division((ka, ma, sa) in written(), (kb, mb, sb) in written()) {
        prop_assume!(mb != 0);
        let small = (0..TWO_31).contains(&ma) && (0..TWO_31).contains(&mb);
        let keep = |own: NumericKind, other: NumericKind| {
            own == NumericKind::Integer && (other == NumericKind::Decimal || small)
        };
        let (u1, e1) = effective(ma, sa, keep(ka, kb));
        let (u2, e2) = effective(mb, sb, keep(kb, ka));
        let t = (e1 - e2 + 18).max(18);
        let numerator = u1 * BigInt::from(10).pow(u32::try_from(t - e1 + e2).unwrap());
        let mut q = &numerator / &u2;
        let r = &numerator - &q * &u2;
        if r.magnitude() * 2u32 > *u2.magnitude() {
            let negative = (numerator.sign() == Sign::Minus) != (u2.sign() == Sign::Minus);
            q += if negative { -1 } else { 1 };
        }
        let expected = dec(&literal(
            q.sign() == Sign::Minus,
            &q.magnitude().to_string(),
            t as usize,
        ));

        let (a, b) = (scaled(ma, sa), scaled(mb, sb));
        let actual = a.checked_div(ka, &b, kb).unwrap();
        prop_assert_eq!(&actual, &expected);

        let places = actual.to_string().split_once('.').map_or(0, |(_, f)| f.len());
        prop_assert!(places as i64 <= t);
        let abs = |d: Decimal| if d < Decimal::from(0) { -d } else { d };
        let product = actual.checked_mul(&b).unwrap();
        let twice_error = abs(product.checked_sub(&a).unwrap())
            .checked_mul(&Decimal::from(2))
            .unwrap();
        let bound = dec(&literal(false, "1", t as usize))
            .checked_mul(&abs(b))
            .unwrap();
        prop_assert!(twice_error <= bound);
        if twice_error == bound {
            prop_assert!(abs(product) < abs(a));
        }
    }
}

const IDIV: &[Row] = &[
    ("idiv-01", "1", "3", Ok("0")),
    ("idiv-02", "-7", "2", Ok("-3")),
    ("idiv-03", "7", "-2", Ok("-3")),
    ("idiv-04", "7.5", "2", Ok("3")),
    ("idiv-05", "-7.5", "2", Ok("-3")),
    ("idiv-06", "1", "0", Err(DecimalError::DivisionByZero)),
    ("idiv-07", "1", "0.0", Err(DecimalError::DivisionByZero)),
    ("idiv-08", "1.5", "0", Err(DecimalError::DivisionByZero)),
];
const MOD: &[Row] = &[
    ("idiv-09", "5.5", "2", Ok("1.5")),
    ("idiv-10", "-5.5", "2", Ok("-1.5")),
    ("idiv-11", "5", "0", Err(DecimalError::DivisionByZero)),
    ("idiv-12", "5.5", "0", Err(DecimalError::DivisionByZero)),
];

#[test]
fn decimal_idiv_mod_rows() {
    let check = |rows: &[Row], op: fn(&Decimal, &Decimal) -> Result<Decimal, DecimalError>| {
        for &(id, a, b, expected) in rows {
            let actual = op(&operand(a).0, &operand(b).0).map(|v| v.to_string());
            assert_eq!(actual, expected.map(str::to_owned), "{id}");
        }
    };
    check(IDIV, Decimal::checked_idiv);
    check(MOD, Decimal::checked_mod);
}

proptest! {
    #[test]
    fn decimal_idiv_mod_laws(a in large(), b in large(), (_, ma, sa) in written(), (_, mb, sb) in written()) {
        for (a, b) in [(a.clone(), b.clone()), (scaled(ma, sa), scaled(mb, sb))] {
            let zero = Decimal::from(0);
            if b == zero {
                continue;
            }
            let abs = |d: &Decimal| if *d < zero { -d.clone() } else { d.clone() };
            let quotient = a.checked_idiv(&b).unwrap();
            let remainder = a.checked_mod(&b).unwrap();
            prop_assert!(!quotient.to_string().contains('.'));
            prop_assert_eq!(
                quotient.checked_mul(&b).unwrap().checked_add(&remainder),
                Ok(a.clone())
            );
            prop_assert!(abs(&remainder) < abs(&b));
            prop_assert!(remainder == zero || (remainder < zero) == (a < zero));
        }
    }
}

#[test]
fn decimal_errors_zero_divisor() {
    for zero in ["0", "0.0", "-0.000"] {
        let zero = dec(zero);
        for a in ["0", "1", "-1.5"] {
            let a = dec(a);
            let by_zero = Err(DecimalError::DivisionByZero);
            for kind in [NumericKind::Integer, NumericKind::Decimal] {
                assert_eq!(a.checked_div(kind, &zero, kind), by_zero);
            }
            assert_eq!(a.checked_idiv(&zero), by_zero);
            assert_eq!(a.checked_mod(&zero), by_zero);
        }
    }
}

#[test]
fn decimal_errors_digit_limit_literals() {
    let over = Err(DecimalError::DigitLimit);
    assert_eq!(MAX_DIGITS, 4096);
    let nines = "9".repeat(4096);
    let smallest = format!("0.{}1", "0".repeat(4095));
    for text in [
        nines.clone(),
        smallest.clone(),
        format!("000{nines}.000"),
        format!("{smallest}000"),
    ] {
        assert!(Decimal::parse_decimal(&text).is_ok(), "{}", text.len());
    }
    assert!(Decimal::parse_integer(&format!("-{nines}")).is_ok());
    assert_eq!(Decimal::parse_integer(&format!("1{nines}")), over);
    for text in [
        format!("1{nines}"),
        format!("0.{}1", "0".repeat(4096)),
        format!("{nines}.5"),
    ] {
        assert_eq!(Decimal::parse_decimal(&text), over, "{}", text.len());
    }
}

#[test]
fn decimal_errors_digit_limit_results() {
    let over = Err(DecimalError::DigitLimit);
    let (zero, one) = (Decimal::from(0), Decimal::from(1));
    let max = dec(&"9".repeat(4096));
    let tiny = dec(&format!("0.{}1", "0".repeat(4095)));
    let int = NumericKind::Integer;
    let decimal = NumericKind::Decimal;

    let wide = dec(&"7".repeat(2100));
    assert_eq!(wide.checked_mul(&wide), over);
    assert_eq!(max.checked_div(int, &dec("0.1"), decimal), over);
    assert_eq!(tiny.checked_div(decimal, &Decimal::from(3), int), over);
    assert_eq!(max.checked_add(&one), over);
    assert_eq!((-max.clone()).checked_sub(&one), over);
    assert_eq!(max.checked_add(&tiny), over);
    assert_eq!(tiny.checked_sub(&max), over);
    assert_eq!(max.checked_mul(&Decimal::from(10)), over);
    assert_eq!(tiny.checked_mul(&dec("0.1")), over);
    assert_eq!(max.checked_idiv(&dec("0.1")), over);
    assert_eq!(max.checked_idiv(&tiny), over);
    let halves = dec(&format!("{}.5", "9".repeat(3000)));
    let fine = dec(&format!("0.{}3", "0".repeat(1999)));
    assert_eq!(
        halves.checked_mod(&dec(&"7".repeat(2500))).map(|_| ()),
        Ok(())
    );
    assert_eq!(fine.checked_add(&dec(&"7".repeat(2500))), over);

    // Values at the limit stay usable.
    assert_eq!(max.checked_add(&zero), Ok(max.clone()));
    assert_eq!(max.checked_sub(&zero), Ok(max.clone()));
    assert_eq!(max.checked_mul(&one), Ok(max.clone()));
    assert_eq!(max.checked_div(int, &one, int), Ok(max.clone()));
    assert_eq!(max.checked_idiv(&one), Ok(max.clone()));
    assert_eq!(max.checked_mod(&tiny), Ok(zero.clone()));
    assert_eq!(zero.checked_add(&tiny), Ok(tiny.clone()));
    assert_eq!(zero.checked_idiv(&tiny), Ok(zero.clone()));
    // A raw product of 4,097 places that ends in a zero.
    let five = dec(&format!("0.{}5", "0".repeat(4095)));
    assert_eq!(five.checked_mul(&dec("0.2")), Ok(tiny.clone()),);
    // 4,000 integer digits and 96 places, after a borrow across the point.
    let high = dec(&format!("1{}", "0".repeat(4000)));
    let low = dec(&format!("0.{}1", "0".repeat(95)));
    let borrowed = dec(&format!("{}.{}", "9".repeat(4000), "9".repeat(96)));
    assert_eq!(high.checked_sub(&low), Ok(borrowed));
}
