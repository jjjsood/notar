//! Validates the Peppol BIS Billing 3.0 test files with each release's Peppol pack, loaded as
//! bytes, and compares the reports with what phive recorded below `$NOTAR_CORPUS/expectations`.

mod common;
#[path = "common/exceptions.rs"]
mod exceptions;
#[path = "common/locations.rs"]
mod locations;
#[path = "common/mutants.rs"]
mod mutants;
#[path = "common/peppol.rs"]
mod peppol;
#[path = "common/releases.rs"]
mod releases;
#[path = "common/schema_place.rs"]
mod schema_place;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use common::{corpus_root, field, fixed_clock, manifest_entries, manifest_sha256};
use exceptions::{exceptions_for, exceptions_in};
use mutants::{mutant_recordings, mutant_set, par_map, stale};
use notar::{Options, Report, Severity, Stage, Validator, Verdict};
use notar_conformance::{
    Expectation, Finding, Outcome, PhiveVerdict, Reference, compare, read_reference,
};
use peppol::{
    CREDIT_NOTE_SCENARIO, INVOICE_SCENARIO, Input, REFERENCE_ID, is_release, peppol_inputs,
    scenario_of, vesid_version,
};
use releases::loaded_pack;
use schema_place::schema_place;

/// The report as phive records it for `release`. phive has no level above `ERROR`, records no
/// rule for a schema or well-formedness finding, places a schema finding by line and column and
/// names the validation execution set by the document's root and the release.
fn phive_side(key: &str, report: &Report, release: &str) -> Expectation {
    let findings = report.findings.iter().map(|finding| {
        let rule = match finding.rule.as_deref() {
            Some("XML-DOCTYPE" | "XML-WELL-FORMED") => "",
            rule => rule.unwrap_or(""),
        };
        let severity = match finding.severity {
            Severity::Fatal | Severity::Error => "ERROR",
            Severity::Warning => "WARN",
            Severity::Information => "INFO",
        };
        let (rule, location) = match schema_place(finding) {
            Some(place) => ("", place),
            None => (rule, finding.location.clone()),
        };
        Finding {
            rule: rule.to_owned(),
            severity: severity.to_owned(),
            location,
            message_type: None,
        }
    });
    let verdict = match report.verdict {
        Verdict::Invalid => PhiveVerdict::Invalid,
        Verdict::Valid | Verdict::ValidWithWarnings => PhiveVerdict::Valid,
    };
    let vesid = match report.scenario.as_deref() {
        None => String::new(),
        Some(scenario) => {
            let kind = match scenario {
                INVOICE_SCENARIO => "invoice",
                CREDIT_NOTE_SCENARIO => "creditnote",
                other => panic!("{key}: {other} is no scenario of a Peppol pack"),
            };
            format!("eu.peppol.bis3:{kind}:{}", vesid_version(release))
        }
    };
    Expectation {
        document: key.to_owned(),
        manifest_sha256: manifest_sha256(),
        document_sha256: None,
        findings: findings.collect(),
        outcome: Outcome::Phive { verdict, vesid },
    }
}

const COMMON_AGGREGATE_NAMESPACE: &str =
    "urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2";
const COMMON_BASIC_NAMESPACE: &str =
    "urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2";

/// The element names of `bytes` as phive writes them in a location: `cac:` and `cbc:` for the two
/// UBL component namespaces and no prefix for any other, whichever prefixes the document binds.
fn phive_names(bytes: &[u8]) -> locations::Names {
    locations::names_by(bytes, |document, node| {
        let local = document.local_name(node).unwrap_or_default();
        match document.namespace_uri(node) {
            Some(COMMON_AGGREGATE_NAMESPACE) => format!("cac:{local}"),
            Some(COMMON_BASIC_NAMESPACE) => format!("cbc:{local}"),
            _ => local.to_owned(),
        }
    })
}

fn validate(validator: &Validator, input: &Input, release: &str) -> Expectation {
    let (now, zone) = fixed_clock();
    let mut options = Options::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    options.scenario = Some(input.scenario.to_owned());
    let report = validator
        .validate(&input.bytes, &options)
        .unwrap_or_else(|e| panic!("{}: {e}", input.key));
    let mut side = phive_side(&input.key, &report, release);
    locations::respell(&mut side, &phive_names(&input.bytes));
    side
}

/// The phive recordings below `$NOTAR_CORPUS/<tree>`; `None`, after a `skipped:` line, without
/// the corpus or `expectations/phive`.
fn recordings(tree: &str) -> Option<Vec<Expectation>> {
    let corpus = corpus_root()?;
    if !corpus.join("expectations/phive").is_dir() {
        eprintln!("skipped: no recorded phive tree below {}", corpus.display());
        return None;
    }
    let root = corpus.join(tree);
    let manifest = manifest_sha256();
    Some(
        read_reference(&root, Reference::Phive, &manifest)
            .unwrap_or_else(|e| panic!("recorded tree refused: {e}")),
    )
}

fn describe(differences: &[notar_conformance::Difference]) -> String {
    let listed: Vec<String> = differences.iter().map(ToString::to_string).collect();
    listed.join("\n")
}

#[test]
fn releases_are_the_artefacts_phive_names_a_vesid_for() {
    let entries = manifest_entries();
    let releases: Vec<&str> = entries
        .iter()
        .filter(|entry| is_release(entry))
        .map(|entry| field(entry, "id"))
        .collect();
    assert_eq!(releases, ["peppol-bis3-3.0.22", "peppol-bis3-3.1.0"]);
    let named: Vec<&str> = peppol::vesids().keys().map(String::as_str).collect();
    assert_eq!(releases, named);
    let texts = common::entry(&entries, "peppol-bis3-messages-de");
    assert_eq!(field(texts, "family"), "peppol-bis3");
    assert!(!is_release(texts), "a message-text pin is not a release");
}

#[test]
fn peppol_test_files_equal_phive() {
    let Some(all) = recordings("expectations") else {
        return;
    };
    let corpus = corpus_root().expect("the corpus");
    let mut differences = Vec::new();
    let mut recorded_here = 0;
    for entry in manifest_entries().into_iter().filter(is_release) {
        let started = Instant::now();
        let release = field(&entry, "id");
        let found = peppol_inputs(&corpus, &entry);
        let validator = Validator::new(vec![loaded_pack(&corpus, release)]).expect("one pack");
        assert!(
            !validator.needs_date(),
            "{release}: a rule reads the current date, which phive records under its own clock"
        );
        let mut actual: Vec<Expectation> = found
            .inputs
            .iter()
            .map(|input| validate(&validator, input, release))
            .collect();
        let prefix = format!("{release}/");
        let mut recorded: Vec<Expectation> = all
            .iter()
            .filter(|e| e.document.starts_with(&prefix))
            .cloned()
            .collect();
        recorded_here += recorded.len();
        let bytes: BTreeMap<&str, &[u8]> = found
            .inputs
            .iter()
            .map(|input| (input.key.as_str(), input.bytes.as_slice()))
            .collect();
        for side in &mut recorded {
            if let Some(input) = bytes.get(side.document.as_str()) {
                locations::respell(side, &phive_names(input));
            }
        }
        actual.sort_by(|a, b| a.document.cmp(&b.document));
        let exceptions = exceptions_for(&recorded, &actual);
        let found_differences = compare(&recorded, &actual, &BTreeMap::new(), &exceptions)
            .unwrap_or_else(|e| panic!("{release}: {e}"));
        println!(
            "{release}: compared {} test files ({} whole, {} fragments, {} skipped), \
             {} exception entries, {:.1} s",
            actual.len(),
            found.whole,
            found.fragments,
            found.skipped,
            exceptions.len(),
            started.elapsed().as_secs_f64()
        );
        differences.extend(found_differences);
    }
    assert_eq!(
        recorded_here,
        all.len(),
        "recordings of a release the manifest does not pin"
    );
    assert!(differences.is_empty(), "{}", describe(&differences));
}

#[test]
fn mutants_equal_phive() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let release = "peppol-bis3-3.1.0";
    let Some(set) = mutant_set(&corpus, Some("mutants-phive"), &[release]) else {
        return;
    };
    let started = Instant::now();
    let recorded = mutant_recordings(&corpus, None, Reference::Phive);
    let mut problems = stale(&recorded, &set);
    let validator = Validator::new(vec![loaded_pack(&corpus, release)]).expect("one pack");
    assert!(
        !validator.needs_date(),
        "{release}: a rule reads the current date, which phive records under its own clock"
    );
    // phive reads Invoice and CreditNote documents only.
    let (judged, skipped): (Vec<_>, Vec<_>) = set
        .iter()
        .map(|(key, bytes)| (key, bytes, scenario_of(bytes)))
        .partition(|(.., scenario)| scenario.is_some());
    let inputs: Vec<Input> = judged
        .into_iter()
        .map(|(key, bytes, scenario)| Input {
            key: key.clone(),
            bytes: bytes.clone(),
            scenario: scenario.expect("a scenario"),
        })
        .collect();
    let actual = par_map(&inputs, |input| validate(&validator, input, release));
    let mut recorded = recorded;
    let names: BTreeMap<&str, &[u8]> = inputs
        .iter()
        .map(|input| (input.key.as_str(), input.bytes.as_slice()))
        .collect();
    for side in &mut recorded {
        if let Some(bytes) = names.get(side.document.as_str()) {
            locations::respell(side, &phive_names(bytes));
        }
    }
    let exceptions = exceptions_in(Some(release), &recorded, &actual);
    let differences = compare(&recorded, &actual, &BTreeMap::new(), &exceptions)
        .unwrap_or_else(|e| panic!("{release}: {e}"));
    println!(
        "phive {REFERENCE_ID} for {release}: compared {} mutants of {} recorded, {} set aside \
         (neither Invoice nor CreditNote), {} exception entries, {} \
         differences, {:.1} s",
        actual.len(),
        recorded.len(),
        skipped.len(),
        exceptions.len(),
        differences.len(),
        started.elapsed().as_secs_f64()
    );
    problems.extend(differences.iter().map(ToString::to_string));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

fn recording(key: &str, level: &str) -> Expectation {
    Expectation {
        document: key.to_owned(),
        manifest_sha256: manifest_sha256(),
        document_sha256: None,
        findings: vec![Finding {
            rule: "PEPPOL-EN16931-R001".to_owned(),
            severity: level.to_owned(),
            location: "/:Invoice[1]".to_owned(),
            message_type: None,
        }],
        outcome: Outcome::Phive {
            verdict: PhiveVerdict::Invalid,
            vesid: "eu.peppol.bis3:invoice:2026.5".to_owned(),
        },
    }
}

#[test]
fn phive_difference_is_reported() {
    let recorded = [
        recording("r/a.xml", "ERROR"),
        recording("r/b.xml", "ERROR"),
        recording("r/c.xml", "ERROR"),
    ];
    // a equals its recording, b has no result, c's severity changed and d has no recording.
    let actual = [
        recording("r/a.xml", "ERROR"),
        recording("r/c.xml", "WARN"),
        recording("r/d.xml", "ERROR"),
    ];
    let differences = compare(&recorded, &actual, &BTreeMap::new(), &[]).expect("compares");
    let named: Vec<(&str, &str)> = differences
        .iter()
        .map(|d| (d.document.as_str(), d.rule.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            ("r/b.xml", "document"),
            ("r/c.xml", "PEPPOL-EN16931-R001"),
            ("r/d.xml", "document"),
        ]
    );
}

#[test]
fn phive_side_maps_report() {
    let release = |version| format!("peppol-bis3-{version}");
    let found = |rule: Option<&str>, severity, line_column: Option<(u32, u32)>| notar::Finding {
        line: line_column.map(|(line, _)| line),
        column: line_column.map(|(_, column)| column),
        ..notar::Finding::new(
            rule.map(str::to_owned),
            severity,
            "/*:Invoice[namespace-uri()='urn:x'][1]".to_owned(),
            String::new(),
        )
    };
    let side = |scenario: Option<&str>, accepted, findings, version| {
        let stage = if scenario.is_some() {
            Stage::Rules
        } else {
            Stage::Scenario
        };
        let report = Report::new(
            stage,
            scenario.map(str::to_owned),
            accepted,
            findings,
            Vec::new(),
        );
        phive_side("k", &report, &release(version))
    };
    let mapped = |side: &Expectation| -> Vec<(String, String, String)> {
        let findings = side.findings.iter();
        findings
            .map(|f| (f.rule.clone(), f.severity.clone(), f.location.clone()))
            .collect()
    };
    let verdict_and_vesid = |side: &Expectation| match &side.outcome {
        Outcome::Phive { verdict, vesid } => (*verdict, vesid.clone()),
        other => panic!("{other:?}"),
    };

    // Each severity, and an assert ID as the rule.
    let rules = vec![
        found(Some("PEPPOL-EN16931-R001"), Severity::Fatal, None),
        found(Some("PEPPOL-EN16931-R002"), Severity::Error, None),
        found(Some("PEPPOL-EN16931-R003"), Severity::Warning, None),
        found(Some("PEPPOL-EN16931-R004"), Severity::Information, None),
    ];
    let side_of_rules = side(Some(INVOICE_SCENARIO), false, rules, "3.0.22");
    let location = "/*:Invoice[namespace-uri()='urn:x'][1]";
    let expected: Vec<(String, String, String)> = [
        ("PEPPOL-EN16931-R001", "ERROR"),
        ("PEPPOL-EN16931-R002", "ERROR"),
        ("PEPPOL-EN16931-R003", "WARN"),
        ("PEPPOL-EN16931-R004", "INFO"),
    ]
    .map(|(rule, level)| (rule.to_owned(), level.to_owned(), location.to_owned()))
    .into();
    assert_eq!(mapped(&side_of_rules), expected);

    // A schema finding has no rule of phive's and is placed by line and column; so is a
    // document that is not read.
    let schema = vec![
        found(
            Some("cvc-complex-type.2.4.a"),
            Severity::Fatal,
            Some((7, 44)),
        ),
        found(Some("XML-DOCTYPE"), Severity::Fatal, None),
        found(Some("XML-WELL-FORMED"), Severity::Fatal, None),
    ];
    let rejected = side(Some(CREDIT_NOTE_SCENARIO), false, schema, "3.1.0");
    let at = |place: &str| ("".to_owned(), "ERROR".to_owned(), place.to_owned());
    assert_eq!(mapped(&rejected), [at("7:44"), at(location), at(location)]);

    // A Schematron finding has a position too, but keeps its rule and XPath.
    let placed = vec![found(
        Some("PEPPOL-EN16931-R002"),
        Severity::Error,
        Some((106, 17)),
    )];
    let by_rule = side(Some(INVOICE_SCENARIO), false, placed, "3.0.22");
    let kept = ("PEPPOL-EN16931-R002", "ERROR", location);
    let kept = (kept.0.to_owned(), kept.1.to_owned(), kept.2.to_owned());
    assert_eq!(mapped(&by_rule), [kept]);

    // The verdict and the VESID: by root and release, empty without a scenario.
    let clean = |scenario, version| verdict_and_vesid(&side(scenario, true, Vec::new(), version));
    for (scenario, kind) in [
        (INVOICE_SCENARIO, "invoice"),
        (CREDIT_NOTE_SCENARIO, "creditnote"),
    ] {
        for (version, vesid) in [("3.0.22", "2026.5"), ("3.1.0", "2026.11")] {
            let expected = (
                PhiveVerdict::Valid,
                format!("eu.peppol.bis3:{kind}:{vesid}"),
            );
            assert_eq!(clean(Some(scenario), version), expected);
        }
    }
    assert_eq!(clean(None, "3.1.0"), (PhiveVerdict::Valid, String::new()));
    let warned = vec![found(Some("PEPPOL-EN16931-R003"), Severity::Warning, None)];
    let accepted = side(Some(INVOICE_SCENARIO), true, warned, "3.0.22");
    assert_eq!(verdict_and_vesid(&accepted).0, PhiveVerdict::Valid);
    assert_eq!(verdict_and_vesid(&rejected).0, PhiveVerdict::Invalid);
}

#[test]
fn phive_and_source_route_locations_respell_equal() {
    const CAC: &str = COMMON_AGGREGATE_NAMESPACE;
    // The document binds its own prefixes; phive writes `cac:` and an empty prefix for the root.
    let document =
        format!(r#"<d:Invoice xmlns:d="urn:x" xmlns:a="{CAC}"><a:b/><a:b/></d:Invoice>"#);
    let at = |location: &str| {
        let mut side = recording("k", "ERROR");
        side.findings[0].location = location.to_owned();
        locations::respell(&mut side, &phive_names(document.as_bytes()));
        side.findings.remove(0).location
    };
    let source = |namespace: &str, position: u32| {
        format!(
            "/*:Invoice[namespace-uri()='urn:x'][1]/*:b[namespace-uri()='{namespace}'][{position}]"
        )
    };
    let node = at("/:Invoice[1]/cac:b[2]");
    assert_eq!(node, at(&source(CAC, 2)));
    assert_ne!(node, at("/:Invoice[1]/cac:b[1]"));
    assert_ne!(node, at(&source("urn:y", 2)));
}

#[test]
fn doctype_documents_against_phive() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/doctype");
    let validator = Validator::new(Vec::new()).expect("no packs, no overlap");
    let names = ["bare.xml", "external-entity.xml", "internal-subset.xml"];
    for name in names {
        let key = format!("doctype/{name}");
        let bytes = fs::read(directory.join(name)).unwrap_or_else(|e| panic!("{key}: {e}"));
        let report = validator
            .validate(&bytes, &Options::default())
            .unwrap_or_else(|e| panic!("{key}: {e}"));
        let found: Vec<_> = report
            .findings
            .iter()
            .map(|finding| (finding.rule.as_deref(), finding.severity))
            .collect();
        assert_eq!(found, [(Some("XML-DOCTYPE"), Severity::Fatal)], "{key}");
        assert_eq!(report.verdict, Verdict::Invalid, "{key}");
        assert_eq!(report.scenario, None, "{key}");
    }

    let Some(mut recorded) = recordings("expectations/documents") else {
        return;
    };
    recorded.retain(|expectation| expectation.document.starts_with("doctype/"));
    let documents: Vec<&str> = recorded.iter().map(|e| e.document.as_str()).collect();
    assert_eq!(
        documents,
        names.map(|name| format!("doctype/{name}")),
        "phive's recordings of the DOCTYPE inputs"
    );
    for expectation in &recorded {
        let Outcome::Phive { verdict, .. } = expectation.outcome else {
            panic!("{}: not a phive recording", expectation.document);
        };
        assert_eq!(verdict, PhiveVerdict::Invalid, "{}", expectation.document);
        assert!(!expectation.findings.is_empty(), "{}", expectation.document);
        for finding in &expectation.findings {
            let place = finding.location.split_once(':');
            let numbers = place.is_some_and(|(line, column)| {
                line.parse::<u32>().is_ok() && column.parse::<u32>().is_ok()
            });
            assert!(
                finding.rule.is_empty() && numbers,
                "{}: not a schema finding: {finding:?}",
                expectation.document
            );
        }
    }
}
