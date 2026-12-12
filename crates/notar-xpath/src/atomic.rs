use std::fmt;
use std::sync::Arc;

use crate::lexical::{
    collapse, decode_base64, is_language, is_name, is_ncname, is_uri_reference, replace,
    write_base64,
};
use crate::temporal::{self, DateTime, Duration};
use crate::{Decimal, Error};

/// The characters XML counts as white space.
pub(crate) const SPACE: [char; 4] = [' ', '\t', '\n', '\r'];

/// An atomic value.
#[derive(Clone, Debug, PartialEq)]
pub enum Atomic {
    /// `xs:string`.
    String(Arc<str>),
    /// `xs:normalizedString`; the text has no tab, newline or carriage return.
    NormalizedString(Arc<str>),
    /// `xs:token`; the text is white space collapsed.
    Token(Arc<str>),
    /// `xs:language`.
    Language(Arc<str>),
    /// `xs:Name`.
    Name(Arc<str>),
    /// `xs:NCName`.
    NcName(Arc<str>),
    /// `xs:ID`.
    Id(Arc<str>),
    /// `xs:boolean`.
    Boolean(bool),
    /// `xs:base64Binary`; the octets.
    Base64Binary(Arc<[u8]>),
    /// `xs:decimal`.
    Decimal(Decimal),
    /// `xs:integer`; the decimal is integral.
    Integer(Decimal),
    /// `xs:double`.
    Double(f64),
    /// `xs:QName`.
    QName(QName),
    /// `xs:anyURI`.
    AnyUri(Arc<str>),
    /// `xs:untypedAtomic`.
    UntypedAtomic(Arc<str>),
    /// `xs:date`.
    Date(DateTime),
    /// `xs:dateTime`.
    DateTime(DateTime),
    /// `xs:time`.
    Time(DateTime),
    /// `xs:duration`.
    Duration(Duration),
    /// `xs:dayTimeDuration`; the duration has no months.
    DayTimeDuration(Duration),
    /// `xs:yearMonthDuration`; the duration has no days or time.
    YearMonthDuration(Duration),
}

/// The type of an [`Atomic`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtomicType {
    String,
    NormalizedString,
    Token,
    Language,
    Name,
    NcName,
    Id,
    Boolean,
    Base64Binary,
    Decimal,
    Integer,
    Double,
    QName,
    AnyUri,
    UntypedAtomic,
    Date,
    DateTime,
    Time,
    Duration,
    DayTimeDuration,
    YearMonthDuration,
}

/// An expanded name with the prefix it was written with. Equality ignores the prefix.
#[derive(Clone, Debug)]
pub struct QName {
    prefix: Arc<str>,
    namespace: Option<Arc<str>>,
    local: Arc<str>,
}

impl QName {
    pub(crate) fn new(prefix: &str, namespace: Option<&str>, local: &str) -> Self {
        Self {
            prefix: prefix.into(),
            namespace: namespace.filter(|uri| !uri.is_empty()).map(Into::into),
            local: local.into(),
        }
    }

    /// The prefix the name was written with, `None` for a name written without one.
    pub fn prefix(&self) -> Option<&str> {
        Some(&*self.prefix).filter(|prefix| !prefix.is_empty())
    }

    /// The namespace URI, `None` for a name in no namespace.
    pub fn namespace(&self) -> Option<&str> {
        self.namespace.as_deref()
    }

    /// The local part.
    pub fn local(&self) -> &str {
        &self.local
    }
}

impl PartialEq for QName {
    fn eq(&self, other: &Self) -> bool {
        self.namespace == other.namespace && self.local == other.local
    }
}

impl Eq for QName {}

impl Atomic {
    /// The bytes of the text a string value holds, 0 for every other value.
    pub(crate) fn text_len(&self) -> usize {
        match self {
            Self::String(text)
            | Self::NormalizedString(text)
            | Self::Token(text)
            | Self::Language(text)
            | Self::Name(text)
            | Self::NcName(text)
            | Self::Id(text)
            | Self::AnyUri(text)
            | Self::UntypedAtomic(text) => text.len(),
            _ => 0,
        }
    }
}

/// The canonical string form, as a cast to `xs:string` gives it.
impl fmt::Display for Atomic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::String(text)
            | Self::NormalizedString(text)
            | Self::Token(text)
            | Self::Language(text)
            | Self::Name(text)
            | Self::NcName(text)
            | Self::Id(text)
            | Self::AnyUri(text)
            | Self::UntypedAtomic(text) => f.write_str(text),
            Self::Boolean(value) => value.fmt(f),
            Self::Base64Binary(octets) => write_base64(octets, f),
            Self::Decimal(value) | Self::Integer(value) => value.fmt(f),
            Self::Double(value) => write_double(*value, f),
            Self::QName(name) => {
                if !name.prefix.is_empty() {
                    write!(f, "{}:", name.prefix)?;
                }
                f.write_str(&name.local)
            }
            Self::Date(value) => value.write_date(f),
            Self::DateTime(value) => value.write_date_time(f),
            Self::Time(value) => value.write_time(f),
            Self::Duration(value) | Self::DayTimeDuration(value) => value.write("PT0S", f),
            Self::YearMonthDuration(value) => value.write("P0M", f),
        }
    }
}

/// Plain notation for zero and magnitudes in `[1e-6, 1e6)`, else a mantissa with a point and
/// an `E` exponent; the digits are the shortest that read back as `value`, two at least in the
/// mantissa.
fn write_double(value: f64, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    if value.is_nan() {
        f.write_str("NaN")
    } else if value.is_infinite() {
        f.write_str(if value > 0.0 { "INF" } else { "-INF" })
    } else if value == 0.0 || (1e-6..1e6).contains(&value.abs()) {
        write!(f, "{value}")
    } else {
        let mut text = format!("{value:e}");
        if !text.contains('.') {
            // A second digit is always written, the closest one where one digit would read back.
            text = format!("{value:.1e}");
        }
        let (mantissa, exponent) = text.split_once('e').expect("`{:e}` writes an exponent");
        write!(f, "{mantissa}E{exponent}")
    }
}

impl Atomic {
    /// The type of this value.
    pub fn atomic_type(&self) -> AtomicType {
        match self {
            Self::String(_) => AtomicType::String,
            Self::NormalizedString(_) => AtomicType::NormalizedString,
            Self::Token(_) => AtomicType::Token,
            Self::Language(_) => AtomicType::Language,
            Self::Name(_) => AtomicType::Name,
            Self::NcName(_) => AtomicType::NcName,
            Self::Id(_) => AtomicType::Id,
            Self::Boolean(_) => AtomicType::Boolean,
            Self::Base64Binary(_) => AtomicType::Base64Binary,
            Self::Decimal(_) => AtomicType::Decimal,
            Self::Integer(_) => AtomicType::Integer,
            Self::Double(_) => AtomicType::Double,
            Self::QName(_) => AtomicType::QName,
            Self::AnyUri(_) => AtomicType::AnyUri,
            Self::UntypedAtomic(_) => AtomicType::UntypedAtomic,
            Self::Date(_) => AtomicType::Date,
            Self::DateTime(_) => AtomicType::DateTime,
            Self::Time(_) => AtomicType::Time,
            Self::Duration(_) => AtomicType::Duration,
            Self::DayTimeDuration(_) => AtomicType::DayTimeDuration,
            Self::YearMonthDuration(_) => AtomicType::YearMonthDuration,
        }
    }

    /// This value as a `target`. `namespaces` maps a prefix, `""` for the default namespace,
    /// to its URI; only a cast to `xs:QName` asks it.
    pub fn cast(
        &self,
        target: AtomicType,
        namespaces: &dyn Fn(&str) -> Option<Arc<str>>,
    ) -> Result<Atomic, Error> {
        use AtomicType as T;
        let source = match self {
            Self::UntypedAtomic(text) => Some(text),
            _ => self.string_text(),
        };
        if let Some(text) = source {
            return parse(text, target, namespaces);
        }
        Ok(match (self, target) {
            (_, T::String) => Self::String(self.to_string().into()),
            (_, T::UntypedAtomic) => Self::UntypedAtomic(self.to_string().into()),
            (_, T::NormalizedString | T::Token | T::Language | T::Name | T::NcName | T::Id) => {
                return parse(&self.to_string().into(), target, namespaces);
            }
            (Self::Boolean(_), T::Boolean)
            | (Self::Base64Binary(_), T::Base64Binary)
            | (Self::Double(_), T::Double)
            | (Self::QName(_), T::QName)
            | (Self::AnyUri(_), T::AnyUri)
            | (Self::Date(_), T::Date)
            | (Self::DateTime(_), T::DateTime)
            | (Self::Time(_), T::Time) => self.clone(),
            (Self::DateTime(value), T::Date) => Self::Date(value.date()),
            (Self::DateTime(value), T::Time) => Self::Time(value.time()),
            (Self::Date(value), T::DateTime) => Self::DateTime(*value),
            (
                Self::Duration(value)
                | Self::DayTimeDuration(value)
                | Self::YearMonthDuration(value),
                T::Duration,
            ) => Self::Duration(*value),
            (
                Self::Duration(value)
                | Self::DayTimeDuration(value)
                | Self::YearMonthDuration(value),
                T::DayTimeDuration,
            ) => Self::DayTimeDuration(value.day_time()),
            (
                Self::Duration(value)
                | Self::DayTimeDuration(value)
                | Self::YearMonthDuration(value),
                T::YearMonthDuration,
            ) => Self::YearMonthDuration(value.year_month()),
            (Self::Decimal(value) | Self::Integer(value), T::Decimal) => {
                Self::Decimal(value.clone())
            }
            (Self::Decimal(value) | Self::Integer(value), T::Integer) => {
                Self::Integer(truncate(value)?)
            }
            (Self::Decimal(value) | Self::Integer(value), T::Double) => Self::Double(
                // std rounds correctly, however many digits there are.
                value
                    .to_string()
                    .parse()
                    .expect("a canonical decimal is a float literal"),
            ),
            (Self::Decimal(value) | Self::Integer(value), T::Boolean) => {
                Self::Boolean(*value != Decimal::from(0))
            }
            (Self::Double(value), T::Decimal) => Self::Decimal(expand(*value)?),
            (Self::Double(value), T::Integer) => Self::Integer(truncate(&expand(*value)?)?),
            (Self::Double(value), T::Boolean) => Self::Boolean(*value != 0.0 && !value.is_nan()),
            (Self::Boolean(value), T::Decimal) => Self::Decimal(i64::from(*value).into()),
            (Self::Boolean(value), T::Integer) => Self::Integer(i64::from(*value).into()),
            (Self::Boolean(value), T::Double) => Self::Double(u8::from(*value).into()),
            _ => return Err(Error::TypeMismatch),
        })
    }

    /// `text` as a `target` under the lexical rules of XML Schema 1.0: the cast from
    /// `xs:string`, which here also refuses the year `0000` in an `xs:date` or `xs:dateTime` and
    /// an `xs:anyURI` that is no URI reference. `namespaces` is as for [`cast`](Self::cast).
    pub fn parse_xsd10(
        text: &str,
        target: AtomicType,
        namespaces: &dyn Fn(&str) -> Option<Arc<str>>,
    ) -> Result<Atomic, Error> {
        let value = Self::String(text.into()).cast(target, namespaces)?;
        let refused = match &value {
            // The written year: `24:00:00` can move the value into another one.
            Self::Date(_) | Self::DateTime(_) => text
                .trim_matches(SPACE)
                .trim_start_matches('-')
                .starts_with("0000-"),
            Self::AnyUri(uri) => !is_uri_reference(uri),
            _ => false,
        };
        if refused {
            Err(Error::InvalidValue)
        } else {
            Ok(value)
        }
    }

    /// The text of an `xs:string` or of a value of a type derived from it.
    pub(crate) fn string_text(&self) -> Option<&Arc<str>> {
        match self {
            Self::String(text)
            | Self::NormalizedString(text)
            | Self::Token(text)
            | Self::Language(text)
            | Self::Name(text)
            | Self::NcName(text)
            | Self::Id(text) => Some(text),
            _ => None,
        }
    }

    /// Whether [`cast`](Self::cast) succeeds.
    pub fn castable(
        &self,
        target: AtomicType,
        namespaces: &dyn Fn(&str) -> Option<Arc<str>>,
    ) -> bool {
        self.cast(target, namespaces).is_ok()
    }
}

fn expand(value: f64) -> Result<Decimal, Error> {
    Decimal::from_f64_exact(value).ok_or(Error::InvalidCast)
}

/// Rounds toward zero.
fn truncate(value: &Decimal) -> Result<Decimal, Error> {
    Ok(value.checked_idiv(&Decimal::from(1))?)
}

/// Reads `text` as a `target`, after that type's white space handling.
fn parse(
    text: &Arc<str>,
    target: AtomicType,
    namespaces: &dyn Fn(&str) -> Option<Arc<str>>,
) -> Result<Atomic, Error> {
    let trimmed = text.trim_matches(SPACE);
    let collapsed = |valid: fn(&str) -> bool| {
        let text = collapse(text);
        if valid(&text) {
            Ok(Arc::<str>::from(text))
        } else {
            Err(Error::InvalidValue)
        }
    };
    Ok(match target {
        AtomicType::String => Atomic::String(text.clone()),
        AtomicType::UntypedAtomic => Atomic::UntypedAtomic(text.clone()),
        AtomicType::AnyUri => Atomic::AnyUri(collapse(text).into()),
        AtomicType::NormalizedString => Atomic::NormalizedString(replace(text).into()),
        AtomicType::Token => Atomic::Token(collapse(text).into()),
        AtomicType::Language => Atomic::Language(collapsed(is_language)?),
        AtomicType::Name => Atomic::Name(collapsed(is_name)?),
        AtomicType::NcName => Atomic::NcName(collapsed(is_ncname)?),
        AtomicType::Id => Atomic::Id(collapsed(is_ncname)?),
        AtomicType::Boolean => Atomic::Boolean(match trimmed {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => return Err(Error::InvalidValue),
        }),
        AtomicType::Base64Binary => {
            Atomic::Base64Binary(decode_base64(text).ok_or(Error::InvalidValue)?.into())
        }
        AtomicType::Decimal => Atomic::Decimal(Decimal::parse_decimal(trimmed)?),
        AtomicType::Integer => Atomic::Integer(Decimal::parse_integer(trimmed)?),
        AtomicType::Double => Atomic::Double(parse_double(trimmed)?),
        AtomicType::QName => Atomic::QName(parse_qname(trimmed, namespaces)?),
        AtomicType::Date => Atomic::Date(temporal::parse_date(trimmed)?),
        AtomicType::DateTime => Atomic::DateTime(temporal::parse_date_time(trimmed)?),
        AtomicType::Time => Atomic::Time(temporal::parse_time(trimmed)?),
        AtomicType::Duration => Atomic::Duration(temporal::parse_duration(trimmed, true, true)?),
        AtomicType::DayTimeDuration => {
            Atomic::DayTimeDuration(temporal::parse_duration(trimmed, false, true)?)
        }
        AtomicType::YearMonthDuration => {
            Atomic::YearMonthDuration(temporal::parse_duration(trimmed, true, false)?)
        }
    })
}

fn parse_double(text: &str) -> Result<f64, Error> {
    match text {
        "INF" | "+INF" => Ok(f64::INFINITY),
        "-INF" => Ok(f64::NEG_INFINITY),
        "NaN" => Ok(f64::NAN),
        // Over these characters std's float grammar is XSD's; its other spellings need letters.
        _ if text
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')) =>
        {
            text.parse().map_err(|_| Error::InvalidValue)
        }
        _ => Err(Error::InvalidValue),
    }
}

fn parse_qname(name: &str, namespaces: &dyn Fn(&str) -> Option<Arc<str>>) -> Result<QName, Error> {
    let (prefix, local) = match name.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, name),
    };
    if !prefix.into_iter().chain([local]).all(is_ncname) {
        return Err(Error::InvalidValue);
    }
    let namespace = namespaces(prefix.unwrap_or("")).filter(|uri| !uri.is_empty());
    if prefix.is_some() && namespace.is_none() {
        return Err(Error::UnboundPrefix);
    }
    Ok(QName::new(
        prefix.unwrap_or(""),
        namespace.as_deref(),
        local,
    ))
}
