//! Validates the XML samples with the embedded rule packs and compares verdict, profile and the
//! XML schema and Schematron findings with what the Mustang validator recorded below
//! `$NOTAR_CORPUS/expectations`.

mod common;
#[path = "common/exceptions.rs"]
mod exceptions;
#[path = "common/locations.rs"]
mod locations;
#[path = "common/mutants.rs"]
mod mutants;
#[path = "common/releases.rs"]
mod releases;
#[path = "common/schema_place.rs"]
mod schema_place;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Instant;

use common::{
    corpus_root, element_child, field, fixed_clock, manifest_entries, manifest_sha256,
    pinned_members,
};
use exceptions::{awaiting_in, exceptions_for, exceptions_in};
use locations::{canonical, element_names, respell};
use mutants::{mutant_recordings, mutant_set, par_map, stale};
use notar::{Date, Options, Report, RulePack, Severity, Stage, Validator, Verdict};
use notar_conformance::{
    Expectation, Finding, MustangVerdict, Outcome, Reference, compare, read_reference, settle,
};
use releases::{judged_by, loaded_pack, release_recordings};
use schema_place::schema_place;

/// The validator asks the Factur-X pack first, as Mustang validates by Factur-X rules; the KoSIT
/// packs serve what that pack has no scenario for. Each name is the start of an embedded pack's.
const PACKS: [&str; 3] = ["facturx-1.09.2", "en16931", "xrechnung"];

/// The validator, and the profile key of its scenarios. A key is the sorted list of the
/// guideline identifiers a scenario admits.
struct Setup {
    validator: Validator,
    by_scenario: BTreeMap<String, String>,
    by_identifier: BTreeMap<String, String>,
    /// The (document element, identifier) pairs a scenario admits.
    served: BTreeSet<(String, String)>,
    /// Whether the Mustang of the comparison writes the id of the rule behind a Schematron finding.
    rule_ids: bool,
}

impl Setup {
    fn new(packs: Vec<RulePack>, rule_ids: bool) -> Setup {
        let mut by_scenario = BTreeMap::new();
        let mut by_identifier = BTreeMap::new();
        let mut served = BTreeSet::new();
        for scenario in packs.iter().flat_map(|pack| &pack.scenarios().scenarios) {
            // A match expression opens with the document element, as `exists(/prefix:name`.
            let element = scenario
                .matcher
                .text
                .split(['/', '[', ')'])
                .nth(1)
                .and_then(|step| step.split_once(':'))
                .unwrap_or_else(|| panic!("{}: no document element", scenario.name))
                .1;
            let literals = scenario.matcher.text.split('\'').skip(1).step_by(2);
            let identifiers: BTreeSet<&str> = literals.filter(|l| l.starts_with("urn:")).collect();
            let key = Vec::from_iter(identifiers.iter().copied()).join(" | ");
            assert!(!key.is_empty(), "{}: no identifier", scenario.name);
            for identifier in identifiers {
                served.insert((element.to_owned(), identifier.to_owned()));
                let other = by_identifier.insert(identifier.to_owned(), key.clone());
                assert!(
                    other.is_none_or(|other| other == key),
                    "{identifier}: two keys"
                );
            }
            let other = by_scenario.insert(scenario.name.clone(), key.clone());
            assert!(
                other.is_none_or(|other| other == key),
                "{}: two keys",
                scenario.name
            );
        }
        Setup {
            validator: Validator::new(packs).expect("the packs are one version each"),
            by_scenario,
            by_identifier,
            served,
            rule_ids,
        }
    }
}

/// The embedded packs, in the order the validator asks them.
fn embedded_packs() -> Vec<RulePack> {
    PACKS
        .iter()
        .map(|prefix| {
            let pack = notar_rules::embedded()
                .iter()
                .find(|pack| pack.name.starts_with(prefix))
                .unwrap_or_else(|| panic!("a {prefix} pack is embedded"));
            RulePack::load(pack.files).unwrap_or_else(|e| panic!("{e}"))
        })
        .collect()
}

static SETUP: LazyLock<Setup> = LazyLock::new(|| Setup::new(embedded_packs(), true));

/// The report of the validator of `setup` for `bytes`, judged by the rules of the day `as_of`.
fn validate(setup: &Setup, key: &str, bytes: &[u8], as_of: Option<&str>) -> Report {
    let (now, zone) = fixed_clock();
    let mut options = Options::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    options.as_of = as_of.map(|day| Date::parse(day).unwrap_or_else(|| panic!("{day} is a date")));
    setup
        .validator
        .validate(bytes, &options)
        .unwrap_or_else(|e| panic!("{key}: {e}"))
}

/// The report as the Mustang side of the comparison. Where that Mustang writes no rule id, the
/// findings of the Schematron stages have none either.
fn mustang_side(setup: &Setup, key: &str, report: &Report) -> Expectation {
    // Mustang records one schema error per document.
    let first = report.findings.first();
    let schema_rejected =
        report.svrl.is_empty() && first.is_some_and(|f| schema_place(f).is_some());
    let findings = report
        .findings
        .iter()
        .take(if schema_rejected { 1 } else { usize::MAX })
        .map(|finding| {
            let mut severity = match finding.severity {
                Severity::Fatal | Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Information => "notice",
            };
            let mut rule = finding.rule.as_deref().unwrap_or("");
            // Input that is not read is one exception without a rule.
            if matches!(rule, "XML-DOCTYPE" | "XML-WELL-FORMED") {
                (rule, severity) = ("", "exception");
            }
            let place = schema_place(finding);
            // A schema finding keeps its code.
            if !setup.rule_ids && place.is_none() {
                rule = "";
            }
            let location = place.unwrap_or_else(|| finding.location.clone());
            Finding {
                rule: rule.to_owned(),
                severity: severity.to_owned(),
                location,
                message_type: None,
            }
        });
    let verdict = match report.verdict {
        Verdict::Invalid => MustangVerdict::Invalid,
        Verdict::Valid | Verdict::ValidWithWarnings => MustangVerdict::Valid,
    };
    let profile = report.scenario.as_ref().map(|name| {
        let key = setup.by_scenario.get(name);
        key.expect("a report names a scenario of the validator")
            .clone()
    });
    Expectation {
        document: key.to_owned(),
        manifest_sha256: manifest_sha256(),
        document_sha256: None,
        findings: findings.collect(),
        outcome: Outcome::Mustang { verdict, profile },
    }
}

/// The part of a recording the XML stages answer for, its profile as a key; `None` when no
/// scenario admits the profile in a document of the element `syntax`. Every finding left out is
/// counted in `left_out` by its kind.
fn compared(
    setup: &Setup,
    recorded: &Expectation,
    syntax: &str,
    left_out: &mut BTreeMap<String, usize>,
) -> Option<Expectation> {
    let Outcome::Mustang { verdict, profile } = &recorded.outcome else {
        panic!("{}: not a Mustang recording", recorded.document);
    };
    let key = match profile {
        Some(identifier) => {
            let pair = (syntax.to_owned(), identifier.clone());
            if !setup.served.contains(&pair) {
                return None;
            }
            Some(setup.by_identifier[identifier].clone())
        }
        None => None,
    };
    // Mustang runs the XRechnung rules, as notices, on other profiles too, and goes on to the
    // Schematron after a schema error.
    let xrechnung = profile.as_ref().is_some_and(|p| p.contains("xrechnung"));
    let of_type = |finding: &Finding| {
        let message_type = finding.message_type.as_deref();
        message_type
            .expect("every Mustang finding has a type")
            .to_owned()
    };
    let schema_error = recorded.findings.iter().any(|f| of_type(f) == "18");
    let mut findings = Vec::new();
    for finding in &recorded.findings {
        let message_type = of_type(finding);
        let kind = match message_type.as_str() {
            "27" if !xrechnung => message_type,
            // The French rules are a rule set no embedded pack carries.
            "4" if finding.rule.starts_with("BR-FR-") => "BR-FR".to_owned(),
            "4" | "24" | "27" if schema_error => format!("{message_type} after a schema error"),
            "4" | "8" | "18" | "24" | "27" => {
                findings.push(finding.clone());
                continue;
            }
            _ => message_type,
        };
        *left_out.entry(kind).or_default() += 1;
    }
    Some(Expectation {
        findings,
        outcome: Outcome::Mustang {
            verdict: *verdict,
            profile: key,
        },
        ..recorded.clone()
    })
}

/// The guideline identifier a document names: the `CustomizationID` of a UBL invoice, the `ID` of
/// the `GuidelineSpecifiedDocumentContextParameter` of a CII one.
fn identifier(bytes: &[u8]) -> Option<String> {
    let document = notar_xml::parse(bytes, &Default::default()).ok()?;
    let mut open = vec![document.root()];
    while let Some(node) = open.pop() {
        open.extend(document.children(node));
        let named = |node, name| document.local_name(node) == Some(name);
        let guideline = named(node, "ID")
            && document
                .parent(node)
                .is_some_and(|p| named(p, "GuidelineSpecifiedDocumentContextParameter"));
        if guideline || named(node, "CustomizationID") {
            return Some(document.string_value(node).trim().to_owned());
        }
    }
    None
}

/// A recording without a profile of a document on which Mustang stopped, with a schema error or an
/// exception, before it reported the profile, as the same recording with the document's own
/// identifier as profile: the rules Mustang ran are those of that profile.
fn name_stopped_profile(recorded: &Expectation, bytes: &[u8]) -> Expectation {
    let mut named = recorded.clone();
    let stopped = recorded
        .findings
        .iter()
        .any(|f| matches!(f.message_type.as_deref(), Some("18" | "22")));
    if let Outcome::Mustang { profile, .. } = &mut named.outcome
        && profile.is_none()
        && stopped
    {
        *profile = identifier(bytes);
    }
    named
}

/// The local name of the document element, empty for input that is not read as a document.
fn syntax(bytes: &[u8]) -> String {
    let Ok(document) = notar_xml::parse(bytes, &Default::default()) else {
        return String::new();
    };
    let element = element_child(&document, document.root());
    document.local_name(element).unwrap_or_default().to_owned()
}

/// Every XML sample, named `<artefact id>/<member>`. Without a release, those of the current
/// comparison: the sample corpora and the examples of the Factur-X archive. With one, the test
/// resources of that Mustang release.
fn samples(corpus: &Path, release: Option<&str>) -> BTreeMap<String, Vec<u8>> {
    let mut samples = BTreeMap::new();
    for entry in manifest_entries() {
        let below = match (release, field(&entry, "id")) {
            (None, _) if entry["kind"] == "sample corpus" => "",
            (None, "facturx-zugferd-2.5.2") => "Examples/",
            (Some(release), _)
                if entry["kind"] == "release sample corpus" && entry["reference"] == release =>
            {
                ""
            }
            _ => continue,
        };
        for (member, bytes) in pinned_members(corpus, &entry) {
            if member.starts_with(below) && member.to_ascii_lowercase().ends_with(".xml") {
                samples.insert(format!("{}/{member}", field(&entry, "id")), bytes);
            }
        }
    }
    samples
}

/// The Mustang recordings below `$NOTAR_CORPUS/<tree>`; `None`, after a `skipped:` line, without
/// them.
fn recordings(tree: &str) -> Option<Vec<Expectation>> {
    let root = corpus_root()?.join(tree);
    if !root.join("mustang").is_dir() {
        eprintln!("skipped: no recorded mustang tree below {}", root.display());
        return None;
    }
    let recorded = read_reference(&root, Reference::Mustang, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded tree refused: {e}"));
    Some(recorded)
}

/// What one comparison of the samples with a recording found.
struct Run {
    compared: usize,
    /// The documents no scenario of the validator admits by identifier and syntax.
    set_aside: usize,
    /// The recorded findings the stages of the comparison do not answer for, per kind.
    left_out: BTreeMap<String, usize>,
    exceptions: usize,
    /// The differences left out because they wait for an upstream ticket.
    awaiting: usize,
    failures: Vec<String>,
}

/// Validates each sample with the validator of `setup`, every one judged by the rules of the day
/// `as_of`, and compares the result with `recorded`, leaving out the differences of the entries
/// of `release` and of no release.
fn compare_samples(
    setup: &Setup,
    samples: &BTreeMap<String, Vec<u8>>,
    recorded: &[Expectation],
    as_of: &str,
    release: Option<&str>,
) -> Run {
    let items: Vec<(&String, &Vec<u8>)> = samples.iter().collect();
    let mut actual: BTreeMap<String, Expectation> = par_map(&items, |(key, bytes)| {
        let report = validate(setup, key, bytes, Some(as_of));
        let mut side = mustang_side(setup, key, &report);
        respell(&mut side, &element_names(bytes));
        ((*key).clone(), side)
    })
    .into_iter()
    .collect();

    let mut left_out = BTreeMap::new();
    let mut kept = Vec::new();
    let mut failures = Vec::new();
    let mut set_aside = 0;
    for was in recorded {
        let bytes = samples.get(&was.document);
        let root = bytes.map(|bytes| syntax(bytes)).unwrap_or_default();
        let named = bytes.map_or_else(|| was.clone(), |bytes| name_stopped_profile(was, bytes));
        if let Some(mut was) = compared(setup, &named, &root, &mut left_out) {
            if let Some(bytes) = bytes {
                respell(&mut was, &element_names(bytes));
            }
            kept.push(was);
        } else if let Some(is) = actual.remove(&was.document) {
            set_aside += 1;
            let rejected = Outcome::Mustang {
                verdict: MustangVerdict::Invalid,
                profile: None,
            };
            if is.outcome != rejected {
                failures.push(format!("{}: served: {:?}", is.document, is.outcome));
            }
        } else {
            kept.push(was.clone());
        }
    }
    let actual: Vec<Expectation> = actual.into_values().collect();

    let exceptions = exceptions_in(release, &kept, &actual);
    let differences =
        compare(&kept, &actual, &BTreeMap::new(), &exceptions).unwrap_or_else(|e| panic!("{e}"));
    let waiting = release.map_or_else(Vec::new, |label| awaiting_in(label, &kept, &actual));
    let (differences, awaiting) =
        settle(differences, &waiting, &exceptions).unwrap_or_else(|e| panic!("{e}"));
    failures.extend(differences.iter().map(ToString::to_string));
    Run {
        compared: kept.len(),
        set_aside,
        left_out,
        exceptions: exceptions.len(),
        awaiting,
        failures,
    }
}

/// The line that says how many differences were left out because their ticket is still to be
/// filed; none when there are none.
fn awaiting_line(count: usize) -> Option<String> {
    (count > 0).then(|| format!("{count} lines wait for an upstream ticket"))
}

/// The embedded packs and the Factur-X pack of the XRechnung 1.2 profile, which Mustang 2.26.0 runs.
fn current_setup(corpus: &Path) -> Setup {
    let mut packs = embedded_packs();
    packs.push(loaded_pack(corpus, "facturx-1.09.2-xrechnung-1.2-2.3"));
    Setup::new(packs, true)
}

#[test]
fn xml_stages_equal_mustang() {
    let started = Instant::now();
    let Some(recorded) = recordings("expectations") else {
        return;
    };
    let corpus = corpus_root().expect("recordings lie below the corpus");
    let samples = samples(&corpus, None);
    let setup = current_setup(&corpus);
    let run = compare_samples(&setup, &samples, &recorded, "2026-09-01", None);
    println!(
        "compared {} documents, {} without a scenario for identifier and syntax, \
         uncompared findings per type {:?}, {} exception entries, {:.1} s",
        run.compared,
        run.set_aside,
        run.left_out,
        run.exceptions,
        started.elapsed().as_secs_f64()
    );
    assert!(
        run.failures.is_empty(),
        "{} differences:\n{}",
        run.failures.len(),
        run.failures.join("\n")
    );
}

#[test]
fn doctype_documents_equal_mustang() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/doctype");
    let actual = ["bare.xml", "external-entity.xml", "internal-subset.xml"].map(|name| {
        let key = format!("doctype/{name}");
        let bytes = fs::read(directory.join(name)).unwrap_or_else(|e| panic!("{key}: {e}"));
        let report = validate(&SETUP, &key, &bytes, Some("2026-09-01"));
        // Mustang records both parse failures alike, so the rule is checked here.
        let found: Vec<_> = report
            .findings
            .iter()
            .map(|finding| (finding.rule.as_deref(), finding.severity))
            .collect();
        assert_eq!(found, [(Some("XML-DOCTYPE"), Severity::Fatal)], "{key}");
        mustang_side(&SETUP, &key, &report)
    });

    let Some(mut recorded) = recordings("expectations/documents") else {
        return;
    };
    recorded.retain(|expectation| expectation.document.starts_with("doctype/"));
    for was in &recorded {
        let types: Vec<_> = was
            .findings
            .iter()
            .map(|f| f.message_type.as_deref())
            .collect();
        assert_eq!(types, [Some("8")], "{}", was.document);
    }
    let exceptions = exceptions_for(&recorded, &actual);
    let differences = compare(&recorded, &actual, &BTreeMap::new(), &exceptions)
        .unwrap_or_else(|e| panic!("{e}"));
    let listed: Vec<String> = differences.iter().map(ToString::to_string).collect();
    assert!(differences.is_empty(), "{}", listed.join("\n"));
}

const EN: &str = "urn:cen.eu:en16931:2017";

fn xrechnung(suffix: &str) -> String {
    format!("{EN}#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0{suffix}")
}

#[test]
fn mustang_side_maps_report() {
    let finding = |rule: &str, severity, line: Option<u32>| notar::Finding {
        line,
        column: line.map(|_| 44),
        ..notar::Finding::new(
            Some(rule.to_owned()),
            severity,
            "/a".to_owned(),
            String::new(),
        )
    };
    let side = |scenario: Option<&str>, accepted, findings| {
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
        mustang_side(&SETUP, "docs/a.xml", &report)
    };
    let outcome = |verdict, profile: Option<String>| Outcome::Mustang { verdict, profile };
    let found = |side: &Expectation| {
        let found = side.findings.iter();
        found
            .map(|f| (f.rule.clone(), f.severity.clone(), f.location.clone()))
            .collect::<Vec<_>>()
    };
    let one = |rule: &str, severity: &str, location: &str| {
        (rule.to_owned(), severity.to_owned(), location.to_owned())
    };

    // Every scenario, by the identifiers it admits.
    let pair = |prefix: &str, profile: &str| {
        format!("{prefix}urn:factur-x.eu:1p0:{profile} | {prefix}urn:zugferd.de:2p0:{profile}")
    };
    let compliant = format!("{EN}#compliant#");
    let conformant = format!("{EN}#conformant#");
    let extension = xrechnung("#conformant#urn:xeinkauf.de:kosit:extension:xrechnung_3.0");
    let cvd = xrechnung("#compliant#urn:xeinkauf.de:kosit:xrechnung:cvd_0.9");
    let mut keys = vec![
        ("Factur-X 1.09.2 MINIMUM", pair("", "minimum")),
        ("Factur-X 1.09.2 BASIC-WL", pair("", "basicwl")),
        ("Factur-X 1.09.2 BASIC", pair(&compliant, "basic")),
        ("Factur-X 1.09.2 EN16931", EN.to_owned()),
        ("Factur-X 1.09.2 EXTENDED", pair(&conformant, "extended")),
        ("Factur-X 1.09.2 XRECHNUNG", xrechnung("")),
        ("EN16931 (UBL Invoice)", EN.to_owned()),
        ("EN16931 (UBL CreditNote)", EN.to_owned()),
        ("EN16931 (CII)", EN.to_owned()),
        ("EN16931 XRechnung (UBL Invoice)", xrechnung("")),
        (
            "EN16931 XRechnung Extension (UBL Invoice)",
            extension.clone(),
        ),
        ("EN16931 XRechnung CVD (UBL Invoice)", cvd.clone()),
        ("EN16931 XRechnung (UBL CreditNote)", xrechnung("")),
        ("EN16931 XRechnung CVD (UBL CreditNote)", cvd.clone()),
        ("EN16931 XRechnung (CII)", xrechnung("")),
        ("EN16931 XRechnung Extension (CII)", extension),
        ("EN16931 XRechnung CVD (CII)", cvd),
    ];
    for (scenario, key) in &keys {
        let side = side(Some(scenario), true, Vec::new());
        let expected = outcome(MustangVerdict::Valid, Some(key.clone()));
        assert_eq!(side.outcome, expected, "{scenario}");
    }
    keys.sort();
    let listed: Vec<&str> = keys.iter().map(|(scenario, _)| *scenario).collect();
    let known: Vec<&str> = SETUP.by_scenario.keys().map(String::as_str).collect();
    assert_eq!(listed, known);
    let key_of = |identifier: String| SETUP.by_identifier.get(&identifier);
    assert_eq!(
        key_of("urn:factur-x.eu:1p0:minimum".to_owned()),
        key_of("urn:zugferd.de:2p0:minimum".to_owned())
    );

    let none = side(None, false, Vec::new());
    assert_eq!(none.outcome, outcome(MustangVerdict::Invalid, None));

    // An accepted report with a warning is valid with warnings.
    let all = [
        ("F", Severity::Fatal),
        ("E", Severity::Error),
        ("W", Severity::Warning),
        ("I", Severity::Information),
    ];
    let warned = side(
        None,
        true,
        all.map(|(rule, severity)| finding(rule, severity, None))
            .to_vec(),
    );
    assert_eq!(warned.outcome, outcome(MustangVerdict::Valid, None));
    assert_eq!(
        found(&warned),
        [
            one("F", "error", "/a"),
            one("E", "error", "/a"),
            one("W", "warning", "/a"),
            one("I", "notice", "/a"),
        ]
    );

    for rule in ["XML-DOCTYPE", "XML-WELL-FORMED"] {
        let mut unreadable = finding(rule, Severity::Fatal, None);
        unreadable.location.clear();
        let side = side(None, false, vec![unreadable]);
        assert_eq!(found(&side), [one("", "exception", "")], "{rule}");
    }

    let schema = vec![
        finding("cvc-a", Severity::Fatal, Some(7)),
        finding("cvc-b", Severity::Fatal, Some(9)),
    ];
    let rejected = side(Some("EN16931 (CII)"), false, schema);
    assert_eq!(found(&rejected), [one("cvc-a", "error", "7:44")]);

    // A Schematron finding has a position too, but keeps its XPath, and with no rule ids
    // written loses its rule.
    let placed = vec![finding("BR-1", Severity::Error, Some(7))];
    let by_rule = side(Some("EN16931 (CII)"), false, placed.clone());
    assert_eq!(found(&by_rule), [one("BR-1", "error", "/a")]);
    let report = Report::new(
        Stage::Rules,
        Some("EN16931 (CII)".to_owned()),
        false,
        placed,
        Vec::new(),
    );
    let unwritten = Setup::new(embedded_packs(), false);
    let unnamed = mustang_side(&unwritten, "docs/a.xml", &report);
    assert_eq!(found(&unnamed), [one("", "error", "/a")]);
}

#[test]
fn location_spellings_name_one_node() {
    let names = element_names(
        br#"<r:a xmlns:r="urn:r" xmlns="http://example.org/d/e"><b/><r:c/><o:c xmlns:o="urn:o"/></r:a>"#,
    );
    let of = |location| canonical(location, &names);
    let node = "/{urn:r}a[1]/{http://example.org/d/e}b[2]";
    for spelling in [
        "/Q{urn:r}a[1]/Q{http://example.org/d/e}b[2]",
        "/*:a[namespace-uri()='urn:r'][1]/*:b[namespace-uri()='http://example.org/d/e'][2]",
        "/r:a/b[2]",
    ] {
        assert_eq!(of(spelling), node);
    }
    // Another namespace, name or position is another node.
    for other in [
        "/Q{urn:r}a[1]/Q{urn:o}b[2]",
        "/*:a[namespace-uri()='urn:r'][1]/*:b[namespace-uri()='urn:o'][2]",
        "/Q{urn:r}a[1]/Q{http://example.org/d/e}c[2]",
        "/r:a/r:c[2]",
        "/Q{urn:r}a[1]/Q{http://example.org/d/e}b[1]",
        "/r:a/b[1]",
    ] {
        assert_ne!(of(other), node, "{other}");
    }
    assert_ne!(of("/r:a/r:c[1]"), of("/r:a/o:c[1]"));

    // Only the prefixed spelling leaves out a position, and only the document element's.
    assert_eq!(of("/r:a"), "/{urn:r}a[1]");
    for as_written in [
        "/r:a/b",
        "/Q{urn:r}a",
        "/*:a[namespace-uri()='urn:r']",
        "/x:a",
        "7:44",
        "",
    ] {
        assert_eq!(of(as_written), as_written);
    }

    // A leading `:` is an empty prefix; the name after it is looked up as the document writes it.
    let bare = element_names(br#"<a xmlns="urn:d" xmlns:p="urn:p"><p:b/><b/></a>"#);
    let of_bare = |location| canonical(location, &bare);
    let node = "/{urn:d}a[1]/{urn:p}b[1]";
    assert_eq!(of_bare("/:a[1]/p:b[1]"), node);
    assert_eq!(of_bare("/Q{urn:d}a[1]/Q{urn:p}b[1]"), node);
    for other in [
        "/:a[1]/p:b[2]",
        "/:a[1]/:b[1]",
        "/:a[2]/p:b[1]",
        "/:x[1]/p:b[1]",
    ] {
        assert_ne!(of_bare(other), node, "{other}");
    }
    assert_eq!(of_bare("/:a[1]/:b[1]"), "/{urn:d}a[1]/{urn:d}b[1]");
}

#[test]
fn lines_waiting_for_a_ticket_are_counted_in_the_output() {
    assert_eq!(awaiting_line(0), None);
    assert_eq!(
        awaiting_line(13).as_deref(),
        Some("13 lines wait for an upstream ticket")
    );
}

#[test]
fn uncompared_findings_are_counted() {
    let recording = |profile: &str, findings: &[(&str, &str)]| Expectation {
        document: "docs/a.xml".to_owned(),
        manifest_sha256: manifest_sha256(),
        document_sha256: None,
        findings: findings
            .iter()
            .map(|(message_type, rule)| Finding {
                rule: rule.to_string(),
                location: String::new(),
                severity: "error".to_owned(),
                message_type: Some(message_type.to_string()),
            })
            .collect(),
        outcome: Outcome::Mustang {
            verdict: MustangVerdict::Invalid,
            profile: Some(profile.to_owned()),
        },
    };
    let split = |recorded: &Expectation| {
        let mut left_out = BTreeMap::new();
        let kept = compared(&SETUP, recorded, "CrossIndustryInvoice", &mut left_out).map(|kept| {
            let found = kept.findings.iter();
            let found = found.map(|f| (f.message_type.clone().expect("a type"), f.rule.clone()));
            (kept.outcome, found.collect::<Vec<_>>())
        });
        (kept, left_out)
    };
    let kept = |profile: &str, findings: &[(&str, &str)]| {
        let outcome = Outcome::Mustang {
            verdict: MustangVerdict::Invalid,
            profile: Some(profile.to_owned()),
        };
        let findings = findings.iter();
        let findings = findings.map(|(t, rule)| (t.to_string(), rule.to_string()));
        Some((outcome, findings.collect::<Vec<_>>()))
    };
    let counts = |counts: &[(&str, usize)]| {
        let counts = counts.iter();
        counts
            .map(|(kind, n)| (kind.to_string(), *n))
            .collect::<BTreeMap<_, _>>()
    };

    let stages = [("4", "A"), ("24", "B"), ("27", "C")];
    let mut mixed = stages.to_vec();
    mixed.extend([("10", ""), ("22", ""), ("25", ""), ("25", "")]);
    let (found, left_out) = split(&recording(&xrechnung(""), &mixed));
    assert_eq!(found, kept(&xrechnung(""), &stages));
    assert_eq!(left_out, counts(&[("10", 1), ("22", 1), ("25", 2)]));

    let (found, left_out) = split(&recording(EN, &[("4", "A"), ("27", "C")]));
    assert_eq!(found, kept(EN, &[("4", "A")]));
    assert_eq!(left_out, counts(&[("27", 1)]));

    let french = [("4", "BR-FR-05"), ("4", "BR-05")];
    let (found, left_out) = split(&recording(EN, &french));
    assert_eq!(found, kept(EN, &french[1..]));
    assert_eq!(left_out, counts(&[("BR-FR", 1)]));

    let mut after = vec![("18", "cvc-a")];
    after.extend(stages);
    let (found, left_out) = split(&recording(&xrechnung(""), &after));
    assert_eq!(found, kept(&xrechnung(""), &after[..1]));
    let expected = [
        ("24 after a schema error", 1),
        ("27 after a schema error", 1),
        ("4 after a schema error", 1),
    ];
    assert_eq!(left_out, counts(&expected));

    // The recorded profile is the document's identifier; the comparison names the key.
    let minimum = "urn:factur-x.eu:1p0:minimum";
    let (found, _) = split(&recording(minimum, &[]));
    let both = format!("{minimum} | urn:zugferd.de:2p0:minimum");
    assert_eq!(found, kept(&both, &[]));

    let unserved = format!("{EN}#compliant#urn:xoev-de:kosit:standard:xrechnung_2.4");
    assert_eq!(split(&recording(&unserved, &stages)), (None, counts(&[])));

    // An identifier is served per syntax: Factur-X has no UBL form.
    let served = |identifier: &str, root| {
        let recorded = recording(identifier, &[]);
        compared(&SETUP, &recorded, root, &mut BTreeMap::new()).is_some()
    };
    let extended = format!("{EN}#conformant#urn:factur-x.eu:1p0:extended");
    assert!(served(&extended, "CrossIndustryInvoice"));
    assert!(!served(&extended, "Invoice"));
    assert!(served(&xrechnung(""), "Invoice"));
    assert!(served(&xrechnung(""), "CreditNote"));

    // Without a recorded profile, a stop of Mustang leaves the document's own identifier.
    let ubl = format!(
        "<Invoice xmlns:cbc=\"urn:x\"><cbc:CustomizationID> {EN} </cbc:CustomizationID></Invoice>"
    );
    let cii = format!(
        "<rsm:X xmlns:rsm=\"urn:y\" xmlns:ram=\"urn:z\"><ram:GuidelineSpecifiedDocumentContextParameter>\
         <ram:ID>{EN}</ram:ID></ram:GuidelineSpecifiedDocumentContextParameter></rsm:X>"
    );
    assert_eq!(identifier(ubl.as_bytes()).as_deref(), Some(EN));
    assert_eq!(identifier(cii.as_bytes()).as_deref(), Some(EN));
    assert_eq!(identifier(b"<Invoice/>"), None);
    let named = |profile: Option<&str>, findings: &[(&str, &str)]| {
        let mut was = recording(EN, findings);
        was.outcome = Outcome::Mustang {
            verdict: MustangVerdict::Invalid,
            profile: profile.map(str::to_owned),
        };
        match name_stopped_profile(&was, ubl.as_bytes()).outcome {
            Outcome::Mustang { profile, .. } => profile,
            _ => unreachable!("a Mustang side"),
        }
    };
    let own = Some(EN.to_owned());
    assert_eq!(named(None, &[("18", "cvc-a")]), own);
    assert_eq!(named(None, &[("22", "")]), own);
    assert_eq!(named(None, &[("24", "BR-1")]), None);
    assert_eq!(
        named(Some("other"), &[("18", "cvc-a")]),
        Some("other".to_owned())
    );
}

/// Per earlier release: the Mustang release that bundled its rules, the pack built from them, the
/// first day of the pack's validity, the number of documents of that release's test resources, and
/// whether that Mustang reports a rule id for its Schematron findings.
const RELEASES: [(&str, &str, &str, usize, bool); 3] = [
    ("mustang-2.20.0", "facturx-1.07.3", "2024-09-18", 77, true),
    ("mustang-2.13.0", "facturx-1.0.06", "2022-03-01", 72, true),
    ("mustang-2.4.0", "facturx-1.0.05", "2020-03-24", 30, false),
];

#[test]
fn earlier_facturx_releases_equal_mustang() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let mut failures = Vec::new();
    for (reference, pack, start, count, rule_ids) in RELEASES {
        let started = Instant::now();
        let setup = Setup::new(vec![loaded_pack(&corpus, pack)], rule_ids);
        let recorded = release_recordings(&corpus, reference, Reference::Mustang)
            .unwrap_or_else(|e| panic!("{e}"));
        let samples = samples(&corpus, Some(reference));
        assert_eq!(samples.len(), count, "{reference}: documents");
        assert_eq!(recorded.len(), count, "{reference}: recordings");
        if !rule_ids {
            // This Mustang writes no rule id, so the comparison goes by severity and location.
            let ruled = recorded.iter().flat_map(|e| &e.findings).filter(|finding| {
                matches!(finding.message_type.as_deref(), Some("4" | "24" | "27"))
                    && !finding.rule.is_empty()
            });
            assert_eq!(
                ruled.count(),
                0,
                "{reference}: a Schematron finding with a rule"
            );
        }
        let run = compare_samples(&setup, &samples, &recorded, start, None);
        println!(
            "{reference}: compared {} documents, {} without a scenario for identifier and syntax, \
             uncompared findings per type {:?}, {} exception entries, {:.1} s",
            run.compared,
            run.set_aside,
            run.left_out,
            run.exceptions,
            started.elapsed().as_secs_f64()
        );
        failures.extend(run.failures.iter().map(|f| format!("{reference}: {f}")));
    }
    assert!(
        failures.is_empty(),
        "{} differences:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn earlier_facturx_without_recording_is_refused() {
    let corpus = Path::new(env!("CARGO_TARGET_TMPDIR")).join("facturx-without-recording");
    let _ = fs::remove_dir_all(&corpus);
    for (reference, ..) in RELEASES {
        let refused = |when: &str| match release_recordings(&corpus, reference, Reference::Mustang)
        {
            Err(error) => assert!(error.starts_with(reference), "{when}: {error}"),
            Ok(found) => panic!("{when}: {} documents accepted", found.len()),
        };
        refused("no tree");
        let tree = corpus.join("expectations/releases").join(reference);
        fs::create_dir_all(tree.join("mustang/samples")).expect("a directory");
        refused("no file");
    }
}

/// The first and last day of each Factur-X pack's validity, oldest first; the last has no end.
const PERIODS: [(&str, &str, Option<&str>); 4] = [
    ("facturx-1.0.05", "2020-03-24", Some("2022-02-28")),
    ("facturx-1.0.06", "2022-03-01", Some("2024-09-17")),
    ("facturx-1.07.3", "2024-09-18", Some("2026-01-14")),
    ("facturx-1.09.2", "2026-09-01", None),
];

/// The issue date a CII invoice states, as `YYYY-MM-DD`.
fn issue_date(bytes: &[u8]) -> Option<String> {
    let document = notar_xml::parse(bytes, &Default::default()).ok()?;
    let mut node = element_child(&document, document.root());
    for name in ["ExchangedDocument", "IssueDateTime", "DateTimeString"] {
        let is_named = |&child: &notar_xml::NodeId| {
            document.kind(child) == notar_xml::NodeKind::Element
                && document.local_name(child) == Some(name)
        };
        node = document.children(node).find(is_named)?;
    }
    let text = document.string_value(node);
    let text = text.trim();
    (text.len() == 8 && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| format!("{}-{}-{}", &text[..4], &text[4..6], &text[6..]))
}

/// The pack that judges a document dated `day`, and whether it has ended before that day.
fn expected_pack(day: &str) -> (&'static str, bool) {
    let begun = PERIODS.iter().rposition(|(_, start, _)| *start <= day);
    let (name, _, end) = PERIODS[begun.unwrap_or(0)];
    (name, end.is_some_and(|end| day > end))
}

#[test]
fn facturx_validity_boundaries() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let mut packs: Vec<RulePack> = PERIODS[..3]
        .iter()
        .map(|(name, ..)| loaded_pack(&corpus, name))
        .collect();
    let current = notar_rules::embedded()
        .iter()
        .find(|pack| pack.name == "facturx-1.09.2");
    packs.push(RulePack::load(current.expect("facturx-1.09.2 is embedded").files).expect("loads"));
    let setup = Setup::new(packs, true);

    // The days the cases below name: the boundaries, the gap before 2.5.2, and the open end.
    let days = [
        "2020-03-23",
        "2020-03-24",
        "2022-02-28",
        "2022-03-01",
        "2024-09-17",
        "2024-09-18",
        "2026-01-14",
        "2026-01-15",
        "2026-08-31",
        "2026-09-01",
    ];
    let samples = samples(&corpus, Some("mustang-2.20.0"));
    let recorded = release_recordings(&corpus, "mustang-2.20.0", Reference::Mustang)
        .unwrap_or_else(|e| panic!("{e}"));
    let en16931 = Some(EN.to_owned());
    let chosen = recorded.iter().find_map(|was| {
        let Outcome::Mustang { verdict, profile } = &was.outcome else {
            return None;
        };
        let issued = issue_date(samples.get(&was.document)?)?;
        let fits = *verdict == MustangVerdict::Valid && *profile == en16931;
        (fits && !days.contains(&issued.as_str())).then(|| (was.document.clone(), issued))
    });
    let (key, issued) = chosen.expect("a valid EN 16931 invoice dated on none of the days");
    let bytes = &samples[&key];

    let judge = |as_of: Option<&str>| {
        let report = validate(&setup, &key, bytes, as_of);
        let (pack, warning) = judged_by(&report);
        (pack.to_owned(), warning.map(str::to_owned))
    };
    for day in days {
        let (pack, expired) = expected_pack(day);
        let (judged, warning) = judge(Some(day));
        assert_eq!(judged, pack, "{key} on {day}");
        assert_eq!(warning.is_some(), expired, "{key} on {day}: {warning:?}");
        if let Some(warning) = warning {
            let end = PERIODS.iter().find(|p| p.0 == pack).and_then(|p| p.2);
            assert!(
                warning.contains(pack) && warning.contains(end.expect("an end")),
                "{warning}"
            );
        }
    }
    // Without a day, the issue date of the document chooses.
    let (pack, expired) = expected_pack(&issued);
    let (judged, warning) = judge(None);
    assert_eq!(
        (judged.as_str(), warning.is_some()),
        (pack, expired),
        "{key} dated {issued}"
    );
}

/// Compares every mutant with what Mustang recorded of it (below the corpus recordings, or those
/// of the earlier `release`); returns the differences, and the mutants recorded from other bytes,
/// as one text, or `None` when there is none.
fn compare_mutants(
    label: &str,
    corpus: &Path,
    release: Option<&str>,
    setup: &Setup,
    mutants: &BTreeMap<String, Vec<u8>>,
    as_of: &str,
) -> Option<String> {
    let started = Instant::now();
    let recorded = mutant_recordings(corpus, release, Reference::Mustang);
    let mut problems = stale(&recorded, mutants);
    let run = compare_samples(setup, mutants, &recorded, as_of, Some(label));
    println!(
        "{label}: compared {} mutants of {} recorded, {} set aside without a scenario for \
         identifier and syntax, uncompared findings per type {:?}, {} exception entries, \
         {} differences, {:.1} s",
        run.compared,
        recorded.len(),
        run.set_aside,
        run.left_out,
        run.exceptions,
        run.failures.len(),
        started.elapsed().as_secs_f64()
    );
    if let Some(line) = awaiting_line(run.awaiting) {
        println!("{label}: {line}");
    }
    problems.extend(run.failures);
    (!problems.is_empty()).then(|| format!("{label}:\n{}", problems.join("\n")))
}

#[test]
fn mutants_equal_mustang() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let current = ["facturx-1.09.2", "facturx-1.09.2-xrechnung-1.2-2.3"];
    let Some(set) = mutant_set(&corpus, Some("mutants-mustang"), &current) else {
        return;
    };
    let mut failures = Vec::new();
    let setup = current_setup(&corpus);
    failures.extend(compare_mutants(
        "mustang-2.26.0",
        &corpus,
        None,
        &setup,
        &set,
        "2026-09-01",
    ));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn mutants_equal_mustang_earlier_releases() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let mut failures = Vec::new();
    for (reference, pack, start, _, rule_ids) in RELEASES {
        let Some(set) = mutant_set(&corpus, None, &[pack]) else {
            return;
        };
        let setup = Setup::new(vec![loaded_pack(&corpus, pack)], rule_ids);
        failures.extend(compare_mutants(
            reference,
            &corpus,
            Some(reference),
            &setup,
            &set,
            start,
        ));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
