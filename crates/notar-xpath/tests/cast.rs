use std::sync::Arc;

use notar_xpath::{
    Atomic, AtomicType, Decimal, DynamicContext, Error, Item, MAX_DIGITS, StaticContext,
};
use proptest::prelude::*;

use AtomicType as T;

fn unbound(_: &str) -> Option<Arc<str>> {
    None
}

fn string(text: &str) -> Atomic {
    Atomic::String(text.into())
}

fn untyped(text: &str) -> Atomic {
    Atomic::UntypedAtomic(text.into())
}

fn any_uri(text: &str) -> Atomic {
    Atomic::AnyUri(text.into())
}

fn decimal(text: &str) -> Atomic {
    Atomic::Decimal(Decimal::parse_decimal(text).unwrap())
}

fn integer(text: &str) -> Atomic {
    Atomic::Integer(Decimal::parse_integer(text).unwrap())
}

fn read(text: &str, target: AtomicType) -> Result<Atomic, Error> {
    string(text).cast(target, &unbound)
}

fn read_double(text: &str) -> f64 {
    match read(text, T::Double) {
        Ok(Atomic::Double(value)) => value,
        other => panic!("{text:?} gave {other:?}"),
    }
}

#[test]
fn atomic_lexical_accepted() {
    for (text, target, expected) in [
        ("+1.50", T::Decimal, decimal("1.5")),
        (".5", T::Decimal, decimal("0.5")),
        ("1.", T::Decimal, decimal("1")),
        (" 1.5 ", T::Decimal, decimal("1.5")),
        ("007", T::Decimal, decimal("7")),
        ("-007", T::Integer, integer("-7")),
        ("\t\r\n12 ", T::Integer, integer("12")),
        ("1", T::Boolean, Atomic::Boolean(true)),
        (" true ", T::Boolean, Atomic::Boolean(true)),
        ("false", T::Boolean, Atomic::Boolean(false)),
        ("0", T::Boolean, Atomic::Boolean(false)),
        (" a ", T::String, string(" a ")),
        (" a ", T::UntypedAtomic, untyped(" a ")),
        (" a  b ", T::AnyUri, any_uri("a b")),
        ("a\t\r\n b", T::AnyUri, any_uri("a b")),
        ("", T::AnyUri, any_uri("")),
    ] {
        assert_eq!(read(text, target), Ok(expected.clone()), "{text:?}");
        let from_untyped = untyped(text).cast(target, &unbound);
        assert_eq!(from_untyped, Ok(expected), "{text:?} untyped");
    }
}

#[test]
fn atomic_lexical_double() {
    for (text, expected) in [
        ("-1.5E3", -1500.0),
        (" 2.5e-1\n", 0.25),
        ("+.5", 0.5),
        ("5.", 5.0),
        ("-0", -0.0),
        ("1e500", f64::INFINITY),
        ("INF", f64::INFINITY),
        ("+INF", f64::INFINITY),
        ("-INF", f64::NEG_INFINITY),
    ] {
        assert_eq!(read_double(text).to_bits(), expected.to_bits(), "{text:?}");
    }
    assert!(read_double(" NaN ").is_nan());
}

#[test]
fn atomic_lexical_refused() {
    for (text, target) in [
        ("1e5", T::Decimal),
        ("INF", T::Decimal),
        ("", T::Decimal),
        ("1,5", T::Decimal),
        ("1.0", T::Integer),
        ("1e2", T::Integer),
        ("  ", T::Integer),
        ("TRUE", T::Boolean),
        ("", T::Boolean),
        ("", T::Double),
        (".", T::Double),
        ("1 2", T::Double),
        ("a:b:c", T::QName),
        (":a", T::QName),
        ("a:", T::QName),
        ("1a", T::QName),
        ("a b", T::QName),
        ("", T::QName),
    ] {
        let error = read(text, target).unwrap_err();
        assert_eq!(error, Error::InvalidValue, "{text:?} {target:?}");
        assert_eq!(error.code(), Some("FORG0001"));
    }
}

#[test]
fn cast_hostile_spellings() {
    for text in [
        "inf",
        "Infinity",
        "+Infinity",
        "nan",
        "+NaN",
        "-NaN",
        "1e",
        "0x10",
        "1_0",
        "١٢",
        "\u{A0}1",
        "1\u{A0}",
        "\u{C}1",
    ] {
        for target in [T::Double, T::Decimal, T::Integer] {
            let result = read(text, target);
            assert_eq!(result, Err(Error::InvalidValue), "{text:?} {target:?}");
        }
    }
}

#[test]
fn cast_hostile_oversized() {
    let long = "9".repeat(5000);
    for target in [T::Decimal, T::Integer] {
        let error = read(&long, target).unwrap_err();
        assert_eq!(error, Error::DigitLimit);
        assert_eq!(error.code(), None);
        assert!(!string(&long).castable(target, &unbound));
    }
    let widest = "7".repeat(MAX_DIGITS as usize);
    let padded = format!("{}{widest}", "0".repeat(10_000));
    assert_eq!(read(&padded, T::Integer), Ok(integer(&widest)));
    assert_eq!(read(&padded, T::Decimal), Ok(decimal(&widest)));

    assert_eq!(read_double(&long), f64::INFINITY);
    assert_eq!(read_double("1e99999999999999999999"), f64::INFINITY);
    assert_eq!(read_double("1e-99999999999999999999"), 0.0);
    // An exponent that cancels a long run of zeros.
    let zeros = "0".repeat(70_000);
    assert_eq!(read_double(&format!("0.{zeros}1e70001")), 1.0);
    assert_eq!(read_double(&format!("1{zeros}e-70000")), 1.0);
}

fn cast(value: Atomic, target: AtomicType) -> Result<Atomic, Error> {
    value.cast(target, &unbound)
}

#[test]
fn cast_numeric_double_to_decimal() {
    let smallest = "0.00000000000000000000999999999999999945153271454209571651729503702787392447\
                    107715776066783064379706047475337982177734375";
    for (value, expansion) in [
        (1e-20, smallest),
        (
            0.1,
            "0.1000000000000000055511151231257827021181583404541015625",
        ),
        (1e30, "1000000000000000019884624838656"),
        (1e20, "100000000000000000000"),
        (1e6, "1000000"),
        (-0.5, "-0.5"),
        (-0.0, "0"),
    ] {
        let result = cast(Atomic::Double(value), T::Decimal);
        assert_eq!(result, Ok(decimal(expansion)), "{value}");
    }
    for value in [
        f64::from_bits(1),
        -f64::from_bits(1),
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
    ] {
        let exact = cast(Atomic::Double(value), T::Decimal).unwrap();
        assert_eq!(cast(exact, T::Double), Ok(Atomic::Double(value)));
    }
}

#[test]
fn cast_numeric_to_double() {
    for (value, expected) in [
        (decimal("0.00000000000000000001"), 1e-20),
        (decimal("100000000000000000000"), 1e20),
        (
            decimal("123456789012345678901234567890.123456789"),
            1.2345678901234568e29,
        ),
        // 2^53 + 1 is a tie between two doubles and rounds to the even one.
        (integer("9007199254740993"), 9007199254740992.0),
        (integer("-3"), -3.0),
    ] {
        assert_eq!(cast(value, T::Double), Ok(Atomic::Double(expected)));
    }
}

#[test]
fn cast_numeric_truncates() {
    for (value, whole) in [
        (Atomic::Double(2.9), "2"),
        (Atomic::Double(-2.9), "-2"),
        (Atomic::Double(-0.9), "0"),
        (Atomic::Double(1e20), "100000000000000000000"),
        (decimal("2.9"), "2"),
        (decimal("-2.9"), "-2"),
        (decimal("-0.9"), "0"),
    ] {
        assert_eq!(cast(value, T::Integer), Ok(integer(whole)), "{whole}");
    }
    assert_eq!(cast(integer("-7"), T::Decimal), Ok(decimal("-7")));
}

#[test]
fn cast_numeric_non_finite() {
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for target in [T::Decimal, T::Integer] {
            let error = cast(Atomic::Double(value), target).unwrap_err();
            assert_eq!(error, Error::InvalidCast, "{value} {target:?}");
            assert_eq!(error.code(), Some("FOCA0002"));
        }
    }
}

#[test]
fn cast_numeric_boolean() {
    for (value, truth) in [
        (Atomic::Double(0.0), false),
        (Atomic::Double(-0.0), false),
        (Atomic::Double(f64::NAN), false),
        (Atomic::Double(f64::from_bits(1)), true),
        (Atomic::Double(f64::NEG_INFINITY), true),
        (decimal("0"), false),
        (decimal("-0.1"), true),
        (integer("0"), false),
        (integer("-1"), true),
    ] {
        let result = cast(value.clone(), T::Boolean);
        assert_eq!(result, Ok(Atomic::Boolean(truth)), "{value:?}");
    }
    for (flag, number) in [(true, "1"), (false, "0")] {
        let value = Atomic::Boolean(flag);
        assert_eq!(cast(value.clone(), T::Decimal), Ok(decimal(number)));
        assert_eq!(cast(value.clone(), T::Integer), Ok(integer(number)));
        let double = if flag { 1.0 } else { 0.0 };
        assert_eq!(cast(value, T::Double), Ok(Atomic::Double(double)));
    }
}

proptest! {
    #[test]
    fn cast_numeric_exact_expansion_reads_back(bits in any::<u64>()) {
        let value = f64::from_bits(bits);
        prop_assume!(value.is_finite());
        let exact = cast(Atomic::Double(value), T::Decimal).unwrap();
        prop_assert_eq!(cast(exact, T::Double), Ok(Atomic::Double(value)));
    }
}

fn bound_p(prefix: &str) -> Option<Arc<str>> {
    (prefix == "p").then(|| "urn:p".into())
}

#[test]
fn cast_qname_resolves() {
    let lookup = |prefix: &str| -> Option<Arc<str>> {
        match prefix {
            "" => Some("urn:default".into()),
            "a" | "b" => Some("urn:ab".into()),
            "c" => Some("urn:c".into()),
            _ => None,
        }
    };
    let qname = |value: Atomic| match value.cast(T::QName, &lookup) {
        Ok(Atomic::QName(name)) => name,
        other => panic!("{value:?} gave {other:?}"),
    };
    let a = qname(string(" a:x "));
    assert_eq!((a.namespace(), a.local()), (Some("urn:ab"), "x"));
    assert_eq!(Atomic::QName(a.clone()).to_string(), "a:x");
    assert_eq!(a, qname(untyped("b:x")));
    assert_ne!(a, qname(string("c:x")));
    assert_ne!(a, qname(string("a:y")));
    let plain = qname(string("x"));
    assert_eq!(plain.namespace(), Some("urn:default"));
    assert_eq!(Atomic::QName(plain).to_string(), "x");

    let Ok(Atomic::QName(none)) = read("x", T::QName) else {
        panic!("an unprefixed name needs no binding");
    };
    assert_eq!((none.namespace(), none.local()), (None, "x"));
    // An empty URI is no namespace.
    let empty = |_: &str| -> Option<Arc<str>> { Some("".into()) };
    assert_eq!(
        string("x").cast(T::QName, &empty),
        Ok(Atomic::QName(none.clone()))
    );
    assert_eq!(
        string("p:x").cast(T::QName, &empty),
        Err(Error::UnboundPrefix)
    );
}

#[test]
fn cast_qname_refused() {
    for source in [string("p:x"), untyped("p:x")] {
        let error = source.cast(T::QName, &unbound).unwrap_err();
        assert_eq!(error, Error::UnboundPrefix);
        assert_eq!(error.code(), Some("FONS0004"));
        assert!(!source.castable(T::QName, &unbound));
    }
    for text in ["a:b:c", ":a", "a:", "1a", "a:1b", "-a", "a b", "a/b", ""] {
        let result = string(text).cast(T::QName, &bound_p);
        assert_eq!(result, Err(Error::InvalidValue), "{text:?}");
    }
}

#[test]
fn canonical_form_fixed() {
    let double = Atomic::Double;
    for (value, form) in [
        (decimal("-0.0"), "0"),
        (decimal("1.50"), "1.5"),
        (decimal("2.0"), "2"),
        (integer("+05"), "5"),
        (double(1e20), "1.0E20"),
        (double(1e6), "1.0E6"),
        (double(-1e6), "-1.0E6"),
        (double(1.5e6), "1.5E6"),
        (double(999999.5), "999999.5"),
        (double(1e-6), "0.000001"),
        (double(1e-7), "1.0E-7"),
        (double(1e-20), "1.0E-20"),
        (double(123456.789), "123456.789"),
        (double(0.1 + 0.2), "0.30000000000000004"),
        (double(123.0), "123"),
        (double(0.0), "0"),
        (double(-0.0), "-0"),
        (double(f64::NAN), "NaN"),
        (double(f64::INFINITY), "INF"),
        (double(f64::NEG_INFINITY), "-INF"),
        (Atomic::Boolean(true), "true"),
        (Atomic::Boolean(false), "false"),
        (string(" a "), " a "),
        (untyped(" a "), " a "),
        (read(" a  b ", T::AnyUri).unwrap(), "a b"),
        (read(" a ", T::QName).unwrap(), "a"),
    ] {
        assert_eq!(value.to_string(), form, "{value:?}");
    }
}

type Variant = fn(Arc<str>) -> Atomic;

/// The types derived from `xs:string`, with the variant that holds a value of each.
const DERIVED: [(AtomicType, Variant); 6] = [
    (T::NormalizedString, Atomic::NormalizedString),
    (T::Token, Atomic::Token),
    (T::Language, Atomic::Language),
    (T::Name, Atomic::Name),
    (T::NcName, Atomic::NcName),
    (T::Id, Atomic::Id),
];

#[test]
fn cast_derived_string() {
    for (target, value) in DERIVED {
        let (text, form) = if target == T::NormalizedString {
            (" a\t\r\nb ", " a   b ")
        } else if target == T::Token {
            (" a\t\r\n  b ", "a b")
        } else {
            (" \t\r\nab\n ", "ab")
        };
        for source in [string(text), untyped(text)] {
            let cast = source.cast(target, &unbound);
            assert_eq!(cast, Ok(value(form.into())), "{target:?}");
            let cast = cast.unwrap();
            assert_eq!(cast.atomic_type(), target);
            assert_eq!(cast.to_string(), form, "{target:?}");
            assert_eq!(cast.cast(T::String, &unbound), Ok(string(form)));
            assert_eq!(cast.cast(T::UntypedAtomic, &unbound), Ok(untyped(form)));
        }
    }
    for (source, target, expected) in [
        (integer("1"), T::Token, Atomic::Token("1".into())),
        (
            Atomic::Boolean(true),
            T::NcName,
            Atomic::NcName("true".into()),
        ),
        (any_uri("urn:a"), T::Name, Atomic::Name("urn:a".into())),
        (
            Atomic::Token("de-DE".into()),
            T::Language,
            Atomic::Language("de-DE".into()),
        ),
        (
            Atomic::Id("a".into()),
            T::NormalizedString,
            Atomic::NormalizedString("a".into()),
        ),
        (
            Atomic::NormalizedString(" a ".into()),
            T::Id,
            Atomic::Id("a".into()),
        ),
        (Atomic::Token("12".into()), T::Integer, integer("12")),
    ] {
        assert_eq!(source.cast(target, &unbound), Ok(expected), "{source:?}");
    }
}

fn assert_refused(text: &str, target: AtomicType) {
    for source in [string(text), untyped(text)] {
        let error = source.cast(target, &unbound).expect_err(text);
        assert_eq!(error.code(), Some("FORG0001"), "{text:?} as {target:?}");
        assert!(!source.castable(target, &unbound), "{text:?}");
    }
}

#[test]
fn cast_derived_refused() {
    for text in [
        "",
        "de-",
        "-de",
        "de--DE",
        "abcdefghi",
        "de-abcdefghi",
        "1de",
        "de_DE",
        "de DE",
        "d\u{e4}",
    ] {
        assert_refused(text, T::Language);
    }
    for text in ["de", "x-1", "abcdefgh-ABCD1234-0"] {
        let value = Atomic::Language(text.into());
        assert_eq!(read(text, T::Language), Ok(value), "{text}");
    }
    for text in ["", "1a", "-a", ".a", "a b", "a/b", "a\u{1}"] {
        for target in [T::Name, T::NcName, T::Id] {
            assert_refused(text, target);
        }
    }
    for text in ["a:b", ":a"] {
        assert_eq!(read(text, T::Name), Ok(Atomic::Name(text.into())));
        assert_refused(text, T::NcName);
        assert_refused(text, T::Id);
    }
    let one = integer("1").cast(T::NcName, &unbound);
    assert_eq!(one.map_err(|e| e.code()), Err(Some("FORG0001")));
    // Wrong length, misplaced `=`, bits set under the padding, outside the alphabet.
    for text in [
        "A",
        "AQI",
        "AQIDA",
        "=",
        "====",
        "A===",
        "=QID",
        "AQ=D",
        "AQ==AQID",
        "AQID=",
        "AR==",
        "AQJ=",
        "AQ-_",
        "AQI.",
        "AQI\u{e4}",
        "AQ\u{b}ID",
    ] {
        assert_refused(text, T::Base64Binary);
    }
    for source in [
        integer("1"),
        decimal("1"),
        Atomic::Double(1.0),
        Atomic::Boolean(true),
        any_uri("AQID"),
    ] {
        let error = source.cast(T::Base64Binary, &unbound).unwrap_err();
        assert_eq!(error.code(), Some("XPTY0004"), "{source:?}");
    }
}

#[test]
fn cast_derived_refused_or_accepted_when_hostile() {
    let long = "a".repeat(1 << 20);
    let controls: String = (0..0x20).filter_map(char::from_u32).collect();
    for (target, _) in DERIVED {
        let accepted = read(&long, target).is_ok();
        assert_eq!(accepted, target != T::Language, "{target:?}");
        let accepted = read(&controls, target).is_ok();
        let any_text = matches!(target, T::NormalizedString | T::Token);
        assert_eq!(accepted, any_text, "{target:?}");
    }
    assert!(read(&long, T::Base64Binary).is_ok());
    assert!(read(&controls, T::Base64Binary).is_err());
    assert!(read(&"=".repeat(1 << 20), T::Base64Binary).is_err());
}

#[test]
fn cast_base64() {
    let octets = |bytes: &[u8]| Atomic::Base64Binary(bytes.into());
    for (text, bytes) in [
        ("AQID", &[1, 2, 3][..]),
        (" AQ ID ", &[1, 2, 3]),
        ("A\tQ\r\nI D", &[1, 2, 3]),
        ("AQI=", &[1, 2]),
        ("AQ==", &[1]),
        ("AQ = =", &[1]),
        ("+/8=", &[0xfb, 0xff]),
        ("", &[]),
    ] {
        for source in [string(text), untyped(text)] {
            let value = source.cast(T::Base64Binary, &unbound);
            assert_eq!(value, Ok(octets(bytes)), "{text:?}");
        }
    }
    let value = octets(&[1, 2, 3]);
    assert_eq!(value.atomic_type(), T::Base64Binary);
    assert_eq!(value.cast(T::String, &unbound), Ok(string("AQID")));
    assert_eq!(value.cast(T::UntypedAtomic, &unbound), Ok(untyped("AQID")));
    assert_eq!(value.cast(T::Base64Binary, &unbound), Ok(value.clone()));
    assert_eq!(
        value.cast(T::Token, &unbound),
        Ok(Atomic::Token("AQID".into()))
    );
    for target in [T::Integer, T::Boolean, T::AnyUri, T::Date] {
        let error = value.cast(target, &unbound).unwrap_err();
        assert_eq!(error, Error::TypeMismatch, "{target:?}");
    }
}

#[test]
fn cast_base64_compares_by_octets() {
    let mut statics = StaticContext::default();
    statics.declare_namespace("xs", "http://www.w3.org/2001/XMLSchema");
    let holds = |text: &str| {
        let value = statics.compile(text).expect(text);
        let value = value.evaluate(&DynamicContext::default()).expect(text);
        value == [Item::Atomic(Atomic::Boolean(true))]
    };
    for (left, relation, right) in [
        ("AQID", "eq", " AQ ID "),
        ("AQID", "ne", "AQIE"),
        ("AQID", "ne", "AQI="),
        ("AQID", "lt", "AQIE"),
        ("AQI=", "lt", "AQID"),
        ("/w==", "gt", "AQID"),
        ("", "lt", "AA=="),
        ("AQID", "ge", "AQID"),
        ("AQID", "le", "AQID"),
    ] {
        let text = format!("xs:base64Binary('{left}') {relation} xs:base64Binary('{right}')");
        assert!(holds(&text), "{text}");
    }
    assert!(holds(
        "xs:base64Binary(' AQ ID ') cast as xs:string eq 'AQID'"
    ));
    assert!(holds("xs:base64Binary('AQID') = xs:untypedAtomic('AQ ID')"));
}

/// The base64 alphabet form of `bytes`, written independently of the crate.
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bits: String = bytes.iter().map(|b| format!("{b:08b}")).collect();
    let mut text: String = (0..bits.len())
        .step_by(6)
        .map(|at| {
            let six = format!("{:0<6}", &bits[at..bits.len().min(at + 6)]);
            ALPHABET[usize::from_str_radix(&six, 2).unwrap()] as char
        })
        .collect();
    while !text.len().is_multiple_of(4) {
        text.push('=');
    }
    text
}

proptest! {
    #[test]
    fn cast_base64_round_trip(bytes in proptest::collection::vec(any::<u8>(), 0..=64)) {
        let text = base64(&bytes);
        let value = read(&text, T::Base64Binary);
        prop_assert_eq!(&value, &Ok(Atomic::Base64Binary(bytes.into())));
        prop_assert_eq!(value.unwrap().cast(T::String, &unbound), Ok(string(&text)));
    }
}

fn xsd10(text: &str, target: AtomicType) -> Result<Atomic, Error> {
    Atomic::parse_xsd10(text, target, &unbound)
}

#[test]
fn xsd10_lexical_refuses_the_year_zero() {
    for (text, target) in [
        ("0000-01-01", T::Date),
        ("-0000-01-01", T::Date),
        (" 0000-01-01Z ", T::Date),
        ("0000-01-01T00:00:00", T::DateTime),
        ("-0000-01-01T00:00:00", T::DateTime),
        ("0000-12-31T24:00:00", T::DateTime),
    ] {
        assert!(read(text, target).is_ok(), "{text}");
        assert_eq!(xsd10(text, target), Err(Error::InvalidValue), "{text}");
    }
    for (text, target) in [
        ("0001-01-01", T::Date),
        ("-0001-12-31", T::Date),
        ("10000-01-01", T::Date),
        ("-0001-12-31T24:00:00", T::DateTime),
        ("2024-01-02T03:04:05+01:00", T::DateTime),
    ] {
        assert_eq!(xsd10(text, target), read(text, target), "{text}");
        assert!(xsd10(text, target).is_ok(), "{text}");
    }
}

#[test]
fn xsd10_lexical_any_uri_is_a_uri_reference() {
    for text in [
        "",
        "  ",
        "urn:x",
        "http://example.com/a b",
        "\u{e4}#frag",
        "../rel?q",
        "?q",
        "#f",
        "a/b:c",
        "//user@host:80/p;a=1/q?x=[1]#f/?",
        "file:///c|/x",
        "http://[::1]:8080/x",
        "http://u@[2001:db8::1]",
        "mailto:a@example.com",
        "a%2F{b}^`\\\"<>",
        "a\u{7f}b",
        "//?q",
        "//#f",
        "///",
        "//a",
        "http://?q",
        "a//",
        "?//",
    ] {
        let value = xsd10(text, T::AnyUri);
        assert_eq!(value, read(text, T::AnyUri), "{text:?}");
        assert!(value.is_ok(), "{text:?}");
    }
    for text in [
        "%G1",
        "a%2",
        "%",
        "a#b#c",
        "1a:b",
        ":a",
        "a_b:c",
        "urn:",
        "urn:#f",
        "http://[x",
        "http://[x]/",
        "http://[::1]x/",
        "http://[::1]:x/",
        "http://host/[1]",
        "[a]",
        "//",
        " // ",
        "http://",
        "file://",
    ] {
        assert!(read(text, T::AnyUri).is_ok(), "{text:?}");
        assert_eq!(xsd10(text, T::AnyUri), Err(Error::InvalidValue), "{text:?}");
    }
    assert!(xsd10(&"a".repeat(1 << 20), T::AnyUri).is_ok());
    assert!(xsd10(&"%".repeat(1 << 20), T::AnyUri).is_err());
}

#[test]
fn xsd10_lexical_otherwise_is_the_cast() {
    let targets = [
        T::String,
        T::Boolean,
        T::Base64Binary,
        T::Decimal,
        T::Integer,
        T::Date,
        T::DateTime,
        T::Time,
        T::NormalizedString,
        T::Token,
        T::Language,
        T::Name,
        T::NcName,
        T::Id,
    ];
    for target in targets {
        for text in [
            "",
            " a ",
            "1",
            "true",
            "AQID",
            "0001-01-01",
            "00:00:00",
            "x y:z",
        ] {
            assert_eq!(
                xsd10(text, target),
                read(text, target),
                "{text:?} {target:?}"
            );
        }
    }
}

fn assert_round_trip(value: Atomic, target: AtomicType) {
    let form = value.to_string();
    match (value, read(&form, target)) {
        (Atomic::Double(a), Ok(Atomic::Double(b))) => {
            let same = a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan();
            assert!(same, "{form}");
        }
        (value, back) => assert_eq!(back, Ok(value), "{form}"),
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4096))]

    #[test]
    fn canonical_form_round_trip_double(bits in any::<u64>()) {
        assert_round_trip(Atomic::Double(f64::from_bits(bits)), T::Double);
    }

    #[test]
    fn canonical_form_round_trip_decimal(text in "-?[0-9]{1,40}(\\.[0-9]{1,40})?") {
        assert_round_trip(decimal(&text), T::Decimal);
        let integral = text.split('.').next().unwrap();
        assert_round_trip(integer(integral), T::Integer);
    }

    #[test]
    fn canonical_form_round_trip_text(text in any::<String>(), flag in any::<bool>()) {
        assert_round_trip(Atomic::Boolean(flag), T::Boolean);
        assert_round_trip(string(&text), T::String);
        assert_round_trip(untyped(&text), T::UntypedAtomic);
        assert_round_trip(read(&text, T::AnyUri).unwrap(), T::AnyUri);
    }
}
