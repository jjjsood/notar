use std::fmt;

use crate::{DecimalError, Span};

/// Why an operation on an XPath value returned no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// A zero divisor, `FOAR0001`.
    DivisionByZero,
    /// NaN or an infinity cast to `xs:decimal` or `xs:integer`, `FOCA0002`.
    InvalidCast,
    /// A QName prefix without a namespace binding, `FONS0004`.
    UnboundPrefix,
    /// A string outside the lexical space of the target type, `FORG0001`.
    InvalidValue,
    /// A cast between two types that have none, `XPTY0004`.
    TypeMismatch,
    /// A number over [`MAX_DIGITS`](crate::MAX_DIGITS); it has no spec code.
    DigitLimit,
    /// A year outside `i32`, `FODT0001`.
    DateTimeOverflow,
    /// A duration of more than `i32::MAX` months or days, or one written with a count over
    /// `i32::MAX`, `FODT0002`. Written years and months that add up to more are `InvalidValue`.
    DurationOverflow,
    /// A duration multiplied or divided by NaN, `FOCA0005`.
    NaNFactor,
    /// An operand of a type or a number of items the operator does not accept, `XPTY0004`.
    OperandType,
    /// A numeric result outside what its type holds, `FOAR0002`.
    NumericOverflow,
    /// A timezone over 14 hours from UTC or not in whole minutes, `FODT0003`.
    InvalidTimezone,
    /// A date and a time that both have a timezone, and different ones, `FORG0008`.
    TimezoneMismatch,
    /// A sequence without an effective boolean value, `FORG0006`.
    NoEffectiveBooleanValue,
    /// Values an aggregate function cannot sum, average or order, `FORG0006`.
    AggregateType,
    /// A context item or variable value that was not supplied, `XPDY0002`.
    NoContextItem,
    /// An axis step or `/` with a context item that is not a node, `XPTY0020`.
    ContextNotNode,
    /// A path step before the last gave a value that is not a node, `XPTY0019`.
    StepNotNode,
    /// The last step of a path gave both nodes and other values, `XPTY0018`.
    MixedPath,
    /// An operand of `union`, `intersect` or `except` holds a value that is not a node,
    /// `XPTY0004`.
    OperandNotNode,
    /// An evaluation that needs more steps than its budget, the exceeded implementation limit
    /// `XPDY0130`.
    StepBudget,
    /// The current date and time or the implicit timezone was read by the named function or
    /// operator and had not been supplied; it has no spec code.
    ClockNotSupplied(&'static str),
    /// The operand of `treat as` does not match its sequence type, `XPDY0050`.
    TreatMismatch,
    /// An argument of a type or a number of items the function does not accept, `XPTY0004`.
    ArgumentType,
    /// A collation URI the engine does not support, `FOCH0002`.
    UnknownCollation,
    /// A codepoint that is not an XML character, `FOCH0001`.
    InvalidCodepoint,
    /// A picture string that `format-integer` cannot read, `FODF1310`.
    InvalidPicture,
    /// A lexical form that is not a QName, or a prefixed name with no namespace to put it in,
    /// `FOCA0002`.
    InvalidQName,
    /// An untyped value passed where an `xs:QName` is expected, which needs the namespaces in
    /// scope of its source to be cast, `XPTY0117`.
    UntypedQName,
    /// A regular expression flags string with a character other than `s`, `m`, `i`, `x` and
    /// `q`, `FORX0001`.
    InvalidRegexFlags,
    /// A regular expression outside the dialect, or over its size or nesting limit, `FORX0002`.
    InvalidRegex,
    /// `replace` or `tokenize` with a pattern that matches the empty string, `FORX0003`.
    RegexMatchesEmpty,
    /// A replacement string with a `$` not followed by a digit or a `\` not followed by `$` or
    /// `\`, `FORX0004`.
    InvalidReplacement,
    /// A registered function of a [`Host`](crate::Host) failed; the host keeps the cause and
    /// this carries its error code.
    Host(Option<&'static str>),
}

impl Error {
    /// The local name of the spec's error code, `None` where the spec names none.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::DivisionByZero => Some("FOAR0001"),
            Self::InvalidCast | Self::InvalidQName => Some("FOCA0002"),
            Self::UnboundPrefix => Some("FONS0004"),
            Self::InvalidValue => Some("FORG0001"),
            Self::TypeMismatch => Some("XPTY0004"),
            Self::DateTimeOverflow => Some("FODT0001"),
            Self::DurationOverflow => Some("FODT0002"),
            Self::NaNFactor => Some("FOCA0005"),
            Self::NoEffectiveBooleanValue | Self::AggregateType => Some("FORG0006"),
            Self::NoContextItem => Some("XPDY0002"),
            Self::ContextNotNode => Some("XPTY0020"),
            Self::StepNotNode => Some("XPTY0019"),
            Self::MixedPath => Some("XPTY0018"),
            Self::OperandNotNode | Self::OperandType | Self::ArgumentType => Some("XPTY0004"),
            Self::UntypedQName => Some("XPTY0117"),
            Self::NumericOverflow => Some("FOAR0002"),
            Self::InvalidTimezone => Some("FODT0003"),
            Self::TimezoneMismatch => Some("FORG0008"),
            Self::TreatMismatch => Some("XPDY0050"),
            Self::UnknownCollation => Some("FOCH0002"),
            Self::InvalidCodepoint => Some("FOCH0001"),
            Self::InvalidPicture => Some("FODF1310"),
            Self::InvalidRegexFlags => Some("FORX0001"),
            Self::InvalidRegex => Some("FORX0002"),
            Self::RegexMatchesEmpty => Some("FORX0003"),
            Self::InvalidReplacement => Some("FORX0004"),
            Self::StepBudget => Some("XPDY0130"),
            Self::DigitLimit | Self::ClockNotSupplied(_) => None,
            Self::Host(code) => *code,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Host(_) => f.write_str("a function of the host failed"),
            Self::DivisionByZero => DecimalError::DivisionByZero.fmt(f),
            Self::InvalidCast => f.write_str("NaN and infinity have no decimal value"),
            Self::UnboundPrefix => f.write_str("namespace prefix is not bound"),
            Self::InvalidValue => f.write_str("not a value of the target type"),
            Self::TypeMismatch => f.write_str("no cast between these types"),
            Self::DigitLimit => DecimalError::DigitLimit.fmt(f),
            Self::DateTimeOverflow => f.write_str("date or time outside the supported range"),
            Self::DurationOverflow => f.write_str("duration outside the supported range"),
            Self::NaNFactor => f.write_str("a duration cannot be multiplied or divided by NaN"),
            Self::OperandType => f.write_str("an operand has a type the operator does not accept"),
            Self::ArgumentType => {
                f.write_str("an argument has a type the function does not accept")
            }
            Self::UnknownCollation => f.write_str("collation URI is not supported"),
            Self::InvalidCodepoint => f.write_str("codepoint is not an XML character"),
            Self::InvalidPicture => f.write_str("the picture string is not valid"),
            Self::UntypedQName => f.write_str("an untyped value cannot be converted to xs:QName"),
            Self::InvalidRegexFlags => f.write_str("the regular expression flags are not valid"),
            Self::InvalidRegex => f.write_str(
                "the regular expression is not valid or exceeds the size or nesting limit",
            ),
            Self::RegexMatchesEmpty => {
                f.write_str("the regular expression matches the empty string")
            }
            Self::InvalidReplacement => f.write_str("the replacement string is not valid"),
            Self::InvalidQName => {
                f.write_str("not a lexical QName with a namespace for its prefix")
            }
            Self::NumericOverflow => f.write_str("numeric result outside the supported range"),
            Self::InvalidTimezone => {
                f.write_str("not a timezone of at most 14 hours in whole minutes")
            }
            Self::TimezoneMismatch => f.write_str("the date and the time have different timezones"),
            Self::NoEffectiveBooleanValue => {
                f.write_str("the sequence has no effective boolean value")
            }
            Self::AggregateType => f.write_str("the values cannot be summed, averaged or compared"),
            Self::NoContextItem => f.write_str("the context item or variable has no value"),
            Self::ContextNotNode => f.write_str("the context item of a step is not a node"),
            Self::StepNotNode => f.write_str("a path continues from a value that is not a node"),
            Self::MixedPath => f.write_str("a path gives both nodes and other values"),
            Self::OperandNotNode => {
                f.write_str("an operand of a set operator holds a value that is not a node")
            }
            Self::StepBudget => f.write_str("evaluation exceeds the step budget"),
            Self::TreatMismatch => f.write_str("the value is not of the type `treat as` names"),
            Self::ClockNotSupplied(function) => write!(
                f,
                "`{function}` needs the current date or timezone, which was not supplied"
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<DecimalError> for Error {
    fn from(error: DecimalError) -> Self {
        match error {
            DecimalError::DivisionByZero => Self::DivisionByZero,
            DecimalError::DigitLimit => Self::DigitLimit,
            DecimalError::Lexical => Self::InvalidValue,
        }
    }
}

/// Why an expression or sequence type was refused before evaluation, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaticError {
    pub(crate) kind: StaticErrorKind,
    pub(crate) span: Span,
}

/// The reason of a [`StaticError`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StaticErrorKind {
    /// Text outside the grammar, `XPST0003`; the message says what was expected.
    Syntax(String),
    /// A construct of the grammar that is not evaluated; it has no spec code.
    Unsupported(Construct),
    /// Nesting deeper than the limit, at most [`MAX_DEPTH`](crate::MAX_DEPTH); it has no spec
    /// code.
    DepthLimit,
    /// A call of a function name or arity that is not known, `XPST0017`. Boxed to keep
    /// [`StaticError`] small, since the parser returns it from every nesting level.
    UnknownFunction(Box<UnknownFunction>),
    /// A name with a prefix without a namespace binding, `XPST0081`.
    UnboundPrefix,
    /// A reference to a variable that is not in scope, `XPST0008`.
    UndeclaredVariable,
    /// The namespace axis, which is not supported, `XPST0010`.
    NamespaceAxis,
    /// A schema element, schema attribute or type name that is not declared, `XPST0008`.
    UndeclaredSchemaName,
    /// A literal without a value; the code is that of the inner error.
    Literal(Error),
    /// A type name that stands for no type a sequence type or cast takes, `XPST0051`.
    UnknownType,
    /// `cast as` or `castable as` to `xs:NOTATION`, `xs:anyAtomicType` or `xs:anySimpleType`,
    /// `XPST0080`.
    AbstractCastTarget,
    /// A `processing-instruction` test whose string target is no NCName, `XPTY0004`.
    InvalidTargetName,
}

/// The function name and arity of a call that no function answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownFunction {
    /// `None` for no namespace.
    pub namespace: Option<String>,
    pub local: String,
    pub arity: usize,
}

/// A form of XPath 3.1 that parses and is then refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Construct {
    MapConstructor,
    ArrayConstructor,
    MapTest,
    ArrayTest,
    FunctionTest,
    Lookup,
    UnaryLookup,
    Arrow,
    InlineFunction,
    NamedFunctionReference,
    DynamicCall,
    ArgumentPlaceholder,
    SimpleMap,
    StringConcatenation,
    /// A built-in type that no value is of.
    AtomicType,
}

impl StaticError {
    /// The reason.
    pub fn kind(&self) -> &StaticErrorKind {
        &self.kind
    }

    /// The part of the parsed text the error is about.
    pub fn span(&self) -> Span {
        self.span
    }

    /// The local name of the spec's error code, `None` where the spec names none.
    pub fn code(&self) -> Option<&'static str> {
        match self.kind {
            StaticErrorKind::Syntax(_) => Some("XPST0003"),
            StaticErrorKind::Unsupported(_) | StaticErrorKind::DepthLimit => None,
            StaticErrorKind::UnknownFunction(_) => Some("XPST0017"),
            StaticErrorKind::UnboundPrefix => Some("XPST0081"),
            StaticErrorKind::UndeclaredVariable | StaticErrorKind::UndeclaredSchemaName => {
                Some("XPST0008")
            }
            StaticErrorKind::NamespaceAxis => Some("XPST0010"),
            StaticErrorKind::Literal(error) => error.code(),
            StaticErrorKind::UnknownType => Some("XPST0051"),
            StaticErrorKind::AbstractCastTarget => Some("XPST0080"),
            StaticErrorKind::InvalidTargetName => Some("XPTY0004"),
        }
    }
}

impl fmt::Display for StaticError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            StaticErrorKind::Syntax(message) => f.write_str(message),
            StaticErrorKind::Unsupported(construct) => write!(f, "{construct} is not supported"),
            StaticErrorKind::DepthLimit => f.write_str("nesting exceeds the depth limit"),
            StaticErrorKind::UnknownFunction(function) => {
                let UnknownFunction {
                    namespace,
                    local,
                    arity,
                } = &**function;
                let namespace = namespace.as_deref().unwrap_or_default();
                write!(f, "unknown function Q{{{namespace}}}{local}#{arity}")
            }
            StaticErrorKind::UnboundPrefix => Error::UnboundPrefix.fmt(f),
            StaticErrorKind::UndeclaredVariable => f.write_str("variable is not declared"),
            StaticErrorKind::NamespaceAxis => f.write_str("the namespace axis is not supported"),
            StaticErrorKind::UndeclaredSchemaName => {
                f.write_str("schema name or type is not declared")
            }
            StaticErrorKind::Literal(error) => error.fmt(f),
            StaticErrorKind::UnknownType => f.write_str("not the name of an atomic type"),
            StaticErrorKind::AbstractCastTarget => f.write_str("no value can be cast to this type"),
            StaticErrorKind::InvalidTargetName => {
                f.write_str("a processing instruction target must be an NCName")
            }
        }
    }
}

impl std::error::Error for StaticError {}

impl fmt::Display for Construct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MapConstructor => "the map constructor",
            Self::ArrayConstructor => "the array constructor",
            Self::MapTest => "the map test",
            Self::ArrayTest => "the array test",
            Self::FunctionTest => "the function test",
            Self::Lookup => "the lookup operator `?`",
            Self::UnaryLookup => "the unary lookup operator `?`",
            Self::Arrow => "the arrow operator `=>`",
            Self::InlineFunction => "the inline function expression",
            Self::NamedFunctionReference => "the named function reference",
            Self::DynamicCall => "the dynamic function call",
            Self::ArgumentPlaceholder => "the argument placeholder `?`",
            Self::SimpleMap => "the simple map operator `!`",
            Self::StringConcatenation => "the string concatenation operator `||`",
            Self::AtomicType => "this atomic type",
        })
    }
}
