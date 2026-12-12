//! XML Schema 1.0: loading a schema set from its documents into an immutable component model, and
//! validating the structure of a document against it.
//!
//! The loader reads a subset of the language and refuses every other construct by name. It does
//! no I/O: each document comes from a resolver the caller supplies.
#![forbid(unsafe_code)]

mod automaton;
mod check;
mod load;
mod model;
mod read;
mod subset;
mod validate;

use std::fmt;

use notar_xml::Position;

pub use model::{
    Attribute, Builtin, ComplexType, Content, Derivation, Element, ElementId, Facets, Name,
    Namespaces, Particle, ProcessContents, SchemaSet, SimpleType, Term, TypeDefinition, TypeId,
    TypeRef, Use, ValueConstraint, Wildcard,
};
pub use subset::{Construct, supports};
pub use validate::Finding;

/// The limits of one load. Exceeding one is a [`LoadError`].
#[derive(Debug)]
#[non_exhaustive]
pub struct Limits {
    /// The limits each document is parsed under.
    pub xml: notar_xml::Options,
    /// Documents of the set. Default 1,000.
    pub max_documents: u32,
    /// Element and attribute declarations and references, type definitions, model groups,
    /// wildcards and facets, over all documents. Default 1,000,000.
    pub max_components: u32,
    /// The largest `minOccurs` and finite `maxOccurs`. Default 5,000.
    pub max_occurs: u32,
    /// The types of one derivation chain, built-in types aside. Each complex type holds what its
    /// bases give it, quadratic in the length of a chain. Default 100.
    pub max_derivation_depth: u32,
    /// The counts a content model may have to follow side by side: the product of the
    /// `minOccurs` of particles nested around one another, where an inner one has a range.
    /// Matching one child is quadratic in it. Default 64.
    pub max_counters: u32,
    /// The attributes of all complex types together, each type counting those its bases give it.
    /// Default 1,000,000.
    pub max_attribute_uses: u32,
    /// The positions of all content models together with the steps between them. A model has
    /// what its bases give it, and a run of optional particles has steps quadratic in its length.
    /// Default 2,000,000.
    pub max_model_size: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            xml: notar_xml::Options::default(),
            max_documents: 1_000,
            max_components: 1_000_000,
            max_occurs: 5_000,
            max_derivation_depth: 100,
            max_counters: 64,
            max_attribute_uses: 1_000_000,
            max_model_size: 2_000_000,
        }
    }
}

/// Why a schema set was refused, and where.
#[derive(Debug, PartialEq, Eq)]
pub struct LoadError {
    pub kind: ErrorKind,
    /// The key of the document at fault. For a location that cannot be loaded, the document that
    /// names it.
    pub document: String,
    /// `None` where the error has no single place, such as the size of a document.
    pub position: Option<Position>,
}

/// The limit of [`Limits`] an [`ErrorKind::Limit`] names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Limit {
    Documents,
    Components,
    Occurs,
    Derivation,
    Counters,
    AttributeUses,
    ModelSize,
}

/// The reason of a [`LoadError`]. Elements of the schema language are named as `xs:` names,
/// everything else as written.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The document is not well-formed, has an external DTD or exceeds a parse limit.
    Parse(notar_xml::Error),
    /// The root element is not `xs:schema`.
    Root(String),
    /// An element outside the subset, or one of the subset where it is not allowed.
    Element(String),
    /// An element without a child it needs.
    MissingElement {
        element: String,
        child: &'static str,
    },
    /// Text where none is allowed.
    Text { element: String },
    /// An attribute its element does not take where it stands.
    Attribute { element: String, attribute: String },
    /// An element without an attribute it needs.
    MissingAttribute {
        element: String,
        attribute: &'static str,
    },
    /// An attribute value that is malformed or outside the subset, such as a built-in type the
    /// loader does not read.
    Value {
        element: String,
        attribute: String,
        value: String,
    },
    /// A location that is absolute, has a URI scheme or climbs above the root.
    Location(String),
    /// A key the resolver supplies no document for.
    Missing(String),
    /// An included document without a target namespace, in a set that has one.
    Chameleon(String),
    /// A limit of [`Limits`] was exceeded.
    Limit { limit: Limit, maximum: u32 },
    /// A schema that breaks a constraint of XML Schema 1.0, named as the specification names it.
    Constraint {
        constraint: &'static str,
        detail: String,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let document = &self.document;
        // A parse error prints its own position.
        if let ErrorKind::Parse(error) = &self.kind {
            let space = if self.position.is_some() { "" } else { " " };
            return write!(f, "{document}:{space}{error}");
        }
        write!(f, "{document}:")?;
        if let Some(Position { line, column }) = self.position {
            write!(f, "{line}:{column}:")?;
        }
        write!(f, " {}", self.kind)
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(error) => error.fmt(f),
            Self::Root(element) => write!(f, "root element {element} is not xs:schema"),
            Self::Element(element) => write!(f, "element {element} is not supported here"),
            Self::MissingElement { element, child } => write!(f, "{element} needs {child}"),
            Self::Text { element } => write!(f, "text in {element}"),
            Self::Attribute { element, attribute } => {
                write!(
                    f,
                    "attribute {attribute} of {element} is not supported here"
                )
            }
            Self::MissingAttribute { element, attribute } => {
                write!(f, "{element} needs the attribute {attribute}")
            }
            Self::Value {
                element,
                attribute,
                value,
            } => write!(f, "{element}/@{attribute}=\"{value}\" is not supported"),
            Self::Location(location) => write!(f, "location {location} is not allowed"),
            Self::Missing(key) => write!(f, "no schema document for {key}"),
            Self::Chameleon(location) => write!(
                f,
                "chameleon include: {location} has no target namespace and is not supported"
            ),
            Self::Limit { limit, maximum } => {
                let counted = match limit {
                    Limit::Documents => "document",
                    Limit::Components => "component",
                    Limit::Occurs => "occurrence bound",
                    Limit::Derivation => "derivation depth",
                    Limit::Counters => "nested count",
                    Limit::AttributeUses => "attribute use",
                    Limit::ModelSize => "content model size",
                };
                write!(f, "{counted} limit of {maximum} exceeded")
            }
            Self::Constraint { constraint, detail } => write!(f, "{constraint}: {detail}"),
        }
    }
}

impl std::error::Error for LoadError {}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<SchemaSet>();
};

impl SchemaSet {
    /// Loads the schema document `entry` and every document it includes or imports.
    ///
    /// A key is a `/`-separated path relative to the root of the set. `resolver` returns the
    /// bytes of the document at a key; each `schemaLocation` is joined to the key of the document
    /// naming it first, so a document is asked for once however it is reached.
    pub fn load(
        entry: &str,
        resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
        limits: &Limits,
    ) -> Result<SchemaSet, LoadError> {
        model::build(load::load(entry, resolver, limits)?, limits)
    }
}
