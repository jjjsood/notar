//! The string functions of the function library. Positions and lengths count Unicode
//! codepoints, and every comparison is by codepoint.

use std::cmp::Ordering;

use crate::context::BYTES_PER_STEP;
use crate::function::truth;
use crate::lexical::collapse;
use crate::{Atomic, CallContext, Decimal, Error, Item, Sequence};

const CODEPOINT_COLLATION: &str = "http://www.w3.org/2005/xpath-functions/collation/codepoint";

/// Accepts the URI of the codepoint collation, the only collation there is.
///
/// # Errors
///
/// [`UnknownCollation`](Error::UnknownCollation) for any other URI, a relative one included.
pub(crate) fn codepoint_collation(uri: &str) -> Result<(), Error> {
    match uri == CODEPOINT_COLLATION {
        true => Ok(()),
        false => Err(Error::UnknownCollation),
    }
}

type Call<'d> = Result<Sequence<'d>, Error>;

/// The text of an `xs:string?` argument, `""` for the empty sequence.
pub(crate) fn text<'a>(argument: &'a [Item<'_>]) -> &'a str {
    let Some(item) = argument.first() else {
        return "";
    };
    let text = match item {
        Item::Atomic(value) => value.string_text(),
        Item::Node(_) => None,
    };
    text.expect("an `xs:string?` argument is converted to an `xs:string`")
}

/// The value of an `xs:double` argument.
pub(crate) fn double(argument: &[Item<'_>]) -> f64 {
    match argument.first() {
        Some(Item::Atomic(Atomic::Double(value))) => *value,
        _ => unreachable!("an `xs:double` argument is converted to an `xs:double`"),
    }
}

fn string<'d>(value: impl AsRef<str>) -> Call<'d> {
    Ok(vec![Item::Atomic(Atomic::String(value.as_ref().into()))])
}

fn integer<'d>(value: i64) -> Call<'d> {
    Ok(vec![Item::Atomic(Atomic::Integer(Decimal::from(value)))])
}

/// Checks the collation argument of a three-argument form, if there is one.
fn collation(args: &[Sequence<'_>]) -> Result<(), Error> {
    args.get(2)
        .map_or(Ok(()), |uri| codepoint_collation(text(uri)))
}

/// The string value of the context item, the argument of a zero-argument form.
fn focus_text(cx: &CallContext<'_, '_>) -> Result<String, Error> {
    cx.focus
        .map(|item| item.atomize().to_string())
        .ok_or(Error::NoContextItem)
}

/// The string argument of a form that takes the context item when it has no argument.
fn subject(args: &[Sequence<'_>], cx: &CallContext<'_, '_>) -> Result<String, Error> {
    match args.first() {
        Some(argument) => Ok(text(argument).to_owned()),
        None => focus_text(cx),
    }
}

pub(crate) fn string_of<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    match args.first() {
        None => string(focus_text(cx)?),
        Some(argument) => string(
            argument
                .first()
                .map_or_else(String::new, |item| item.atomize().to_string()),
        ),
    }
}

pub(crate) fn concat<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let mut joined = String::new();
    for item in args.iter().flatten() {
        let part = item.atomize().to_string();
        cx.charge(part.len() / BYTES_PER_STEP)?;
        joined.push_str(&part);
    }
    string(joined)
}

pub(crate) fn contains<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    collation(&args)?;
    truth(text(&args[0]).contains(text(&args[1])))
}

pub(crate) fn starts_with<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    collation(&args)?;
    truth(text(&args[0]).starts_with(text(&args[1])))
}

pub(crate) fn ends_with<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    collation(&args)?;
    truth(text(&args[0]).ends_with(text(&args[1])))
}

pub(crate) fn substring_before<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    collation(&args)?;
    let (haystack, needle) = (text(&args[0]), text(&args[1]));
    match haystack.find(needle) {
        Some(index) if !needle.is_empty() => string(&haystack[..index]),
        _ => string(""),
    }
}

pub(crate) fn substring_after<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    collation(&args)?;
    let (haystack, needle) = (text(&args[0]), text(&args[1]));
    match haystack.find(needle) {
        Some(index) => string(&haystack[index + needle.len()..]),
        None => string(""),
    }
}

pub(crate) fn compare<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    collation(&args)?;
    if args[0].is_empty() || args[1].is_empty() {
        return Ok(Vec::new());
    }
    // UTF-8 byte order is codepoint order.
    integer(match text(&args[0]).cmp(text(&args[1])) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    })
}

pub(crate) fn string_length<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let count = subject(&args, cx)?.chars().count();
    integer(i64::try_from(count).expect("a string is shorter than `i64::MAX` characters"))
}

pub(crate) fn normalize_space<'d>(
    args: Vec<Sequence<'d>>,
    cx: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    string(collapse(&subject(&args, cx)?))
}

pub(crate) fn upper_case<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    string(text(&args[0]).to_uppercase())
}

pub(crate) fn lower_case<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    string(text(&args[0]).to_lowercase())
}

pub(crate) fn string_join<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let separator = args.get(1).map_or("", |separator| text(separator));
    let mut joined = String::new();
    for (index, item) in args[0].iter().enumerate() {
        let part = item.atomize().to_string();
        let separator = if index == 0 { "" } else { separator };
        cx.charge((separator.len() + part.len()) / BYTES_PER_STEP)?;
        joined.push_str(separator);
        joined.push_str(&part);
    }
    string(joined)
}

/// `round`: half toward positive infinity. `floor` plus a test, as `(x + 0.5).floor()` rounds
/// 0.49999999999999994 up.
fn round(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

pub(crate) fn substring<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    let start = round(double(&args[1]));
    let end = args
        .get(2)
        .map_or(f64::INFINITY, |length| start + round(double(length)));
    // Every comparison with NaN is false, so a NaN start or length selects nothing.
    let selected = text(&args[0])
        .chars()
        .zip(1_u64..)
        .filter(|&(_, position)| {
            let position = position as f64;
            position >= start && position < end
        })
        .map(|(character, _)| character);
    string(selected.collect::<String>())
}

pub(crate) fn translate<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    let from: Vec<char> = text(&args[1]).chars().collect();
    let to: Vec<char> = text(&args[2]).chars().collect();
    let translated = text(&args[0]).chars().filter_map(|character| {
        match from.iter().position(|&candidate| candidate == character) {
            None => Some(character),
            Some(index) => to.get(index).copied(),
        }
    });
    string(translated.collect::<String>())
}

pub(crate) fn string_to_codepoints<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    Ok(text(&args[0])
        .chars()
        .map(|character| {
            Item::Atomic(Atomic::Integer(Decimal::from(i64::from(u32::from(
                character,
            )))))
        })
        .collect())
}

pub(crate) fn codepoints_to_string<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    let mut result = String::new();
    for item in &args[0] {
        let Item::Atomic(Atomic::Integer(value)) = item else {
            unreachable!("an `xs:integer*` argument is converted to `xs:integer` items");
        };
        let character = value
            .truncated_to_i128()
            .and_then(|value| u32::try_from(value).ok())
            .and_then(char::from_u32)
            .filter(|&character| notar_xml::is_char(character))
            .ok_or(Error::InvalidCodepoint)?;
        result.push(character);
    }
    string(result)
}
