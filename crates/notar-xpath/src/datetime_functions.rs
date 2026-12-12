//! The date and time functions of the function library: the current date and time, component
//! extraction, timezone adjustment and `fn:dateTime`.

use crate::{Atomic, CallContext, DateTime, Decimal, Duration, Error, Function, Item, Sequence};

type Call<'d> = Result<Sequence<'d>, Error>;

/// The value of an argument of an optional atomic parameter type.
fn argument<'a>(argument: &'a [Item<'_>]) -> Option<&'a Atomic> {
    argument.first().map(|item| match item {
        Item::Atomic(value) => value,
        Item::Node(_) => unreachable!("an atomic parameter is converted to its type"),
    })
}

/// The fields of a date, dateTime or time.
fn fields(value: &Atomic) -> &DateTime {
    match value {
        Atomic::Date(value) | Atomic::DateTime(value) | Atomic::Time(value) => value,
        _ => unreachable!("a date, dateTime or time parameter is converted to its type"),
    }
}

fn duration(value: &Atomic) -> Duration {
    match value {
        Atomic::Duration(value)
        | Atomic::DayTimeDuration(value)
        | Atomic::YearMonthDuration(value) => *value,
        _ => unreachable!("a duration parameter is converted to its type"),
    }
}

fn one<'d>(value: Option<Atomic>) -> Call<'d> {
    Ok(value.map(Item::Atomic).into_iter().collect())
}

fn integer(value: impl Into<i128>) -> Atomic {
    Atomic::Integer(Decimal::from_scaled(value.into(), 0))
}

/// The component of one date, dateTime, time or duration argument; the empty sequence for an
/// empty argument or for no component.
pub(crate) struct Extract(pub(crate) fn(&Atomic) -> Option<Atomic>);

impl Function for Extract {
    fn call<'d>(&self, args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
        one(argument(&args[0]).and_then(self.0))
    }
}

pub(crate) fn year(value: &Atomic) -> Option<Atomic> {
    Some(integer(fields(value).year()))
}

pub(crate) fn month(value: &Atomic) -> Option<Atomic> {
    Some(integer(fields(value).month()))
}

pub(crate) fn day(value: &Atomic) -> Option<Atomic> {
    Some(integer(fields(value).day()))
}

pub(crate) fn hours(value: &Atomic) -> Option<Atomic> {
    Some(integer(fields(value).hour()))
}

pub(crate) fn minutes(value: &Atomic) -> Option<Atomic> {
    Some(integer(fields(value).minute()))
}

pub(crate) fn seconds(value: &Atomic) -> Option<Atomic> {
    Some(Atomic::Decimal(fields(value).seconds()))
}

pub(crate) fn timezone(value: &Atomic) -> Option<Atomic> {
    let minutes = fields(value).timezone()?;
    Some(Atomic::DayTimeDuration(Duration::of_timezone(minutes)))
}

pub(crate) fn years_of_duration(value: &Atomic) -> Option<Atomic> {
    Some(integer(duration(value).years()))
}

pub(crate) fn months_of_duration(value: &Atomic) -> Option<Atomic> {
    Some(integer(duration(value).months()))
}

pub(crate) fn days_of_duration(value: &Atomic) -> Option<Atomic> {
    Some(integer(duration(value).days()))
}

pub(crate) fn hours_of_duration(value: &Atomic) -> Option<Atomic> {
    Some(integer(duration(value).hours()))
}

pub(crate) fn minutes_of_duration(value: &Atomic) -> Option<Atomic> {
    Some(integer(duration(value).minutes()))
}

pub(crate) fn seconds_of_duration(value: &Atomic) -> Option<Atomic> {
    Some(Atomic::Decimal(duration(value).seconds()))
}

/// The supplied current dateTime, with the implicit timezone attached when it has none.
fn now(cx: &CallContext<'_, '_>, function: &'static str) -> Result<DateTime, Error> {
    let now = cx.context.current_date_time(function)?;
    if now.timezone().is_some() {
        return Ok(now);
    }
    let zone = cx.context.implicit_timezone(function)?.timezone_minutes()?;
    now.in_timezone(Some(zone))
}

pub(crate) fn current_date_time<'d>(
    _: Vec<Sequence<'d>>,
    cx: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    one(Some(Atomic::DateTime(now(cx, "current-dateTime")?)))
}

pub(crate) fn current_date<'d>(_: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    one(Some(Atomic::Date(now(cx, "current-date")?.date())))
}

pub(crate) fn current_time<'d>(_: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    one(Some(Atomic::Time(now(cx, "current-time")?.time())))
}

pub(crate) fn implicit_timezone<'d>(
    _: Vec<Sequence<'d>>,
    cx: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    let zone = cx.context.implicit_timezone("implicit-timezone")?;
    one(Some(Atomic::DayTimeDuration(zone)))
}

/// The argument in the timezone the second argument gives (none for the empty sequence), or in
/// the implicit timezone without one. `shape` puts the result in the type's own form.
fn adjust<'d>(
    args: &[Sequence<'d>],
    cx: &CallContext<'_, 'd>,
    function: &'static str,
    shape: fn(DateTime) -> Atomic,
) -> Call<'d> {
    let Some(value) = argument(&args[0]) else {
        return one(None);
    };
    let zone = match args.get(1) {
        None => Some(cx.context.implicit_timezone(function)?.timezone_minutes()?),
        Some(zone) => argument(zone)
            .map(|zone| duration(zone).timezone_minutes())
            .transpose()?,
    };
    one(Some(shape(fields(value).in_timezone(zone)?)))
}

pub(crate) fn adjust_date<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    adjust(&args, cx, "adjust-date-to-timezone", |value| {
        Atomic::Date(value.date())
    })
}

pub(crate) fn adjust_date_time<'d>(
    args: Vec<Sequence<'d>>,
    cx: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    adjust(&args, cx, "adjust-dateTime-to-timezone", Atomic::DateTime)
}

pub(crate) fn adjust_time<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    adjust(&args, cx, "adjust-time-to-timezone", |value| {
        Atomic::Time(value.time())
    })
}

pub(crate) fn date_time<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    match (argument(&args[0]), argument(&args[1])) {
        (Some(date), Some(time)) => one(Some(Atomic::DateTime(
            fields(date).with_time(*fields(time))?,
        ))),
        _ => one(None),
    }
}
