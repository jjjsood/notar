//! The numeric functions of the function library. Every result keeps the type of its argument,
//! and a rounded double is rounded from its exact binary value.

use crate::decimal::Rounding;
use crate::{
    Atomic, AtomicType, CallContext, Decimal, DecimalError, Error, Item, MAX_DIGITS, Sequence,
};

type Call<'d> = Result<Sequence<'d>, Error>;

/// The value of an `xs:numeric?` argument.
fn numeric<'a>(argument: &'a [Item<'_>]) -> Option<&'a Atomic> {
    match argument.first() {
        None => None,
        Some(Item::Atomic(value)) => Some(value),
        Some(Item::Node(_)) => unreachable!("an `xs:numeric?` argument is converted to a number"),
    }
}

/// The value of an `xs:integer` precision argument, cut to `MAX_DIGITS + 1` places either side
/// of the point. No value has more digits than that, so the cut never changes a result.
fn precision(argument: &[Item<'_>]) -> i32 {
    let Some(Item::Atomic(Atomic::Integer(value))) = argument.first() else {
        unreachable!("an `xs:integer` argument is converted to an integer");
    };
    let limit = i128::from(MAX_DIGITS) + 1;
    let places = match value.truncated_to_i128() {
        Some(places) => places.clamp(-limit, limit),
        None if *value < Decimal::from(0) => -limit,
        None => limit,
    };
    i32::try_from(places).expect("the limit is within `i32`")
}

fn one<'d>(value: Option<Atomic>) -> Call<'d> {
    Ok(value.map(Item::Atomic).into_iter().collect())
}

fn overflow(error: DecimalError) -> Error {
    match error {
        DecimalError::DigitLimit => Error::NumericOverflow,
        other => other.into(),
    }
}

/// `value` rounded to `places` places with `mode`, of the same type.
fn rounded(value: &Atomic, places: i32, mode: Rounding) -> Result<Atomic, Error> {
    Ok(match value {
        Atomic::Integer(value) => Atomic::Integer(value.round_to(places, mode).map_err(overflow)?),
        Atomic::Decimal(value) => Atomic::Decimal(value.round_to(places, mode).map_err(overflow)?),
        Atomic::Double(value) => match Decimal::from_f64_exact(*value) {
            None => Atomic::Double(*value),
            Some(exact) => {
                let result = Atomic::Decimal(exact.round_to(places, mode).map_err(overflow)?);
                match result.cast(AtomicType::Double, &|_| None)? {
                    // A zero keeps the sign of the value it came from.
                    Atomic::Double(zero) if zero == 0.0 => Atomic::Double(zero.copysign(*value)),
                    other => other,
                }
            }
        },
        _ => unreachable!("an `xs:numeric?` argument is converted to a number"),
    })
}

fn round_with<'d>(args: &[Sequence<'d>], mode: Rounding) -> Call<'d> {
    let places = args.get(1).map_or(0, |places| precision(places));
    one(numeric(&args[0])
        .map(|value| rounded(value, places, mode))
        .transpose()?)
}

pub(crate) fn round<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    round_with(&args, Rounding::HalfUp)
}

pub(crate) fn round_half_to_even<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    round_with(&args, Rounding::HalfEven)
}

pub(crate) fn floor<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    round_with(&args, Rounding::Floor)
}

pub(crate) fn ceiling<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    round_with(&args, Rounding::Ceiling)
}

pub(crate) fn abs<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    one(numeric(&args[0]).map(|value| match value {
        Atomic::Integer(value) => Atomic::Integer(value.abs()),
        Atomic::Decimal(value) => Atomic::Decimal(value.abs()),
        Atomic::Double(value) => Atomic::Double(value.abs()),
        _ => unreachable!("an `xs:numeric?` argument is converted to a number"),
    }))
}

/// The argument, or the context item without one, cast to `xs:double`; NaN where the cast fails.
pub(crate) fn number<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let value = match args.first() {
        Some(argument) => argument.first().map(Item::atomize),
        None => Some(cx.focus.ok_or(Error::NoContextItem)?.atomize()),
    };
    let double = value
        .and_then(|value| value.cast(AtomicType::Double, &|_| None).ok())
        .unwrap_or(Atomic::Double(f64::NAN));
    one(Some(double))
}
