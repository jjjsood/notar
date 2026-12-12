//! Sequence types and the names of atomic types.

use crate::compile::{TYPES, XS};
use crate::path::{Test, charge};
use crate::{
    Atomic, AtomicType, Construct, EQName, Error, Item, ItemTypeKind, Occurrence, Sequence,
    SequenceType, StaticContext, StaticError, StaticErrorKind, parse_sequence_type,
};

/// A sequence type with its names resolved.
#[derive(Debug)]
pub struct SequenceMatcher {
    /// `None` for `empty-sequence()`.
    item: Option<ItemMatcher>,
    occurrence: Occurrence,
}

#[derive(Debug)]
enum ItemMatcher {
    Any,
    Node(Test),
    Atomic(NamedType),
}

/// What the name of an atomic or union type stands for.
#[derive(Clone, Copy, Debug)]
pub(crate) enum NamedType {
    /// `xs:anyAtomicType`
    AnyAtomic,
    /// `xs:numeric`
    Numeric,
    /// `xs:error`, the union without member types: no value is of it.
    Error,
    Of(AtomicType),
}

impl SequenceMatcher {
    /// Whether `items` is an instance of the type. Nothing is atomized or converted.
    pub fn matches(&self, items: &[Item]) -> bool {
        let mut steps = u64::MAX;
        self.matches_within(items, &mut steps)
            .expect("no document holds `u64::MAX` nodes")
    }

    /// `items` as an argument of this type under the function conversion rules, taking the cost
    /// from the `steps` left.
    ///
    /// # Errors
    ///
    /// [`ArgumentType`](Error::ArgumentType) where the result is no instance of the type; the
    /// error of a cast of untyped text that is no value of the type;
    /// [`StepBudget`](Error::StepBudget) when `steps` run out.
    pub fn convert<'d>(&self, items: Sequence<'d>, steps: &mut u64) -> Result<Sequence<'d>, Error> {
        let items = match &self.item {
            Some(ItemMatcher::Atomic(wanted)) => {
                charge(steps, items.len())?;
                let atomized = items.iter().map(|item| wanted.convert(item.atomize()));
                atomized
                    .map(|value| value.map(Item::Atomic))
                    .collect::<Result<_, _>>()?
            }
            _ => items,
        };
        if self.matches_within(&items, steps)? {
            Ok(items)
        } else {
            Err(Error::ArgumentType)
        }
    }

    /// As [`matches`](Self::matches), taking one of the `steps` left per further node looked at.
    pub(crate) fn matches_within(&self, items: &[Item], steps: &mut u64) -> Result<bool, Error> {
        let Some(wanted) = &self.item else {
            return Ok(items.is_empty());
        };
        let counted = match self.occurrence {
            Occurrence::One => items.len() == 1,
            Occurrence::Optional => items.len() <= 1,
            Occurrence::ZeroOrMore => true,
            Occurrence::OneOrMore => !items.is_empty(),
        };
        if !counted {
            return Ok(false);
        }
        for item in items {
            let matches = match (wanted, item) {
                (ItemMatcher::Any, _) => true,
                (ItemMatcher::Node(test), Item::Node(node)) => test.matches(*node, steps)?,
                (ItemMatcher::Atomic(wanted), Item::Atomic(value)) => wanted.holds(value),
                _ => false,
            };
            if !matches {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl NamedType {
    /// `value` converted for a parameter of this type; a value not of the type after it is left
    /// for the caller to refuse.
    fn convert(self, value: Atomic) -> Result<Atomic, Error> {
        use AtomicType as T;
        let target = match (self, &value) {
            (Self::Numeric, Atomic::UntypedAtomic(_)) => T::Double,
            (Self::Of(T::UntypedAtomic), _) => return Ok(value),
            (Self::Of(T::QName), Atomic::UntypedAtomic(_)) => return Err(Error::UntypedQName),
            (Self::Of(target), Atomic::UntypedAtomic(_)) => target,
            (Self::Of(T::Double), Atomic::Integer(_) | Atomic::Decimal(_)) => T::Double,
            (Self::Of(T::String), Atomic::AnyUri(_)) => T::String,
            _ => return Ok(value),
        };
        value.cast(target, &|_| None)
    }

    /// Whether `value` is of the type or of one derived from it.
    pub(crate) fn holds(self, value: &Atomic) -> bool {
        use AtomicType as T;
        let actual = value.atomic_type();
        match self {
            Self::AnyAtomic => true,
            Self::Error => false,
            Self::Numeric => matches!(actual, T::Integer | T::Decimal | T::Double),
            Self::Of(wanted) => {
                std::iter::successors(Some(actual), |t| t.base()).any(|t| t == wanted)
            }
        }
    }
}

impl AtomicType {
    /// The type called `local` in the XML Schema namespace: `None` where no built-in type has
    /// that name, [`Unsupported`](StaticErrorKind::Unsupported) for a built-in type that is no
    /// [`AtomicType`].
    pub fn builtin(local: &str) -> Option<Result<Self, StaticErrorKind>> {
        TYPES
            .split_whitespace()
            .any(|name| name == local)
            .then(|| match supported(local) {
                Some(NamedType::Of(atomic_type)) => Ok(atomic_type),
                _ => Err(StaticErrorKind::Unsupported(Construct::AtomicType)),
            })
    }

    /// The built-in type this one is derived from, where values of that type exist.
    fn base(self) -> Option<Self> {
        Some(match self {
            Self::Integer => Self::Decimal,
            Self::DayTimeDuration | Self::YearMonthDuration => Self::Duration,
            Self::NormalizedString => Self::String,
            Self::Token => Self::NormalizedString,
            Self::Language | Self::Name => Self::Token,
            Self::NcName => Self::Name,
            Self::Id => Self::NcName,
            _ => return None,
        })
    }
}

/// The built-in types a sequence type cannot name: the complex and simple ur-types and the lists.
const NOT_ATOMIC: [&str; 6] = [
    "anyType",
    "untyped",
    "anySimpleType",
    "NMTOKENS",
    "IDREFS",
    "ENTITIES",
];

/// The type called `local` in the XML Schema namespace, where it is one that values are of.
fn supported(local: &str) -> Option<NamedType> {
    use AtomicType as T;
    Some(NamedType::Of(match local {
        "anyAtomicType" => return Some(NamedType::AnyAtomic),
        "numeric" => return Some(NamedType::Numeric),
        "error" => return Some(NamedType::Error),
        "string" => T::String,
        "normalizedString" => T::NormalizedString,
        "token" => T::Token,
        "language" => T::Language,
        "Name" => T::Name,
        "NCName" => T::NcName,
        "ID" => T::Id,
        "boolean" => T::Boolean,
        "base64Binary" => T::Base64Binary,
        "decimal" => T::Decimal,
        "integer" => T::Integer,
        "double" => T::Double,
        "QName" => T::QName,
        "anyURI" => T::AnyUri,
        "untypedAtomic" => T::UntypedAtomic,
        "date" => T::Date,
        "dateTime" => T::DateTime,
        "time" => T::Time,
        "duration" => T::Duration,
        "dayTimeDuration" => T::DayTimeDuration,
        "yearMonthDuration" => T::YearMonthDuration,
        _ => return None,
    }))
}

/// The local names of the types `xs:T(arg)` converts to: those a value can be cast to.
pub(crate) fn constructors() -> impl Iterator<Item = &'static str> {
    TYPES
        .split_whitespace()
        .filter(|local| !matches!(supported(local), None | Some(NamedType::AnyAtomic)))
}

impl StaticContext {
    /// Compiles `text`, a sequence type as written after `as`, against this context.
    ///
    /// # Errors
    ///
    /// Those of [`parse_sequence_type`]; `XPST0081` for an unbound prefix, `XPST0051` for a name
    /// that is no atomic type, `XPST0008` for an undeclared schema declaration or type name,
    /// `XPTY0004` for a processing instruction target that is no NCName;
    /// [`Unsupported`](StaticErrorKind::Unsupported) for an atomic type no value is of.
    pub fn compile_sequence_type(&self, text: &str) -> Result<SequenceMatcher, StaticError> {
        self.sequence_matcher(&parse_sequence_type(text)?)
    }

    pub(crate) fn sequence_matcher(
        &self,
        sequence_type: &SequenceType,
    ) -> Result<SequenceMatcher, StaticError> {
        let occurrence = sequence_type.occurrence;
        let Some(mut item) = sequence_type.item.as_deref() else {
            return Ok(SequenceMatcher {
                item: None,
                occurrence,
            });
        };
        while let ItemTypeKind::Parenthesized(inner) = &item.kind {
            item = inner;
        }
        let refused = |kind| StaticError {
            kind,
            span: item.span,
        };
        let matcher = match &item.kind {
            ItemTypeKind::AnyItem => ItemMatcher::Any,
            ItemTypeKind::Kind(test) => ItemMatcher::Node(self.kind_test(test).map_err(refused)?),
            ItemTypeKind::AtomicOrUnion(name) => {
                let local = self.type_name(name).map_err(refused)?;
                ItemMatcher::Atomic(match supported(&local) {
                    Some(named) => named,
                    None if NOT_ATOMIC.contains(&local.as_str()) => {
                        return Err(refused(StaticErrorKind::UnknownType));
                    }
                    None => {
                        let construct = Construct::AtomicType;
                        return Err(refused(StaticErrorKind::Unsupported(construct)));
                    }
                })
            }
            _ => unreachable!("the parser refuses the function, map and array tests"),
        };
        Ok(SequenceMatcher {
            item: Some(matcher),
            occurrence,
        })
    }

    /// The target of `cast as` and `castable as`: `xs:numeric` or one atomic type.
    pub(crate) fn cast_target(&self, name: &EQName) -> Result<NamedType, StaticErrorKind> {
        let local = self.type_name(name)?;
        match local.as_str() {
            "NOTATION" | "anyAtomicType" | "anySimpleType" => {
                Err(StaticErrorKind::AbstractCastTarget)
            }
            "anyType" | "untyped" => Err(StaticErrorKind::UnknownType),
            local => supported(local).ok_or(StaticErrorKind::Unsupported(Construct::AtomicType)),
        }
    }

    /// The local name of the built-in type `name`; one without a prefix takes the default element
    /// namespace.
    fn type_name(&self, name: &EQName) -> Result<String, StaticErrorKind> {
        let (namespace, local) = self
            .resolve_in(name, self.default_element_namespace.as_deref())
            .ok_or(StaticErrorKind::UnboundPrefix)?;
        if namespace.as_deref() != Some(XS) || !TYPES.split_whitespace().any(|t| t == local) {
            return Err(StaticErrorKind::UnknownType);
        }
        Ok(local)
    }
}
