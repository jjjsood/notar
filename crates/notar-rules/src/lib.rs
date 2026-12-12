//! Rule packs: loading a pack, and the reader for scenario files in KoSIT's format
//! (`scenarios.xsd` 1.1.0).
#![forbid(unsafe_code)]

mod catalogue;
mod pack;
#[cfg(feature = "loader")]
mod pack_file;
mod read;
#[cfg(feature = "loader")]
mod signature;

use std::collections::BTreeMap;
use std::fmt;

use notar_xml::{Document, NodeId, Position};
use notar_xpath::{DynamicContext, Item, effective_boolean_value};

pub use catalogue::{Language, Message, Messages, Template};
pub use pack::{Manifest, Origin, Pack, PackFile};
#[cfg(feature = "loader")]
pub use signature::TrustedKeys;

/// The namespace of the elements of a validation report.
pub const REPORT_NAMESPACE: &str = "http://www.xoev.de/de/validator/varl/1";

/// The local names of the report elements an `acceptMatch` may address: the ones a validation
/// builds. A pack whose `acceptMatch` addresses any other part of the report is refused.
pub const REPORT_ELEMENTS: [&str; 4] = ["report", "assessment", "accept", "reject"];

/// A calendar day in the proleptic Gregorian calendar. Days order by time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    /// The day written `YYYY-MM-DD`: four, two and two ASCII digits, a day the month has.
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let shaped = bytes.len() == 10
            && bytes.iter().enumerate().all(|(i, b)| {
                if matches!(i, 4 | 7) {
                    *b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            });
        if !shaped {
            return None;
        }
        let year: u16 = text[..4].parse().ok()?;
        let month: u8 = text[5..7].parse().ok()?;
        let day: u8 = text[8..].parse().ok()?;
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let length = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => 28 + u8::from(leap),
            _ => return None,
        };
        (1..=length)
            .contains(&day)
            .then_some(Self { year, month, day })
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// A rule pack compiled into the crate.
#[derive(Debug)]
pub struct Embedded {
    pub name: &'static str,
    /// (pack-relative path, content), as [`Pack::load`] takes them.
    pub files: &'static [(&'static str, &'static [u8])],
}

/// The embedded rule packs of the features `en16931`, `xrechnung` and `facturx` that are on, in
/// the order EN 16931, XRechnung, Factur-X: the KoSIT packs come first, so the identifiers they
/// share with the Factur-X pack go to them. With none on the set is empty.
pub fn embedded() -> &'static [Embedded] {
    PACKS
}

include!(concat!(env!("CARGO_MANIFEST_DIR"), "/packs/embedded.rs"));

/// A compiled scenario file.
#[derive(Debug)]
pub struct ScenarioSet {
    pub name: String,
    pub author: Option<String>,
    pub date: String,
    /// The `p` paragraphs of the description, as written.
    pub description: Vec<String>,
    /// In file order, names unique.
    pub scenarios: Vec<Scenario>,
    pub no_scenario_report: Resource,
    /// The parsed scenario file, which holds the element of each scenario.
    pub document: Document,
}

/// One `scenario` element.
#[derive(Debug)]
pub struct Scenario {
    /// The `scenario` element in [`ScenarioSet::document`].
    pub element: NodeId,
    pub name: String,
    /// The `p` paragraphs of the description, as written.
    pub description: Vec<String>,
    /// (prefix, namespace) in file order.
    pub namespaces: Vec<(String, String)>,
    /// The `match` expression, applied to the document to validate.
    pub matcher: XPath,
    /// The resources of `validateWithXmlSchema`.
    pub schemas: Vec<Resource>,
    /// One resource per `validateWithSchematron`, in file order.
    pub schematrons: Vec<Resource>,
    pub report: Option<Report>,
    /// The `acceptMatch` expression, applied to the validation report.
    pub accept: Option<XPath>,
}

/// A named file of the rule pack.
#[derive(Debug)]
pub struct Resource {
    pub name: String,
    /// As written, not resolved.
    pub location: String,
}

/// The `createReport` element.
#[derive(Debug)]
pub struct Report {
    pub resource: Resource,
    /// (rule ID, level) in file order; a level is `error`, `warning` or `information`.
    pub custom_levels: Vec<(String, String)>,
}

/// An expression compiled under the namespaces of its scenario.
#[derive(Debug)]
pub struct XPath {
    pub text: String,
    pub expression: notar_xpath::Expression,
}

/// Why a rule pack was refused.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The pack holds something that is not read: nothing of it is used.
    Defective {
        position: Option<Position>,
        message: String,
    },
    /// A scenario expression uses a construct the engine does not implement.
    Unsupported {
        position: Option<Position>,
        construct: String,
    },
    /// Loading a pack failed on `file`, a pack-relative path.
    Pack { file: String, cause: Cause },
    /// A pack file is refused because its signature does not authenticate it.
    #[cfg(feature = "loader")]
    Untrusted(Untrusted),
}

/// Why a pack file is not trusted, or why the trust policy itself is refused.
#[cfg(feature = "loader")]
#[derive(Debug)]
#[non_exhaustive]
pub enum Untrusted {
    /// No signature is given.
    Unsigned,
    /// The signature is well-formed and verifies under none of the trusted keys: the file
    /// changed after signing, or another key signed it.
    Mismatch,
    /// The signature text is not a base64 DER ECDSA signature.
    Signature { message: String },
    /// The trusted key at `index` of the list is not a PEM P-256 public key, or the list is
    /// empty.
    Key { index: usize, message: String },
}

/// What is wrong with a file of a pack.
#[derive(Debug)]
#[non_exhaustive]
pub enum Cause {
    /// The pack names the file and does not hold or list it.
    Missing,
    /// The manifest does not list the file.
    Unlisted,
    /// The content does not match the SHA-256 the manifest lists for the file.
    Checksum,
    /// The file is not read as XML.
    Xml(notar_xml::Error),
    /// The stylesheet does not compile.
    Compile(Vec<notar_xslt::CompileError>),
    /// The file uses a construct the engine does not implement, as opposed to one that is
    /// malformed or misplaced.
    Unsupported {
        position: Option<Position>,
        construct: String,
    },
    /// The content of the manifest, of the scenario file or of a schema is refused.
    Content {
        position: Option<Position>,
        message: String,
    },
}

fn at(f: &mut fmt::Formatter<'_>, position: Option<Position>, message: &str) -> fmt::Result {
    if let Some(Position { line, column }) = position {
        write!(f, "{line}:{column}: ")?;
    }
    f.write_str(message)
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Defective { position, message } => at(f, *position, message),
            Self::Unsupported {
                position,
                construct,
            } => at(f, *position, &format!("{construct} is not supported")),
            Self::Pack { file, cause } => write!(f, "{file}: {cause}"),
            #[cfg(feature = "loader")]
            Self::Untrusted(cause) => cause.fmt(f),
        }
    }
}

#[cfg(feature = "loader")]
impl fmt::Display for Untrusted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsigned => f.write_str("the pack file has no signature"),
            Self::Mismatch => f.write_str("the signature does not verify under any trusted key"),
            Self::Signature { message } => write!(f, "the signature is not read: {message}"),
            Self::Key { index, message } => {
                write!(
                    f,
                    "trusted key {index} is not a P-256 public key: {message}"
                )
            }
        }
    }
}

impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("not in the pack"),
            Self::Unlisted => f.write_str("not listed in the manifest"),
            Self::Checksum => f.write_str("the content does not match its SHA-256 in the manifest"),
            Self::Xml(error) => error.fmt(f),
            Self::Compile(errors) => {
                let lines: Vec<String> = errors.iter().map(ToString::to_string).collect();
                f.write_str(&lines.join("\n"))
            }
            Self::Unsupported {
                position,
                construct,
            } => at(f, *position, &format!("{construct} is not supported")),
            Self::Content { position, message } => at(f, *position, message),
        }
    }
}

impl std::error::Error for Error {}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<ScenarioSet>();
};

impl ScenarioSet {
    /// Scenario name to rule ID to level, for the scenarios that set a level. A later entry
    /// for the same rule wins.
    pub fn custom_levels(&self) -> BTreeMap<String, BTreeMap<String, String>> {
        self.scenarios
            .iter()
            .filter_map(|scenario| {
                let custom = &scenario.report.as_ref()?.custom_levels;
                let levels: BTreeMap<_, _> = custom.iter().cloned().collect();
                (!levels.is_empty()).then(|| (scenario.name.clone(), levels))
            })
            .collect()
    }

    /// The one scenario whose `match` has the effective boolean value true on `document`;
    /// `None` when none or several do. A `match` that fails to evaluate does not match.
    pub fn select(&self, document: &Document) -> Option<&Scenario> {
        let mut context = DynamicContext::default();
        context.context_item = Some(Item::Node(context.add_document(document)));
        let mut matching = self.scenarios.iter().filter(|scenario| {
            scenario
                .matcher
                .expression
                .evaluate(&context)
                .and_then(|value| effective_boolean_value(&value))
                .unwrap_or(false)
        });
        let first = matching.next()?;
        matching.next().is_none().then_some(first)
    }
}
