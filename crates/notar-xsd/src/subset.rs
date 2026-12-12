//! The elements, attributes and values the loader reads. Anything else is refused.

use crate::Limits;
use crate::model::{Builtin, ProcessContents, Use};

pub(crate) const XSD: &str = "http://www.w3.org/2001/XMLSchema";
pub(crate) const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// Each element and the attributes it takes in at least one place.
const ELEMENTS: &[(&str, &[&str])] = &[
    ("annotation", &[]),
    (
        "any",
        &["maxOccurs", "minOccurs", "namespace", "processContents"],
    ),
    ("anyAttribute", &["namespace"]),
    ("attribute", &["default", "fixed", "name", "type", "use"]),
    ("choice", &["maxOccurs", "minOccurs"]),
    ("complexContent", &[]),
    ("complexType", &["abstract", "mixed", "name"]),
    ("documentation", &["source"]),
    (
        "element",
        &["maxOccurs", "minOccurs", "name", "ref", "type"],
    ),
    ("enumeration", &["value"]),
    ("extension", &["base"]),
    ("import", &["namespace", "schemaLocation"]),
    ("include", &["schemaLocation"]),
    ("maxLength", &["value"]),
    ("minLength", &["value"]),
    ("restriction", &["base"]),
    (
        "schema",
        &[
            "attributeFormDefault",
            "elementFormDefault",
            "targetNamespace",
            "version",
        ],
    ),
    ("sequence", &["maxOccurs", "minOccurs"]),
    ("simpleContent", &[]),
    ("simpleType", &["name"]),
];

pub(crate) const BUILTINS: &[(&str, Builtin)] = &[
    ("anyType", Builtin::AnyType),
    ("anySimpleType", Builtin::AnySimpleType),
    ("string", Builtin::String),
    ("normalizedString", Builtin::NormalizedString),
    ("token", Builtin::Token),
    ("language", Builtin::Language),
    ("ID", Builtin::Id),
    ("boolean", Builtin::Boolean),
    ("decimal", Builtin::Decimal),
    ("integer", Builtin::Integer),
    ("date", Builtin::Date),
    ("dateTime", Builtin::DateTime),
    ("time", Builtin::Time),
    ("anyURI", Builtin::AnyUri),
    ("base64Binary", Builtin::Base64Binary),
];

/// The built-ins of XML Schema 1.0 outside [`BUILTINS`], each with its nearest ancestor there.
pub(crate) const UNREAD_BUILTINS: &[(&str, Builtin)] = &[
    ("duration", Builtin::AnySimpleType),
    ("float", Builtin::AnySimpleType),
    ("double", Builtin::AnySimpleType),
    ("gYearMonth", Builtin::AnySimpleType),
    ("gYear", Builtin::AnySimpleType),
    ("gMonthDay", Builtin::AnySimpleType),
    ("gDay", Builtin::AnySimpleType),
    ("gMonth", Builtin::AnySimpleType),
    ("hexBinary", Builtin::AnySimpleType),
    ("QName", Builtin::AnySimpleType),
    ("NOTATION", Builtin::AnySimpleType),
    ("NMTOKENS", Builtin::AnySimpleType),
    ("IDREFS", Builtin::AnySimpleType),
    ("ENTITIES", Builtin::AnySimpleType),
    ("NMTOKEN", Builtin::Token),
    ("Name", Builtin::Token),
    ("NCName", Builtin::Token),
    ("IDREF", Builtin::Token),
    ("ENTITY", Builtin::Token),
    ("nonPositiveInteger", Builtin::Integer),
    ("negativeInteger", Builtin::Integer),
    ("long", Builtin::Integer),
    ("int", Builtin::Integer),
    ("short", Builtin::Integer),
    ("byte", Builtin::Integer),
    ("nonNegativeInteger", Builtin::Integer),
    ("unsignedLong", Builtin::Integer),
    ("unsignedInt", Builtin::Integer),
    ("unsignedShort", Builtin::Integer),
    ("unsignedByte", Builtin::Integer),
    ("positiveInteger", Builtin::Integer),
];

pub(crate) const BOOLEANS: &[(&str, bool)] =
    &[("true", true), ("false", false), ("1", true), ("0", false)];

/// `elementFormDefault` and `attributeFormDefault`: whether local names are qualified.
pub(crate) const FORMS: &[(&str, bool)] = &[("qualified", true), ("unqualified", false)];

pub(crate) const USES: &[(&str, Use)] = &[
    ("optional", Use::Optional),
    ("required", Use::Required),
    ("prohibited", Use::Prohibited),
];

pub(crate) const PROCESS_CONTENTS: &[(&str, ProcessContents)] = &[
    ("strict", ProcessContents::Strict),
    ("lax", ProcessContents::Lax),
    ("skip", ProcessContents::Skip),
];

/// A wildcard's `namespace`: whether it excludes the target namespace.
pub(crate) const WILDCARD_NAMESPACES: &[(&str, bool)] = &[("##any", false), ("##other", true)];

/// The attributes the element `local` takes in some place, `None` for an element outside the
/// subset.
pub(crate) fn attributes_of(local: &str) -> Option<&'static [&'static str]> {
    ELEMENTS
        .iter()
        .find(|(element, _)| *element == local)
        .map(|&(_, attributes)| attributes)
}

/// Why a value is no occurrence bound.
pub(crate) enum BadBound {
    Lexical,
    TooLarge,
}

/// The bound that `value` writes for `minOccurs` or `maxOccurs`, `None` for `unbounded`.
pub(crate) fn occurrence_bound(
    attribute: &str,
    value: &str,
    maximum: u32,
) -> Result<Option<u32>, BadBound> {
    if attribute == "maxOccurs" && value == "unbounded" {
        return Ok(None);
    }
    let digits = value.strip_prefix('+').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(BadBound::Lexical);
    }
    match digits.parse() {
        Ok(bound) if bound <= maximum => Ok(Some(bound)),
        _ => Err(BadBound::TooLarge),
    }
}

/// A construct of the schema language, apart from the place it stands in. Elements and types are
/// named as `xs:` names, attributes as written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Construct<'a> {
    Element(&'a str),
    Attribute {
        element: &'a str,
        attribute: &'a str,
    },
    /// The value an element has for an attribute, written or by default.
    Value {
        element: &'a str,
        attribute: &'a str,
        value: &'a str,
    },
    /// An `xs:extension` or `xs:restriction` directly inside `parent`; no other pair is
    /// supported.
    Child {
        parent: &'a str,
        child: &'a str,
    },
    /// A built-in type.
    Builtin(&'a str),
}

/// Whether [`SchemaSet::load`](crate::SchemaSet::load) accepts `construct` in at least one place,
/// under the default [`Limits`].
pub fn supports(construct: &Construct<'_>) -> bool {
    match *construct {
        Construct::Element(element) => taken_by(element).is_some(),
        Construct::Attribute { element, attribute } => takes(element, attribute),
        // An attribute wildcard may not write the attribute and is read as strict without it.
        Construct::Value {
            element: "xs:anyAttribute",
            attribute: "processContents",
            value: "strict",
        } => true,
        Construct::Value {
            element,
            attribute,
            value,
        } => takes(element, attribute) && accepts(element, attribute, value),
        Construct::Child { parent, child } => matches!(
            (parent, child),
            (
                "xs:complexContent" | "xs:simpleContent",
                "xs:extension" | "xs:restriction"
            ) | ("xs:simpleType", "xs:restriction")
        ),
        Construct::Builtin(name) => name
            .strip_prefix("xs:")
            .is_some_and(|local| listed(BUILTINS, local)),
    }
}

/// [`attributes_of`] for an `xs:` name.
fn taken_by(element: &str) -> Option<&'static [&'static str]> {
    attributes_of(element.strip_prefix("xs:")?)
}

fn takes(element: &str, attribute: &str) -> bool {
    taken_by(element).is_some_and(|taken| {
        // Attributes in a namespace other than that of the schema language are allowed anywhere.
        if attribute.contains([':', '{']) {
            !attribute.starts_with("xs:")
        } else {
            taken.contains(&attribute)
        }
    })
}

/// Whether the attribute of the element may have `value`; any value where no table limits it.
fn accepts(element: &str, attribute: &str, value: &str) -> bool {
    match attribute {
        "abstract" | "mixed" => listed(BOOLEANS, value),
        "attributeFormDefault" | "elementFormDefault" => listed(FORMS, value),
        "maxOccurs" | "minOccurs" => {
            occurrence_bound(attribute, value, Limits::default().max_occurs).is_ok()
        }
        "namespace" if matches!(element, "xs:any" | "xs:anyAttribute") => {
            listed(WILDCARD_NAMESPACES, value)
        }
        "processContents" => listed(PROCESS_CONTENTS, value),
        "use" => listed(USES, value),
        _ => true,
    }
}

pub(crate) fn listed<T>(table: &[(&str, T)], value: &str) -> bool {
    table.iter().any(|(written, _)| *written == value)
}
