//! The XPath data model: items, sequences and node references.

use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};

use notar_xml::{Document, NodeId, NodeKind};

use crate::operators::code_points;
use crate::{Atomic, AtomicType, Error};

/// A node of a document registered in a [`DynamicContext`](crate::DynamicContext).
///
/// Equality is node identity. Nodes order by the registration of their documents and then in
/// document order. Mixing nodes of two contexts is a caller error: their order and identity are
/// then meaningless.
#[derive(Clone, Copy)]
pub struct Node<'d> {
    document: &'d Document,
    /// The position of the document in its context.
    index: usize,
    id: NodeId,
}

impl<'d> Node<'d> {
    pub(crate) fn root(document: &'d Document, index: usize) -> Self {
        Self {
            document,
            index,
            id: document.root(),
        }
    }

    /// The document holding the node.
    pub fn document(&self) -> &'d Document {
        self.document
    }

    /// The node within its document.
    pub fn id(&self) -> NodeId {
        self.id
    }

    /// The node `id` of the same document, `None` for a namespace declaration, which is no node
    /// of the data model.
    pub fn at(&self, id: NodeId) -> Option<Node<'d>> {
        (self.document.kind(id) != NodeKind::NamespaceDeclaration).then_some(Node { id, ..*self })
    }

    fn key(&self) -> (usize, NodeId) {
        (self.index, self.id)
    }
}

impl PartialEq for Node<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Node<'_> {}

impl PartialOrd for Node<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Node<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.key().cmp(&other.key())
    }
}

impl Hash for Node<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key().hash(state);
    }
}

/// Without the document.
impl fmt::Debug for Node<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Node")
            .field("document", &self.index)
            .field("id", &self.id)
            .finish()
    }
}

/// One item of a sequence.
#[derive(Clone, Debug, PartialEq)]
pub enum Item<'d> {
    Atomic(Atomic),
    Node(Node<'d>),
}

/// A flat list of items.
pub type Sequence<'d> = Vec<Item<'d>>;

impl Item<'_> {
    /// The typed value: a comment or processing instruction gives an `xs:string`, any other node
    /// an `xs:untypedAtomic` of its string value.
    pub fn atomize(&self) -> Atomic {
        match self {
            Self::Atomic(value) => value.clone(),
            Self::Node(node) => {
                let text = node.document.string_value(node.id).as_ref().into();
                match node.document.kind(node.id) {
                    NodeKind::Comment | NodeKind::ProcessingInstruction => Atomic::String(text),
                    _ => Atomic::UntypedAtomic(text),
                }
            }
        }
    }
}

/// The effective boolean value of `sequence`.
///
/// # Errors
///
/// [`NoEffectiveBooleanValue`](Error::NoEffectiveBooleanValue) for several items of which the
/// first is atomic, and for one atomic value that is no boolean, number, string or URI.
pub fn effective_boolean_value(sequence: &[Item]) -> Result<bool, Error> {
    match sequence {
        [] => Ok(false),
        [Item::Node(_), ..] => Ok(true),
        [Item::Atomic(value)] => match value {
            // The cast of a number is false exactly for zero and NaN.
            Atomic::Boolean(_) | Atomic::Decimal(_) | Atomic::Integer(_) | Atomic::Double(_) => {
                Ok(value.cast(AtomicType::Boolean, &|_| None)? == Atomic::Boolean(true))
            }
            _ => code_points(value)
                .map(|text| !text.is_empty())
                .ok_or(Error::NoEffectiveBooleanValue),
        },
        _ => Err(Error::NoEffectiveBooleanValue),
    }
}
