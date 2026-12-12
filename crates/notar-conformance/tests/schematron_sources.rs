//! Every pinned Schematron source, loaded from the source tree.

mod common;
#[path = "common/sources.rs"]
mod sources;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::{corpus_root, entry, glob, manifest_entries, pinned_members, read_xml, selection};
use notar_schematron::Schema;
use sources::{INVENTORY, load_schema};

/// The sources that declare `xsl:function`, and how many.
const WITH_FUNCTIONS: [(&str, usize); 5] = [
    ("peppol-bis3-3.0.22/rules/sch/PEPPOL-EN16931-CII.sch", 12),
    ("peppol-bis3-3.0.22/rules/sch/PEPPOL-EN16931-UBL.sch", 13),
    ("peppol-bis3-3.1.0/rules/sch/PEPPOL-EN16931-CII.sch", 14),
    ("peppol-bis3-3.1.0/rules/sch/PEPPOL-EN16931-UBL.sch", 15),
    (
        "peppol-bis3-3.1.0/rules/sch/PeppolBIS-Envelope-Rules.sch",
        2,
    ),
];

/// Phases, patterns, rules and assertions, one line each, whitespace normalized.
fn structure(schema: &Schema) -> Vec<String> {
    let normalized = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut lines = Vec::new();
    for phase in &schema.phases {
        lines.push(format!("phase {} {:?}", phase.id, phase.active));
    }
    for pattern in &schema.patterns {
        lines.push(format!("pattern {:?}", pattern.id));
        for rule in &pattern.rules {
            lines.push(format!("rule {}", normalized(&rule.context_text)));
            for assertion in &rule.assertions {
                lines.push(format!(
                    "report={} {:?} {:?} {}",
                    assertion.report,
                    assertion.id,
                    assertion.flag,
                    normalized(&assertion.test_text)
                ));
            }
        }
    }
    lines
}

/// The pinned source `key`, an artefact id and a member of it, loaded through the source route.
fn pinned_source(corpus: &std::path::Path, key: &str) -> Schema {
    let (id, member) = key.split_once('/').expect("an id and a member");
    let entries = manifest_entries();
    let members = Arc::new(pinned_members(corpus, entry(&entries, id)));
    load_schema(&members, member).unwrap_or_else(|errors| {
        let shown: Vec<String> = errors.iter().take(5).map(ToString::to_string).collect();
        panic!("{key}: {} errors: {shown:#?}", errors.len())
    })
}

#[test]
fn schematron_sources_load() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let entries = manifest_entries();
    let (mut loaded, mut compared) = (0, 0);
    let mut failures = Vec::new();
    for (id, globs) in &selection() {
        let globs: Vec<&String> = globs.iter().filter(|g| g.ends_with(".sch")).collect();
        if globs.is_empty() {
            continue;
        }
        let members = Arc::new(pinned_members(&corpus, entry(&entries, id)));
        let mut schemas = BTreeMap::new();
        for name in members.keys() {
            if !globs.iter().any(|g| glob(g.as_bytes(), name.as_bytes())) {
                continue;
            }
            let document = read_xml(&members, name);
            let root = common::element_child(&document, document.root());
            if document.local_name(root) != Some("schema") {
                continue;
            }
            match load_schema(&members, name) {
                Ok(schema) => {
                    loaded += 1;
                    schemas.insert(name.clone(), structure(&schema));
                }
                Err(errors) => {
                    let shown: Vec<String> =
                        errors.iter().take(5).map(ToString::to_string).collect();
                    failures.push(format!("{id}/{name}: {} errors: {shown:#?}", errors.len()));
                }
            }
        }
        for (name, built) in &schemas {
            let Some(stem) = name.strip_suffix("-validation.sch") else {
                continue;
            };
            let Some((directory, file)) = stem.rsplit_once('/') else {
                continue;
            };
            let preprocessed =
                format!("{directory}/preprocessed/{file}-validation-preprocessed.sch");
            let Some(expected) = schemas.get(&preprocessed) else {
                continue;
            };
            compared += 1;
            assert!(built.len() > 100, "{id}: {} lines", built.len());
            let differing = built.iter().zip(expected).position(|(a, b)| a != b);
            if built != expected {
                let at = differing.unwrap_or(built.len().min(expected.len()));
                failures.push(format!(
                    "{id}: {} and {} lines, first difference {at}: {:?} / {:?}",
                    built.len(),
                    expected.len(),
                    built.get(at),
                    expected.get(at)
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert_eq!((loaded, compared), (23, 4));
}

#[test]
fn pinned_sources_compile_embedded_functions() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    for (key, count) in WITH_FUNCTIONS {
        let schema = pinned_source(&corpus, key);
        assert_eq!(schema.functions.functions.len(), count, "{key}");
    }
}

/// The pinned `.sch` artefacts the inventory's `matches`, `replace` and `tokenize` rows name, with
/// the calls it counts in each.
fn regex_rows() -> BTreeMap<&'static str, usize> {
    let mut rows = BTreeMap::new();
    for line in INVENTORY.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let ["xpath-function", construct, artefact, count] = fields[..] else {
            continue;
        };
        let function = construct.split_once('/').map(|(name, _)| name);
        if artefact.ends_with(".sch")
            && matches!(function, Some("matches" | "replace" | "tokenize"))
        {
            *rows.entry(artefact).or_default() += count.parse::<usize>().expect("a count");
        }
    }
    rows
}

#[test]
fn pinned_sources_fold_regex() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let rows = regex_rows();
    let (mut calls, mut folded) = (0, 0);
    let mut failures = Vec::new();
    for (key, expected) in &rows {
        let counted = pinned_source(&corpus, key).regex_calls();
        if counted != (*expected, *expected) {
            failures.push(format!(
                "{key}: {counted:?}, the inventory counts {expected}"
            ));
        }
        calls += counted.0;
        folded += counted.1;
    }
    assert!(failures.is_empty(), "{failures:#?}");
    assert_eq!((calls, folded), (155, 155));
}
