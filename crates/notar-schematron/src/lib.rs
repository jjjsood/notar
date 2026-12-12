//! ISO Schematron sources, loaded into a compiled [`Schema`], and the Schematron Validation
//! Report Language (SVRL) as data, read from and written to a [`notar_xml::Document`].
//!
//! The SVRL model is the language's own flat sequence: the prefix declarations, then patterns,
//! rules and assertions in document order. `None` is an absent attribute, `Some("")` an empty one.

mod load;
mod read;
mod run;
pub mod schema;
mod write;

use std::fmt;

pub use load::{LoadError, LoadErrorKind};
pub use notar_xslt::Resolver;
pub use read::read;
pub use run::{RunError, RunOptions};
pub use schema::Schema;
pub use write::write;

/// The namespace name of SVRL.
const SVRL: &str = "http://purl.oclc.org/dsdl/svrl";

/// A `schematron-output`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SchematronOutput {
    pub title: Option<String>,
    /// The `schemaVersion` attribute.
    pub schema_version: Option<String>,
    /// The `phase` attribute: the named phase the run took its patterns from.
    pub phase: Option<String>,
    /// The `ns-prefix-in-attribute-values` elements, which precede all entries.
    pub ns_prefixes: Vec<NsPrefix>,
    /// The other elements in document order.
    pub entries: Vec<Entry>,
}

/// An `ns-prefix-in-attribute-values`: a prefix the contexts, tests and locations use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NsPrefix {
    pub prefix: String,
    pub uri: String,
}

/// One element of the sequence below `schematron-output`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    ActivePattern(ActivePattern),
    FiredRule(Rule),
    SuppressedRule(Rule),
    FailedAssert(Assertion),
    SuccessfulReport(Assertion),
}

/// An `active-pattern`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ActivePattern {
    pub id: Option<String>,
    pub name: Option<String>,
    pub document: Option<String>,
    pub documents: Option<String>,
    pub role: Option<String>,
}

/// A `fired-rule` or `suppressed-rule`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rule {
    pub context: String,
    pub flag: Option<String>,
    pub role: Option<String>,
}

/// A `failed-assert` or `successful-report`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Assertion {
    pub id: Option<String>,
    pub flag: Option<String>,
    pub location: String,
    pub test: String,
    pub role: Option<String>,
    /// The `diagnostic-reference` elements, which precede the property references.
    pub diagnostic_references: Vec<DiagnosticReference>,
    /// The `property-reference` elements, which precede the text.
    pub property_references: Vec<PropertyReference>,
    /// The content of its `svrl:text`.
    pub text: String,
}

/// A `diagnostic-reference`: the diagnostic an assertion names, with its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticReference {
    pub diagnostic: String,
    /// The content of its `svrl:text`.
    pub text: String,
}

/// A `property-reference`: the property an assertion names, with its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyReference {
    pub property: String,
    pub role: Option<String>,
    pub scheme: Option<String>,
    /// The content of its `svrl:text`.
    pub text: String,
}

/// Why a tree is not SVRL this model holds. Names are as written in the tree; the element is
/// empty where the document node itself is at fault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The document element is not `schematron-output` in the SVRL namespace.
    Root { element: String },
    /// An element that is unknown, foreign, misplaced or repeated.
    UnexpectedElement { element: String },
    /// An attribute `element` does not have.
    UnexpectedAttribute { element: String, attribute: String },
    /// Text other than whitespace outside `svrl:text`, or a processing instruction.
    UnexpectedText { element: String },
    /// A required attribute, or the `svrl:text`, that `element` lacks.
    Missing { element: String, name: &'static str },
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root { element } => write!(
                f,
                "the document element `{element}` is not an SVRL `schematron-output`"
            ),
            Self::UnexpectedElement { element } => write!(f, "unexpected element `{element}`"),
            Self::UnexpectedAttribute { element, attribute } => {
                write!(f, "unexpected attribute `{attribute}` on `{element}`")
            }
            Self::UnexpectedText { element } => {
                write!(
                    f,
                    "unexpected text or processing instruction in `{element}`"
                )
            }
            Self::Missing { element, name } => write!(f, "`{element}` lacks `{name}`"),
        }
    }
}

impl std::error::Error for ReadError {}
