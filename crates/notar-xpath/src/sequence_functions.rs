//! The sequence and context functions of the function library. Every function charges the steps
//! for each element it walks or builds, and `distinct-values` for each pair it compares.

use crate::function::truth;
use crate::operators::{arithmetic, number, value_compare};
use crate::string_functions::{codepoint_collation, double, text};
use crate::{
    ArithmeticOp, Atomic, AtomicType, CallContext, Decimal, Duration, Error, Item, Relation,
    Sequence,
};

type Call<'d> = Result<Sequence<'d>, Error>;

fn integer<'d>(value: usize) -> Call<'d> {
    let value = i64::try_from(value).expect("a count fits an `i64`");
    Ok(vec![Item::Atomic(Atomic::Integer(Decimal::from(value)))])
}

/// The value of an `xs:integer` argument, saturated at the ends of `i128`.
fn whole(argument: &[Item<'_>]) -> i128 {
    let Some(Item::Atomic(Atomic::Integer(value))) = argument.first() else {
        unreachable!("an `xs:integer` argument is converted to an integer");
    };
    match value.truncated_to_i128() {
        Some(value) => value,
        None if *value < Decimal::from(0) => i128::MIN,
        None => i128::MAX,
    }
}

/// The values of an `xs:anyAtomicType*` argument.
fn atoms<'a>(argument: &'a [Item<'_>]) -> impl Iterator<Item = &'a Atomic> {
    argument.iter().map(|item| match item {
        Item::Atomic(value) => value,
        Item::Node(_) => unreachable!("an `xs:anyAtomicType*` argument is atomized"),
    })
}

pub(crate) fn count<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    cx.charge(args[0].len())?;
    integer(args[0].len())
}

pub(crate) fn exists<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    truth(!args[0].is_empty())
}

pub(crate) fn empty<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    truth(args[0].is_empty())
}

pub(crate) fn reverse<'d>(mut args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let mut items = std::mem::take(&mut args[0]);
    cx.charge(items.len())?;
    items.reverse();
    Ok(items)
}

pub(crate) fn head<'d>(mut args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    let mut items = std::mem::take(&mut args[0]);
    items.truncate(1);
    Ok(items)
}

pub(crate) fn tail<'d>(mut args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let mut items = std::mem::take(&mut args[0]);
    cx.charge(items.len())?;
    items.drain(..items.len().min(1));
    Ok(items)
}

/// `value` rounded to the nearest whole number, halves up, as `fn:round` does for a double.
fn round_half_up(value: f64) -> f64 {
    let floor = value.floor();
    if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    }
}

pub(crate) fn subsequence<'d>(
    mut args: Vec<Sequence<'d>>,
    cx: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    let mut items = std::mem::take(&mut args[0]);
    cx.charge(items.len())?;
    let start = round_half_up(double(&args[1]));
    let end = match args.get(2) {
        Some(length) => start + round_half_up(double(length)),
        None => f64::INFINITY,
    };
    // A NaN bound selects nothing, as does `-INF` plus `INF`.
    if start.is_nan() || end.is_nan() {
        return Ok(Vec::new());
    }
    let last = items.len() as f64 + 1.0;
    let index = |position: f64| position.clamp(1.0, last) as usize - 1;
    let (from, to) = (index(start), index(end));
    items.truncate(to);
    items.drain(..from.min(to));
    Ok(items)
}

pub(crate) fn insert_before<'d>(
    mut args: Vec<Sequence<'d>>,
    cx: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    let mut target = std::mem::take(&mut args[0]);
    let inserts = std::mem::take(&mut args[2]);
    cx.charge(target.len() + inserts.len())?;
    let before = whole(&args[1]).saturating_sub(1);
    let at = usize::try_from(before.clamp(0, target.len() as i128)).expect("a clamped index");
    target.splice(at..at, inserts);
    Ok(target)
}

pub(crate) fn remove<'d>(mut args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let mut items = std::mem::take(&mut args[0]);
    cx.charge(items.len())?;
    let position = whole(&args[1]);
    if (1..=items.len() as i128).contains(&position) {
        items.remove(usize::try_from(position - 1).expect("a position in range"));
    }
    Ok(items)
}

/// The position and size of the focus.
fn place(cx: &CallContext<'_, '_>) -> Result<(usize, usize), Error> {
    cx.place.ok_or(Error::NoContextItem)
}

pub(crate) fn position<'d>(_: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    integer(place(cx)?.0)
}

pub(crate) fn last<'d>(_: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    integer(place(cx)?.1)
}

/// The implicit timezone in minutes, or why `function` cannot read it.
fn timezone(cx: &CallContext<'_, '_>, function: &'static str) -> Result<i16, Error> {
    cx.context
        .implicit_timezone(function)
        .and_then(Duration::timezone_minutes)
}

/// Whether two values are equal under `eq`. Values that cannot be compared are unequal.
fn equal(
    left: &Atomic,
    right: &Atomic,
    cx: &CallContext<'_, '_>,
    function: &'static str,
) -> Result<bool, Error> {
    match value_compare(Relation::Eq, left, right, timezone(cx, function)) {
        Err(Error::OperandType) => Ok(false),
        other => other,
    }
}

fn is_nan(value: &Atomic) -> bool {
    matches!(value, Atomic::Double(value) if value.is_nan())
}

/// The collation argument, if there is one at `index`.
fn collation(args: &[Sequence<'_>], index: usize) -> Result<(), Error> {
    args.get(index)
        .map_or(Ok(()), |uri| codepoint_collation(text(uri)))
}

pub(crate) fn distinct_values<'d>(
    mut args: Vec<Sequence<'d>>,
    cx: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    collation(&args, 1)?;
    let items = std::mem::take(&mut args[0]);
    let mut result: Sequence<'d> = Vec::new();
    'items: for value in atoms(&items) {
        cx.charge(1)?;
        for kept in atoms(&result) {
            cx.charge(1)?;
            let same = is_nan(value) && is_nan(kept) || equal(value, kept, cx, "distinct-values")?;
            if same {
                continue 'items;
            }
        }
        result.push(Item::Atomic(value.clone()));
    }
    Ok(result)
}

pub(crate) fn index_of<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    collation(&args, 2)?;
    cx.charge(args[0].len())?;
    let Some(Item::Atomic(search)) = args[1].first() else {
        unreachable!("an `xs:anyAtomicType` argument is converted to an atomic value");
    };
    let mut found = Vec::new();
    for (position, value) in (1_usize..).zip(atoms(&args[0])) {
        if equal(value, search, cx, "index-of")? {
            found.extend(integer(position)?);
        }
    }
    Ok(found)
}

/// A value an aggregate reads: an untyped value is a double.
fn operand(value: &Atomic) -> Result<Atomic, Error> {
    match value {
        Atomic::UntypedAtomic(_) => number(value),
        other => Ok(other.clone()),
    }
}

/// What `sum` and `avg` add up; one kind per call.
#[derive(Clone, Copy, PartialEq)]
enum Summable {
    Number,
    YearMonth,
    DayTime,
}

impl Summable {
    fn of(value: &Atomic) -> Result<Self, Error> {
        match value {
            Atomic::Integer(_) | Atomic::Decimal(_) | Atomic::Double(_) => Ok(Self::Number),
            Atomic::YearMonthDuration(_) => Ok(Self::YearMonth),
            Atomic::DayTimeDuration(_) => Ok(Self::DayTime),
            _ => Err(Error::AggregateType),
        }
    }
}

/// The sum of the values, `None` for none.
fn total(
    items: &[Item<'_>],
    cx: &mut CallContext<'_, '_>,
    function: &'static str,
) -> Result<Option<Atomic>, Error> {
    cx.charge(items.len())?;
    let timezone = timezone(cx, function);
    let (mut total, mut first) = (None, None);
    for value in atoms(items) {
        let value = operand(value)?;
        let kind = Summable::of(&value)?;
        if *first.get_or_insert(kind) != kind {
            return Err(Error::AggregateType);
        }
        total = Some(match total {
            None => value,
            Some(sum) => arithmetic(ArithmeticOp::Add, &sum, &value, timezone)?,
        });
    }
    Ok(total)
}

pub(crate) fn sum<'d>(mut args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    match total(&args[0], cx, "sum")? {
        Some(total) => Ok(vec![Item::Atomic(total)]),
        None if args.len() == 2 => Ok(std::mem::take(&mut args[1])),
        None => integer(0),
    }
}

pub(crate) fn avg<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let Some(total) = total(&args[0], cx, "avg")? else {
        return Ok(Vec::new());
    };
    let count = i64::try_from(args[0].len()).expect("a count fits an `i64`");
    let average = match total {
        // Exact, where dividing by the count as a double would turn 72 hours over 3 into
        // 23:59:59.999999999.
        Atomic::DayTimeDuration(sum) => Atomic::DayTimeDuration(sum.mean_of(count)?),
        _ => {
            let count = Atomic::Integer(Decimal::from(count));
            arithmetic(ArithmeticOp::Divide, &total, &count, timezone(cx, "avg"))?
        }
    };
    Ok(vec![Item::Atomic(average)])
}

/// The smallest or, for `Relation::Gt`, largest item. The result is a double when any item is
/// one, since an integer is already a decimal, and an `xs:anyURI` beside a string becomes a
/// string.
fn extreme<'d>(
    relation: Relation,
    args: Vec<Sequence<'d>>,
    cx: &mut CallContext<'_, 'd>,
    function: &'static str,
) -> Call<'d> {
    collation(&args, 1)?;
    cx.charge(args[0].len())?;
    let timezone = timezone(cx, function);
    let ordered = |left: &Atomic, right: &Atomic| {
        value_compare(relation, left, right, timezone).map_err(|error| match error {
            Error::OperandType => Error::AggregateType,
            other => other,
        })
    };
    let (mut best, mut doubles, mut strings) = (None, false, false);
    for value in atoms(&args[0]) {
        let value = operand(value)?;
        match value {
            Atomic::Double(_) => doubles = true,
            _ => strings |= value.string_text().is_some(),
        }
        let better = match &best {
            // A type without an order fails when compared with itself.
            None => ordered(&value, &value).map(|_| true)?,
            Some(best) => ordered(&value, best)? || is_nan(&value),
        };
        if better {
            best = Some(value);
        }
    }
    let Some(best) = best else {
        return Ok(Vec::new());
    };
    let best = match best {
        Atomic::Integer(_) | Atomic::Decimal(_) if doubles => {
            best.cast(AtomicType::Double, &|_| None)?
        }
        Atomic::AnyUri(uri) if strings => Atomic::String(uri),
        other => other,
    };
    Ok(vec![Item::Atomic(best)])
}

pub(crate) fn min<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    extreme(Relation::Lt, args, cx, "min")
}

pub(crate) fn max<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    extreme(Relation::Gt, args, cx, "max")
}
