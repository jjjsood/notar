//! Node tests and the axes. No walk recurses: a document may be nested to any depth.

use std::iter::successors;

use notar_xml::{NodeId, NodeKind};

use crate::{Axis, Error, Node};

/// Takes `count` of the `steps` left.
pub(crate) fn charge(steps: &mut u64, count: usize) -> Result<(), Error> {
    *steps = steps.checked_sub(count as u64).ok_or(Error::StepBudget)?;
    Ok(())
}

/// A node test with its names resolved.
#[derive(Debug)]
pub(crate) enum Test {
    /// `node()`
    Any,
    /// The nodes of one kind, of the namespace and local name where given. A `namespace` of
    /// `Some(None)` is no namespace.
    Of {
        kind: NodeKind,
        namespace: Option<Option<String>>,
        local: Option<String>,
    },
    /// A document node whose only element passes the test, with no text beside it.
    DocumentWith(Box<Test>),
    /// No node passes.
    Nothing,
}

impl Test {
    /// Whether `node` passes, taking one of the `steps` left per further node looked at.
    pub(crate) fn matches(&self, node: Node, steps: &mut u64) -> Result<bool, Error> {
        let (document, id) = (node.document(), node.id());
        Ok(match self {
            Self::Any => true,
            Self::Nothing => false,
            Self::Of {
                kind,
                namespace,
                local,
            } => {
                document.kind(id) == *kind
                    && namespace
                        .as_ref()
                        .is_none_or(|uri| document.namespace_uri(id) == uri.as_deref())
                    && local
                        .as_deref()
                        .is_none_or(|local| document.local_name(id) == Some(local))
            }
            Self::DocumentWith(element) => {
                if document.kind(id) != NodeKind::Document {
                    return Ok(false);
                }
                let mut elements = 0;
                for child in document.children(id) {
                    charge(steps, 1)?;
                    match document.kind(child) {
                        NodeKind::Text => return Ok(false),
                        NodeKind::Element => {
                            let child = node.at(child).expect("a child is a node");
                            if !element.matches(child, steps)? {
                                return Ok(false);
                            }
                            elements += 1;
                        }
                        _ => {}
                    }
                }
                elements == 1
            }
        })
    }
}

/// Whether `axis` runs against document order.
pub(crate) fn is_reverse(axis: Axis) -> bool {
    matches!(
        axis,
        Axis::Parent
            | Axis::Ancestor
            | Axis::AncestorOrSelf
            | Axis::PrecedingSibling
            | Axis::Preceding
    )
}

/// The nodes on `axis` from `node` that pass `test`, in axis order: nearest first on a reverse
/// axis. Every node passed on the way takes one of the `steps` left.
pub(crate) fn select<'d>(
    axis: Axis,
    test: &Test,
    node: Node<'d>,
    steps: &mut u64,
) -> Result<Vec<Node<'d>>, Error> {
    let mut walk = Walk {
        from: node,
        test,
        steps,
        found: Vec::new(),
    };
    let (document, id) = (node.document(), node.id());
    let is_attribute = document.kind(id) == NodeKind::Attribute;
    let following_siblings = move |of| {
        successors(document.next_sibling(of), move |&at| {
            document.next_sibling(at)
        })
    };
    match axis {
        Axis::Child => {
            for child in walk.children(id)? {
                walk.visit(child)?;
            }
        }
        Axis::Descendant => walk.descendants(id)?,
        Axis::DescendantOrSelf => walk.subtree(id)?,
        Axis::Attribute => {
            // The declarations the attributes are found behind.
            charge(walk.steps, document.namespace_declarations(id).count())?;
            for attribute in document.attributes(id) {
                walk.visit(attribute)?;
            }
        }
        Axis::SelfAxis => walk.visit(id)?,
        Axis::Parent => {
            if let Some(parent) = document.parent(id) {
                walk.visit(parent)?;
            }
        }
        Axis::Ancestor | Axis::AncestorOrSelf => {
            let nearest = match axis {
                Axis::Ancestor => document.parent(id),
                _ => Some(id),
            };
            for ancestor in successors(nearest, |&at| document.parent(at)) {
                walk.visit(ancestor)?;
            }
        }
        Axis::FollowingSibling => {
            for sibling in following_siblings(id) {
                walk.visit(sibling)?;
            }
        }
        // The parent of an attribute holds it, but not as a child.
        Axis::PrecedingSibling => {
            if let Some(parent) = document.parent(id).filter(|_| !is_attribute) {
                for sibling in walk.children(parent)?.take_while(|&sibling| sibling != id) {
                    walk.visit(sibling)?;
                }
            }
        }
        Axis::Following => {
            let mut at = id;
            // The content of an element follows its attributes.
            if let Some(element) = document.parent(id).filter(|_| is_attribute) {
                walk.descendants(element)?;
                at = element;
            }
            loop {
                for sibling in following_siblings(at) {
                    walk.subtree(sibling)?;
                }
                let Some(parent) = document.parent(at) else {
                    break;
                };
                charge(walk.steps, 1)?;
                at = parent;
            }
        }
        Axis::Preceding => {
            let mut at = match document.parent(id) {
                Some(element) if is_attribute => element,
                _ => id,
            };
            // Each ancestor-or-self with its parent, innermost first.
            let mut chain = Vec::new();
            while let Some(parent) = document.parent(at) {
                charge(walk.steps, 1)?;
                chain.push((parent, at));
                at = parent;
            }
            for (parent, on_chain) in chain.into_iter().rev() {
                let siblings = walk.children(parent)?;
                for sibling in siblings.take_while(|&sibling| sibling != on_chain) {
                    walk.subtree(sibling)?;
                }
            }
        }
        Axis::Namespace => unreachable!("the compiler refuses the namespace axis"),
    }
    // These two are walked in document order.
    if matches!(axis, Axis::Preceding | Axis::PrecedingSibling) {
        walk.found.reverse();
    }
    Ok(walk.found)
}

struct Walk<'a, 'd> {
    from: Node<'d>,
    test: &'a Test,
    steps: &'a mut u64,
    found: Vec<Node<'d>>,
}

impl<'d> Walk<'_, 'd> {
    /// Keeps the node `id` if it passes the test.
    fn visit(&mut self, id: NodeId) -> Result<(), Error> {
        charge(self.steps, 1)?;
        let node = self
            .from
            .at(id)
            .expect("no axis reaches a namespace declaration");
        if self.test.matches(node, self.steps)? {
            self.found.push(node);
        }
        Ok(())
    }

    /// The children of `id`. The declarations and attributes passed over to reach the first are
    /// paid for.
    fn children(&mut self, id: NodeId) -> Result<impl Iterator<Item = NodeId> + use<'d>, Error> {
        let document = self.from.document();
        let passed = document.namespace_declarations(id).count() + document.attributes(id).count();
        charge(self.steps, passed)?;
        Ok(document.children(id))
    }

    /// Visits `top` and its descendants in document order.
    fn subtree(&mut self, top: NodeId) -> Result<(), Error> {
        let document = self.from.document();
        let mut at = top;
        loop {
            self.visit(at)?;
            if let Some(child) = self.children(at)?.next() {
                at = child;
                continue;
            }
            loop {
                if at == top {
                    return Ok(());
                }
                if let Some(sibling) = document.next_sibling(at) {
                    at = sibling;
                    break;
                }
                at = document
                    .parent(at)
                    .expect("a node below `top` has a parent");
            }
        }
    }

    fn descendants(&mut self, id: NodeId) -> Result<(), Error> {
        for child in self.children(id)? {
            self.subtree(child)?;
        }
        Ok(())
    }
}
