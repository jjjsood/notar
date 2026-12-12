//! Validates documents with the embedded rule packs and compares the reports end to end, the
//! XML schema stage included, with what the KoSIT validator recorded below
//! `$NOTAR_CORPUS/expectations`.

mod common;
#[path = "common/exceptions.rs"]
mod exceptions;
#[path = "common/mutants.rs"]
mod mutants;
#[path = "common/releases.rs"]
mod releases;
#[path = "common/schema_place.rs"]
mod schema_place;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};
use std::time::Instant;

use common::{
    Members, corpus_documents, corpus_root, field, files_below, fixed_clock, manifest_entries,
    manifest_sha256, pinned_members, sha256_hex,
};
use exceptions::{exceptions_for, exceptions_in};
use mutants::{mutant_recordings, mutant_set, par_map, stale};
use notar::{Date, Options, Report, RulePack, Severity, Stage, Validator, Verdict};
use notar_conformance::Verdict as Assessment;
use notar_conformance::{Expectation, Finding, Outcome, Reference, compare, read_reference};
use notar_xml::{Document, NodeId, NodeKind};
use releases::{judged_by, loaded_pack, release_recordings};
use schema_place::schema_place;

/// Scenario to rule to level, of a pack's scenarios.
type Levels = BTreeMap<String, BTreeMap<String, String>>;

/// The levels of the embedded XRechnung pack; the EN 16931 pack sets none.
fn levels() -> Levels {
    let pack = notar_rules::embedded()
        .iter()
        .find(|pack| pack.name.starts_with("xrechnung"))
        .expect("an XRechnung pack is embedded");
    let pack = notar_rules::Pack::load(pack.files).unwrap_or_else(|e| panic!("{e}"));
    pack.scenarios().custom_levels()
}

/// The report of `validator` for `bytes`, judged by the rules of the day `as_of` when it is given.
fn validate_with(validator: &Validator, key: &str, bytes: &[u8], as_of: Option<&str>) -> Report {
    let (now, zone) = fixed_clock();
    let mut options = Options::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    options.as_of = as_of.map(|day| Date::parse(day).unwrap_or_else(|| panic!("{day} is a date")));
    validator
        .validate(bytes, &options)
        .unwrap_or_else(|e| panic!("{key}: {e}"))
}

/// The validator of the embedded packs, loaded once for all tests.
fn embedded() -> &'static Validator {
    static VALIDATOR: LazyLock<Validator> =
        LazyLock::new(|| Validator::embedded().expect("the embedded packs load"));
    &VALIDATOR
}

fn validate(key: &str, bytes: &[u8]) -> Report {
    validate_with(embedded(), key, bytes, None)
}

/// The report as the KoSIT side of the comparison. KoSIT has no fatal level, and reports input
/// it does not read as one `generic-error`.
fn kosit_side(key: &str, report: &Report) -> Expectation {
    let findings = report.findings.iter().map(|finding| {
        let rule = match finding.rule.as_deref() {
            Some("XML-DOCTYPE" | "XML-WELL-FORMED") => "generic-error",
            rule => rule.unwrap_or(""),
        };
        let severity = match finding.severity {
            Severity::Fatal | Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Information => "information",
        };
        // KoSIT places a schema message by line and column, a Schematron message by XPath.
        let location = schema_place(finding).unwrap_or_else(|| finding.location.clone());
        Finding {
            rule: rule.to_owned(),
            severity: severity.to_owned(),
            location,
            message_type: None,
        }
    });
    let verdict = match report.verdict {
        Verdict::Invalid => Assessment::Reject,
        Verdict::Valid | Verdict::ValidWithWarnings => Assessment::Accept,
    };
    Expectation {
        document: key.to_owned(),
        manifest_sha256: manifest_sha256(),
        document_sha256: None,
        findings: findings.collect(),
        outcome: Outcome::Kosit {
            verdict,
            scenario: report.scenario.clone(),
            report: None,
        },
    }
}

/// Every corpus document's report, validated once for all tests.
fn actual(corpus: &Path) -> &'static [Expectation] {
    static ACTUAL: OnceLock<Vec<Expectation>> = OnceLock::new();
    ACTUAL.get_or_init(|| {
        corpus_documents(corpus)
            .iter()
            .map(|(key, bytes)| kosit_side(key, &validate(key, bytes)))
            .collect()
    })
}

/// The corpus and its KoSIT recordings; `None`, after a `skipped:` line, without them.
fn recordings() -> Option<(PathBuf, Vec<Expectation>)> {
    let corpus = corpus_root()?;
    let root = corpus.join("expectations");
    if !root.join("kosit").is_dir() {
        eprintln!("skipped: no recorded kosit tree below {}", root.display());
        return None;
    }
    let recorded = read_reference(&root, Reference::Kosit, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded tree refused: {e}"));
    Some((corpus, recorded))
}

/// How many of `expectations` name the scenario KoSIT matched.
fn with_scenario(expectations: &[Expectation]) -> usize {
    expectations
        .iter()
        .filter(|e| {
            matches!(
                &e.outcome,
                Outcome::Kosit {
                    scenario: Some(_),
                    ..
                }
            )
        })
        .count()
}

#[test]
fn pipeline_equals_kosit() {
    let started = Instant::now();
    let Some((corpus, recorded)) = recordings() else {
        return;
    };
    let actual = actual(&corpus);

    let exceptions = exceptions_for(&recorded, actual);
    let differences =
        compare(&recorded, actual, &levels(), &exceptions).unwrap_or_else(|e| panic!("{e}"));
    let with_scenario = with_scenario(&recorded);
    println!(
        "compared {} documents, {with_scenario} with a scenario, {} exception entries, {:.1} s",
        recorded.len(),
        exceptions.len(),
        started.elapsed().as_secs_f64()
    );
    let listed: Vec<String> = differences.iter().map(ToString::to_string).collect();
    assert!(differences.is_empty(), "{}", listed.join("\n"));
}

#[test]
fn custom_levels_are_checked() {
    let Some((corpus, recorded)) = recordings() else {
        return;
    };
    let levels = levels();
    let relevelled: Vec<(&String, &Finding)> = recorded
        .iter()
        .filter_map(|expectation| {
            let Outcome::Kosit { scenario, .. } = &expectation.outcome else {
                return None;
            };
            Some((expectation, levels.get(scenario.as_ref()?)?))
        })
        .flat_map(|(expectation, custom)| {
            let moved = expectation.findings.iter().filter(|finding| {
                custom
                    .get(&finding.rule)
                    .is_some_and(|level| *level != finding.severity)
            });
            moved.map(|finding| (&expectation.document, finding))
        })
        .collect();
    println!("{} recorded findings re-levelled", relevelled.len());
    let &(document, finding) = relevelled.first().expect("a re-levelled recorded finding");

    let mut planted = actual(&corpus).to_vec();
    let put_back = planted
        .iter_mut()
        .find(|expectation| expectation.document == *document)
        .and_then(|e| e.findings.iter_mut().find(|f| f.rule == finding.rule))
        .expect("the report holds the re-levelled rule");
    put_back.severity.clone_from(&finding.severity);
    let differences = compare(&recorded, &planted, &levels, &[]).unwrap_or_else(|e| panic!("{e}"));
    let named: Vec<(&String, &String)> = differences
        .iter()
        .map(|difference| (&difference.document, &difference.rule))
        .collect();
    assert_eq!(named, [(document, &finding.rule)]);
}

#[test]
fn schema_finding_difference_is_reported() {
    let found = |rule: &str, column| notar::Finding {
        line: Some(7),
        column: Some(column),
        ..notar::Finding::new(
            Some(rule.to_owned()),
            Severity::Fatal,
            "/*:a[namespace-uri()='urn:x'][1]".to_owned(),
            String::new(),
        )
    };
    let recorded_finding = |rule: &str| Finding {
        rule: rule.to_owned(),
        severity: "error".to_owned(),
        location: "7:44".to_owned(),
        message_type: None,
    };
    let (value, content) = ("cvc-datatype-valid.1.2.1", "cvc-complex-type.2.2");
    let recorded = [Expectation {
        document: "docs/a.xml".to_owned(),
        manifest_sha256: manifest_sha256(),
        document_sha256: None,
        findings: vec![recorded_finding(value), recorded_finding(content)],
        outcome: Outcome::Kosit {
            verdict: Assessment::Reject,
            scenario: Some("S".to_owned()),
            report: None,
        },
    }];
    let differing = |findings| {
        let report = Report::new(
            Stage::Rules,
            Some("S".to_owned()),
            false,
            findings,
            Vec::new(),
        );
        let actual = [kosit_side("docs/a.xml", &report)];
        let differences =
            compare(&recorded, &actual, &BTreeMap::new(), &[]).unwrap_or_else(|e| panic!("{e}"));
        let named = differences.into_iter().map(|d| (d.document, d.rule));
        named.collect::<Vec<_>>()
    };
    let one = |rule: &str| [("docs/a.xml".to_owned(), rule.to_owned())];

    let same = [found(content, 44), found(value, 44)];
    assert_eq!(differing(same.to_vec()), []);
    assert_eq!(differing(vec![found(content, 44)]), one(value));
    let mut twice = same.to_vec();
    twice.push(found(value, 44));
    assert_eq!(differing(twice), one(value));
    assert_eq!(
        differing(vec![found(content, 44), found(value, 45)]),
        one(value)
    );
}

/// KoSIT's recordings of the checked-in documents in `tests/data/<directory>`; `None`, after a
/// `skipped:` line, without the corpus.
fn recorded_documents(directory: &str) -> Option<Vec<Expectation>> {
    let root = corpus_root()?.join("expectations/documents");
    assert!(
        root.join("kosit").join(directory).is_dir(),
        "no recording of the {directory} inputs below {}; record them with \
         `tools/record/kosit.py --documents crates/notar-conformance/tests/data/{directory}`",
        root.display()
    );
    let mut recorded = read_reference(&root, Reference::Kosit, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded tree refused: {e}"));
    let prefix = format!("{directory}/");
    recorded.retain(|expectation| expectation.document.starts_with(&prefix));
    Some(recorded)
}

#[test]
fn schema_invalid_documents_equal_kosit() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/schema-invalid");
    let mut files = Vec::new();
    files_below(&directory, &mut files);
    files.retain(|path| path.extension().is_some_and(|e| e == "xml"));
    files.sort();
    assert!(!files.is_empty(), "{}: no documents", directory.display());
    let actual: Vec<Expectation> = files
        .iter()
        .map(|path| {
            let name = path.file_name().expect("a file").to_string_lossy();
            let key = format!("schema-invalid/{name}");
            let bytes = fs::read(path).unwrap_or_else(|e| panic!("{key}: {e}"));
            let report = validate(&key, &bytes);
            assert_eq!(report.verdict, Verdict::Invalid, "{key}");
            assert!(report.scenario.is_some(), "{key}: no scenario");
            let placed = |f: &notar::Finding| f.line.is_some() && f.column.is_some();
            assert!(
                !report.findings.is_empty() && report.findings.iter().all(placed),
                "{key}: {:?}",
                report.findings
            );
            kosit_side(&key, &report)
        })
        .collect();

    let Some(recorded) = recorded_documents("schema-invalid") else {
        return;
    };
    let exceptions = exceptions_for(&recorded, &actual);
    let differences =
        compare(&recorded, &actual, &levels(), &exceptions).unwrap_or_else(|e| panic!("{e}"));

    let verdict = |e: &Expectation| match &e.outcome {
        Outcome::Kosit { verdict, .. } => Some(*verdict),
        _ => None,
    };
    let places = |e: &Expectation| {
        let places = e.findings.iter();
        let mut places: Vec<(String, String)> = places
            .map(|f| (f.rule.clone(), f.location.clone()))
            .collect();
        places.sort();
        places
    };
    // Sorted, so equal code lists are equal counts per code.
    let codes = |e: &Expectation| places(e).into_iter().map(|p| p.0).collect::<Vec<_>>();
    let pairs: Vec<(&Expectation, &Expectation)> = actual
        .iter()
        .filter_map(|is| {
            let was = recorded.iter().find(|was| was.document == is.document)?;
            Some((was, is))
        })
        .collect();
    let equal = |same: &dyn Fn(&Expectation, &Expectation) -> bool| {
        pairs.iter().filter(|(was, is)| same(was, is)).count()
    };
    println!(
        "schema findings: {} documents compared, equal in verdict {}, in count per code {}, \
         in every location {}",
        pairs.len(),
        equal(&|was, is| verdict(was) == verdict(is)),
        equal(&|was, is| codes(was) == codes(is)),
        equal(&|was, is| places(was) == places(is)),
    );
    let listed: Vec<String> = differences.iter().map(ToString::to_string).collect();
    assert!(differences.is_empty(), "{}", listed.join("\n"));
}

#[test]
fn doctype_documents_equal_kosit() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/doctype");
    let actual = ["bare.xml", "external-entity.xml", "internal-subset.xml"].map(|name| {
        let key = format!("doctype/{name}");
        let bytes = fs::read(directory.join(name)).unwrap_or_else(|e| panic!("{key}: {e}"));
        let report = validate(&key, &bytes);
        // The comparison maps both parse failures alike, so the rule is checked here.
        let found: Vec<_> = report
            .findings
            .iter()
            .map(|finding| (finding.rule.as_deref(), finding.severity))
            .collect();
        assert_eq!(found, [(Some("XML-DOCTYPE"), Severity::Fatal)], "{key}");
        kosit_side(&key, &report)
    });

    let Some(recorded) = recorded_documents("doctype") else {
        return;
    };
    let differences =
        compare(&recorded, &actual, &BTreeMap::new(), &[]).unwrap_or_else(|e| panic!("{e}"));
    let listed: Vec<String> = differences.iter().map(ToString::to_string).collect();
    assert!(differences.is_empty(), "{}", listed.join("\n"));
}

/// An earlier XRechnung release: the pin of its KoSIT configuration, its XRechnung pack, the first
/// and last day of that pack's validity with the day before and the day after, and the number of
/// documents of its test suite.
struct Release {
    configuration: &'static str,
    pack: &'static str,
    start: &'static str,
    end: &'static str,
    before: &'static str,
    after: &'static str,
    documents: usize,
}

const RELEASES: [Release; 3] = [
    Release {
        configuration: "xrechnung-config-2021-11-15",
        pack: "xrechnung-2.1.1+kosit-2021-11-15",
        start: "2022-02-01",
        end: "2022-07-31",
        before: "2022-01-31",
        after: "2022-08-01",
        documents: 63,
    },
    Release {
        configuration: "xrechnung-config-2022-11-15",
        pack: "xrechnung-2.2.0+kosit-2022-11-15",
        start: "2022-11-15",
        end: "2023-07-31",
        before: "2022-11-14",
        after: "2023-08-01",
        documents: 69,
    },
    Release {
        configuration: "xrechnung-config-2023-05-12",
        pack: "xrechnung-2.3.1+kosit-2023-05-12",
        start: "2023-08-01",
        end: "2024-01-31",
        before: "2023-07-31",
        after: "2024-02-01",
        documents: 70,
    },
];
/// The packs of the earlier releases as `--load-only` wrote them below the corpus.
const EARLIER_PACKS: [&str; 6] = [
    "en16931-1.3.6a+kosit-2021-11-15",
    "xrechnung-2.1.1+kosit-2021-11-15",
    "en16931-1.3.7+kosit-2022-11-15",
    "xrechnung-2.2.0+kosit-2022-11-15",
    "en16931-1.3.9+kosit-2023-05-12",
    "xrechnung-2.3.1+kosit-2023-05-12",
];

/// A validator over the embedded packs and the six earlier ones, and the custom levels of each
/// earlier pack by name.
fn earlier(corpus: &Path) -> &'static (Validator, BTreeMap<&'static str, Levels>) {
    static EARLIER: OnceLock<(Validator, BTreeMap<&'static str, Levels>)> = OnceLock::new();
    EARLIER.get_or_init(|| {
        let mut levels = BTreeMap::new();
        let packs: Vec<RulePack> = EARLIER_PACKS
            .iter()
            .map(|&name| {
                let pack = loaded_pack(corpus, name);
                levels.insert(name, pack.scenarios().custom_levels());
                pack
            })
            .collect();
        let validator = Validator::embedded_with(packs).expect("the packs' periods do not meet");
        (validator, levels)
    })
}

/// The XML members of the test suite of `configuration`, named `<suite id>/<member>`.
fn release_documents(corpus: &Path, configuration: &str) -> Members {
    let mut documents = Members::new();
    for entry in manifest_entries() {
        if entry["kind"] != "release test corpus" || entry["configuration"] != configuration {
            continue;
        }
        for (member, bytes) in pinned_members(corpus, &entry) {
            if member.ends_with(".xml") {
                documents.insert(format!("{}/{member}", field(&entry, "id")), bytes);
            }
        }
    }
    documents
}

#[test]
fn earlier_xrechnung_versions_equal_kosit() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let (validator, levels) = earlier(&corpus);
    for release in &RELEASES {
        let Release {
            configuration,
            pack,
            start,
            documents: count,
            ..
        } = *release;
        let started = Instant::now();
        let recorded = release_recordings(&corpus, configuration, Reference::Kosit)
            .unwrap_or_else(|e| panic!("{e}"));
        let documents = release_documents(&corpus, configuration);
        assert_eq!(documents.len(), count, "{configuration}: documents");
        assert_eq!(recorded.len(), count, "{configuration}: recordings");
        let actual: Vec<Expectation> = documents
            .iter()
            .map(|(key, bytes)| {
                let report = validate_with(validator, key, bytes, Some(start));
                if let Some(judged) = &report.pack {
                    assert_eq!(judged.name, pack, "{key}");
                }
                kosit_side(key, &report)
            })
            .collect();

        let exceptions = exceptions_for(&recorded, &actual);
        let levels = levels.get(pack).expect("levels of every earlier pack");
        let differences =
            compare(&recorded, &actual, levels, &exceptions).unwrap_or_else(|e| panic!("{e}"));
        let with_scenario = with_scenario(&actual);
        println!(
            "{configuration}: compared {} documents, {with_scenario} with a scenario, {} exception \
             entries, {} differences, {:.1} s",
            recorded.len(),
            exceptions.len(),
            differences.len(),
            started.elapsed().as_secs_f64()
        );
        let listed: Vec<String> = differences.iter().map(ToString::to_string).collect();
        assert!(
            differences.is_empty(),
            "{configuration}:\n{}",
            listed.join("\n")
        );
    }
}

#[test]
fn earlier_version_without_recording_is_refused() {
    let corpus = Path::new(env!("CARGO_TARGET_TMPDIR")).join("earlier-without-recording");
    let _ = fs::remove_dir_all(&corpus);
    for Release { configuration, .. } in &RELEASES {
        let refused =
            |when: &str| match release_recordings(&corpus, configuration, Reference::Kosit) {
                Err(error) => assert!(error.starts_with(*configuration), "{when}: {error}"),
                Ok(found) => panic!("{when}: {} documents accepted", found.len()),
            };
        refused("no tree");
        let tree = corpus.join("expectations/releases").join(configuration);
        fs::create_dir_all(tree.join("kosit/suite/instances")).expect("a directory");
        refused("no file");
    }
}

/// The first document under `prefix` that KoSIT accepted with a scenario named `scenario...`.
fn first_accepted<'a>(recorded: &'a [Expectation], prefix: &str, scenario: &str) -> &'a str {
    let accepted = |e: &&Expectation| match &e.outcome {
        Outcome::Kosit {
            verdict: Assessment::Accept,
            scenario: Some(name),
            ..
        } => e.document.starts_with(prefix) && name.starts_with(scenario),
        _ => false,
    };
    let found = recorded.iter().find(accepted);
    &found
        .unwrap_or_else(|| panic!("no accepted {prefix} document of {scenario}"))
        .document
}

/// The bytes of the test document `key`, `<manifest id>/<member>`.
fn pinned_document(corpus: &Path, key: &str) -> Vec<u8> {
    let (id, member) = key.split_once('/').expect("<manifest id>/<member>");
    let entries = manifest_entries();
    let mut members = pinned_members(corpus, common::entry(&entries, id));
    members
        .remove(member)
        .unwrap_or_else(|| panic!("{key}: no such member"))
}

#[test]
fn earlier_xrechnung_period_boundaries() {
    let Some((corpus, recorded)) = recordings() else {
        return;
    };
    let (validator, _) = earlier(&corpus);
    let judge = |key: &str, bytes: &[u8], day: &str| {
        let report = validate_with(validator, key, bytes, Some(day));
        let (pack, warning) = judged_by(&report);
        (pack.to_owned(), warning.map(str::to_owned))
    };

    for Release {
        configuration,
        pack,
        start,
        end,
        before,
        after,
        ..
    } in RELEASES
    {
        let suite = release_recordings(&corpus, configuration, Reference::Kosit)
            .unwrap_or_else(|e| panic!("{e}"));
        let key = first_accepted(&suite, "", "EN16931 XRechnung");
        let bytes = pinned_document(&corpus, key);
        for day in [before, start, end] {
            assert_eq!(
                judge(key, &bytes, day),
                (pack.to_owned(), None),
                "{key} on {day}"
            );
        }
        let (judged, warning) = judge(key, &bytes, after);
        assert_eq!(judged, pack, "{key} on {after}");
        let warning = warning.unwrap_or_else(|| panic!("{key} on {after}: no PACK-EXPIRED"));
        assert!(warning.contains(pack) && warning.contains(end), "{warning}");
    }

    // A document of XRechnung 3.0 stays with its own line whatever its date.
    let key = first_accepted(
        &recorded,
        "xrechnung-testsuite-2026-08-31/",
        "EN16931 XRechnung",
    );
    let bytes = pinned_document(&corpus, key);
    let judged = judge(key, &bytes, "2023-12-01");
    assert_eq!(
        judged,
        ("xrechnung-3.0.2+kosit-2026-08-31".to_owned(), None),
        "{key}"
    );

    // A plain EN 16931 document goes to the EN 16931 pack whose period covers the day.
    let key = first_accepted(&recorded, "cen-testfiles-1.3.16/", "EN16931 (");
    let bytes = pinned_document(&corpus, key);
    for (day, pack, expired) in [
        ("2022-02-01", "en16931-1.3.6a+kosit-2021-11-15", false),
        ("2023-07-31", "en16931-1.3.7+kosit-2022-11-15", false),
        ("2023-08-01", "en16931-1.3.9+kosit-2023-05-12", false),
        ("2024-02-01", "en16931-1.3.9+kosit-2023-05-12", true),
        ("2026-09-01", "en16931-1.3.16+kosit-2026-08-31", false),
    ] {
        let (judged, warning) = judge(key, &bytes, day);
        assert_eq!(
            (judged.as_str(), warning.is_some()),
            (pack, expired),
            "{key} on {day}"
        );
    }
}

/// Compares `side` of every mutant with what KoSIT recorded of it (below the corpus recordings, or
/// those of the earlier `release`); returns the differences, and the mutants recorded from other
/// bytes, as one text, or `None` when there is none.
fn compare_mutants(
    label: &str,
    corpus: &Path,
    release: Option<&str>,
    mutants: &Members,
    levels: &Levels,
    side: impl Fn(&str, &[u8]) -> Expectation + Sync,
) -> Option<String> {
    let started = Instant::now();
    let recorded = mutant_recordings(corpus, release, Reference::Kosit);
    let mut problems = stale(&recorded, mutants);
    let items: Vec<(&String, &Vec<u8>)> = mutants.iter().collect();
    let actual = par_map(&items, |(key, bytes)| side(key, bytes));
    let exceptions = exceptions_in(Some(label), &recorded, &actual);
    let differences =
        compare(&recorded, &actual, levels, &exceptions).unwrap_or_else(|e| panic!("{label}: {e}"));
    println!(
        "{label}: compared {} mutants of {} recorded, {} exception entries, {} differences, \
         {:.1} s",
        actual.len(),
        recorded.len(),
        exceptions.len(),
        differences.len(),
        started.elapsed().as_secs_f64()
    );
    problems.extend(differences.iter().map(ToString::to_string));
    (!problems.is_empty()).then(|| format!("{label}:\n{}", problems.join("\n")))
}

/// The two packs of an earlier release, its XRechnung pack and the EN 16931 pack of the same
/// configuration date.
fn release_packs(release: &Release) -> [&'static str; 2] {
    let date = release
        .configuration
        .trim_start_matches("xrechnung-config-");
    let en16931 = EARLIER_PACKS
        .iter()
        .find(|pack| pack.starts_with("en16931") && pack.ends_with(date))
        .expect("an EN 16931 pack of the configuration date");
    [release.pack, en16931]
}

#[test]
fn mutants_equal_kosit() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let current = [
        "xrechnung-3.0.2+kosit-2026-08-31",
        "en16931-1.3.16+kosit-2026-08-31",
    ];
    let Some(set) = mutant_set(&corpus, Some("mutants-kosit"), &current) else {
        return;
    };
    let mut failures = Vec::new();
    failures.extend(compare_mutants(
        "KoSIT 2026-08-31",
        &corpus,
        None,
        &set,
        &levels(),
        |key, bytes| kosit_side(key, &validate(key, bytes)),
    ));
    let (validator, earlier_levels) = earlier(&corpus);
    for release in &RELEASES {
        let set = mutant_set(&corpus, None, &release_packs(release)).expect("the mutants");
        failures.extend(compare_mutants(
            release.configuration,
            &corpus,
            Some(release.configuration),
            &set,
            earlier_levels
                .get(release.pack)
                .expect("levels of every earlier pack"),
            |key, bytes| {
                kosit_side(
                    key,
                    &validate_with(validator, key, bytes, Some(release.start)),
                )
            },
        ));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const VARL: &str = "http://www.xoev.de/de/validator/varl/1";
const SCENARIOS: &str = "http://www.xoev.de/de/validator/framework/1/scenarios";

fn expanded(namespace: Option<&str>, local: &str) -> String {
    match namespace {
        Some(VARL) => format!("rep:{local}"),
        Some(SCENARIOS) => format!("s:{local}"),
        Some(namespace) => format!("Q{{{namespace}}}{local}"),
        None => local.to_owned(),
    }
}

/// What the recorder replaces by a token inside `rep:explanation`, as Notar's own report holds it:
/// (text, token) pairs, longest text first.
type Replacements = Vec<(String, &'static str)>;

fn children_named<'a>(
    doc: &'a Document,
    node: NodeId,
    local: &'a str,
) -> impl Iterator<Item = NodeId> + 'a {
    doc.children(node).filter(move |&child| {
        doc.kind(child) == NodeKind::Element && doc.local_name(child) == Some(local)
    })
}

/// `timestamp` as the explanation prints it, `<day>.<month>.<year> <hour>:<minute>:<second>`.
fn printed(timestamp: &str) -> String {
    let number = |range: std::ops::Range<usize>| {
        timestamp[range]
            .parse::<u32>()
            .expect("a dateTime of this format")
    };
    assert_eq!(timestamp.as_bytes()[10], b'T', "{timestamp}");
    format!(
        "{}.{}.{} {}:{}:{}",
        number(8..10),
        number(5..7),
        number(0..4),
        number(11..13),
        &timestamp[14..16],
        &timestamp[17..19]
    )
}

fn replacements(doc: &Document, root: NodeId) -> Replacements {
    let text_of = |node: Option<NodeId>| doc.string_value(node.expect("an element")).into_owned();
    let engine = children_named(doc, root, "engine").next();
    let name = children_named(doc, engine.expect("an engine"), "name").next();
    let timestamp = text_of(children_named(doc, root, "timestamp").next());
    let mut found = vec![
        (text_of(name), "KoSIT Validator"),
        (printed(&timestamp), "1.1.1970 0:00:00"),
    ];
    let scenario = ["scenarioMatched", "noScenarioMatched"]
        .into_iter()
        .find_map(|local| children_named(doc, root, local).next());
    let scenario = scenario.expect("a scenario element");
    for step in children_named(doc, scenario, "validationStepResult") {
        let syntax = doc.attributes(step).any(|a| {
            doc.local_name(a) == Some("id") && matches!(doc.value(a), Some("val-xsd" | "val-xml"))
        });
        for message in children_named(doc, step, "message").filter(|_| syntax) {
            let text = doc.string_value(message).into_owned();
            let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
            found.extend([(text, "[message text]"), (collapsed, "[message text]")]);
        }
    }
    found.retain(|(text, _)| !text.is_empty());
    found.sort_by_key(|(text, _)| std::cmp::Reverse(text.len()));
    found
}

fn replaced(value: &str, inside: bool, replace: &Replacements) -> String {
    let mut value = value.to_owned();
    if inside {
        for (text, token) in replace {
            value = value.replace(text.as_str(), token);
        }
    }
    value
}

/// The lines of the element `node` and below: its path by expanded names with the position among
/// siblings of one name, its attributes in name order, and its text where it is not blank. The
/// values the recorder replaces by tokens are set to them. `syntax_step` tells that the parent is
/// a `val-xsd` or `val-xml` step result; `inside` that `node` is in `rep:explanation`, where
/// `replace` holds the values Notar's report has in place of the tokens.
fn flatten_element(
    doc: &Document,
    node: NodeId,
    (parent, place): (&str, usize),
    (syntax_step, inside): (bool, bool),
    replace: &Replacements,
    lines: &mut Vec<String>,
) {
    let local = doc.local_name(node).expect("an element has a name");
    let name = expanded(doc.namespace_uri(node), local);
    let inside = inside || name == "rep:explanation";
    let path = format!("{parent}/{name}[{place}]");
    lines.push(path.clone());
    let mut attributes: Vec<(String, String)> = doc
        .attributes(node)
        .map(|attribute| {
            let local = doc.local_name(attribute).expect("an attribute has a name");
            let name = expanded(doc.namespace_uri(attribute), local);
            let value = doc.string_value(attribute);
            (name, replaced(&value, inside, replace))
        })
        .collect();
    attributes.sort();
    lines.extend(attributes.iter().map(|(n, v)| format!("{path}/@{n} = {v}")));
    let text: String = doc
        .children(node)
        .filter(|&child| doc.kind(child) == NodeKind::Text)
        .filter_map(|child| doc.value(child))
        .collect();
    let text = replaced(&text, inside, replace);
    if !text.trim().is_empty() {
        let token = match path.as_str() {
            "/rep:report[1]/rep:timestamp[1]" => Some("1970-01-01T00:00:00Z"),
            "/rep:report[1]/rep:engine[1]/rep:name[1]" => Some("KoSIT Validator"),
            _ if syntax_step && name == "rep:message" => Some("[message text]"),
            _ => None,
        };
        lines.push(format!("{path}#text = {}", token.unwrap_or(&text)));
    }
    let is_syntax_step =
        |(n, v): &(String, String)| n == "id" && matches!(v.as_str(), "val-xsd" | "val-xml");
    let below = name == "rep:validationStepResult" && attributes.iter().any(is_syntax_step);
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for child in doc
        .children(node)
        .filter(|&c| doc.kind(c) == NodeKind::Element)
    {
        let local = doc.local_name(child).expect("an element has a name");
        let count = counts
            .entry(expanded(doc.namespace_uri(child), local))
            .or_insert(0);
        *count += 1;
        flatten_element(doc, child, (&path, *count), (below, inside), replace, lines);
    }
}

/// The lines of a report; Notar's own report gets the tokens of the recording in `rep:explanation`.
fn flatten(report: &str, side: &str, key: &str) -> Vec<String> {
    let parsed = notar_xml::parse(report.as_bytes(), &notar_xml::Options::default());
    let doc = parsed.unwrap_or_else(|e| panic!("{key}: the {side} report does not parse: {e}"));
    let root = doc
        .children(doc.root())
        .find(|&node| doc.kind(node) == NodeKind::Element)
        .expect("a parsed document has a root element");
    let replace = if side == "Notar" {
        replacements(&doc, root)
    } else {
        Vec::new()
    };
    let mut lines = Vec::new();
    flatten_element(&doc, root, ("", 1), (false, false), &replace, &mut lines);
    lines
}

/// The first line at which the reports differ, `None` when they are equal.
fn first_difference(key: &str, notar: &str, recorded: &str) -> Option<String> {
    let (ours, theirs) = (
        flatten(notar, "Notar", key),
        flatten(recorded, "recorded", key),
    );
    let missing = "<nothing>";
    (0..ours.len().max(theirs.len())).find_map(|at| {
        let (a, b) = (ours.get(at), theirs.get(at));
        (a != b).then(|| {
            format!(
                "{key}: line {at}\n  notar:    {}\n  recorded: {}",
                a.map_or(missing, String::as_str),
                b.map_or(missing, String::as_str)
            )
        })
    })
}

#[test]
fn explanation_is_compared_with_the_recorded_tokens_in_place() {
    let report = |engine: &str, time: &str, message: &str, text: &str| {
        format!(
            "<rep:report xmlns:rep=\"{VARL}\"><rep:engine><rep:name>{engine}</rep:name></rep:engine>\
             <rep:timestamp>2026-03-15T10:30:00-05:00</rep:timestamp><rep:noScenarioMatched>\
             <rep:validationStepResult id=\"val-xml\"><rep:message>{message}</rep:message>\
             </rep:validationStepResult></rep:noScenarioMatched><rep:assessment><rep:reject>\
             <rep:explanation><p xmlns=\"http://www.w3.org/1999/xhtml\" a=\"{engine}\">\
             {time} {message} {text}</p></rep:explanation></rep:reject></rep:assessment></rep:report>"
        )
    };
    let ours = report("Notar 1", "15.3.2026 10:30:00", "bad  text", "same");
    let recorded = report(
        "KoSIT Validator",
        "1.1.1970 0:00:00",
        "[message text]",
        "same",
    );
    assert_eq!(first_difference("a", &ours, &recorded), None);
    let other = report(
        "KoSIT Validator",
        "1.1.1970 0:00:00",
        "[message text]",
        "other",
    );
    let difference = first_difference("a", &ours, &other).expect("the text differs");
    assert!(
        difference.contains("same") && difference.contains("other"),
        "{difference}"
    );
}

/// A document with what KoSIT recorded of it: the bytes, `None` when they are missing, and the
/// recorded report.
struct Recorded {
    key: String,
    bytes: Option<Vec<u8>>,
    report: Option<String>,
}

fn recorded_reports(
    recorded: &[Expectation],
    bytes: impl Fn(&str) -> Option<Vec<u8>>,
) -> Vec<Recorded> {
    let report = |expectation: &Expectation| match &expectation.outcome {
        Outcome::Kosit { report, .. } => report.clone(),
        _ => None,
    };
    recorded
        .iter()
        .map(|expectation| Recorded {
            key: expectation.document.clone(),
            bytes: bytes(&expectation.document),
            report: report(expectation),
        })
        .collect()
}

#[test]
fn kosit_report_xml_equals_kosit() {
    let started = Instant::now();
    let Some((corpus, recorded)) = recordings() else {
        return;
    };
    let documents = corpus_documents(&corpus);
    let mut items = recorded_reports(&recorded, |key| documents.get(key).cloned());
    let mut named = recorded.clone();
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    for directory in ["doctype", "schema-invalid"] {
        let held = recorded_documents(directory).expect("the corpus is present");
        items.extend(recorded_reports(&held, |key| fs::read(data.join(key)).ok()));
        named.extend(held);
    }
    let current = [
        "xrechnung-3.0.2+kosit-2026-08-31",
        "en16931-1.3.16+kosit-2026-08-31",
    ];
    if let Some(set) = mutant_set(&corpus, Some("mutants-kosit"), &current) {
        let mut held = mutant_recordings(&corpus, None, Reference::Kosit);
        held.retain(|expectation| set.contains_key(&expectation.document));
        items.extend(recorded_reports(&held, |key| set.get(key).cloned()));
        named.extend(held);
    }
    // The mutants are compared under the label of the current configuration.
    let excepted: BTreeSet<String> = [None, Some("KoSIT 2026-08-31")]
        .into_iter()
        .flat_map(|release| exceptions_in(release, &named, &[]))
        .map(|entry| entry.document)
        .collect();
    let (skipped, items): (Vec<_>, Vec<_>) = items
        .into_iter()
        .partition(|item| excepted.contains(&item.key));

    let (now, zone) = fixed_clock();
    let mut options = Options::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    let differences = par_map(&items, |item| {
        let Some(bytes) = &item.bytes else {
            return Some(format!("{}: no document to validate", item.key));
        };
        let Some(recorded) = &item.report else {
            return Some(format!("{}: no recorded report", item.key));
        };
        let result = embedded().kosit_report(bytes, &item.key, &options);
        let (_, text) = result.unwrap_or_else(|e| panic!("{}: {e}", item.key));
        first_difference(&item.key, &text, recorded)
    });
    let differences: Vec<String> = differences.into_iter().flatten().collect();
    println!(
        "compared {} reports, skipped {} named by an exception entry, {} differing, {:.1} s",
        items.len(),
        skipped.len(),
        differences.len(),
        started.elapsed().as_secs_f64()
    );
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

#[test]
fn mutant_recording_is_complete() {
    let corpus = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mutant-recording");
    let _ = fs::remove_dir_all(&corpus);
    let mutants = corpus.join("mutants");
    let files = [
        ("mutants-kosit/s/a.xml", "<a/>", &[("p1", "CII")][..]),
        ("mutants-kosit/s/b.xml", "<b/>", &[]),
        ("mutants-mustang/s/c.xml", "<c/>", &[("p1", "UBL")]),
        ("mutants-mustang/s/d.xml", "<d/>", &[("p2", "UBL")]),
    ];
    let mut index = Vec::new();
    for (key, text, claims) in files {
        let path = mutants.join(key);
        fs::create_dir_all(path.parent().expect("a directory")).expect("a directory");
        fs::write(&path, text).expect("a mutant");
        let claims: Vec<_> = claims.iter().map(|(pack, syntax)| [pack, syntax]).collect();
        index.push(serde_json::json!({"key": key, "claims": claims}));
    }
    fs::write(
        mutants.join("index.json"),
        serde_json::to_vec(&index).expect("json"),
    )
    .expect("index");

    // The own directory whole, plus the other directory's mutants that claim a compared pack.
    let keys = |own, packs: &[&str]| -> Vec<String> {
        mutant_set(&corpus, own, packs)
            .expect("mutants")
            .into_keys()
            .collect()
    };
    assert_eq!(
        keys(Some("mutants-kosit"), &["p1"]),
        [
            "mutants-kosit/s/a.xml",
            "mutants-kosit/s/b.xml",
            "mutants-mustang/s/c.xml"
        ]
    );
    assert_eq!(keys(None, &["p2"]), ["mutants-mustang/s/d.xml"]);
    assert_eq!(keys(Some("mutants-kosit"), &[]).len(), 2);
    assert!(mutant_set(&corpus.join("none"), None, &["p1"]).is_none());

    // A recording with its mutant's digest is current; one added, one removed and one changed
    // mutant are each named.
    let recording = |key: &str, text: &str| {
        let mut one = kosit_side(
            key,
            &Report::new(Stage::Scenario, None, false, Vec::new(), Vec::new()),
        );
        one.document_sha256 = Some(sha256_hex(text.as_bytes()));
        one
    };
    let set = mutant_set(&corpus, Some("mutants-kosit"), &["p1"]).expect("mutants");
    let mut recorded = vec![
        recording("mutants-kosit/s/a.xml", "<a/>"),
        recording("mutants-kosit/s/b.xml", "<changed/>"),
        recording("mutants-kosit/s/removed.xml", "<removed/>"),
    ];
    assert_eq!(
        stale(&recorded, &set),
        ["mutants-kosit/s/b.xml: recorded from other bytes"]
    );
    recorded[0].document_sha256 = None;
    assert_eq!(
        stale(&recorded, &set),
        [
            "mutants-kosit/s/a.xml: recorded without a document_sha256",
            "mutants-kosit/s/b.xml: recorded from other bytes"
        ]
    );
    let actual: Vec<Expectation> = set
        .keys()
        .map(|key| {
            kosit_side(
                key,
                &Report::new(Stage::Scenario, None, false, Vec::new(), Vec::new()),
            )
        })
        .collect();
    let differences =
        compare(&recorded, &actual, &BTreeMap::new(), &[]).unwrap_or_else(|e| panic!("{e}"));
    let named: Vec<_> = differences
        .iter()
        .map(|d| (d.document.as_str(), d.rule.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            ("mutants-kosit/s/removed.xml", "document"),
            ("mutants-mustang/s/c.xml", "document")
        ]
    );
}
