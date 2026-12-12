//! The arithmetic and comparison operators over atomic values.

use std::cmp::Ordering;

use crate::{
    ArithmeticOp, Atomic, AtomicType, Decimal, DecimalError, Error, NumericKind, Relation,
};

/// `value` as an operand of arithmetic: a number as it is, an untyped value as a double.
pub(crate) fn number(value: &Atomic) -> Result<Atomic, Error> {
    match value {
        Atomic::Integer(_) | Atomic::Decimal(_) | Atomic::Double(_) => Ok(value.clone()),
        Atomic::UntypedAtomic(_) => value.cast(AtomicType::Double, &|_| None),
        _ => Err(Error::OperandType),
    }
}

/// Unary `-`.
pub(crate) fn negate(value: &Atomic) -> Result<Atomic, Error> {
    Ok(match number(value)? {
        Atomic::Integer(value) => Atomic::Integer(-value),
        Atomic::Decimal(value) => Atomic::Decimal(-value),
        Atomic::Double(value) => Atomic::Double(-value),
        _ => unreachable!("`number` gives a number"),
    })
}

/// `left op right`: numbers are promoted to the wider of integer, decimal and double, and a
/// date, time or duration follows the operator table.
pub(crate) fn arithmetic(
    op: ArithmeticOp,
    left: &Atomic,
    right: &Atomic,
    implicit_timezone: Result<i16, Error>,
) -> Result<Atomic, Error> {
    if is_temporal(left) || is_temporal(right) {
        return on_temporals(op, left, right, implicit_timezone);
    }
    let (left, right) = (number(left)?, number(right)?);
    match (exact(&left), exact(&right)) {
        (Some(left), Some(right)) => on_decimals(op, left, right).map_err(|error| match error {
            DecimalError::DigitLimit => Error::NumericOverflow,
            other => other.into(),
        }),
        _ => on_doubles(op, double(&left)?, double(&right)?),
    }
}

fn exact(value: &Atomic) -> Option<(&Decimal, NumericKind)> {
    match value {
        Atomic::Integer(value) => Some((value, NumericKind::Integer)),
        Atomic::Decimal(value) => Some((value, NumericKind::Decimal)),
        _ => None,
    }
}

/// A number promoted to `xs:double`.
fn double(value: &Atomic) -> Result<f64, Error> {
    match value.cast(AtomicType::Double, &|_| None)? {
        Atomic::Double(value) => Ok(value),
        _ => unreachable!("a cast to `xs:double` gives a double"),
    }
}

fn on_decimals(
    op: ArithmeticOp,
    (left, left_kind): (&Decimal, NumericKind),
    (right, right_kind): (&Decimal, NumericKind),
) -> Result<Atomic, DecimalError> {
    let value = match op {
        ArithmeticOp::Add => left.checked_add(right)?,
        ArithmeticOp::Subtract => left.checked_sub(right)?,
        ArithmeticOp::Multiply => left.checked_mul(right)?,
        ArithmeticOp::Modulo => left.checked_mod(right)?,
        ArithmeticOp::Divide => {
            let quotient = left.checked_div(left_kind, right, right_kind)?;
            return Ok(Atomic::Decimal(quotient));
        }
        ArithmeticOp::IntegerDivide => return left.checked_idiv(right).map(Atomic::Integer),
    };
    let integers = left_kind == NumericKind::Integer && right_kind == NumericKind::Integer;
    Ok(if integers {
        Atomic::Integer(value)
    } else {
        Atomic::Decimal(value)
    })
}

fn on_doubles(op: ArithmeticOp, left: f64, right: f64) -> Result<Atomic, Error> {
    Ok(Atomic::Double(match op {
        ArithmeticOp::Add => left + right,
        ArithmeticOp::Subtract => left - right,
        ArithmeticOp::Multiply => left * right,
        ArithmeticOp::Divide => left / right,
        // The remainder of the truncated quotient, with the sign of `left`.
        ArithmeticOp::Modulo => left % right,
        ArithmeticOp::IntegerDivide => {
            if right == 0.0 {
                return Err(Error::DivisionByZero);
            }
            // The quotient is not finite for a NaN operand, an infinite dividend or overflow.
            return Atomic::Double(left / right)
                .cast(AtomicType::Integer, &|_| None)
                .map_err(|_| Error::NumericOverflow);
        }
    }))
}

fn is_temporal(value: &Atomic) -> bool {
    use Atomic as A;
    matches!(
        value,
        A::Date(_)
            | A::DateTime(_)
            | A::Time(_)
            | A::Duration(_)
            | A::DayTimeDuration(_)
            | A::YearMonthDuration(_)
    )
}

fn on_temporals(
    op: ArithmeticOp,
    left: &Atomic,
    right: &Atomic,
    implicit_timezone: Result<i16, Error>,
) -> Result<Atomic, Error> {
    use ArithmeticOp as Op;
    use Atomic as A;
    let sign = if op == Op::Subtract { -1 } else { 1 };
    Ok(match (op, left, right) {
        (Op::Subtract, A::Date(a), A::Date(b))
        | (Op::Subtract, A::DateTime(a), A::DateTime(b))
        | (Op::Subtract, A::Time(a), A::Time(b)) => {
            A::DayTimeDuration(a.since(b, implicit_timezone)?)
        }
        (Op::Add | Op::Subtract, A::DayTimeDuration(a), A::DayTimeDuration(b)) => {
            A::DayTimeDuration(a.plus(*b, sign)?)
        }
        (Op::Add | Op::Subtract, A::YearMonthDuration(a), A::YearMonthDuration(b)) => {
            A::YearMonthDuration(a.plus(*b, sign)?)
        }
        (Op::Divide, A::DayTimeDuration(a), A::DayTimeDuration(b)) => {
            A::Decimal(a.seconds_over(*b)?)
        }
        (Op::Divide, A::YearMonthDuration(a), A::YearMonthDuration(b)) => {
            A::Decimal(a.months_over(*b)?)
        }
        (Op::Multiply | Op::Divide, A::DayTimeDuration(a), factor)
        | (Op::Multiply, factor, A::DayTimeDuration(a)) => {
            A::DayTimeDuration(a.scaled(double(&number(factor)?)?, op == Op::Divide)?)
        }
        (Op::Multiply | Op::Divide, A::YearMonthDuration(a), factor)
        | (Op::Multiply, factor, A::YearMonthDuration(a)) => {
            A::YearMonthDuration(a.scaled(double(&number(factor)?)?, op == Op::Divide)?)
        }
        (Op::Add, A::DayTimeDuration(_) | A::YearMonthDuration(_), _) => moved(right, left, sign)?,
        (Op::Add | Op::Subtract, _, _) => moved(left, right, sign)?,
        _ => return Err(Error::OperandType),
    })
}

/// A date, dateTime or time plus a duration of a subtype, or minus it for a `sign` of -1.
fn moved(value: &Atomic, duration: &Atomic, sign: i8) -> Result<Atomic, Error> {
    use Atomic as A;
    Ok(match (value, duration) {
        (A::Date(a), A::DayTimeDuration(by) | A::YearMonthDuration(by)) => {
            A::Date(a.shifted(*by, sign)?.date())
        }
        (A::DateTime(a), A::DayTimeDuration(by) | A::YearMonthDuration(by)) => {
            A::DateTime(a.shifted(*by, sign)?)
        }
        (A::Time(a), A::DayTimeDuration(by)) => A::Time(a.shifted(by.within_a_day(), sign)?.time()),
        _ => return Err(Error::OperandType),
    })
}

/// The text of a value that compares as a string.
pub(crate) fn code_points(value: &Atomic) -> Option<&str> {
    match value {
        Atomic::AnyUri(text) | Atomic::UntypedAtomic(text) => Some(text),
        other => other.string_text().map(|text| &**text),
    }
}

/// A value comparison. `xs:untypedAtomic` and `xs:anyURI` compare as strings, by code point.
pub(crate) fn value_compare(
    relation: Relation,
    left: &Atomic,
    right: &Atomic,
    implicit_timezone: Result<i16, Error>,
) -> Result<bool, Error> {
    use Atomic as A;
    let equality = matches!(relation, Relation::Eq | Relation::Ne);
    // `None` is a pair that is unequal and has no order, for which only `ne` holds.
    let order = match (left, right) {
        (A::Boolean(a), A::Boolean(b)) => Some(a.cmp(b)),
        (A::Base64Binary(a), A::Base64Binary(b)) => Some(a.cmp(b)),
        (A::Integer(a) | A::Decimal(a), A::Integer(b) | A::Decimal(b)) => Some(a.cmp(b)),
        (A::Double(_), A::Integer(_) | A::Decimal(_) | A::Double(_))
        | (A::Integer(_) | A::Decimal(_), A::Double(_)) => {
            double(left)?.partial_cmp(&double(right)?)
        }
        (A::QName(a), A::QName(b)) if equality => (a == b).then_some(Ordering::Equal),
        (A::Date(a), A::Date(b)) | (A::DateTime(a), A::DateTime(b)) | (A::Time(a), A::Time(b)) => {
            Some(a.compare(b, implicit_timezone)?)
        }
        (A::DayTimeDuration(a), A::DayTimeDuration(b))
        | (A::YearMonthDuration(a), A::YearMonthDuration(b)) => Some(a.cmp(b)),
        (
            A::Duration(a) | A::DayTimeDuration(a) | A::YearMonthDuration(a),
            A::Duration(b) | A::DayTimeDuration(b) | A::YearMonthDuration(b),
        ) if equality => (a == b).then_some(Ordering::Equal),
        _ => match (code_points(left), code_points(right)) {
            (Some(a), Some(b)) => Some(a.cmp(b)),
            _ => return Err(Error::OperandType),
        },
    };
    Ok(match relation {
        Relation::Eq => order == Some(Ordering::Equal),
        Relation::Ne => order != Some(Ordering::Equal),
        Relation::Lt => order == Some(Ordering::Less),
        Relation::Le => matches!(order, Some(Ordering::Less | Ordering::Equal)),
        Relation::Gt => order == Some(Ordering::Greater),
        Relation::Ge => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
    })
}

/// One pair of a general comparison: an untyped value first takes the type of the other one.
pub(crate) fn general_compare(
    relation: Relation,
    left: &Atomic,
    right: &Atomic,
    implicit_timezone: Result<i16, Error>,
) -> Result<bool, Error> {
    let (a, b) = (typed_as(left, right)?, typed_as(right, left)?);
    value_compare(relation, &a, &b, implicit_timezone)
}

fn typed_as(value: &Atomic, other: &Atomic) -> Result<Atomic, Error> {
    if !matches!(value, Atomic::UntypedAtomic(_)) {
        return Ok(value.clone());
    }
    // Compared as strings, which is what `value_compare` does.
    if code_points(other).is_some() && !matches!(other, Atomic::AnyUri(_)) {
        return Ok(value.clone());
    }
    let target = match other.atomic_type() {
        AtomicType::Integer | AtomicType::Decimal => AtomicType::Double,
        other => other,
    };
    value.cast(target, &|_| None)
}
