//! XML 1.0 parsing into an immutable tree, building one from calls, serializing it and writing
//! its canonical form.

mod c14n;
mod encoding;
mod parse;
mod serialize;
mod tree;

use std::borrow::Cow;
use std::fmt;

pub use c14n::canonicalize;
pub use parse::{is_char, is_name_char, is_name_start, parse, parse_resource};
pub use serialize::serialize;
pub use tree::{Document, NodeId, NodeKind, TreeBuilder};

/// Settings of one parse: the limits it runs under. Exceeding one yields [`Error::Limit`].
/// ```
/// let o = notar_xml::Options::default();
/// let limits = (o.max_input_bytes, o.max_depth, o.max_nodes, o.max_attributes);
/// assert_eq!(limits, (64 * 1024 * 1024, 256, 4_000_000, 1_024));
/// ```
#[derive(Debug)]
#[non_exhaustive]
pub struct Options {
    /// Size in bytes of the input and of its text decoded to UTF-8. Default 67,108,864
    /// (64 MiB). Capped at `u32::MAX - 1`, whatever the value set.
    pub max_input_bytes: u32,
    /// Nesting depth in elements, the root element being at depth 1. Default 256.
    pub max_depth: u32,
    /// Nodes of the tree, the document node not counted: elements, attributes, namespace
    /// declarations, text nodes, comments and processing instructions. Default 4,000,000.
    pub max_nodes: u32,
    /// Attributes written in one start tag, namespace declarations included. Default 1,024.
    pub max_attributes: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_input_bytes: 64 * 1024 * 1024,
            max_depth: 256,
            max_nodes: 4_000_000,
            max_attributes: 1_024,
        }
    }
}

/// A place in the input: 1-based line and column. A line ends at `\n`, `\r\n` or a lone `\r`;
/// columns count UTF-16 code units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

/// Why a parse, or a [`TreeBuilder`], returned no tree.
///
/// [`parse`] refuses every document type declaration at its `<!DOCTYPE`. No parse mode declares
/// entities: only character references and `lt`, `gt`, `amp`, `apos` and `quot` resolve.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The input is not well-formed. `position` is that of the next unread character at the point
    /// of detection. An encoding other than UTF-8, UTF-16, US-ASCII, ISO-8859-1, ISO-8859-15 or
    /// windows-1252, declared or detected, is reported here by name.
    WellFormedness { position: Position, message: String },
    /// [`parse`] met a document type declaration before the root element and read nothing past
    /// its `<!DOCTYPE`. A well-formedness failure of the input with a variant of its own;
    /// `position` is that of the `<`.
    Doctype { position: Position },
    /// The tree would have exceeded a limit: one of the parse's [`Options`], the node limit of a
    /// [`TreeBuilder`], or its bound of 4 GiB of text and values, reported as
    /// [`Limit::InputBytes`]; `maximum` is the limit in force. `position` is where the construct
    /// over the limit starts, as [`Document::position`] gives it, and `None` for
    /// [`Limit::InputBytes`] and for a tree being built.
    Limit {
        limit: Limit,
        maximum: u32,
        position: Option<Position>,
    },
}

/// The limit an [`Error::Limit`] names, each set by one field of [`Options`].
/// [`InputBytes`](Limit::InputBytes) also bounds the text of a tree a [`TreeBuilder`] builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    InputBytes,
    Depth,
    Nodes,
    Attributes,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (position, message) = match self {
            Self::WellFormedness { position, message } => {
                (Some(*position), Cow::from(message.as_str()))
            }
            Self::Doctype { position } => (
                Some(*position),
                "document type declaration refused (disallow-doctype-decl): \
                 a document with a DOCTYPE is not processed"
                    .into(),
            ),
            Self::Limit {
                limit,
                maximum,
                position,
            } => {
                let message = match limit {
                    Limit::InputBytes => format!("input exceeds the limit of {maximum} bytes"),
                    Limit::Depth => {
                        format!("element nesting exceeds the depth limit of {maximum}")
                    }
                    Limit::Nodes => format!("document exceeds the node limit of {maximum}"),
                    Limit::Attributes => {
                        format!("element exceeds the attribute limit of {maximum}")
                    }
                };
                (*position, message.into())
            }
        };
        if let Some(Position { line, column }) = position {
            write!(f, "{line}:{column}: ")?;
        }
        f.write_str(&message)
    }
}

impl std::error::Error for Error {}
