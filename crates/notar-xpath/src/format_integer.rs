//! `format-integer`: the picture grammar of the function library, formatted in English whatever
//! the language argument says.

use std::collections::BTreeMap;

use crate::{Atomic, CallContext, Decimal, Error, Item, Sequence, string_functions};

/// The zero digits of the decimal-digit families of Unicode 6.2, ascending. Each family is
/// the ten consecutive codepoints from its zero.
const ZEROS: &[u32] = &[
    0x0030, 0x0660, 0x06f0, 0x07c0, 0x0966, 0x09e6, 0x0a66, 0x0ae6, 0x0b66, 0x0be6, 0x0c66, 0x0ce6,
    0x0d66, 0x0e50, 0x0ed0, 0x0f20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
    0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xaa50, 0xabf0, 0xff10,
    0x104a0, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x116c0, 0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec,
    0x1d7f6,
];

/// The zero of the digit family `c` belongs to.
fn family(c: char) -> Option<u32> {
    let c = c as u32;
    let zero = *ZEROS.get(ZEROS.partition_point(|&zero| zero <= c).checked_sub(1)?)?;
    (c <= zero + 9).then_some(zero)
}

pub(crate) fn format_integer<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Result<Sequence<'d>, Error> {
    let text = match (args[0].first(), args[1].first()) {
        (None, _) => String::new(),
        (Some(Item::Atomic(Atomic::Integer(value))), Some(_)) => {
            format(value, string_functions::text(&args[1]))?
        }
        _ => unreachable!("the arguments are converted to `xs:integer?` and `xs:string`"),
    };
    Ok(vec![Item::Atomic(Atomic::String(text.into()))])
}

/// `value` as the `picture` describes.
fn format(value: &Decimal, picture: &str) -> Result<String, Error> {
    let (token, modifier) = picture.rsplit_once(';').unwrap_or((picture, ""));
    if token.is_empty() {
        return Err(Error::InvalidPicture);
    }
    let ordinal = ordinal_modifier(modifier).ok_or(Error::InvalidPicture)?;
    let negative = *value < Decimal::from(0);
    let magnitude = value.abs();
    let digits = magnitude.to_string();
    let has_digit = token.chars().any(|c| family(c).is_some());
    let small = magnitude
        .truncated_to_i128()
        .and_then(|n| u64::try_from(n).ok())
        .filter(|_| !has_digit);
    let named = match (token, small) {
        ("A" | "a", Some(n @ 1..)) => Some(alphabetic(n, token == "A")),
        ("I" | "i", Some(n @ 1..=3999)) => Some(roman(n, token == "I")),
        ("W" | "w" | "Ww", Some(n)) => Some(words(n, ordinal, token)),
        _ => None,
    };
    let body = match named {
        Some(text) => text,
        None => {
            // A token that names no sequence formats as `1`.
            let pattern = Pattern::parse(if has_digit { token } else { "1" })?;
            let mut text = pattern.format(&digits);
            if ordinal {
                text.push_str(ordinal_suffix(&digits));
            }
            text
        }
    };
    Ok(if negative { format!("-{body}") } else { body })
}

/// Whether a format modifier asks for ordinal numbers; `None` unless it matches
/// `([co](\(.+\))?)?[at]?`.
fn ordinal_modifier(modifier: &str) -> Option<bool> {
    let (ordinal, rest) = match modifier.strip_prefix(['c', 'o']) {
        Some(rest) => (modifier.starts_with('o'), rest),
        None => (false, modifier),
    };
    let rest = match rest.strip_prefix('(') {
        Some(group) if rest.len() < modifier.len() => {
            let group = group
                .strip_suffix(['a', 't'])
                .filter(|group| group.ends_with(')'))
                .unwrap_or(group);
            let inner = group.strip_suffix(')')?;
            if inner.is_empty() || inner.contains('\n') {
                return None;
            }
            ""
        }
        _ => rest,
    };
    matches!(rest, "" | "a" | "t").then_some(ordinal)
}

/// How a decimal-digit pattern lays out the digits of a number.
struct Pattern {
    zero: u32,
    /// The count of mandatory digits.
    minimum: usize,
    grouping: Grouping,
}

enum Grouping {
    /// One separator between every `interval` digits, however long the number.
    Regular { interval: usize, separator: char },
    /// A separator `places` digits from the right, where the number has digits to its left.
    Fixed(BTreeMap<usize, char>),
}

impl Pattern {
    /// Reads a primary format token that holds a decimal digit.
    fn parse(token: &str) -> Result<Self, Error> {
        let mut zero = None;
        let (mut minimum, mut signs) = (0, 0);
        // The separators with the count of digit signs to their left.
        let mut separators = Vec::new();
        let mut after_sign = false;
        for c in token.chars() {
            if let Some(family) = family(c) {
                if *zero.get_or_insert(family) != family {
                    return Err(Error::InvalidPicture);
                }
                minimum += 1;
            } else if c == '#' {
                if minimum > 0 {
                    return Err(Error::InvalidPicture);
                }
            } else if c.is_numeric() || c.is_alphabetic() {
                return Err(Error::InvalidPicture);
            } else if after_sign {
                separators.push((signs, c));
                after_sign = false;
                continue;
            } else {
                return Err(Error::InvalidPicture);
            }
            signs += 1;
            after_sign = true;
        }
        match zero {
            Some(zero) if after_sign => Ok(Self {
                zero,
                minimum,
                grouping: Grouping::of(&separators, signs),
            }),
            _ => Err(Error::InvalidPicture),
        }
    }

    fn format(&self, digits: &str) -> String {
        let count = digits.len().max(self.minimum);
        let padding = count - digits.len();
        let mut text = String::with_capacity(count);
        for index in 0..count {
            let places = count - index;
            if index > 0 {
                text.extend(self.grouping.separator_before(places));
            }
            let digit = match index.checked_sub(padding) {
                Some(at) => u32::from(digits.as_bytes()[at] - b'0'),
                None => 0,
            };
            text.push(char::from_u32(self.zero + digit).expect("a digit family is in range"));
        }
        text
    }
}

impl Grouping {
    /// The grouping of `separators`, each with the digit signs to its left, of `signs` in all.
    /// It is regular when one character is repeated at every multiple of the distance of the
    /// first from the right, and the digits left of the last are no more than that distance.
    fn of(separators: &[(usize, char)], signs: usize) -> Self {
        let places: Vec<(usize, char)> = separators
            .iter()
            .rev()
            .map(|&(left, separator)| (signs - left, separator))
            .collect();
        if let Some(&(interval, separator)) = places.first() {
            let regular = places
                .iter()
                .enumerate()
                .all(|(at, &(place, other))| other == separator && place == interval * (at + 1));
            if regular && signs - places[places.len() - 1].0 <= interval {
                return Self::Regular {
                    interval,
                    separator,
                };
            }
        }
        Self::Fixed(places.into_iter().collect())
    }

    /// The separator before the digit that has `places` digits from it to the right end.
    fn separator_before(&self, places: usize) -> Option<char> {
        match self {
            Self::Regular {
                interval,
                separator,
            } => places.is_multiple_of(*interval).then_some(*separator),
            Self::Fixed(separators) => separators.get(&places).copied(),
        }
    }
}

/// The English ordinal ending of a number written with `digits`.
fn ordinal_suffix(digits: &str) -> &'static str {
    let tail = &digits[digits.len().saturating_sub(2)..];
    match (
        tail.len() == 2 && tail.starts_with('1'),
        tail.chars().last(),
    ) {
        (true, _) => "th",
        (_, Some('1')) => "st",
        (_, Some('2')) => "nd",
        (_, Some('3')) => "rd",
        _ => "th",
    }
}

/// `A` and `a`: 1 is `a`, 26 is `z`, 27 is `aa`.
fn alphabetic(mut number: u64, upper: bool) -> String {
    let first = if upper { b'A' } else { b'a' };
    let mut letters = Vec::new();
    while number > 0 {
        number -= 1;
        letters.push(first + (number % 26) as u8);
        number /= 26;
    }
    letters.reverse();
    String::from_utf8(letters).expect("letters are ASCII")
}

/// `I` and `i`, for 1 to 3999.
fn roman(mut number: u64, upper: bool) -> String {
    const NUMERALS: [(u64, &str); 13] = [
        (1000, "m"),
        (900, "cm"),
        (500, "d"),
        (400, "cd"),
        (100, "c"),
        (90, "xc"),
        (50, "l"),
        (40, "xl"),
        (10, "x"),
        (9, "ix"),
        (5, "v"),
        (4, "iv"),
        (1, "i"),
    ];
    let mut text = String::new();
    for (value, numeral) in NUMERALS {
        while number >= value {
            text.push_str(numeral);
            number -= value;
        }
    }
    if upper { text.to_uppercase() } else { text }
}

const ONES: [&str; 20] = [
    "zero",
    "one",
    "two",
    "three",
    "four",
    "five",
    "six",
    "seven",
    "eight",
    "nine",
    "ten",
    "eleven",
    "twelve",
    "thirteen",
    "fourteen",
    "fifteen",
    "sixteen",
    "seventeen",
    "eighteen",
    "nineteen",
];

const TENS: [&str; 8] = [
    "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];

const SCALES: [&str; 7] = [
    "",
    "thousand",
    "million",
    "billion",
    "trillion",
    "quadrillion",
    "quintillion",
];

/// `W`, `w` and `Ww` as English words; an `ordinal` ends in `first` for `one`.
fn words(number: u64, ordinal: bool, token: &str) -> String {
    let mut text = cardinal(number);
    if ordinal {
        let start = text.rfind([' ', '-']).map_or(0, |at| at + 1);
        let last = match &text[start..] {
            "zero" => "zeroth".to_owned(),
            "one" => "first".to_owned(),
            "two" => "second".to_owned(),
            "three" => "third".to_owned(),
            "five" => "fifth".to_owned(),
            "eight" => "eighth".to_owned(),
            "nine" => "ninth".to_owned(),
            "twelve" => "twelfth".to_owned(),
            word => match word.strip_suffix('y') {
                Some(stem) => format!("{stem}ieth"),
                None => format!("{word}th"),
            },
        };
        text.truncate(start);
        text.push_str(&last);
    }
    match token {
        "W" => text.to_uppercase(),
        "Ww" => text
            .split(' ')
            .map(|word| match word {
                "and" => word.to_owned(),
                _ => word
                    .split('-')
                    .map(capitalized)
                    .collect::<Vec<_>>()
                    .join("-"),
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => text,
    }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn cardinal(number: u64) -> String {
    if number == 0 {
        return ONES[0].to_owned();
    }
    let mut groups = Vec::new();
    let mut rest = number;
    while rest > 0 {
        groups.push(rest % 1000);
        rest /= 1000;
    }
    let mut parts = Vec::new();
    for (scale, &group) in groups.iter().enumerate().rev() {
        if group == 0 {
            continue;
        }
        let mut part = String::new();
        if scale == 0 && group < 100 && number >= 1000 {
            part.push_str("and ");
        }
        part.push_str(&below_thousand(group));
        if scale > 0 {
            part.push(' ');
            part.push_str(SCALES[scale]);
        }
        parts.push(part);
    }
    parts.join(" ")
}

fn below_thousand(number: u64) -> String {
    let (hundreds, rest) = (number / 100, number % 100);
    let mut text = String::new();
    if hundreds > 0 {
        text.push_str(ONES[hundreds as usize]);
        text.push_str(" hundred");
    }
    if rest > 0 {
        if hundreds > 0 {
            text.push_str(" and ");
        }
        match rest {
            0..=19 => text.push_str(ONES[rest as usize]),
            _ => {
                text.push_str(TENS[rest as usize / 10 - 2]);
                if rest % 10 > 0 {
                    text.push('-');
                    text.push_str(ONES[rest as usize % 10]);
                }
            }
        }
    }
    text
}
