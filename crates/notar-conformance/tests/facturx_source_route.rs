//! The Schematron sources FeRD publishes beside its compiled Factur-X stylesheets, and those of
//! FNFE-MPE's French CTC rules, run through the source route against the compiled stylesheet of
//! the same pair, over every CII sample.

mod common;
#[path = "common/compiled.rs"]
mod compiled;
#[path = "common/routes.rs"]
mod routes;
#[path = "common/sources.rs"]
mod sources;

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use common::{
    Members, PinnedStylesheet, corpus_root, directory_of, entry, field, fixed_clock,
    manifest_entries, pinned_members,
};
use compiled::{compiled, input, options, resolver};
use notar::RulePack;
use notar_schematron::RunOptions;
use notar_xml::NodeKind;
use notar_xslt::Stylesheet;
use routes::{Totals, assert_no_differences, median, run_compiled, run_source};
use sources::load_schema;

const CII_NAMESPACE: &str = "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100";
const FACTURX: &str = "facturx-1.09.2";
const FR_PIN: &str = "fr-ctc-france-rfe-1.4.0.04";
const FERD_PIN: &str = "facturx-zugferd-2.5.2";
/// Where the French rules lie in their checkout.
const FR_BASE: &str = "FNFE_RFE_INVOICE/";
const FR_EXAMPLES: &str = "Z.example/TEST/CII/EXTENDED-CTC-FR/";

/// Per profile of the Factur-X pack: its schema directory and token.
const PROFILES: [(&str, &str); 5] = [
    ("0_Factur-X_1.09.2_MINIMUM", "MINIMUM"),
    ("1_Factur-X_1.09.2_BASICWL", "BASIC-WL"),
    ("2_Factur-X_1.09.2_BASIC", "BASIC"),
    ("3_Factur-X_1.09.2_EN16931", "EN16931"),
    ("4_Factur-X_1.09.2_EXTENDED", "EXTENDED"),
];

/// Per French source: the `.sch` and the stylesheet FNFE compiles it to, below `FR_BASE`.
const FR_PAIRS: [(&str, &str); 2] = [
    (
        "CII/EXTENDED-CTC-FR/schematron/EXTENDED-CTC-FR-CII.sch",
        "CII/EXTENDED-CTC-FR/2xslt/EXTENDED-CTC-FR-CII.xslt",
    ),
    (
        "CII/EXTENDED-CTC-FR/schematron/BR-FR-Flux2-Schematron-CII.sch",
        "CII/EXTENDED-CTC-FR/2xslt/BR-FR-Flux2-Schematron-CII.xslt",
    ),
];

/// The CII documents of `documents`: the document element is a `CrossIndustryInvoice`.
fn cii_only(documents: Members) -> Members {
    let is_cii = |bytes: &[u8]| {
        let Ok(document) = notar_xml::parse(bytes, &notar_xml::Options::default()) else {
            return false;
        };
        let element = document
            .children(document.root())
            .find(|&child| document.kind(child) == NodeKind::Element);
        element.is_some_and(|root| {
            document.local_name(root) == Some("CrossIndustryInvoice")
                && document.namespace_uri(root) == Some(CII_NAMESPACE)
        })
    };
    documents
        .into_iter()
        .filter(|(_, bytes)| is_cii(bytes))
        .collect()
}

/// Every CII XML sample of FeRD's `Examples/` and of the Mustang sample corpora, named
/// `<artefact id>/<member>`.
fn samples(corpus: &Path) -> Members {
    let mut samples = Members::new();
    for entry in manifest_entries() {
        let below = match (field(&entry, "id"), entry["kind"].as_str()) {
            (FERD_PIN, _) => "Examples/",
            (_, Some("sample corpus")) => "",
            _ => continue,
        };
        for (member, bytes) in pinned_members(corpus, &entry) {
            if member.starts_with(below) && member.to_ascii_lowercase().ends_with(".xml") {
                samples.insert(format!("{}/{member}", field(&entry, "id")), bytes);
            }
        }
    }
    cii_only(samples)
}

/// FNFE's examples of the profile, named `<artefact id>/<member>`.
fn french_examples(checkout: &Members) -> Members {
    let below = format!("{FR_BASE}{FR_EXAMPLES}");
    let found: Members = checkout
        .iter()
        .filter(|(name, _)| name.starts_with(&below) && name.ends_with(".xml"))
        .map(|(name, bytes)| (format!("{FR_PIN}/{name}"), bytes.clone()))
        .collect();
    assert_eq!(found.len(), 5, "FNFE's examples of the profile");
    found
}

/// The members of `members` in the directory of `name`, which a source may read.
fn beside(members: &Members, name: &str) -> Members {
    let directory = directory_of(name);
    members
        .iter()
        .filter(|(member, _)| directory_of(member) == directory)
        .map(|(member, bytes)| (member.clone(), bytes.clone()))
        .collect()
}

/// Runs the source `source` of `members` through the source route, with `document()` answering
/// from the files beside it, and `stylesheet` through the compiled route on each of `documents`.
/// Returns the differences; the counts are printed.
fn compare_pair(
    label: &str,
    members: &Members,
    source: &str,
    stylesheet: (&Stylesheet, &notar_xslt::RunOptions),
    documents: &Members,
) -> Vec<String> {
    let (stylesheet, run_options) = stylesheet;
    let (now, zone) = fixed_clock();
    let files = beside(members, source);
    let source_options = RunOptions {
        current_date_time: Some(now),
        implicit_timezone: Some(zone),
        resolver: Some(resolver(files.clone())),
        ..RunOptions::default()
    };

    let started = Instant::now();
    let schema = load_schema(&Arc::new(files), source).unwrap_or_else(|errors| {
        let shown: Vec<String> = errors.iter().take(5).map(ToString::to_string).collect();
        panic!("{label}: {} load errors: {shown:#?}", errors.len())
    });
    let load = started.elapsed();

    let mut totals = Totals::default();
    let (mut compiled_times, mut source_times) = (Vec::new(), Vec::new());
    for document in documents.keys() {
        let tree = input(documents, document).unwrap_or_else(|e| panic!("{document}: {e}"));
        let started = Instant::now();
        let from_compiled = run_compiled(stylesheet, run_options, &tree);
        compiled_times.push(started.elapsed());
        let started = Instant::now();
        let from_source = run_source(&schema, &source_options, &tree);
        source_times.push(started.elapsed());
        totals.record(&format!("{label} {document}"), from_compiled, from_source);
    }
    println!(
        "{label}: {} compared, {} refused by both, {} findings, {} differences \
         (spelling of document: {} active patterns), load {load:.1?}, median run {:.1?}/{:.1?}",
        totals.compared,
        totals.refused_by_both,
        totals.findings,
        totals.differences.len(),
        totals.recorded,
        median(compiled_times),
        median(source_times),
    );
    assert!(totals.compared > 0, "{label}: no document to compare");
    totals.differences
}

/// The samples, read once; `None` without a corpus.
fn shared_samples() -> Option<&'static Members> {
    static SAMPLES: OnceLock<Members> = OnceLock::new();
    let corpus = corpus_root()?;
    Some(SAMPLES.get_or_init(|| samples(&corpus)))
}

/// The `.sch` of the profile `PROFILES[index]` of the embedded Factur-X pack against its
/// stylesheet.
fn ferd_pair(index: usize) {
    let Some(documents) = shared_samples() else {
        return;
    };
    let (directory, token) = PROFILES[index];
    let source = format!("Schema/{directory}/FACTUR-X_{token}.sch");
    let stylesheet = format!("Schema/{directory}/_XSLT_{token}/FACTUR-X_{token}.xslt");
    let embedded = notar_rules::embedded()
        .iter()
        .find(|pack| pack.name == FACTURX)
        .expect("the Factur-X pack is embedded");
    let pack = RulePack::load(embedded.files).expect("loads");
    let members: Members = embedded
        .files
        .iter()
        .map(|&(path, content)| (path.to_owned(), content.to_vec()))
        .collect();
    let compiled = pack
        .stylesheet(&stylesheet)
        .unwrap_or_else(|| panic!("{FACTURX}: the pack holds no compiled {stylesheet}"));
    let resolver = pack.resolver();
    let run_options = options(&resolver);
    let label = format!("{FACTURX} {token}");
    let found = compare_pair(
        &label,
        &members,
        &source,
        (compiled, &run_options),
        documents,
    );
    assert_no_differences(&found);
}

/// What a stylesheet generator that copies an assertion's `test` into an attribute value
/// template makes of it: a `{...}` holding integers separated by commas is evaluated to its
/// sequence, whose items are joined by a space, so the regular-expression quantifier `{1,19}` reads
/// `1 19` and `{9}` reads `9`. Text outside such braces is unchanged.
fn quantifiers_evaluated(test: &str) -> String {
    let mut out = String::new();
    let mut rest = test;
    while let Some((before, tail)) = rest.split_once('{') {
        out.push_str(before);
        match tail.split_once('}') {
            Some((inside, after))
                if inside
                    .split(',')
                    .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) =>
            {
                out.push_str(&inside.replace(',', " "));
                rest = after;
            }
            _ => {
                out.push('{');
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether `difference` is the `test` of a failed assertion written with its quantifiers
/// evaluated by the compiled route and verbatim by the source route, and nothing else.
fn is_quantifier_echo(difference: &str) -> bool {
    let Some((place, values)) = difference.split_once(" test: compiled \"") else {
        return false;
    };
    let Some((compiled, source)) = values.split_once("\", source \"") else {
        return false;
    };
    let Some(source) = source.strip_suffix('"') else {
        return false;
    };
    let unescaped = |text: &str| text.replace("\\\\", "\\");
    let (compiled, source) = (unescaped(compiled), unescaped(source));
    place.contains(" failed-assert ")
        && compiled != source
        && compiled == quantifiers_evaluated(&source)
}

/// The pair `FR_PAIRS[index]` of the pinned French rules.
fn french_pair(index: usize) {
    let Some(samples) = shared_samples() else {
        return;
    };
    let corpus = corpus_root().expect("a corpus");
    let entries = manifest_entries();
    let checkout = pinned_members(&corpus, entry(&entries, FR_PIN));
    let mut documents = samples.clone();
    documents.extend(french_examples(&checkout));

    let (source, stylesheet) = FR_PAIRS[index];
    let (source, stylesheet) = (
        format!("{FR_BASE}{source}"),
        format!("{FR_BASE}{stylesheet}"),
    );
    let pinned = PinnedStylesheet {
        key: format!("{FR_PIN}/{stylesheet}"),
        directory: beside(&checkout, &stylesheet),
        member: stylesheet,
    };
    let (compiled, _) = compiled(&pinned);
    let run_options = options(&resolver(pinned.directory.clone()));
    let name = source.rsplit('/').next().expect("a file name");
    let label = format!("{FR_PIN} {name}");
    let found = compare_pair(
        &label,
        &checkout,
        &source,
        (&compiled, &run_options),
        &documents,
    );
    if index == 0 {
        assert_no_differences(&found);
        return;
    }
    // FNFE's generator copies each `test` into an attribute value template, so a regular-expression
    // quantifier such as `{9}` reads `9` in the compiled stylesheet's report while the schema says
    // `{9}`; the compiled route reproduces that and the source route reports the text as written.
    // Only that echo is set aside, and it must occur.
    let (echoes, found): (Vec<String>, Vec<String>) =
        found.into_iter().partition(|d| is_quantifier_echo(d));
    println!(
        "{label}: {} tests echoed with evaluated quantifiers",
        echoes.len()
    );
    assert!(
        !echoes.is_empty(),
        "{label}: no test echoed with an evaluated quantifier"
    );
    assert_no_differences(&found);
}

#[test]
fn ferd_minimum_source_matches_compiled_stylesheet() {
    ferd_pair(0);
}

#[test]
fn ferd_basic_wl_source_matches_compiled_stylesheet() {
    ferd_pair(1);
}

#[test]
fn ferd_basic_source_matches_compiled_stylesheet() {
    ferd_pair(2);
}

#[test]
fn ferd_en16931_source_matches_compiled_stylesheet() {
    ferd_pair(3);
}

#[test]
fn ferd_extended_source_matches_compiled_stylesheet() {
    ferd_pair(4);
}

#[test]
fn fr_ctc_extended_source_matches_compiled_stylesheet() {
    french_pair(0);
}

#[test]
fn fr_ctc_br_fr_source_matches_compiled_stylesheet() {
    french_pair(1);
}

#[test]
fn quantifier_echo_is_exactly_the_evaluated_braces() {
    assert_eq!(
        quantifiers_evaluated(r"matches(., '^\d{9}$')"),
        r"matches(., '^\d9$')"
    );
    assert_eq!(quantifiers_evaluated("x{1,19}y{2}"), "x1 19y2");
    for kept in ["a{b}", "a{}", "a{1,}", "{", "a}{1", "{1,a}"] {
        assert_eq!(quantifiers_evaluated(kept), kept);
    }

    let echo = |place: &str, compiled: &str, source: &str| {
        format!("{place} test: compiled {compiled:?}, source {source:?}")
    };
    let place = "x: entry 2 failed-assert Some(\"R\")";
    assert!(is_quantifier_echo(&echo(place, r"\d9", r"\d{9}")));
    assert!(!is_quantifier_echo(&echo(place, r"\d8", r"\d{9}")));
    assert!(!is_quantifier_echo(&echo(place, r"\d{9}", r"\d{9}")));
    assert!(!is_quantifier_echo(&echo(
        "x: entry 2 fired-rule",
        r"\d9",
        r"\d{9}"
    )));
    assert!(!is_quantifier_echo(&format!(
        "{place} text: compiled \"a\", source \"b\""
    )));
}
