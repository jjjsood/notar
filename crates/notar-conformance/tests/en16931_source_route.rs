//! The CEN EN 16931 Schematron sources, run through the source route, against the compiled
//! stylesheets of the same release, over every corpus document of their syntax.

mod common;
#[path = "common/compiled.rs"]
mod compiled;
#[path = "common/mutants.rs"]
mod mutants;
#[path = "common/routes.rs"]
mod routes;
#[path = "common/sources.rs"]
mod sources;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use common::{
    Members, corpus_documents, corpus_root, entry, fixed_clock, manifest_entries, pinned_members,
    pinned_stylesheets,
};
use compiled::{compiled, input, options, resolver};
use mutants::{all_mutants, par_map};
use notar_schematron::{
    ActivePattern, Assertion, DiagnosticReference, Entry, LoadErrorKind, NsPrefix,
    PropertyReference, Rule, RunOptions, SchematronOutput,
};
use notar_xml::{NodeKind, Options};
use routes::{Totals, assert_no_differences, differences, median, run_compiled, run_source};
use sources::load_schema;

const CII_NAMESPACE: &str = "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100";
const UBL_INVOICE_NAMESPACE: &str = "urn:oasis:names:specification:ubl:schema:xsd:Invoice-2";
const UBL_CREDIT_NOTE_NAMESPACE: &str = "urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Syntax {
    Cii,
    Ubl,
}

impl Syntax {
    fn name(self) -> &'static str {
        match self {
            Self::Cii => "CII",
            Self::Ubl => "UBL",
        }
    }
}

/// The CEN archives, one per syntax and release, with whether the stylesheet writes a `document`
/// attribute on every active pattern: the 1.3.16 ones do, the 1.3.17 ones write `documents` only,
/// as the source route does.
const PAIRS: [(&str, Syntax, bool); 4] = [
    ("en16931-cii-1.3.16", Syntax::Cii, true),
    ("en16931-ubl-1.3.16", Syntax::Ubl, true),
    ("en16931-cii-1.3.17", Syntax::Cii, false),
    ("en16931-ubl-1.3.17", Syntax::Ubl, false),
];

/// The syntax of `bytes` by its document element: a `CrossIndustryInvoice`, or a UBL `Invoice`
/// or `CreditNote`. Anything else, input that does not parse included, has none.
fn syntax_of(bytes: &[u8]) -> Option<Syntax> {
    let document = notar_xml::parse(bytes, &Options::default()).ok()?;
    let root = document
        .children(document.root())
        .find(|&child| document.kind(child) == NodeKind::Element)?;
    match (document.local_name(root)?, document.namespace_uri(root)?) {
        ("CrossIndustryInvoice", CII_NAMESPACE) => Some(Syntax::Cii),
        ("Invoice", UBL_INVOICE_NAMESPACE) | ("CreditNote", UBL_CREDIT_NOTE_NAMESPACE) => {
            Some(Syntax::Ubl)
        }
        _ => None,
    }
}

/// The corpus documents and the schema-invalid set, named `<artefact id>/<member>` and
/// `schema-invalid/<file>`.
fn documents(corpus: &Path) -> Members {
    let mut documents = corpus_documents(corpus);
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/schema-invalid");
    let files = fs::read_dir(&directory)
        .unwrap_or_else(|e| panic!("{}: {e}", directory.display()))
        .map(|file| {
            file.unwrap_or_else(|e| panic!("{}: {e}", directory.display()))
                .path()
        });
    for path in files.filter(|path| path.extension().is_some_and(|e| e == "xml")) {
        let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let name = path.file_name().expect("a file name").to_string_lossy();
        documents.insert(format!("schema-invalid/{name}"), bytes);
    }
    documents
}

/// The members of `members` below `schematron/`: the tree a source schema may include from.
fn confined(members: Members) -> Arc<Members> {
    Arc::new(
        members
            .into_iter()
            .filter(|(name, _)| name.starts_with("schematron/"))
            .collect(),
    )
}

#[test]
fn cen_sources_match_compiled_stylesheets() {
    let Some(corpus) = corpus_root() else { return };
    let documents = documents(&corpus);
    assert_no_differences(&compare_routes(&corpus, &documents));
}

#[test]
fn source_route_equals_compiled_on_mutants() {
    let Some(corpus) = corpus_root() else { return };
    let Some(mutants) = all_mutants(&corpus) else {
        return;
    };
    assert_no_differences(&compare_routes(&corpus, &mutants));
}

/// The differences between the source route and the compiled stylesheet of each CEN pair, over
/// every document of `documents` that is of the pair's syntax.
fn compare_routes(corpus: &Path, documents: &Members) -> Vec<String> {
    let stylesheets = pinned_stylesheets(corpus);
    let syntaxes: BTreeMap<&str, Option<Syntax>> = documents
        .iter()
        .map(|(key, bytes)| (key.as_str(), syntax_of(bytes)))
        .collect();
    let skipped = syntaxes.values().filter(|syntax| syntax.is_none()).count();
    let entries = manifest_entries();
    let (now, zone) = fixed_clock();
    let source_options = RunOptions {
        current_date_time: Some(now),
        implicit_timezone: Some(zone),
        ..RunOptions::default()
    };

    let mut failures = Vec::new();
    for (id, syntax, writes_document) in PAIRS {
        let label = syntax.name();
        let key = format!("{id}/xslt/EN16931-{label}-validation.xslt");
        let pinned = stylesheets
            .iter()
            .find(|s| s.key == key)
            .unwrap_or_else(|| panic!("no pinned stylesheet {key}"));
        let (stylesheet, compile) = compiled(pinned);
        let options = options(&resolver(pinned.directory.clone()));

        let members = confined(pinned_members(corpus, entry(&entries, id)));
        let started = Instant::now();
        let name = format!("schematron/EN16931-{label}-validation.sch");
        let schema = load_schema(&members, &name).unwrap_or_else(|errors| {
            let shown: Vec<String> = errors.iter().take(5).map(ToString::to_string).collect();
            panic!("{id} {label}: {} errors: {shown:#?}", errors.len())
        });
        let load = started.elapsed();

        let keys: Vec<&String> = documents
            .keys()
            .filter(|document| syntaxes[document.as_str()] == Some(syntax))
            .collect();
        let runs = par_map(&keys, |document| {
            let tree = input(documents, document).unwrap_or_else(|e| panic!("{document}: {e}"));
            let started = Instant::now();
            let from_compiled = run_compiled(&stylesheet, &options, &tree);
            let compiled_time = started.elapsed();
            let started = Instant::now();
            let from_source = run_source(&schema, &source_options, &tree);
            (from_compiled, from_source, compiled_time, started.elapsed())
        });
        let mut totals = Totals::default();
        let (mut compiled_times, mut source_times) = (Vec::new(), Vec::new());
        for (document, (from_compiled, from_source, compiled_time, source_time)) in
            keys.iter().zip(runs)
        {
            compiled_times.push(compiled_time);
            source_times.push(source_time);
            let place = format!("{id} {label} {document}");
            totals.record(&place, from_compiled, from_source);
        }
        let recorded = match totals.recorded {
            0 => String::new(),
            n => format!(" (recorded: document, {n} active patterns)"),
        };
        println!(
            "{id} {label}: {} compared, {skipped} skipped, {} refused by both, {} findings, \
             {} differences{recorded}, compile {compile:.1?}/{load:.1?}, median run {:.1?}/{:.1?}",
            totals.compared,
            totals.refused_by_both,
            totals.findings,
            totals.differences.len(),
            median(compiled_times),
            median(source_times),
        );
        assert_eq!(
            totals.recorded > 0,
            writes_document && totals.compared > 0,
            "{id} {label}: the `document` attributes the comparison expects"
        );
        failures.extend(totals.differences);
    }
    failures
}

#[test]
fn document_set_covers_every_corpus() {
    let cii = |name: &str| format!(r#"<{name} xmlns="{CII_NAMESPACE}"/>"#);
    let ubl = |name: &str, namespace: &str| format!(r#"<{name} xmlns="{namespace}"/>"#);
    let classify = |text: &str| syntax_of(text.as_bytes());
    assert_eq!(classify(&cii("CrossIndustryInvoice")), Some(Syntax::Cii));
    assert_eq!(
        classify(&ubl("Invoice", UBL_INVOICE_NAMESPACE)),
        Some(Syntax::Ubl)
    );
    assert_eq!(
        classify(&ubl("CreditNote", UBL_CREDIT_NOTE_NAMESPACE)),
        Some(Syntax::Ubl)
    );
    for text in [
        ubl(
            "Order",
            "urn:oasis:names:specification:ubl:schema:xsd:Order-2",
        ),
        ubl("Invoice", "urn:example:invoice"),
        ubl("CreditNote", UBL_INVOICE_NAMESPACE),
        "<CrossIndustryInvoice/>".to_owned(),
        cii("Invoice"),
        "<Invoice".to_owned(),
        String::new(),
    ] {
        assert_eq!(classify(&text), None, "{text}");
    }

    let Some(corpus) = corpus_root() else { return };
    let documents = documents(&corpus);
    let mut sources: BTreeMap<&str, [usize; 3]> = BTreeMap::new();
    for (key, bytes) in &documents {
        let (source, _) = key.split_once('/').expect("a source and a member");
        let counts = sources.entry(source).or_default();
        match syntax_of(bytes) {
            Some(Syntax::Cii) => counts[0] += 1,
            Some(Syntax::Ubl) => counts[1] += 1,
            None => counts[2] += 1,
        }
    }
    for source in [
        "xrechnung-testsuite-2026-08-31",
        "cen-testfiles-1.3.16",
        "cen-testfiles-1.3.17",
        "schema-invalid",
    ] {
        let [cii, ubl, skipped] = sources.get(source).copied().unwrap_or_default();
        println!("{source}: {cii} CII, {ubl} UBL, {skipped} skipped");
        assert!(cii + ubl + skipped > 0, "no document of {source}");
    }
    let total: usize = sources.values().flatten().sum();
    assert_eq!(total, documents.len(), "every document is classified");
}

#[test]
fn route_difference_names_the_field() {
    let assertion = || Assertion {
        id: Some("BR-1".into()),
        flag: Some("fatal".into()),
        location: "/a[1]".into(),
        test: "x".into(),
        role: Some("warning".into()),
        diagnostic_references: vec![DiagnosticReference {
            diagnostic: "d1".into(),
            text: "first".into(),
        }],
        property_references: vec![PropertyReference {
            property: "p1".into(),
            role: None,
            scheme: Some("s".into()),
            text: "value".into(),
        }],
        text: "one two".into(),
    };
    let base = SchematronOutput {
        title: Some("title".into()),
        schema_version: Some(String::new()),
        phase: Some("phase".into()),
        ns_prefixes: vec![NsPrefix {
            prefix: "p".into(),
            uri: "urn:p".into(),
        }],
        entries: vec![
            Entry::ActivePattern(ActivePattern {
                id: Some("a".into()),
                name: Some("a".into()),
                document: None,
                documents: Some(String::new()),
                role: Some("pattern".into()),
            }),
            Entry::FiredRule(Rule {
                context: "ctx".into(),
                flag: None,
                role: Some("rule".into()),
            }),
            Entry::FailedAssert(assertion()),
            Entry::SuccessfulReport(assertion()),
        ],
    };
    fn compare(compiled: &SchematronOutput, source: &SchematronOutput) -> Vec<String> {
        differences(compiled, source).0
    }
    assert_eq!(compare(&base, &base.clone()), Vec::<String>::new());

    type Change = fn(&mut SchematronOutput);
    let changes: [(&str, &str, Change); 10] = [
        ("entry 2 failed-assert", "location", |o| {
            let Entry::FailedAssert(a) = &mut o.entries[2] else {
                unreachable!()
            };
            a.location = "/a[2]".into();
        }),
        ("entry 3 successful-report", "flag", |o| {
            let Entry::SuccessfulReport(a) = &mut o.entries[3] else {
                unreachable!()
            };
            a.flag = Some("warning".into());
        }),
        ("entry 1 fired-rule", "context", |o| {
            let Entry::FiredRule(r) = &mut o.entries[1] else {
                unreachable!()
            };
            r.context = "other".into();
        }),
        ("entry 2 failed-assert", "text", |o| {
            let Entry::FailedAssert(a) = &mut o.entries[2] else {
                unreachable!()
            };
            a.text = "one  two".into();
        }),
        ("header", "schemaVersion", |o| o.schema_version = None),
        ("header", "phase", |o| o.phase = Some("other".into())),
        ("entry 0 active-pattern", "role", |o| {
            let Entry::ActivePattern(p) = &mut o.entries[0] else {
                unreachable!()
            };
            p.role = None;
        }),
        ("entry 1 fired-rule", "role", |o| {
            let Entry::FiredRule(r) = &mut o.entries[1] else {
                unreachable!()
            };
            r.role = Some(String::new());
        }),
        ("entry 2 failed-assert", "diagnostic-reference", |o| {
            let Entry::FailedAssert(a) = &mut o.entries[2] else {
                unreachable!()
            };
            a.diagnostic_references[0].text = "second".into();
        }),
        ("entry 3 successful-report", "property-reference", |o| {
            let Entry::SuccessfulReport(a) = &mut o.entries[3] else {
                unreachable!()
            };
            a.property_references[0].role = Some("r".into());
        }),
    ];
    for (place, field, change) in changes {
        let mut changed = base.clone();
        change(&mut changed);
        let found = compare(&base, &changed);
        assert_eq!(found.len(), 1, "{place} {field}: {found:?}");
        assert!(
            found[0].contains(place) && found[0].contains(field),
            "{found:?}"
        );
    }

    // One entry more on a side is one difference, at the first entry the other lacks.
    let mut shorter = base.clone();
    shorter.entries.pop();
    for (longer, shorter, side) in [(&base, &shorter, "compiled"), (&shorter, &base, "source")] {
        let found = compare(longer, shorter);
        assert_eq!(found.len(), 1, "{found:?}");
        let expected = format!("entry 3: only the {side} route has it");
        assert!(found[0].contains(&expected), "{found:?}");
    }
}

#[test]
fn route_difference_records_only_the_document_attribute() {
    let pattern = |id: &str, document: Option<&str>, documents: Option<&str>| {
        Entry::ActivePattern(ActivePattern {
            id: Some(id.into()),
            name: Some(id.into()),
            document: document.map(Into::into),
            documents: documents.map(Into::into),
            ..ActivePattern::default()
        })
    };
    let output = |entries| SchematronOutput {
        schema_version: Some(String::new()),
        entries,
        ..SchematronOutput::default()
    };
    let source = output(vec![
        pattern("a", None, Some("urn:d")),
        pattern("b", None, Some("urn:d")),
    ]);
    let older = output(vec![
        pattern("a", Some("urn:d"), Some("urn:d")),
        pattern("b", Some("urn:d"), Some("urn:d")),
    ]);

    // The older stylesheet's extra attribute names the same document and is counted.
    assert_eq!(differences(&older, &source), (Vec::new(), 2));
    assert_eq!(differences(&source, &source), (Vec::new(), 0));

    // Nothing else is hidden next to it.
    fn wrong(compiled: &SchematronOutput, source: &SchematronOutput) -> (Vec<String>, usize) {
        differences(compiled, source)
    }
    let wrong_documents = output(vec![
        pattern("a", Some("urn:d"), Some("urn:other")),
        pattern("b", Some("urn:d"), Some("urn:d")),
    ]);
    let (found, recorded) = wrong(&wrong_documents, &source);
    assert_eq!((found.len(), recorded), (2, 2), "{found:?}");
    assert!(
        found
            .iter()
            .all(|d| d.contains("entry 0") && d.contains("document")),
        "{found:?}"
    );
    let (found, _) = wrong(
        &older,
        &output(vec![
            pattern("a", None, Some("urn:other")),
            pattern("b", None, Some("urn:d")),
        ]),
    );
    assert!(
        found
            .iter()
            .any(|d| d.contains("entry 0") && d.contains("document")),
        "{found:?}"
    );
    // A side writing `document` and `documents` with different values is a difference.
    let distinct = output(vec![
        pattern("a", Some("urn:x"), Some("urn:d")),
        pattern("b", Some("urn:d"), Some("urn:d")),
    ]);
    let (found, recorded) = wrong(&distinct, &source);
    assert_eq!((found.len(), recorded), (1, 2), "{found:?}");
    assert!(
        found[0].contains("entry 0") && found[0].contains("document:"),
        "{found:?}"
    );
    let (found, recorded) = wrong(&older, &older);
    assert_eq!((found.len(), recorded), (0, 0), "{found:?}");
    let (found, _) = wrong(&source, &distinct);
    assert_eq!(found.len(), 1, "{found:?}");
    // The other fields still compare: a differing id and name next to the recorded attribute.
    let renamed = output(vec![
        pattern("z", Some("urn:d"), Some("urn:d")),
        pattern("b", Some("urn:d"), Some("urn:d")),
    ]);
    let (found, recorded) = wrong(&renamed, &source);
    assert_eq!((found.len(), recorded), (2, 2), "{found:?}");
}

#[test]
fn include_resolver_stays_in_the_archive() {
    const SCH: &str = "http://purl.oclc.org/dsdl/schematron";
    let pattern = format!(r#"<pattern xmlns="{SCH}" id="p"/>"#);
    let main = |href: &str| {
        format!(r#"<schema xmlns="{SCH}" queryBinding="xslt2"><include href="{href}"/></schema>"#)
    };
    let archive = |href: &str| -> Members {
        BTreeMap::from([
            ("schematron/main.sch".to_owned(), main(href).into_bytes()),
            (
                "schematron/a/inc.sch".to_owned(),
                pattern.clone().into_bytes(),
            ),
            ("xslt/outside.sch".to_owned(), pattern.clone().into_bytes()),
        ])
    };
    for href in ["a/inc.sch", "../schematron/a/inc.sch"] {
        let members = confined(archive(href));
        let schema = load_schema(&members, "schematron/main.sch")
            .unwrap_or_else(|errors| panic!("{href}: {errors:?}"));
        assert_eq!(schema.patterns.len(), 1, "{href}");
    }
    for href in [
        "../xslt/outside.sch",
        "/schematron/a/inc.sch",
        "file:schematron/a/inc.sch",
        "urn:inc",
    ] {
        let members = confined(archive(href));
        let errors = load_schema(&members, "schematron/main.sch").expect_err(href);
        let kinds: Vec<&LoadErrorKind> = errors.iter().map(|e| &e.kind).collect();
        assert_eq!(
            kinds,
            [&LoadErrorKind::UnresolvedInclude(href.to_owned())],
            "{href}"
        );
    }
}
