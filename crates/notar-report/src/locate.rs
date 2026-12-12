//! Resolves the location of an SVRL assertion to a node of the validated document.
//!
//! The location is untrusted text, matched step by step and never evaluated. Steps are the
//! schxslt forms (`Q{ns}local[n]`, `text()[n]`, `comment()[n]`,
//! `processing-instruction("target")[n]`, a last `@Q{ns}local`) or the ISO skeleton's element
//! forms (`*:local[namespace-uri()='ns'][n]`, `name[n]`); `n` counts siblings written alike.

use std::fmt::Write;

use notar_xml::{Document, NodeId, NodeKind};

/// The node `location` addresses, or `None` where it is not an absolute path of one of the forms
/// above, names no node, or names one ambiguously.
pub(crate) fn node(document: &Document, location: &str) -> Option<NodeId> {
    let mut at = document.root();
    let mut rest = location.strip_prefix('/')?;
    if rest.is_empty() {
        return Some(at);
    }
    let mut written = String::new();
    loop {
        if rest.starts_with('@') {
            return attribute(document, at, rest, &mut written);
        }
        let (child, tail) = child(document, at, rest, &mut written)?;
        at = child;
        if tail.is_empty() {
            return Some(at);
        }
        rest = tail.strip_prefix('/')?;
    }
}

/// The child of `parent` the step at the start of `rest` names, and the text after the step.
fn child<'a>(
    document: &Document,
    parent: NodeId,
    rest: &'a str,
    written: &mut String,
) -> Option<(NodeId, &'a str)> {
    // The length of the rendering of the matching children, the number the step asks for and
    // the text after the step.
    let mut step: Option<(usize, usize, &str)> = None;
    let (mut seen, mut found) = (0, None);
    for child in document.children(parent) {
        let Some(length) = rendered(document, child, rest, written) else {
            continue;
        };
        let wanted = match step {
            Some((same, wanted, _)) if same == length => wanted,
            Some(_) => return None,
            None => {
                let (wanted, tail) = index(&rest[length..])?;
                step = Some((length, wanted, tail));
                wanted
            }
        };
        seen += 1;
        if seen == wanted {
            found = Some(child);
        }
    }
    Some((found?, step?.2))
}

/// The number in `[n]` at the start of `text`, `n` at least 1, and the text after the bracket.
fn index(text: &str) -> Option<(usize, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    let n = text[..digits].parse().ok().filter(|&n| n > 0)?;
    Some((n, text[digits..].strip_prefix(']')?))
}

/// The length of the text written for `node` when it is the start of `rest`, up to and including
/// the `[` of the number, where the text is one that either producer writes for a child.
fn rendered(document: &Document, node: NodeId, rest: &str, written: &mut String) -> Option<usize> {
    let local = document.local_name(node).unwrap_or_default();
    let candidates = match document.kind(node) {
        NodeKind::Element => 2,
        NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction => 1,
        _ => return None,
    };
    for candidate in 0..candidates {
        written.clear();
        match (document.kind(node), document.namespace_uri(node), candidate) {
            (NodeKind::Element, namespace, 0) => {
                let _ = write!(written, "Q{{{}}}{local}[", namespace.unwrap_or_default());
            }
            (NodeKind::Element, None, _) => {
                let _ = write!(written, "{}[", document.name(node).unwrap_or_default());
            }
            (NodeKind::Element, Some(namespace), _) => {
                let _ = write!(written, "*:{local}[namespace-uri()='{namespace}'][");
            }
            (NodeKind::Text, ..) => written.push_str("text()["),
            (NodeKind::Comment, ..) => written.push_str("comment()["),
            _ => {
                let _ = write!(written, "processing-instruction(\"{local}\")[");
            }
        }
        if rest.starts_with(written.as_str()) {
            return Some(written.len());
        }
    }
    None
}

/// The attribute of `element` that `step`, written `@Q{ns}local`, names.
fn attribute(
    document: &Document,
    element: NodeId,
    step: &str,
    written: &mut String,
) -> Option<NodeId> {
    document.attributes(element).find(|&attribute| {
        written.clear();
        let namespace = document.namespace_uri(attribute).unwrap_or_default();
        let local = document.local_name(attribute).unwrap_or_default();
        let _ = write!(written, "@Q{{{namespace}}}{local}");
        written == step
    })
}
