use std::cmp::Ordering;
use std::fmt;
use std::ops::Neg;

use num_bigint::{BigInt, Sign};

/// The most digits a [`Decimal`] holds, and the most places after its point.
pub const MAX_DIGITS: u32 = 4096;

/// An exact `xs:decimal`; also carries `xs:integer` values.
///
/// Equality, order and hash go by value: `1.0` and `1.00` are the same decimal. [`fmt::Display`]
/// writes the canonical form.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Decimal {
    // Normalized: `unscaled` ends in no decimal zero while `scale > 0`, and zero has scale 0.
    unscaled: BigInt,
    scale: u32,
}

/// Whether a [`Decimal`] operand is typed `xs:integer` or `xs:decimal`; division depends on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumericKind {
    Integer,
    Decimal,
}

/// How [`Decimal::round_to`] settles the dropped digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rounding {
    /// The nearest value, a half toward positive infinity.
    HalfUp,
    /// The nearest value, a half to the even neighbour.
    HalfEven,
    /// Toward negative infinity.
    Floor,
    /// Toward positive infinity.
    Ceiling,
}

/// Why a decimal operation returned no value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecimalError {
    /// A zero divisor, XPath's `FOAR0001`.
    DivisionByZero,
    /// A literal or result over [`MAX_DIGITS`].
    DigitLimit,
    /// The text is not a literal of the requested type.
    Lexical,
}

impl fmt::Display for DecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DivisionByZero => f.write_str("division by zero"),
            Self::DigitLimit => write!(f, "number exceeds the limit of {MAX_DIGITS} digits"),
            Self::Lexical => f.write_str("not a numeric literal"),
        }
    }
}

impl std::error::Error for DecimalError {}

impl Decimal {
    /// Reads the `xs:decimal` lexical form: an optional sign, digits and at most one point,
    /// without surrounding whitespace.
    pub fn parse_decimal(text: &str) -> Result<Self, DecimalError> {
        let (sign, body) = split_sign(text);
        let (int, frac) = body.split_once('.').unwrap_or((body, ""));
        Self::from_digits(sign, int, frac)
    }

    /// Reads the `xs:integer` lexical form: an optional sign and digits, without surrounding
    /// whitespace.
    pub fn parse_integer(text: &str) -> Result<Self, DecimalError> {
        let (sign, int) = split_sign(text);
        Self::from_digits(sign, int, "")
    }

    fn from_digits(sign: Sign, int: &str, frac: &str) -> Result<Self, DecimalError> {
        let mut all = int.bytes().chain(frac.bytes()).peekable();
        if all.peek().is_none() || !all.all(|b| b.is_ascii_digit()) {
            return Err(DecimalError::Lexical);
        }
        let int = int.trim_start_matches('0');
        let frac = frac.trim_end_matches('0');
        let digits = int.bytes().chain(frac.bytes()).skip_while(|&b| b == b'0');
        let limit = MAX_DIGITS as usize;
        if frac.len() > limit || digits.clone().count() > limit {
            return Err(DecimalError::DigitLimit);
        }
        let digits: Vec<u8> = digits.map(|b| b - b'0').collect();
        let unscaled = BigInt::from_radix_be(sign, &digits, 10).expect("digits are below 10");
        Self::new(unscaled, frac.len() as u32)
    }

    fn new(unscaled: BigInt, scale: u32) -> Result<Self, DecimalError> {
        let (unscaled, stripped) = strip_zeros(unscaled, scale);
        let scale = if unscaled.sign() == Sign::NoSign {
            0
        } else {
            scale - stripped
        };
        let digits_fit = max_digits(&unscaled) <= i64::from(MAX_DIGITS)
            || unscaled.magnitude() < pow10(MAX_DIGITS).magnitude();
        if scale > MAX_DIGITS || !digits_fit {
            return Err(DecimalError::DigitLimit);
        }
        Ok(Self { unscaled, scale })
    }

    /// `unscaled * 10^-scale`, with `scale` at most [`MAX_DIGITS`].
    pub(crate) fn from_scaled(unscaled: i128, scale: u32) -> Self {
        Self::new(unscaled.into(), scale).expect("an `i128` and the scale are within MAX_DIGITS")
    }

    /// The integer part, cut toward zero; `None` past `i128`.
    pub(crate) fn truncated_to_i128(&self) -> Option<i128> {
        i128::try_from(&self.unscaled / pow10(self.scale)).ok()
    }

    /// The value without its sign.
    pub(crate) fn abs(&self) -> Self {
        match self.unscaled.sign() {
            Sign::Minus => -self.clone(),
            _ => self.clone(),
        }
    }

    /// The exact binary expansion of `value`, `None` for NaN and the infinities.
    pub(crate) fn from_f64_exact(value: f64) -> Option<Self> {
        if !value.is_finite() {
            return None;
        }
        let bits = value.to_bits();
        let fraction = bits & ((1 << 52) - 1);
        // value = mantissa * 2^exponent
        let (mantissa, exponent) = match (bits >> 52 & 0x7ff) as i32 {
            0 => (fraction, -1074),
            biased => (fraction | 1 << 52, biased - 1075),
        };
        let mut unscaled = BigInt::from(mantissa);
        if value.is_sign_negative() {
            unscaled = -unscaled;
        }
        // 2^-n = 5^n * 10^-n
        let base: u32 = if exponent < 0 { 5 } else { 2 };
        unscaled *= BigInt::from(base).pow(exponent.unsigned_abs());
        let places = exponent.min(0).unsigned_abs();
        // At most 1,074 places and 767 digits.
        Some(Self::new(unscaled, places).expect("every finite double is within MAX_DIGITS"))
    }

    /// The exact sum.
    pub fn checked_add(&self, other: &Self) -> Result<Self, DecimalError> {
        self.refuse_wide_sum(other)?;
        let (a, b, scale) = self.aligned(other);
        Self::new(a + b, scale)
    }

    /// The exact difference.
    pub fn checked_sub(&self, other: &Self) -> Result<Self, DecimalError> {
        self.refuse_wide_sum(other)?;
        let (a, b, scale) = self.aligned(other);
        Self::new(a - b, scale)
    }

    /// The exact product.
    pub fn checked_mul(&self, other: &Self) -> Result<Self, DecimalError> {
        // Only places after the point can normalize away; the digits before it must fit.
        let integer_digits = min_digits(&self.unscaled) + min_digits(&other.unscaled)
            - 1
            - i64::from(self.scale + other.scale);
        if integer_digits > i64::from(MAX_DIGITS) {
            return Err(DecimalError::DigitLimit);
        }
        Self::new(&self.unscaled * &other.unscaled, self.scale + other.scale)
    }

    /// `div`: `max(18, s1 - s2 + 18)` places, the last rounded half-down; more than
    /// [`MAX_DIGITS`] places is an error even where they would end in zeros.
    ///
    /// The operand scales `s1`, `s2` ignore trailing zeros (negative for multiples of ten),
    /// except that an integer beside a decimal, or two integers in `[0, 2^31)`, have scale 0.
    pub fn checked_div(
        &self,
        kind: NumericKind,
        divisor: &Self,
        divisor_kind: NumericKind,
    ) -> Result<Self, DecimalError> {
        if divisor.unscaled.sign() == Sign::NoSign {
            return Err(DecimalError::DivisionByZero);
        }
        let small = |d: &Self| d.unscaled.sign() != Sign::Minus && d.unscaled.bits() <= 31;
        let small_pair = small(self) && small(divisor);
        let operand = |d: &Self, own: NumericKind, other: NumericKind| {
            let keep = own == NumericKind::Integer && (other == NumericKind::Decimal || small_pair);
            // At a scale above 0 the normalized value has no trailing zero to strip.
            if keep || d.scale > 0 {
                (d.unscaled.clone(), i64::from(d.scale))
            } else {
                let (unscaled, zeros) = strip_zeros(d.unscaled.clone(), u32::MAX);
                (unscaled, -i64::from(zeros))
            }
        };
        let (u1, s1) = operand(self, kind, divisor_kind);
        let (u2, s2) = operand(divisor, divisor_kind, kind);
        let scale = (s1 - s2 + 18).max(18);
        if scale > i64::from(MAX_DIGITS) {
            return Err(DecimalError::DigitLimit);
        }
        refuse_wide_quotient(&u1, s1, &u2, s2)?;
        Self::new(
            rounded_quotient(u1 * pow10((scale - s1 + s2) as u32), &u2, false),
            scale as u32,
        )
    }

    /// The quotient to `places` places, the last rounded half-even. The dividend has no more
    /// places than that.
    pub(crate) fn checked_div_to(&self, divisor: &Self, places: u32) -> Result<Self, DecimalError> {
        if divisor.unscaled.sign() == Sign::NoSign {
            return Err(DecimalError::DivisionByZero);
        }
        let shift = (places + divisor.scale)
            .checked_sub(self.scale)
            .expect("the dividend has at most `places` places");
        Self::new(
            rounded_quotient(&self.unscaled * pow10(shift), &divisor.unscaled, true),
            places,
        )
    }

    /// The value at `places` places after the point, or before it where negative.
    ///
    /// # Errors
    ///
    /// [`DigitLimit`](DecimalError::DigitLimit) when the result has more than [`MAX_DIGITS`]
    /// digits.
    pub(crate) fn round_to(&self, places: i32, mode: Rounding) -> Result<Self, DecimalError> {
        let dropped = i64::from(self.scale) - i64::from(places);
        if dropped <= 0 || self.unscaled.sign() == Sign::NoSign {
            return Ok(self.clone());
        }
        let negative = self.unscaled.sign() == Sign::Minus;
        // Past the value's own digits the quotient is zero, or one unit for floor and ceiling.
        let quotient = if dropped > max_digits(&self.unscaled) {
            match (mode, negative) {
                (Rounding::Floor, true) | (Rounding::Ceiling, false) => {
                    BigInt::from(if negative { -1 } else { 1 })
                }
                _ => BigInt::from(0),
            }
        } else {
            let divisor = pow10(dropped as u32);
            let quotient = &self.unscaled / &divisor;
            let remainder = &self.unscaled - &quotient * &divisor;
            let twice = remainder.magnitude() * 2u32;
            let away = match mode {
                Rounding::Floor => negative && remainder.sign() != Sign::NoSign,
                Rounding::Ceiling => !negative && remainder.sign() != Sign::NoSign,
                Rounding::HalfUp => {
                    twice > *divisor.magnitude() || twice == *divisor.magnitude() && !negative
                }
                Rounding::HalfEven => {
                    twice > *divisor.magnitude()
                        || twice == *divisor.magnitude() && quotient.magnitude().bit(0)
                }
            };
            match (away, negative) {
                (false, _) => quotient,
                (true, false) => quotient + 1,
                (true, true) => quotient - 1,
            }
        };
        match u32::try_from(places) {
            Ok(places) => Self::new(quotient, places),
            Err(_) if quotient.sign() == Sign::NoSign => Ok(Self::from(0)),
            Err(_) => Self::new(quotient * pow10(places.unsigned_abs()), 0),
        }
    }

    /// The integer quotient, truncated toward zero, as `idiv` gives it.
    pub fn checked_idiv(&self, divisor: &Self) -> Result<Self, DecimalError> {
        if divisor.unscaled.sign() == Sign::NoSign {
            return Err(DecimalError::DivisionByZero);
        }
        refuse_wide_quotient(
            &self.unscaled,
            self.scale.into(),
            &divisor.unscaled,
            divisor.scale.into(),
        )?;
        let (a, b, _) = self.aligned(divisor);
        Self::new(a / b, 0)
    }

    /// The remainder of [`checked_idiv`](Self::checked_idiv), as `mod` gives it: zero or of the
    /// dividend's sign.
    pub fn checked_mod(&self, divisor: &Self) -> Result<Self, DecimalError> {
        if divisor.unscaled.sign() == Sign::NoSign {
            return Err(DecimalError::DivisionByZero);
        }
        let (a, b, scale) = self.aligned(divisor);
        Self::new(a % b, scale)
    }

    /// Refuses a sum or difference over the limit before aligning: an operand shifted past
    /// `MAX_DIGITS + 1` digits stays over it, whatever the other one cancels.
    fn refuse_wide_sum(&self, other: &Self) -> Result<(), DecimalError> {
        let scale = self.scale.max(other.scale);
        let wide = |d: &Self| {
            min_digits(&d.unscaled) + i64::from(scale - d.scale) > i64::from(MAX_DIGITS) + 1
        };
        if wide(self) || wide(other) {
            return Err(DecimalError::DigitLimit);
        }
        Ok(())
    }

    /// Both unscaled integers at the larger of the two scales. Scales are at most
    /// [`MAX_DIGITS`], so this adds at most that many digits.
    fn aligned(&self, other: &Self) -> (BigInt, BigInt, u32) {
        let scale = self.scale.max(other.scale);
        (
            &self.unscaled * pow10(scale - self.scale),
            &other.unscaled * pow10(scale - other.scale),
            scale,
        )
    }
}

fn split_sign(text: &str) -> (Sign, &str) {
    match text.strip_prefix('-') {
        Some(body) => (Sign::Minus, body),
        None => (Sign::Plus, text.strip_prefix('+').unwrap_or(text)),
    }
}

fn pow10(exponent: u32) -> BigInt {
    BigInt::from(10u32).pow(exponent)
}

/// A lower bound of the decimal digits of `n`.
fn min_digits(n: &BigInt) -> i64 {
    (n.bits().saturating_sub(1) * 30102 / 100_000) as i64 + 1
}

/// An upper bound of the decimal digits of `n`.
fn max_digits(n: &BigInt) -> i64 {
    (n.bits() * 30103 / 100_000) as i64 + 1
}

/// The integer nearest to `dividend` over `divisor`, a half toward zero or, with `half_even`,
/// to the even one.
fn rounded_quotient(dividend: BigInt, divisor: &BigInt, half_even: bool) -> BigInt {
    let mut quotient = &dividend / divisor;
    let remainder = &dividend - &quotient * divisor;
    let twice = remainder.magnitude() * 2u32;
    let up = twice > *divisor.magnitude()
        || half_even && twice == *divisor.magnitude() && quotient.magnitude().bit(0);
    if up {
        quotient += if dividend.sign() == divisor.sign() {
            1
        } else {
            -1
        };
    }
    quotient
}

/// Refuses `(a * 10^-s1) / (b * 10^-s2)` when its integer part alone is over the limit.
fn refuse_wide_quotient(a: &BigInt, s1: i64, b: &BigInt, s2: i64) -> Result<(), DecimalError> {
    if min_digits(a) - max_digits(b) + s2 - s1 > i64::from(MAX_DIGITS) {
        return Err(DecimalError::DigitLimit);
    }
    Ok(())
}

/// Divides out up to `most` trailing decimal zeros and returns how many went.
fn strip_zeros(mut n: BigInt, most: u32) -> (BigInt, u32) {
    // One division per zero: quadratic in the digit count, which the limit bounds.
    let mut count = 0;
    while count < most && n.sign() != Sign::NoSign && (&n % 10u32).sign() == Sign::NoSign {
        n /= 10u32;
        count += 1;
    }
    (n, count)
}

impl From<i64> for Decimal {
    fn from(value: i64) -> Self {
        Self {
            unscaled: value.into(),
            scale: 0,
        }
    }
}

impl Neg for Decimal {
    type Output = Self;

    fn neg(self) -> Self {
        Self {
            unscaled: -self.unscaled,
            scale: self.scale,
        }
    }
}

impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        let (a, b, _) = self.aligned(other);
        a.cmp(&b)
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scale = self.scale as usize;
        let digits = format!("{:0>width$}", self.unscaled.magnitude(), width = scale + 1);
        let (int, frac) = digits.split_at(digits.len() - scale);
        if self.unscaled.sign() == Sign::Minus {
            f.write_str("-")?;
        }
        f.write_str(int)?;
        if scale > 0 {
            write!(f, ".{frac}")?;
        }
        Ok(())
    }
}
