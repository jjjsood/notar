//! The findings of `notar-xsd`: none for a schema-valid document of the corpus, and for a
//! schema-invalid one the codes and positions KoSIT recorded.

mod common;
mod schema_load;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use common::{
    Members, corpus_documents, corpus_root, element_child, entry, manifest_entries,
    manifest_sha256, pinned_members,
};
use notar_conformance::{Expectation, Reference, read_reference};
use notar_xml::Document;
use notar_xsd::SchemaSet;
use schema_load::load;

const CII: &str = "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100";

const TEST_SET: &str = "http://difi.no/xsd/vefa/validator/1.0";

/// A corpus document that is not schema-valid: its name, a code it gives and why.
const DEVIATIONS: [(&str, &str, &str); 0] = [];

fn parse(name: &str, bytes: &[u8]) -> Document {
    notar_xml::parse(bytes, &notar_xml::Options::default())
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn namespace(document: &Document) -> &str {
    let root = element_child(document, document.root());
    document.namespace_uri(root).unwrap_or_default()
}

/// The findings of `document` as sorted (code, `line:column`).
fn findings(set: &SchemaSet, document: &Document) -> Vec<(String, String)> {
    let mut findings: Vec<_> = set
        .validate(document)
        .into_iter()
        .map(|f| {
            let at = f.position.expect("a parsed document has positions");
            (f.code.to_owned(), format!("{}:{}", at.line, at.column))
        })
        .collect();
    findings.sort();
    findings
}

/// The sets of the KoSIT configuration, by the namespace of their root.
struct Sets([(&'static str, SchemaSet); 3]);

impl Sets {
    fn load(corpus: &Path) -> Self {
        let entries = manifest_entries();
        let kosit = pinned_members(corpus, entry(&entries, "xrechnung-config-2026-08-31"));
        let ubl = "resources/ubl/2.1/xsd/";
        Self([
            (
                "urn:oasis:names:specification:ubl:schema:xsd:Invoice-2",
                load(&kosit, ubl, "maindoc/UBL-Invoice-2.1.xsd"),
            ),
            (
                "urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2",
                load(&kosit, ubl, "maindoc/UBL-CreditNote-2.1.xsd"),
            ),
            (
                CII,
                load(
                    &kosit,
                    "resources/cii/16b/xsd/",
                    "CrossIndustryInvoice_100pD16B.xsd",
                ),
            ),
        ])
    }

    /// The set the root of `document` names, with its namespace.
    fn of(&self, document: &Document) -> Option<&(&'static str, SchemaSet)> {
        let namespace = namespace(document);
        self.0.iter().find(|(own, _)| *own == namespace)
    }
}

fn recorded(root: &std::path::Path) -> Vec<Expectation> {
    read_reference(root, Reference::Kosit, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded tree refused: {e}"))
}

#[test]
fn schema_findings_agree_with_the_recordings() {
    let Some(corpus) = corpus_root() else { return };
    let invalid = corpus.join("expectations/documents");
    if !invalid.join("kosit/schema-invalid").is_dir() {
        eprintln!("skipped: no recorded trees below {}", invalid.display());
        return;
    }
    let sets = Sets::load(&corpus);

    let inputs = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let (mut broken, mut found, mut with_findings) = (0, 0, 0);
    for expectation in recorded(&invalid) {
        let name = &expectation.document;
        if !name.starts_with("schema-invalid/") {
            continue;
        }
        let bytes = fs::read(inputs.join(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut expected: Vec<(String, String)> = expectation
            .findings
            .iter()
            .map(|f| (f.rule.clone(), f.location.clone()))
            .collect();
        expected.sort();
        let document = parse(name, &bytes);
        let (_, set) = sets
            .of(&document)
            .unwrap_or_else(|| panic!("{name}: no set for its root"));
        assert_eq!(findings(set, &document), expected, "{name}");
        broken += 1;
        found += expected.len();
        with_findings += usize::from(!expected.is_empty());
    }
    assert_eq!((broken, with_findings, found), (20, 20, 38));
    println!("{broken} schema-invalid documents agree, {found} findings");
}

/// The samples of the ZUGFeRD archive, each with the profile its directory numbers.
fn samples(archive: &Members) -> impl Iterator<Item = (usize, &String, &Vec<u8>)> {
    archive.iter().filter_map(|(name, bytes)| {
        let (number, _) = name.strip_prefix("Examples/")?.split_once(". ")?;
        let number = number.parse().ok()?;
        name.ends_with(".xml").then_some((number, name, bytes))
    })
}

#[test]
fn schema_corpus_valid() {
    let Some(corpus) = corpus_root() else { return };
    let expectations = corpus.join("expectations");
    if !expectations.join("kosit").is_dir() {
        eprintln!(
            "skipped: no recorded trees below {}",
            expectations.display()
        );
        return;
    }
    let sets = Sets::load(&corpus);
    let mut counts = BTreeMap::new();
    let mut deviating = Vec::new();
    let mut failures = Vec::new();
    let mut check = |set: &SchemaSet, name: &str, document: &Document| {
        for (code, at) in findings(set, document) {
            let listed = DEVIATIONS
                .iter()
                .position(|&(own, listed, _)| own == name && listed == code);
            match listed {
                Some(deviation) => deviating.push(deviation),
                None => failures.push(format!("{name}:{at}: {code}")),
            }
        }
    };

    let documents = corpus_documents(&corpus);
    let suites = [
        "xrechnung-testsuite-2026-08-31/",
        "cen-testfiles-1.3.16/",
        "cen-testfiles-1.3.17/",
    ];
    for expectation in recorded(&expectations) {
        let name = &expectation.document;
        if !suites.iter().any(|suite| name.starts_with(suite)) {
            continue;
        }
        let bytes = documents
            .get(name)
            .unwrap_or_else(|| panic!("{name}: not in the corpus"));
        let document = parse(name, bytes);
        let suite = name.split('/').next().unwrap_or_default().to_owned();
        let kind = match sets.of(&document) {
            Some((namespace, set)) => {
                check(set, name, &document);
                *namespace
            }
            // The CEN unit tests wrap their invoices in a test set no schema describes.
            None if namespace(&document) == TEST_SET => TEST_SET,
            None => panic!("{name}: no set for {}", namespace(&document)),
        };
        *counts.entry((suite, kind.to_owned())).or_insert(0) += 1;
    }

    let entries = manifest_entries();
    let archive = pinned_members(&corpus, entry(&entries, "facturx-zugferd-2.5.2"));
    let profiles: Vec<_> = ["MINIMUM", "BASICWL", "BASIC", "EN16931", "EXTENDED"]
        .iter()
        .enumerate()
        .map(|(number, profile)| {
            let name = format!("Factur-X_1.09.2_{profile}");
            let root = format!("Schema/{number}_{name}/");
            (*profile, load(&archive, &root, &format!("{name}.xsd")))
        })
        .collect();
    let mut skipped = 0;
    for (number, name, bytes) in samples(&archive) {
        let document = parse(name, bytes);
        if namespace(&document) != CII {
            skipped += 1;
            continue;
        }
        // The XRECHNUNG reference profile has no schema set of its own and takes EN16931's.
        let number = if number == 5 { 3 } else { number };
        let (profile, set) = profiles
            .get(number)
            .unwrap_or_else(|| panic!("{name}: no profile {number}"));
        check(set, name, &document);
        let suite = "facturx-zugferd-2.5.2".to_owned();
        *counts.entry((suite, (*profile).to_owned())).or_insert(0) += 1;
    }

    for ((suite, set), count) in &counts {
        println!("{suite} against {set}: {count} documents");
    }
    println!("{skipped} samples that are no invoice skipped");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    for (number, (name, code, _)) in DEVIATIONS.iter().enumerate() {
        assert!(deviating.contains(&number), "{name} no longer gives {code}");
    }
    let of = |suite: &str| -> usize {
        let counted = counts.iter().filter(|((own, _), _)| own == suite);
        counted.map(|(_, count)| count).sum()
    };
    assert_eq!(
        [
            of("xrechnung-testsuite-2026-08-31"),
            of("cen-testfiles-1.3.16"),
            of("cen-testfiles-1.3.17"),
            of("facturx-zugferd-2.5.2") + skipped,
        ],
        [86, 308, 308, 61]
    );
}
