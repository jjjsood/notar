//! The spellings of an element location in the results of the reference validators, brought to
//! one form.

// Each test binary uses its own part of this module.
#![allow(dead_code)]

use std::collections::BTreeMap;

use notar_conformance::Expectation;
use notar_xml::{Document, NodeId, NodeKind};

/// Element name as a document writes it to its namespace and local name; `None` for a name the
/// document binds to two namespaces.
pub type Names = BTreeMap<String, Option<(String, String)>>;

/// The element names of `bytes` as the document writes them, none when it is not read as a
/// document.
pub fn element_names(bytes: &[u8]) -> Names {
    names_by(bytes, |document, node| {
        document.name(node).unwrap_or_default().to_owned()
    })
}

/// The element names of `bytes` as `written` spells them, none when it is not read as a
/// document.
pub fn names_by(bytes: &[u8], written: impl Fn(&Document, NodeId) -> String) -> Names {
    let mut names = Names::new();
    let Ok(document) = notar_xml::parse(bytes, &Default::default()) else {
        return names;
    };
    let mut open = vec![document.root()];
    while let Some(node) = open.pop() {
        open.extend(document.children(node));
        if document.kind(node) != NodeKind::Element {
            continue;
        }
        let part = |part: Option<&str>| part.unwrap_or_default().to_owned();
        let expanded = (
            part(document.namespace_uri(node)),
            part(document.local_name(node)),
        );
        let known = names.entry(written(&document, node));
        let known = known.or_insert_with(|| Some(expanded.clone()));
        if known.as_ref() != Some(&expanded) {
            *known = None;
        }
    }
    names
}

/// A location as `/{namespace}name[position]` steps; one of any other form stays as it is.
///
/// The stylesheets write a step as `Q{namespace}name[n]`, as
/// `*:name[namespace-uri()='namespace'][n]` or as a name `names` holds for the element, written
/// with or without a leading `:`, the last without `[n]` on the document element only.
pub fn canonical(location: &str, names: &Names) -> String {
    steps(location, names).unwrap_or_else(|| location.to_owned())
}

fn steps(mut rest: &str, names: &Names) -> Option<String> {
    let name = |text: &str| text.find(['/', '[']).unwrap_or(text.len());
    let mut steps = String::new();
    while !rest.is_empty() {
        rest = rest.strip_prefix('/')?;
        let mut prefixed = false;
        let (namespace, local, tail) = if let Some(step) = rest.strip_prefix("Q{") {
            let (namespace, step) = step.split_once('}')?;
            let (local, tail) = step.split_at(name(step));
            (namespace, local, tail)
        } else if let Some(step) = rest.strip_prefix("*:") {
            let (local, tail) = step.split_at(name(step));
            let tail = tail.strip_prefix("[namespace-uri()='")?;
            let (namespace, tail) = tail.split_once("']")?;
            (namespace, local, tail)
        } else {
            prefixed = true;
            let (written, tail) = rest.split_at(name(rest));
            // A leading `:` is an empty prefix; the name after it is the key looked up in `names`.
            let written = written.strip_prefix(':').unwrap_or(written);
            let (namespace, local) = names.get(written)?.as_ref()?;
            (namespace.as_str(), local.as_str(), tail)
        };
        let (position, tail) = match tail.strip_prefix('[') {
            Some(tail) => {
                let (position, tail) = tail.split_once(']')?;
                (position.parse::<usize>().ok()?, tail)
            }
            None if prefixed && steps.is_empty() => (1, tail),
            None => return None,
        };
        steps += &format!("/{{{namespace}}}{local}[{position}]");
        rest = tail;
    }
    (!steps.is_empty()).then_some(steps)
}

/// Rewrites the locations of `side`, a result on the document `names` describes, to one spelling.
pub fn respell(side: &mut Expectation, names: &Names) {
    for finding in &mut side.findings {
        finding.location = canonical(&finding.location, names);
    }
}
