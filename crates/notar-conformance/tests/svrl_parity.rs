//! Compares the SVRL of every pinned stylesheet with Saxon-HE's recordings below `$NOTAR_CORPUS`.

mod common;
#[path = "common/compiled.rs"]
mod compiled;
#[path = "common/exceptions.rs"]
mod exceptions;
#[path = "common/mutants.rs"]
mod mutants;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use common::{
    Members, corpus_documents, corpus_root, directory_of, entry, manifest_entries, manifest_sha256,
    pinned_members, pinned_stylesheet, pinned_stylesheets,
};
use compiled::{compiled, input, options, resolver};
use exceptions::exceptions_for;
use mutants::{mutant_recordings, mutant_set, par_map, stale};
use notar_conformance::{
    Expectation, Finding, Outcome, Reference, SaxonResult, canonical_svrl, compare, read_reference,
};
use notar_schematron::Entry;
use notar_xml::{Document, Options};
use notar_xpath::Atomic;
use notar_xslt::{Name, Resolver, RunOptions, Stylesheet};

/// The recorded Saxon expectations; prints a `skipped:` line when there are none.
fn recordings(corpus: &Path) -> Option<Vec<Expectation>> {
    let root = corpus.join("expectations");
    if !root.join("saxon").is_dir() {
        eprintln!("skipped: no recorded saxon tree below {}", root.display());
        return None;
    }
    let read = read_reference(&root, Reference::Saxon, &manifest_sha256());
    Some(read.unwrap_or_else(|e| panic!("recorded tree refused: {e}")))
}

fn stylesheet_of(recording: &Expectation) -> &str {
    match &recording.outcome {
        Outcome::Saxon { stylesheet, .. } => stylesheet,
        Outcome::Kosit { .. } | Outcome::Mustang { .. } | Outcome::Phive { .. } => {
            unreachable!("a saxon tree holds Saxon recordings only")
        }
    }
}

/// What the recordings, as (stylesheet key, document key), leave out or name beyond the pinned
/// `stylesheets` and `documents`.
fn uncovered(
    stylesheets: &BTreeSet<&str>,
    documents: &BTreeSet<&str>,
    recorded: &[(&str, &str)],
) -> BTreeSet<String> {
    let used: BTreeSet<&str> = recorded.iter().map(|&(stylesheet, _)| stylesheet).collect();
    let mut found: BTreeSet<String> = stylesheets
        .difference(&used)
        .map(|key| format!("no recording of the stylesheet {key}"))
        .collect();
    for (stylesheet, document) in recorded {
        if !stylesheets.contains(stylesheet) {
            found.insert(format!(
                "a recording names the missing stylesheet {stylesheet}"
            ));
        }
        if !documents.contains(document) {
            found.insert(format!("a recording names the missing document {document}"));
        }
    }
    found
}

/// The canonical SVRL and the findings of a result tree, mapped as the recorder maps them.
fn read_result(result: &Document) -> Result<(String, Vec<Finding>), String> {
    let svrl = canonical_svrl(result).map_err(|e| e.to_string())?;
    let model = notar_schematron::read(result).map_err(|e| e.to_string())?;
    let mut findings: Vec<Finding> = model
        .entries
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::FailedAssert(a) | Entry::SuccessfulReport(a) => Some(Finding {
                rule: a.id.unwrap_or_default(),
                severity: a.flag.unwrap_or_default(),
                location: a.location,
                message_type: None,
            }),
            _ => None,
        })
        .collect();
    findings.sort();
    Ok((svrl, findings))
}

/// The code, when the error has one, and the text of a run error.
type RunError = (Option<&'static str>, String);
type Answer = Result<(String, Vec<Finding>), RunError>;

/// Runs `stylesheet` over `input` and reads the result tree as the recorder reads Saxon's: the
/// canonical SVRL and the sorted findings, with the number of ties the run broke, or the code
/// and text of the run error.
fn run_and_read(
    stylesheet: &Stylesheet,
    input: &Document,
    options: &RunOptions,
) -> Result<(String, Vec<Finding>, u64), RunError> {
    let (result, ties) = stylesheet
        .run_counting_ties(input, options)
        .map_err(|e| (e.code(), e.to_string()))?;
    let (svrl, findings) = read_result(&result).map_err(|e| (None, e))?;
    Ok((svrl, findings, ties))
}

/// An answer as a recording holds it; a run error is a refusal with its code, printed under `key`.
fn saxon_result(key: &str, answer: Answer) -> (SaxonResult, Vec<Finding>) {
    match answer {
        Ok((svrl, findings)) => (SaxonResult::Svrl(svrl), findings),
        Err((code, message)) => {
            eprintln!("{key}: {message}");
            let code = code.unwrap_or("run error").to_owned();
            (SaxonResult::Refusal(code), Vec::new())
        }
    }
}

/// The exception entries that apply to the two sides and the differences they leave, listed.
fn differences(recorded: &[Expectation], actual: &[Expectation]) -> (usize, Vec<String>) {
    let exceptions = exceptions_for(recorded, actual);
    let found =
        compare(recorded, actual, &BTreeMap::new(), &exceptions).unwrap_or_else(|e| panic!("{e}"));
    (
        exceptions.len(),
        found.iter().map(ToString::to_string).collect(),
    )
}

/// Every recording's findings equal the actual ones: the sorted findings, beyond the SVRL text.
fn assert_findings_equal(recorded: &[Expectation], actual: &[Expectation]) {
    let found: BTreeMap<String, &[Finding]> = actual
        .iter()
        .map(|a| (a.key(), a.findings.as_slice()))
        .collect();
    for recording in recorded {
        let key = recording.key();
        assert_eq!(found[&key], recording.findings, "{key}");
    }
}

#[test]
fn compiled_stylesheets_match_saxon() {
    let Some(corpus) = corpus_root() else { return };
    let Some(recorded) = recordings(&corpus) else {
        return;
    };
    let stylesheets = pinned_stylesheets(&corpus);
    let documents = corpus_documents(&corpus);
    let pairs: Vec<(&str, &str)> = recorded
        .iter()
        .map(|r| (stylesheet_of(r), r.document.as_str()))
        .collect();
    let missing = uncovered(
        &stylesheets.iter().map(|s| s.key.as_str()).collect(),
        &documents.keys().map(String::as_str).collect(),
        &pairs,
    );
    assert!(missing.is_empty(), "{missing:#?}");

    let mut actual = Vec::new();
    for pinned in &stylesheets {
        let (stylesheet, compile) = compiled(pinned);
        let options = options(&resolver(pinned.directory.clone()));
        let mut times = Vec::new();
        let mut ties = 0;
        for recording in recorded.iter().filter(|r| stylesheet_of(r) == pinned.key) {
            let answer = input(&documents, &recording.document)
                .map_err(|e| (None, e.to_string()))
                .and_then(|input| {
                    // A release run also measures the plain run, which counts no ties.
                    if !cfg!(debug_assertions) {
                        let started = Instant::now();
                        let _timed = stylesheet.run(&input, &options);
                        times.push(started.elapsed());
                    }
                    run_and_read(&stylesheet, &input, &options)
                })
                .map(|(svrl, findings, tied)| {
                    ties += tied;
                    (svrl, findings)
                });
            let (result, findings) = saxon_result(&recording.key(), answer);
            actual.push(Expectation {
                document: recording.document.clone(),
                manifest_sha256: recording.manifest_sha256.clone(),
                document_sha256: None,
                findings,
                outcome: Outcome::Saxon {
                    stylesheet: pinned.key.clone(),
                    result,
                },
            });
        }
        println!("{}: {ties} ties", pinned.key);
        times.sort_unstable();
        if let Some(maximum) = times.last() {
            println!(
                "{}: compile {compile:.1?}, run median {:.1?}, maximum {maximum:.1?}, {} documents",
                pinned.key,
                times[times.len() / 2],
                times.len()
            );
        }
    }

    let (_, listed) = differences(&recorded, &actual);
    println!("{} compared, {} differences", actual.len(), listed.len());
    assert!(listed.is_empty(), "{}", listed.join("\n"));
    assert_findings_equal(&recorded, &actual);
}

const FNFE_PIN: &str = "fr-ctc-france-rfe-1.4.0.04";
const FNFE_STYLESHEETS: [&str; 2] = [
    "FNFE_RFE_INVOICE/CII/EXTENDED-CTC-FR/2xslt/EXTENDED-CTC-FR-CII.xslt",
    "FNFE_RFE_INVOICE/CII/EXTENDED-CTC-FR/2xslt/BR-FR-Flux2-Schematron-CII.xslt",
];

#[test]
fn fnfe_mutants_match_saxon() {
    let Some(corpus) = corpus_root() else { return };
    let Some(set) = mutant_set(&corpus, Some("mutants-fnfe"), &[]) else {
        return;
    };
    let started = Instant::now();
    let recorded = mutant_recordings(&corpus, None, Reference::Saxon);
    let stale = stale(&recorded, &set);
    assert!(stale.is_empty(), "{}", stale.join("\n"));
    let members = pinned_members(&corpus, entry(&manifest_entries(), FNFE_PIN));
    let keys: Vec<&String> = set.keys().collect();
    let manifest_sha256 = manifest_sha256();
    let mut actual = Vec::new();
    for member in FNFE_STYLESHEETS {
        let pinned = pinned_stylesheet(FNFE_PIN, &members, member);
        let (stylesheet, compile) = compiled(&pinned);
        let options = options(&resolver(pinned.directory.clone()));
        let found = par_map(&keys, |key| {
            let answer = input(&set, key)
                .map_err(|e| (None, e.to_string()))
                .and_then(|input| run_and_read(&stylesheet, &input, &options))
                .map(|(svrl, findings, _)| (svrl, findings));
            let (result, findings) = saxon_result(&format!("{}/{key}", pinned.key), answer);
            Expectation {
                document: (*key).clone(),
                manifest_sha256: manifest_sha256.clone(),
                document_sha256: None,
                findings,
                outcome: Outcome::Saxon {
                    stylesheet: pinned.key.clone(),
                    result,
                },
            }
        });
        let refused = found
            .iter()
            .filter(|e| {
                matches!(
                    e.outcome,
                    Outcome::Saxon {
                        result: SaxonResult::Refusal(_),
                        ..
                    }
                )
            })
            .count();
        println!(
            "{}: compile {compile:.1?}, {} compared, {refused} refused, {} findings",
            pinned.key,
            found.len(),
            found.iter().map(|e| e.findings.len()).sum::<usize>()
        );
        actual.extend(found);
    }
    let (exceptions, listed) = differences(&recorded, &actual);
    println!(
        "{} compared, {exceptions} exception entries, {} differences, {:.1} s",
        actual.len(),
        listed.len(),
        started.elapsed().as_secs_f64()
    );
    assert!(listed.is_empty(), "{}", listed.join("\n"));
    assert_findings_equal(&recorded, &actual);
}

#[test]
fn coverage_names_every_missing_stylesheet() {
    let cen = "en16931-cii/xslt/CII.xslt";
    let factur_x = "factur-x/_XSLT_BASIC/BASIC.xslt";
    let stylesheets = BTreeSet::from([cen, factur_x]);
    let documents = BTreeSet::from(["corpus/a.xml"]);
    for (kept, dropped) in [(factur_x, cen), (cen, factur_x)] {
        assert_eq!(
            uncovered(&stylesheets, &documents, &[(kept, "corpus/a.xml")]),
            BTreeSet::from([format!("no recording of the stylesheet {dropped}")])
        );
    }
    let recorded = [
        (cen, "corpus/a.xml"),
        (factur_x, "corpus/b.xml"),
        ("other/x.xsl", "corpus/a.xml"),
    ];
    assert_eq!(
        uncovered(&stylesheets, &documents, &recorded),
        BTreeSet::from([
            "a recording names the missing document corpus/b.xml".to_owned(),
            "a recording names the missing stylesheet other/x.xsl".to_owned(),
        ])
    );
}

#[test]
fn resolver_serves_only_the_stylesheet_directory() {
    let members: Members = ["d/e/codedb.xml", "d/codedb.xml", "d/e/sub/codedb.xml"]
        .iter()
        .map(|name| (name.to_string(), b"<codes/>".to_vec()))
        .collect();
    let resolve = resolver(members);
    let base = Some("d/e/s.xslt");
    let served = resolve("codedb.xml", base).expect("the file beside the stylesheet");
    let again = resolve("codedb.xml", base).expect("the file beside the stylesheet");
    assert!(Arc::ptr_eq(&served, &again), "parsed once");
    for href in [
        "../codedb.xml",
        "sub/codedb.xml",
        "/d/e/codedb.xml",
        "urn:codedb.xml",
        "file:d/e/codedb.xml",
        "other.xml",
        "",
    ] {
        assert!(resolve(href, base).is_none(), "{href}");
    }

    let text = r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><o n="{count(document('../codedb.xml'))}"/></xsl:template>
        </xsl:stylesheet>"#;
    let text = notar_xml::parse(text.as_bytes(), &Options::default()).expect("XML");
    let mut stylesheet = Stylesheet::compile(&text).expect("compiles");
    stylesheet.base_uri = base.map(str::to_owned);
    let input = notar_xml::parse(b"<r/>", &Options::default()).expect("XML");
    let error = stylesheet
        .run(&input, &options(&resolve))
        .expect_err("the document is not served");
    assert_eq!(error.code(), Some("FODC0002"));
    assert!(error.to_string().contains("`../codedb.xml`"), "{error}");
}

/// SchXslt validates the document the parameter names when it is set, else its input.
#[test]
fn initial_document_uri_set_or_unset_gives_equal_svrl() {
    const STYLESHEET: &str = "xrechnung-config-2026-08-31/resources/xrechnung/3.0.2/xsl/\
                              XRechnung-CII-validation.xsl";
    let Some(corpus) = corpus_root() else { return };
    let Some(recorded) = recordings(&corpus) else {
        return;
    };
    // The first recording of each directory of documents.
    let mut sources = BTreeMap::new();
    for recording in recorded.iter().filter(|r| stylesheet_of(r) == STYLESHEET) {
        let source = directory_of(&recording.document);
        sources.entry(source).or_insert(recording);
    }
    assert!(sources.len() >= 2, "recordings of two document sets");
    let stylesheets = pinned_stylesheets(&corpus);
    let pinned = stylesheets.iter().find(|s| s.key == STYLESHEET);
    let (stylesheet, _) = compiled(pinned.expect("the stylesheet is pinned"));
    let documents = corpus_documents(&corpus);
    for recording in sources.into_values().take(2) {
        let key = recording.document.clone();
        let input = Arc::new(input(&documents, &key).unwrap_or_else(|e| panic!("{key}: {e}")));
        let (answer, uri) = (Arc::clone(&input), key.clone());
        let asked = Arc::new(Mutex::new(0));
        let count = Arc::clone(&asked);
        let resolve: Resolver = Arc::new(move |href: &str, _: Option<&str>| {
            *count.lock().expect("not poisoned") += 1;
            (href == uri).then(|| Arc::clone(&answer))
        });
        let unset = options(&resolve);
        let mut set = options(&resolve);
        let parameter = Name {
            namespace: None,
            local: "schxslt.validate.initial-document-uri".into(),
        };
        let value = vec![Atomic::String(key.as_str().into())];
        set.parameters.insert(parameter, value);
        let svrl = |options: &RunOptions| {
            let result = stylesheet.run(&input, options);
            let result = result.unwrap_or_else(|e| panic!("{key}: {e}"));
            canonical_svrl(&result).unwrap_or_else(|e| panic!("{key}: {e}"))
        };
        let Outcome::Saxon {
            result: SaxonResult::Svrl(expected),
            ..
        } = &recording.outcome
        else {
            panic!("{key}: Saxon refused the document");
        };
        assert_eq!(&svrl(&unset), expected, "{key}: unset");
        assert_eq!(*asked.lock().expect("not poisoned"), 0, "{key}: document()");
        assert_eq!(&svrl(&set), expected, "{key}: set");
        assert_eq!(*asked.lock().expect("not poisoned"), 1, "{key}: document()");
    }
}
