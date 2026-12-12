//! The Peppol BIS Billing 3.0 test files of a release and the scenario phive names for each.

// Each test binary uses its own part of this module.
#![allow(dead_code)]

use std::path::Path;
use std::sync::OnceLock;

use notar_xml::{NodeKind, Position};
use serde_json::{Map, Value};

use crate::common::{field, glob, manifest_bytes, pinned_members};

pub const REFERENCE_ID: &str = "phive-13.0.1";
pub const INVOICE_SCENARIO: &str = "Peppol BIS Billing 3.0 UBL Invoice";
pub const CREDIT_NOTE_SCENARIO: &str = "Peppol BIS Billing 3.0 UBL CreditNote";
const INVOICE_NAMESPACE: &str = "urn:oasis:names:specification:ubl:schema:xsd:Invoice-2";
const CREDIT_NOTE_NAMESPACE: &str = "urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2";
const TEST_SET_NAMESPACE: &str = "http://difi.no/xsd/vefa/validator/1.0";
/// The members of a release that are test files: whole documents and, below the `unit-UBL-*`
/// directories, test sets that hold fragments.
const MEMBERS: [&str; 4] = [
    "rules/examples/**/*.xml",
    "rules/national-examples/**/*.xml",
    "rules/snippets/**/*.xml",
    "rules/unit-UBL-*/**/*.xml",
];
const TEST_SETS: &str = "rules/unit-UBL-";

/// A test file and the Peppol scenario phive names for it.
pub struct Input {
    pub key: String,
    pub bytes: Vec<u8>,
    pub scenario: &'static str,
}

/// The test files of one release.
#[derive(Default)]
pub struct Inputs {
    pub inputs: Vec<Input>,
    pub whole: usize,
    pub fragments: usize,
    pub skipped: usize,
}

/// The Peppol scenario of a UBL Invoice or CreditNote, by its root element; `None` for any other
/// input.
pub fn scenario_of(bytes: &[u8]) -> Option<&'static str> {
    let document = notar_xml::parse(bytes, &Default::default()).ok()?;
    let root = document
        .children(document.root())
        .find(|&node| document.kind(node) == NodeKind::Element)?;
    match (document.namespace_uri(root)?, document.local_name(root)?) {
        (INVOICE_NAMESPACE, "Invoice") => Some(INVOICE_SCENARIO),
        (CREDIT_NOTE_NAMESPACE, "CreditNote") => Some(CREDIT_NOTE_SCENARIO),
        _ => None,
    }
}

/// The byte offset of `at` in `text`, counting lines and UTF-16 columns as notar-xml does.
fn offset(text: &str, at: Position) -> usize {
    let (mut line, mut column) = (1, 1);
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if (line, column) == (at.line, at.column) {
            return index;
        }
        match c {
            '\n' => (line, column) = (line + 1, 1),
            '\r' if chars.peek().is_some_and(|&(_, next)| next == '\n') => column += 1,
            '\r' => (line, column) = (line + 1, 1),
            c => column += u32::try_from(c.len_utf16()).expect("one or two units"),
        }
    }
    assert_eq!(
        (line, column),
        (at.line, at.column),
        "a position inside the text"
    );
    text.len()
}

/// The fragment of every `<test>` of the test set `bytes`: its first element other than
/// `<assert>`, cut verbatim from its start tag to its end tag, keyed `<key>/test-<n>`.
fn fragments(key: &str, bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let text = std::str::from_utf8(bytes).unwrap_or_else(|e| panic!("{key}: {e}"));
    let document = notar_xml::parse(bytes, &Default::default()).unwrap_or_else(|e| {
        panic!("{key}: {e:?}");
    });
    let in_set = |node, name: &str| {
        document.namespace_uri(node) == Some(TEST_SET_NAMESPACE)
            && document.local_name(node) == Some(name)
    };
    let root = document
        .children(document.root())
        .find(|&node| document.kind(node) == NodeKind::Element)
        .unwrap_or_else(|| panic!("{key}: no root element"));
    let tests = document.children(root).filter(|&node| in_set(node, "test"));
    tests
        .enumerate()
        .map(|(index, test)| {
            let key = format!("{key}/test-{}", index + 1);
            let elements = document
                .children(test)
                .filter(|&node| document.kind(node) == NodeKind::Element);
            let first = elements.into_iter().find(|&node| !in_set(node, "assert"));
            let element = first.unwrap_or_else(|| panic!("{key}: no fragment after <assert>"));
            let start = document.position(element).expect("a parsed position");
            let end = document.end_tag_end(element).expect("a parsed end tag");
            let cut = &text[offset(text, start)..offset(text, end)];
            (key, cut.as_bytes().to_vec())
        })
        .collect()
}

/// The VESID version phive names for each Peppol release, keyed by manifest entry id.
pub fn vesids() -> &'static Map<String, Value> {
    static VESIDS: OnceLock<Map<String, Value>> = OnceLock::new();
    VESIDS.get_or_init(|| {
        let manifest: Value =
            serde_json::from_slice(&manifest_bytes()).expect("the manifest is JSON");
        let references = manifest["references"].as_array().expect("references");
        let reference = references
            .iter()
            .find(|reference| reference["id"] == REFERENCE_ID)
            .unwrap_or_else(|| panic!("the manifest has no reference {REFERENCE_ID}"));
        let named = format!("{REFERENCE_ID} has no vesids map");
        reference["vesids"].as_object().expect(&named).clone()
    })
}

/// The VESID version of `release`, a manifest entry id, as the pinned phive reference names it.
pub fn vesid_version(release: &str) -> &'static str {
    let named = format!("{REFERENCE_ID} names no VESID for {release}");
    vesids().get(release).and_then(Value::as_str).expect(&named)
}

/// Whether the manifest `entry` pins a Peppol release: an artefact the phive reference names a
/// VESID for.
pub fn is_release(entry: &Value) -> bool {
    vesids().contains_key(field(entry, "id"))
}

/// The test files of the release `entry` names, in the order and form phive recorded them.
pub fn peppol_inputs(corpus: &Path, entry: &Value) -> Inputs {
    let id = field(entry, "id");
    let mut found = Inputs::default();
    for (member, bytes) in pinned_members(corpus, entry) {
        if !MEMBERS
            .iter()
            .any(|pattern| glob(pattern.as_bytes(), member.as_bytes()))
        {
            continue;
        }
        let key = format!("{id}/{member}");
        let pieces = if member.starts_with(TEST_SETS) {
            fragments(&key, &bytes)
        } else {
            vec![(key, bytes)]
        };
        for (key, bytes) in pieces {
            let Some(scenario) = scenario_of(&bytes) else {
                found.skipped += 1;
                continue;
            };
            if key.contains("/test-") {
                found.fragments += 1;
            } else {
                found.whole += 1;
            }
            found.inputs.push(Input {
                key,
                bytes,
                scenario,
            });
        }
    }
    found
}
