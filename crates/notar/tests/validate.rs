#![cfg(feature = "xsd")]

use std::collections::{BTreeMap, BTreeSet};
#[cfg(feature = "rules-loader")]
use std::path::Path;
use std::sync::{LazyLock, OnceLock};

#[path = "../../notar-conformance/tests/common/mod.rs"]
mod common;

use common::{Members, corpus_documents, corpus_root, fixed_clock, sha256_hex};
use notar::{
    Date, Error, Finding, Language, Options, Report, RuleFamily, RulePack, Severity, Stage,
    Validator, Verdict,
};
use notar_xml::{Document, Limit, NodeId, NodeKind};
use notar_xslt::RunOptions;

const HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// A scenario matching `/r`.
struct Fixture {
    name: &'static str,
    accept: Option<&'static str>,
    custom_levels: &'static str,
    /// The text of `xsd/s.xsd`.
    schema: &'static str,
    /// The location of each schema resource the scenario names.
    schemas: &'static [&'static str],
    /// The pack is named `{family}-{version}`.
    family: &'static str,
    version: &'static str,
    /// The attributes of the pack's `validity` element.
    validity: &'static str,
    /// The `match` expression of the scenario.
    matcher: &'static str,
}

const PLAIN: Fixture = Fixture {
    name: "plain",
    accept: Some("/rep:report/rep:assessment[1]/rep:accept[1]"),
    custom_levels: "",
    schema: r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"><element name="r"/></schema>"#,
    schemas: &["xsd/s.xsd"],
    family: "fixture",
    version: "1",
    validity: r#"start="2026-08-31""#,
    matcher: "/r",
};

/// `r` holds an optional string `a` and then any number of integers `b`.
const CLOSED: &str = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema">
<element name="r"><complexType><sequence>
<element name="a" type="string" minOccurs="0"/>
<element name="b" type="integer" minOccurs="0" maxOccurs="unbounded"/>
</sequence></complexType></element></schema>"#;

/// A pack of one scenario that runs `sheets`, held as `xsl/0.xsl`, `xsl/1.xsl` and so on.
fn load(scenario: &Fixture, sheets: &[String]) -> Result<RulePack, notar_rules::Error> {
    load_files(&files(scenario, sheets, None, None))
}

/// The files of [`load`]'s pack, with the business-term mapping `terms` as `business-terms.xml`
/// and the German texts `german` as `messages-de.xml`.
fn files(
    scenario: &Fixture,
    sheets: &[String],
    terms: Option<&str>,
    german: Option<&str>,
) -> Vec<(String, String)> {
    let Fixture {
        name,
        accept,
        custom_levels,
        schema,
        schemas,
        family,
        version,
        validity,
        matcher,
    } = scenario;
    let schemas: String = schemas
        .iter()
        .map(|location| {
            format!("<resource><name>schema</name><location>{location}</location></resource>")
        })
        .collect();
    let schematrons: String = (0..sheets.len())
        .map(|i| {
            format!(
                "<validateWithSchematron><resource><name>s{i}</name>\
                 <location>xsl/{i}.xsl</location></resource></validateWithSchematron>"
            )
        })
        .collect();
    let accept = accept.map_or_else(String::new, |a| format!("<acceptMatch>{a}</acceptMatch>"));
    let scenarios = format!(
        r#"<scenarios xmlns="http://www.xoev.de/de/validator/framework/1/scenarios" frameworkVersion="1.0.0">
<name>Fixture</name><date>2026-01-01</date><description><p>d</p></description>
<scenario><name>{name}</name><namespace prefix="rep">http://www.xoev.de/de/validator/varl/1</namespace>
<namespace prefix="alt">http://www.xoev.de/de/validator/varl/1</namespace>
<namespace prefix="other">urn:other</namespace>
<match>{matcher}</match>
<validateWithXmlSchema>{schemas}</validateWithXmlSchema>
{schematrons}
<createReport><resource><name>report</name><location>xsl/report.xsl</location></resource>{custom_levels}</createReport>
{accept}</scenario>
<noScenarioReport><resource><name>default</name><location>xsl/report.xsl</location></resource></noScenarioReport>
</scenarios>"#
    );
    let mut files = vec![
        ("LICENSES/L.txt".to_owned(), "licence".to_owned()),
        ("NOTICE".to_owned(), "notice".to_owned()),
        ("scenarios.xml".to_owned(), scenarios),
        ("xsl/report.xsl".to_owned(), "<not-compiled/>".to_owned()),
        ("xsd/s.xsd".to_owned(), (*schema).to_owned()),
    ];
    let numbered = sheets.iter().enumerate();
    files.extend(numbered.map(|(i, sheet)| (format!("xsl/{i}.xsl"), sheet.clone())));
    files.extend(terms.map(|terms| ("business-terms.xml".to_owned(), terms.to_owned())));
    if let Some(german) = german {
        files.push(("messages.xml".to_owned(), "<messages/>".to_owned()));
        files.push(("messages-de.xml".to_owned(), german.to_owned()));
    }
    let listed: String = files
        .iter()
        .map(|(path, content)| {
            let digest = sha256_hex(content.as_bytes());
            format!("<file path=\"{path}\" sha256=\"{digest}\"/>")
        })
        .collect();
    let mapping = if terms.is_some() {
        r#"<terms file="business-terms.xml"/>"#
    } else {
        ""
    };
    let messages = if german.is_some() {
        r#"<messages file="messages.xml" german="messages-de.xml"/>"#
    } else {
        ""
    };
    let manifest = format!(
        r#"<pack name="{family}-{version}" version="{version}" family="{family}">
<source url="https://example.invalid/a.zip" sha256="{HASH}"/>
<validity {validity}/>
<licence expression="Apache-2.0"><text spdx="Apache-2.0" file="LICENSES/L.txt"/><notice file="NOTICE"/></licence>
<scenarios file="scenarios.xml" origin="published"/>
{mapping}{messages}<precompiled/>{listed}</pack>"#
    );
    files.push(("manifest.xml".to_owned(), manifest));
    files
}

fn load_files(files: &[(String, String)]) -> Result<RulePack, notar_rules::Error> {
    let borrowed: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, content)| (path.as_str(), content.as_bytes()))
        .collect();
    RulePack::load(&borrowed)
}

fn validator(scenario: &Fixture, sheets: &[String]) -> Validator {
    Validator::new(vec![load(scenario, sheets).expect("the fixture loads")])
        .expect("a single pack has no overlap")
}

/// A validator over `sheets` whose pack holds the business-term mapping `terms`.
fn mapped_validator(sheets: &[String], terms: &str) -> Validator {
    let pack = load_files(&files(&PLAIN, sheets, Some(terms), None)).expect("the fixture loads");
    Validator::new(vec![pack]).expect("a single pack has no overlap")
}

/// A stylesheet whose template for the document node holds `content`.
fn sheet(content: &str) -> String {
    format!(
        r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:svrl="http://purl.oclc.org/dsdl/svrl">
<xsl:template match="/">{content}</xsl:template></xsl:stylesheet>"#
    )
}

fn output(content: &str) -> String {
    sheet(&format!(
        "<svrl:schematron-output>{content}</svrl:schematron-output>"
    ))
}

/// A stylesheet reporting one failed assertion per (id, flag).
fn failing(assertions: &[(&str, &str)]) -> String {
    let content: String = assertions
        .iter()
        .map(|(id, flag)| {
            format!(
                "<svrl:failed-assert id=\"{id}\" flag=\"{flag}\" location=\"/r\" test=\"t\">\
                 <svrl:text>{id}</svrl:text></svrl:failed-assert>"
            )
        })
        .collect();
    output(&content)
}

fn run(validator: &Validator, input: &str, options: &Options) -> Report {
    let report = validator.validate(input.as_bytes(), options);
    report.unwrap_or_else(|error| panic!("{input}: {error}"))
}

fn parsed(input: &str) -> Document {
    let options = Options::default();
    notar_xml::parse(input.as_bytes(), &options.parse).unwrap_or_else(|e| panic!("{input}: {e}"))
}

fn rules(report: &Report) -> Vec<(&str, Severity)> {
    let findings = report.findings.iter();
    findings
        .map(|f| (f.rule.as_deref().unwrap_or(""), f.severity))
        .collect()
}

fn dated() -> Options {
    let (now, zone) = fixed_clock();
    let mut options = Options::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    options
}

/// A stylesheet reporting a failed assertion for each of `ids` (the id is its text) and one
/// without an id.
fn failing_with_anonymous(ids: &[&str]) -> String {
    let named: String = ids
        .iter()
        .map(|id| {
            format!(
                "<svrl:failed-assert id=\"{id}\" flag=\"error\" location=\"/r\" test=\"t\">\
                 <svrl:text>{id}</svrl:text></svrl:failed-assert>"
            )
        })
        .collect();
    output(&format!(
        "{named}<svrl:failed-assert flag=\"error\" location=\"/r\" test=\"t\">\
         <svrl:text>anonymous</svrl:text></svrl:failed-assert>"
    ))
}

#[test]
fn business_terms_follow_the_step_that_ran() {
    let sheets = [
        failing_with_anonymous(&["R-1", "R-0"]),
        failing_with_anonymous(&["R-1"]),
    ];
    let terms = r#"<terms>
<artefact location="xsl/0.xsl"><rule id="R-1" terms="BT-1"/></artefact>
<artefact location="xsl/1.xsl"><rule id="R-1" terms="BG-2 BT-3"/></artefact></terms>"#;
    let validator = mapped_validator(&sheets, terms);
    let report = run(&validator, "<r/>", &Options::default());
    let found: Vec<(Option<&str>, &[String])> = report
        .findings
        .iter()
        .map(|f| (f.rule.as_deref(), f.business_terms.as_slice()))
        .collect();
    let (one, two) = (["BT-1".to_owned()], ["BG-2".to_owned(), "BT-3".to_owned()]);
    assert_eq!(
        found,
        [
            (Some("R-1"), &one[..]),
            (Some("R-0"), &[][..]),
            (None, &[][..]),
            (Some("R-1"), &two[..]),
            (None, &[][..]),
        ]
    );
    assert!(!report.to_json().contains("\"business_terms\": []"));
}

#[test]
fn business_terms_absent_without_a_mapping() {
    let sheets = [failing(&[("R-1", "error")])];
    let report = run(&validator(&PLAIN, &sheets), "<r/>", &Options::default());
    assert_eq!(report.findings.len(), 1);
    assert!(report.findings[0].business_terms.is_empty());
    assert!(!report.to_json().contains("business_terms"));
}

#[test]
fn options_default_to_the_engine_defaults() {
    let options = Options::default();
    let (parse, xml) = (&options.parse, notar_xml::Options::default());
    assert_eq!(parse.max_input_bytes, xml.max_input_bytes);
    assert_eq!(parse.max_depth, xml.max_depth);
    assert_eq!(parse.max_nodes, xml.max_nodes);
    assert_eq!(parse.max_attributes, xml.max_attributes);
    let engine = RunOptions::default();
    assert_eq!(options.step_budget, engine.step_budget);
    assert_eq!(options.max_call_depth, engine.max_call_depth);
    assert!(options.current_date_time.is_none());
    assert!(options.implicit_timezone.is_none());
    assert!(options.as_of.is_none());
}

#[test]
fn verdict_comes_from_accept_match() {
    let inverted = Some("/rep:report/rep:assessment[1]/rep:reject[1]");
    let published = PLAIN.accept;
    let (warning, error) = (
        failing(&[("W", "warning")]),
        failing(&[("W", "warning"), ("E", "fatal")]),
    );
    use Verdict::{Invalid, Valid, ValidWithWarnings};
    for (name, accept, rules, expected) in [
        ("plain", published, &warning, ValidWithWarnings),
        ("plain", inverted, &warning, Invalid),
        ("plain", published, &error, Invalid),
        ("plain", inverted, &error, ValidWithWarnings),
        ("A Fallback", published, &warning, Invalid),
        ("A Fallback", inverted, &warning, ValidWithWarnings),
        ("plain", None, &warning, ValidWithWarnings),
        ("plain", None, &error, Invalid),
        ("plain", published, &output(""), Valid),
    ] {
        let scenario = Fixture {
            name,
            accept,
            ..PLAIN
        };
        let validator = validator(&scenario, std::slice::from_ref(rules));
        let report = run(&validator, "<r/>", &Options::default());
        assert_eq!(report.verdict, expected, "{name} {accept:?} {rules}");
        assert_eq!(report.scenario.as_deref(), Some(name));
    }

    let broken = Fixture {
        accept: Some("1 idiv 0"),
        ..PLAIN
    };
    let result = validator(&broken, &[warning]).validate(b"<r/>", &Options::default());
    match result {
        Err(error @ Error::Pack { .. }) => {
            let text = error.to_string();
            assert!(
                text.contains("fixture-1") && text.contains("acceptMatch"),
                "{text}"
            );
        }
        other => panic!("{other:?}"),
    }
}

/// The (namespace, local name) of every element below `node`.
fn element_names(document: &Document, node: NodeId, names: &mut BTreeSet<(String, String)>) {
    for child in document.children(node) {
        if document.kind(child) == NodeKind::Element {
            let namespace = document.namespace_uri(child).unwrap_or_default();
            let local = document.local_name(child).expect("an element has a name");
            names.insert((namespace.to_owned(), local.to_owned()));
            element_names(document, child, names);
        }
    }
}

#[test]
fn accept_match_outside_built_report_is_refused() {
    let tree = |findings: &[notar_report::Finding]| {
        let document = notar_report::kosit::assessment("scenario", findings, 1_000);
        let document = document.expect("a small tree");
        let mut names = BTreeSet::new();
        element_names(&document, document.root(), &mut names);
        names
    };
    let error = Finding::new(None, Severity::Error, "/r".to_owned(), "t".to_owned());
    let built: BTreeSet<_> = tree(&[]).union(&tree(&[error])).cloned().collect();
    let listed = notar_rules::REPORT_ELEMENTS
        .iter()
        .map(|local| {
            (
                notar_rules::REPORT_NAMESPACE.to_owned(),
                (*local).to_owned(),
            )
        })
        .collect();
    assert_eq!(built, listed, "the check lists what the validation builds");

    let load_accepting = |accept: &'static str| {
        let scenario = Fixture {
            accept: Some(accept),
            ..PLAIN
        };
        load(&scenario, &[])
    };
    for accept in [
        "/rep:report/rep:assessment[1]/rep:accept[1]",
        "/rep:report/rep:assessment[1]/rep:reject[1]",
        "/alt:report/alt:assessment[1]/alt:accept[1]",
        "/Q{http://www.xoev.de/de/validator/varl/1}report/rep:assessment/rep:accept",
        "1 idiv 0",
        "true()",
    ] {
        load_accepting(accept).unwrap_or_else(|error| panic!("{accept}: {error}"));
    }
    for accept in [
        "/rep:report/rep:scenarioMatched",
        "/rep:report/rep:validationStepResult",
        "//rep:message",
        "/rep:report/*",
        "/rep:report/@valid",
        "/other:report",
        "/report",
        "count(/rep:report/rep:assessment/rep:accept) = 1 and /rep:report/rep:scenarioMatched",
        "if (/rep:report) then /rep:report/rep:assessment/rep:accept else string(/rep:report/rep:date)",
        "/rep:report/rep:assessment/node()",
    ] {
        match load_accepting(accept) {
            Err(notar_rules::Error::Pack {
                file,
                cause: notar_rules::Cause::Content { message, .. },
            }) => {
                assert_eq!(file, "scenarios.xml", "{accept}");
                assert!(message.contains("plain"), "{message}");
                assert!(message.contains(accept), "{message}");
            }
            other => panic!("{accept}: {other:?}"),
        }
    }
}

#[cfg(feature = "rules-loader")]
#[test]
fn loaded_pack_equals_embedded() {
    let documents = corpus();
    let options = dated();
    for found in notar_rules::embedded() {
        let mut entries: Vec<(&str, &[u8])> = found.files.to_vec();
        entries.sort_by_key(|(path, _)| (*path != "manifest.xml", *path));
        let mut bytes = b"notar-pack 1\n".to_vec();
        for (path, content) in entries {
            bytes.extend(u32::try_from(path.len()).expect("short").to_be_bytes());
            bytes.extend(path.as_bytes());
            bytes.extend(u64::try_from(content.len()).expect("short").to_be_bytes());
            bytes.extend(content);
        }
        let loaded = RulePack::from_pack_file(&bytes).expect(found.name);
        let embedded = RulePack::load(found.files).expect(found.name);
        assert_eq!(loaded.manifest().name, embedded.manifest().name);
        let names = |pack: &RulePack| -> Vec<String> {
            let scenarios = &pack.scenarios().scenarios;
            scenarios.iter().map(|s| s.name.clone()).collect()
        };
        assert_eq!(names(&loaded), names(&embedded), "{}", found.name);

        let Some(documents) = documents else { continue };
        let selected = documents.iter().find(|(_, bytes)| {
            let document = notar_xml::parse(bytes, &options.parse);
            document.is_ok_and(|d| embedded.scenarios().select(&d).is_some())
        });
        let (name, document) = selected.unwrap_or_else(|| panic!("{}: no invoice", found.name));
        let report = |pack: RulePack| {
            let result = Validator::new(vec![pack])
                .expect("a single pack has no overlap")
                .validate(document, &options);
            result.unwrap_or_else(|error| panic!("{name}: {error}"))
        };
        let (from_file, from_embedded) = (report(loaded), report(embedded));
        assert!(from_file.scenario.is_some(), "{name}");
        assert_eq!(from_file, from_embedded, "{} on {name}", found.name);
    }
}

#[test]
fn custom_level_overrides_the_flag_level() {
    let sheets = [failing(&[
        ("X-1", "fatal"),
        ("X-2", "error"),
        ("X-3", "warning"),
    ])];
    let downgraded = Fixture {
        custom_levels: "<customLevel level=\"warning\">Z-9\n  X-1</customLevel>\
                        <customLevel level=\"information\">X-2</customLevel>\
                        <customLevel level=\"warning\">X-3</customLevel>",
        ..PLAIN
    };
    let report = run(
        &validator(&downgraded, &sheets),
        "<r/>",
        &Options::default(),
    );
    assert_eq!(
        rules(&report),
        [
            ("X-1", Severity::Warning),
            ("X-2", Severity::Information),
            ("X-3", Severity::Warning)
        ]
    );
    assert_eq!(report.verdict, Verdict::ValidWithWarnings);
    // The rule's own level is kept only where the `customLevel` changed it.
    let rule_levels: Vec<_> = report.findings.iter().map(|f| f.rule_severity).collect();
    assert_eq!(
        rule_levels,
        [Some(Severity::Error), Some(Severity::Error), None]
    );
    let json = report.to_json();
    assert_eq!(
        json.matches("\"rule_severity\": \"error\"").count(),
        2,
        "{json}"
    );
    assert_eq!(json.matches("\"rule_severity\"").count(), 2, "{json}");

    let report = run(&validator(&PLAIN, &sheets), "<r/>", &Options::default());
    assert_eq!(report.verdict, Verdict::Invalid);
    assert!(report.findings.iter().all(|f| f.rule_severity.is_none()));
    assert!(!report.to_json().contains("rule_severity"));
}

#[test]
fn unprocessable_input_is_a_report() {
    let validator = validator(&PLAIN, &[failing(&[("E", "error")])]);
    // Any stylesheet run would exceed this budget.
    let mut options = Options::default();
    options.step_budget = 0;
    for (input, rule) in [
        ("", "XML-WELL-FORMED"),
        ("<r>", "XML-WELL-FORMED"),
        ("%PDF-1.7", "XML-WELL-FORMED"),
        (
            "<!DOCTYPE r [<!ENTITY e SYSTEM \"file:///x\">]><r>&e;</r>",
            "XML-DOCTYPE",
        ),
    ] {
        let report = run(&validator, input, &options);
        assert_eq!(report.verdict, Verdict::Invalid, "{input}");
        assert_eq!(report.stage, Stage::WellFormedness, "{input}");
        assert_eq!(report.scenario, None, "{input}");
        assert_eq!(rules(&report), [(rule, Severity::Fatal)], "{input}");
        let finding = &report.findings[0];
        let parsed = notar_xml::parse(input.as_bytes(), &options.parse);
        assert_eq!(finding.text, parsed.expect_err(input).to_string());
        assert_eq!((finding.location.as_str(), &finding.cause), ("", &None));
        assert!(report.svrl.is_empty());
    }
    let report = run(&validator, "<other/>", &options);
    assert_eq!(report.verdict, Verdict::Invalid);
    assert_eq!(report.stage, Stage::Scenario);
    assert_eq!(report.scenario, None);
    assert!(report.findings.is_empty() && report.svrl.is_empty());
}

#[test]
fn report_names_the_stage() {
    let json_stage = |report: &Report| {
        let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("JSON");
        json["stage"].as_str().expect("a stage").to_owned()
    };
    let closed = Fixture {
        schema: CLOSED,
        ..PLAIN
    };
    let options = Options::default();

    let report = run(
        &validator(&closed, &[failing(&[])]),
        "<r><b>1</b><a/></r>",
        &options,
    );
    assert_eq!(report.verdict, Verdict::Invalid);
    assert_eq!(
        (report.stage, json_stage(&report).as_str()),
        (Stage::Schema, "schema")
    );

    let report = run(&validator(&closed, &[failing(&[])]), "<r/>", &options);
    assert_eq!(
        (report.stage, json_stage(&report).as_str()),
        (Stage::Rules, "rules")
    );

    let broken = output(r#"<xsl:value-of select="xs:integer(string(r/@v))"/>"#);
    let report = run(&validator(&PLAIN, &[broken]), "<r v='x'/>", &options);
    assert_eq!(rules(&report), [("PROCESSING_ERROR", Severity::Error)]);
    assert_eq!(
        (report.stage, json_stage(&report).as_str()),
        (Stage::Rules, "rules")
    );

    let ended = versions(
        r#"start="2026-01-01" end="2026-09-30""#,
        r#"start="2026-10-01" end="2026-12-31""#,
    );
    let report = run(&ended, "<r/>", &on("2027-01-01"));
    assert_eq!(expired(&report).len(), 1, "{report:?}");
    assert_eq!(
        (report.stage, json_stage(&report).as_str()),
        (Stage::Rules, "rules")
    );
}

#[test]
fn limits_and_defective_packs_are_errors() {
    let rules = failing(&[("W", "warning")]);
    let validator_of_one = validator(&PLAIN, std::slice::from_ref(&rules));
    type Set = fn(&mut Options);
    let over: [(&str, Limit, Set); 5] = [
        ("<r/>", Limit::InputBytes, |o| o.parse.max_input_bytes = 3),
        ("<r><a/></r>", Limit::Depth, |o| o.parse.max_depth = 1),
        ("<r><a/></r>", Limit::Nodes, |o| o.parse.max_nodes = 1),
        ("<r a='' b=''/>", Limit::Attributes, |o| {
            o.parse.max_attributes = 1
        }),
        // The input fits; the result of the stylesheet does not.
        ("<r/>", Limit::Nodes, |o| o.parse.max_nodes = 3),
    ];
    for (input, expected, set) in over {
        let mut options = Options::default();
        set(&mut options);
        match validator_of_one.validate(input.as_bytes(), &options) {
            Err(Error::Limit(notar_xml::Error::Limit { limit, .. })) => {
                assert_eq!(limit, expected, "{input}");
            }
            other => panic!("{expected:?}: {other:?}"),
        }
    }

    let budget = |validator: &Validator, budget| {
        let mut options = Options::default();
        options.step_budget = budget;
        match validator.validate(b"<r/>", &options) {
            Ok(_) => true,
            Err(error @ Error::StepBudget { maximum }) => {
                assert_eq!(maximum, budget);
                assert!(error.to_string().contains("step budget"), "{error}");
                false
            }
            Err(error) => panic!("{error}"),
        }
    };
    let alone = (0..1000)
        .find(|&steps| budget(&validator_of_one, steps))
        .expect("a budget under 1000");
    let both = validator(&PLAIN, &[rules.clone(), rules.clone()]);
    assert!(!budget(&both, alone));
    assert!(!budget(&both, 2 * alone - 1));
    assert!(budget(&both, 2 * alone));

    let recursive = sheet(r#"<xsl:call-template name="t"/>"#).replace(
        "</xsl:stylesheet>",
        r#"<xsl:template name="t"><xsl:call-template name="t"/></xsl:template></xsl:stylesheet>"#,
    );
    let mut options = Options::default();
    options.max_call_depth = 5;
    match validator(&PLAIN, &[recursive]).validate(b"<r/>", &options) {
        Err(error @ Error::CallDepth { maximum: 5 }) => {
            assert!(error.to_string().contains("call depth"), "{error}");
        }
        other => panic!("{other:?}"),
    }

    let outside = sheet(r#"<xsl:for-each-group select="r" group-by="."/>"#);
    match load(&PLAIN, &[rules, outside]) {
        Err(notar_rules::Error::Pack { file, .. }) => assert_eq!(file, "xsl/1.xsl"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn processing_error_is_a_report() {
    let cast = output(r#"<xsl:value-of select="xs:integer(string(r/@v))"/>"#);
    let no_svrl = sheet("<o/>");
    for (broken, code) in [(cast, "FORG0001"), (no_svrl, "schematron-output")] {
        let sheets = [
            failing(&[("A", "warning")]),
            broken,
            failing(&[("C", "information")]),
        ];
        let custom = Fixture {
            custom_levels: "<customLevel level=\"warning\">PROCESSING_ERROR</customLevel>",
            ..PLAIN
        };
        let report = run(
            &validator(&custom, &sheets),
            "<r v='x'/>",
            &Options::default(),
        );
        assert_eq!(report.verdict, Verdict::Invalid);
        assert_eq!(report.scenario.as_deref(), Some("plain"));
        assert_eq!(
            rules(&report),
            [
                ("A", Severity::Warning),
                ("PROCESSING_ERROR", Severity::Error),
                ("C", Severity::Information)
            ]
        );
        let cause = report.findings[1].cause.as_deref().expect("a cause");
        assert!(
            cause.starts_with("xsl/1.xsl: ") && cause.contains(code),
            "{cause}"
        );
        assert_eq!(report.findings[1].location, "");
        assert_eq!(report.svrl.len(), 2);
    }
}

const CII: &str = r#"<rsm:CrossIndustryInvoice
xmlns:rsm="urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100"
xmlns:ram="urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100">
<rsm:ExchangedDocumentContext><ram:GuidelineSpecifiedDocumentContextParameter>
<ram:ID>urn:cen.eu:en16931:2017</ram:ID>
</ram:GuidelineSpecifiedDocumentContextParameter></rsm:ExchangedDocumentContext>
<rsm:ExchangedDocument><ram:ID>1</ram:ID><ram:TypeCode>380</ram:TypeCode>
<ram:IssueDateTime><udt:DateTimeString format="102"
xmlns:udt="urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100">20260101</udt:DateTimeString>
</ram:IssueDateTime></rsm:ExchangedDocument>
<rsm:SupplyChainTradeTransaction><ram:ApplicableHeaderTradeAgreement/>
<ram:ApplicableHeaderTradeDelivery/><ram:ApplicableHeaderTradeSettlement/>
</rsm:SupplyChainTradeTransaction>
</rsm:CrossIndustryInvoice>"#;

static EMBEDDED: LazyLock<Validator> =
    LazyLock::new(|| Validator::embedded().expect("the embedded packs load"));

#[test]
fn missing_date_is_refused_before_the_run() {
    let clock = output(r#"<xsl:if test="current-date()"/>"#);
    let later = validator(&PLAIN, &[failing(&[]), clock]);
    assert!(later.needs_date());
    assert!(!validator(&PLAIN, &[failing(&[])]).needs_date());
    assert!(EMBEDDED.needs_date());

    // Any stylesheet run would exceed this budget.
    let mut options = Options::default();
    options.step_budget = 0;
    for (validator, input, named) in [
        (&later, "<r/>", "xsl/1.xsl"),
        (
            &*EMBEDDED,
            CII,
            "resources/cii/16b/xsl/EN16931-CII-validation.xsl",
        ),
    ] {
        match validator.validate(input.as_bytes(), &options) {
            Err(error @ Error::DateNotSupplied { .. }) => {
                let text = error.to_string();
                assert!(text.contains(named) && text.contains("date"), "{text}");
            }
            other => panic!("{named}: {other:?}"),
        }
    }
    // Nothing runs on a document without a scenario, so nothing needs the date.
    assert_eq!(run(&later, "<other/>", &options).scenario, None);

    let mut options = Options::default();
    options.current_date_time = Some(fixed_clock().0);
    let report = run(&EMBEDDED, CII, &options);
    assert!(report.scenario.is_some() && !report.findings.is_empty());

    // A timezone read during the run, not supplied either.
    let zoned = output(r#"<xsl:if test="xs:date(string(r/@d)) lt xs:date('2026-01-01Z')"/>"#);
    let result = validator(&PLAIN, &[zoned]).validate(b"<r d='2026-01-01'/>", &options);
    assert!(
        matches!(result, Err(Error::DateNotSupplied { .. })),
        "{result:?}"
    );
}

/// A Schematron source holding `patterns`, held in a pack beside stylesheets.
fn source(patterns: &str) -> String {
    format!(
        r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" queryBinding="xslt2"
xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:u="urn:u"><ns prefix="u" uri="urn:u"/>{patterns}</schema>"#
    )
}

const DEPTH: &str = r#"<function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:down" as="xs:integer">
<param name="n" as="xs:integer"/>
<sequence select="if ($n = 0) then 0 else u:down($n - 1)"/></function>"#;

fn rule(context: &str, assertion: &str) -> String {
    format!(r#"<pattern id="p"><rule context="{context}">{assertion}</rule></pattern>"#)
}

#[test]
fn schematron_finding_position() {
    let at = |report: &Report| -> Vec<(Option<u32>, Option<u32>)> {
        report.findings.iter().map(|f| (f.line, f.column)).collect()
    };
    let input = "<r>\n <b/><b/></r>";

    // The location is written as a compiled stylesheet writes it; `{{` and `}}` escape the
    // attribute value template.
    let located = output(
        r#"<svrl:failed-assert id="L" location="/Q{{}}r[1]/Q{{}}b[2]" test="t">
<svrl:text>L</svrl:text></svrl:failed-assert>"#,
    );
    let report = run(&validator(&PLAIN, &[located]), input, &Options::default());
    assert_eq!(at(&report), [(Some(2), Some(6))]);
    let json = report.to_json();
    assert!(json.contains("\"line\": 2"), "{json}");
    assert!(json.contains("\"column\": 6"), "{json}");

    // The source route writes the skeleton's form of the path.
    let fails = rule("b", r#"<assert id="S" test="false()">S</assert>"#);
    let report = run(
        &validator(&PLAIN, &[failing(&[]), source(&fails)]),
        input,
        &Options::default(),
    );
    let sourced: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.rule.as_deref() == Some("S"))
        .collect();
    let positions: Vec<_> = sourced.iter().map(|f| (f.line, f.column)).collect();
    assert_eq!(positions, [(Some(2), Some(2)), (Some(2), Some(6))]);
    assert_eq!(sourced[1].location, "/r[1]/b[2]");
}

#[test]
fn source_route_steps_feed_the_same_findings() {
    let b_holds = rule("r", r#"<assert id="B" flag="fatal" test="@ok">B</assert>"#);
    let sheets = [failing(&[("A", "warning")]), source(&b_holds)];
    let found = validator(&PLAIN, &sheets);
    let failed = run(&found, "<r/>", &Options::default());
    assert_eq!(
        rules(&failed),
        [("A", Severity::Warning), ("B", Severity::Error)]
    );
    assert_eq!(failed.svrl.len(), 2);
    let document = parsed("<r/>");
    let from_svrl: Vec<_> = failed
        .svrl
        .iter()
        .flat_map(|output| notar_report::findings(output, &document))
        .collect();
    assert_eq!(failed.findings, from_svrl);
    let held = run(&found, "<r ok='1'/>", &Options::default());
    assert_eq!(rules(&held), [("A", Severity::Warning)]);
    assert_eq!(held.svrl.len(), 2);

    // A dynamic error of a source is a finding, as for a stylesheet.
    let cast = rule(
        "r",
        r#"<assert id="C" test="xs:integer(@v) gt 0">C</assert>"#,
    );
    let report = run(
        &validator(&PLAIN, &[failing(&[]), source(&cast)]),
        "<r v='x'/>",
        &Options::default(),
    );
    assert_eq!(rules(&report), [("PROCESSING_ERROR", Severity::Error)]);
    let cause = report.findings[0].cause.as_deref().expect("a cause");
    assert!(cause.starts_with("xsl/1.xsl: "), "{cause}");
    assert_eq!(report.svrl.len(), 1);
}

#[test]
fn source_route_finding_detail() {
    let patterns = r#"<phase id="ph"><active pattern="p"/></phase>
<pattern id="p"><rule context="i">
<assert id="D" role="warn" test="@ok" diagnostics="d1 d2" properties="q">D</assert></rule></pattern>
<diagnostics><diagnostic id="d1">fixed</diagnostic>
<diagnostic id="d2">value <value-of select="@v"/></diagnostic></diagnostics>
<properties><property id="q" role="r" scheme="s">at <value-of select="@v"/></property></properties>"#;
    let defaulted = source(patterns).replacen("<schema ", "<schema defaultPhase=\"ph\" ", 1);
    let validator = validator(&PLAIN, &[failing(&[]), defaulted]);
    let input = "<r><i v='a'/><i v='b'/></r>";
    let report = run(&validator, input, &Options::default());
    assert_eq!(report.findings.len(), 2, "{report:?}");
    for (finding, value) in report.findings.iter().zip(["a", "b"]) {
        let diagnostics: Vec<_> = finding
            .diagnostics
            .iter()
            .map(|d| (d.id.as_str(), d.text.clone()))
            .collect();
        assert_eq!(
            diagnostics,
            [("d1", "fixed".to_owned()), ("d2", format!("value {value}"))]
        );
        let [property] = &finding.properties[..] else {
            panic!("one property: {finding:?}")
        };
        assert_eq!(
            (
                &*property.id,
                property.role.as_deref(),
                property.scheme.as_deref()
            ),
            ("q", Some("r"), Some("s"))
        );
        assert_eq!(property.text, format!("at {value}"));
        assert_eq!(finding.role.as_deref(), Some("warn"));
        assert_eq!(finding.phase.as_deref(), Some("ph"));
    }
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("JSON");
    let [first, second] = &json["findings"].as_array().expect("findings")[..] else {
        panic!("two findings: {json}")
    };
    assert_eq!(first["role"], "warn");
    assert_eq!(first["phase"], "ph");
    assert_eq!(
        first["diagnostics"][1],
        serde_json::json!({"id": "d2", "text": "value a"})
    );
    assert_eq!(
        first["properties"][0],
        serde_json::json!({"id": "q", "role": "r", "scheme": "s", "text": "at a"})
    );
    assert_eq!(second["diagnostics"][1]["text"], "value b");

    let document = parsed(input);
    let from_svrl: Vec<_> = report
        .svrl
        .iter()
        .flat_map(|output| notar_report::findings(output, &document))
        .collect();
    assert_eq!(report.findings, from_svrl);
}

#[test]
fn source_route_steps_share_the_limits_and_the_clock() {
    let clocked = rule(
        "r",
        r#"<assert id="D" test="current-date() gt xs:date('2000-01-01')">D</assert>"#,
    );
    let later = validator(&PLAIN, &[failing(&[]), source(&clocked)]);
    assert!(later.needs_date());
    match later.validate(b"<r/>", &Options::default()) {
        Err(error @ Error::DateNotSupplied { .. }) => {
            assert!(error.to_string().contains("xsl/1.xsl"), "{error}");
        }
        other => panic!("{other:?}"),
    }
    let report = run(&later, "<r/>", &dated());
    assert!(report.findings.is_empty(), "{:?}", report.findings);

    let plain = validator(
        &PLAIN,
        &[source(&rule("r", r#"<assert test="true()">T</assert>"#))],
    );
    assert!(!plain.needs_date());
    let mut starved = Options::default();
    starved.step_budget = 0;
    let result = plain.validate(b"<r/>", &starved);
    assert!(
        matches!(result, Err(Error::StepBudget { maximum: 0 })),
        "{result:?}"
    );

    let deep = rule("r", r#"<assert test="u:down(20) = 0">N</assert>"#);
    let deep = validator(&PLAIN, &[source(&format!("{DEPTH}{deep}"))]);
    assert_eq!(run(&deep, "<r/>", &Options::default()).findings, []);
    let mut shallow = Options::default();
    shallow.max_call_depth = 5;
    let result = deep.validate(b"<r/>", &shallow);
    assert!(
        matches!(result, Err(Error::CallDepth { maximum: 5 })),
        "{result:?}"
    );
}

#[cfg(feature = "rules-loader")]
const PEPPOL_RELEASES: [&str; 2] = ["3.0.22", "3.1.0"];
#[cfg(feature = "rules-loader")]
const PEPPOL_ID: &str =
    "urn:cen.eu:en16931:2017#compliant#urn:fdc:peppol.eu:2017:poacc:billing:3.0";
#[cfg(feature = "rules-loader")]
const PEPPOL_SCENARIOS: [(&str, &str); 2] = [
    ("Peppol BIS Billing 3.0 UBL Invoice", "UBL-Invoice-2.1.xsd"),
    (
        "Peppol BIS Billing 3.0 UBL CreditNote",
        "UBL-CreditNote-2.1.xsd",
    ),
];

/// The load-only pack of a Peppol release as `--load-only` wrote it below the corpus.
#[cfg(feature = "rules-loader")]
fn peppol_pack(root: &Path, release: &str) -> RulePack {
    let path = root
        .join("packs")
        .join(format!("peppol-bis3-{release}.pack"));
    let bytes = std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}; write it with `python3 tools/packs/build.py --load-only`",
            path.display()
        )
    });
    RulePack::from_pack_file(&bytes).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A validator over the pack of `release`, loaded once per test binary.
#[cfg(feature = "rules-loader")]
fn peppol_validator(root: &Path, release: &str) -> &'static Validator {
    static VALIDATORS: [OnceLock<Validator>; 2] = [OnceLock::new(), OnceLock::new()];
    let index = PEPPOL_RELEASES.iter().position(|r| *r == release);
    let index = index.expect("a known release");
    VALIDATORS[index].get_or_init(|| {
        Validator::new(vec![peppol_pack(root, release)]).expect("a single pack has no overlap")
    })
}

#[cfg(feature = "rules-loader")]
/// (file name, text) of each file of the release's `rules/examples`, sorted by name.
fn peppol_examples(root: &Path, release: &str) -> Vec<(String, String)> {
    let directory = root.join(format!("peppol-bis3-{release}/rules/examples"));
    let listing = std::fs::read_dir(&directory).unwrap_or_else(|e| panic!("{directory:?}: {e}"));
    let mut found: Vec<_> = listing
        .map(|entry| {
            let path = entry.expect("directory entry").path();
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                text,
            )
        })
        .collect();
    found.sort();
    found
}

#[cfg(feature = "rules-loader")]
#[test]
fn peppol_scenario_matches_by_root_and_customization_id() {
    let Some(root) = corpus_root() else { return };
    let options = dated();
    for release in PEPPOL_RELEASES {
        let pack = peppol_pack(&root, release);
        assert_eq!(pack.manifest().name, format!("peppol-bis3-{release}"));
        let scenarios = &pack.scenarios().scenarios;
        assert_eq!(scenarios.len(), 2, "{release}");
        for (scenario, (name, schema)) in scenarios.iter().zip(PEPPOL_SCENARIOS) {
            assert_eq!(scenario.name, name, "{release}");
            let location = |resources: &[notar_rules::Resource]| -> Vec<String> {
                resources.iter().map(|r| r.location.clone()).collect()
            };
            let maindoc = format!("resources/ubl/2.1/xsd/maindoc/{schema}");
            assert_eq!(location(&scenario.schemas), [maindoc], "{release}");
            assert_eq!(
                location(&scenario.schematrons),
                ["sch/CEN-EN16931-UBL.sch", "sch/PEPPOL-EN16931-UBL.sch"],
                "{release}"
            );
        }
        let selected = |text: &str| {
            let document = notar_xml::parse(text.as_bytes(), &options.parse).expect("well-formed");
            pack.scenarios().select(&document).map(|s| s.name.clone())
        };
        let examples = peppol_examples(&root, release);
        let example = |name: &str| &examples.iter().find(|(n, _)| n == name).expect(name).1;
        let (invoice, credit) = (
            example("base-example.xml"),
            example("base-creditnote-correction.xml"),
        );
        assert_eq!(selected(invoice).as_deref(), Some(PEPPOL_SCENARIOS[0].0));
        assert_eq!(selected(credit).as_deref(), Some(PEPPOL_SCENARIOS[1].0));

        for text in [invoice, credit] {
            // The XRechnung and the plain EN 16931 identifiers.
            for other in [
                "urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0",
                "urn:cen.eu:en16931:2017",
            ] {
                assert_eq!(
                    selected(&text.replacen(PEPPOL_ID, other, 1)),
                    None,
                    "{other}"
                );
            }
            // The Peppol identifier in the profile only.
            let profile = "urn:fdc:peppol.eu:2017:poacc:billing:01:1.0</cbc:ProfileID>";
            let moved = text
                .replacen(PEPPOL_ID, "urn:cen.eu:en16931:2017", 1)
                .replacen(profile, &format!("{PEPPOL_ID}</cbc:ProfileID>"), 1);
            assert_eq!(selected(&moved), None, "{release}");
        }
        let guideline = "<ram:ID>urn:cen.eu:en16931:2017</ram:ID>";
        let cii = CII.replacen(guideline, &format!("<ram:ID>{PEPPOL_ID}</ram:ID>"), 1);
        assert_ne!(cii, CII);
        assert_eq!(selected(&cii), None, "{release}");

        // The embedded packs select none of the examples.
        for (name, text) in &examples {
            assert_eq!(
                run(&EMBEDDED, text, &options).scenario,
                None,
                "{release} {name}"
            );
        }
    }
}

#[cfg(feature = "rules-loader")]
#[test]
fn peppol_examples_validate_through_the_source_route() {
    let Some(root) = corpus_root() else { return };
    for release in PEPPOL_RELEASES {
        let validator = peppol_validator(&root, release);
        assert!(!validator.needs_date());
        let examples = peppol_examples(&root, release);
        assert_eq!(examples.len(), 10, "{release}");
        let mut roots = BTreeMap::new();
        for (name, text) in &examples {
            let report = run(validator, text, &Options::default());
            let scenario = report
                .scenario
                .as_deref()
                .unwrap_or_else(|| panic!("{name}"));
            *roots.entry(scenario.to_owned()).or_insert(0) += 1;
            // Two outputs, CEN then Peppol, and so no schema finding: those end the run before.
            assert_eq!(report.svrl.len(), 2, "{release} {name}");
            let document = parsed(text);
            let from_svrl: Vec<_> = report
                .svrl
                .iter()
                .flat_map(|output| notar_report::findings(output, &document))
                .collect();
            assert_eq!(report.findings, from_svrl, "{release} {name}");
            // The examples are Peppol's positive test files: no finding of any kind, so no
            // `PROCESSING_ERROR` either.
            assert_eq!(rules(&report), [], "{release} {name}");
            assert_eq!(report.verdict, Verdict::Valid, "{release} {name}");
        }
        let counts: Vec<_> = roots.into_iter().collect();
        let [(credit, 1), (invoice, 9)] = &counts[..] else {
            panic!("{release}: {counts:?}");
        };
        assert_eq!(
            (credit.as_str(), invoice.as_str()),
            (PEPPOL_SCENARIOS[1].0, PEPPOL_SCENARIOS[0].0)
        );

        // Without the profile and the seller's name the CEN and the Peppol rules each find a fault.
        let base = &examples
            .iter()
            .find(|(n, _)| n == "base-example.xml")
            .expect("base")
            .1;
        let cut = |text: &str, from: &str, to: &str| {
            let start = text.find(from).unwrap_or_else(|| panic!("no {from}"));
            let end = start + text[start..].find(to).expect(to) + to.len();
            format!("{}{}", &text[..start], &text[end..])
        };
        let without_profile = cut(base, "<cbc:ProfileID>", "</cbc:ProfileID>");
        let supplier = without_profile
            .find("<cac:AccountingSupplierParty>")
            .expect("supplier");
        let (head, tail) = without_profile.split_at(supplier);
        let broken = format!(
            "{head}{}",
            cut(tail, "<cbc:RegistrationName>", "</cbc:RegistrationName>")
        );
        let report = run(validator, &broken, &Options::default());
        let fatal: Vec<_> = report
            .svrl
            .iter()
            .flat_map(|output| &output.entries)
            .filter_map(|entry| match entry {
                notar_schematron::Entry::FailedAssert(a) if a.flag.as_deref() == Some("fatal") => {
                    a.id.as_deref()
                }
                _ => None,
            })
            .collect();
        for rule in ["PEPPOL-EN16931-R001", "BR-06"] {
            assert!(
                fatal.contains(&rule),
                "{release}: {rule} not among {fatal:?}"
            );
            let finding = report
                .findings
                .iter()
                .find(|f| f.rule.as_deref() == Some(rule));
            assert!(finding.is_some(), "{release}: {rule}");
        }
        assert_eq!(report.verdict, Verdict::Invalid, "{release}");

        let mut starved = Options::default();
        starved.step_budget = 1000;
        let result = validator.validate(base.as_bytes(), &starved);
        assert!(
            matches!(result, Err(Error::StepBudget { maximum: 1000 })),
            "{result:?}"
        );
    }
}

fn corpus() -> Option<&'static Members> {
    static CORPUS: OnceLock<Members> = OnceLock::new();
    let root = corpus_root()?;
    Some(CORPUS.get_or_init(|| corpus_documents(&root)))
}

fn embedded_pack(prefix: &str) -> RulePack {
    let mut packs = notar_rules::embedded().iter();
    let found = packs.find(|pack| pack.name.starts_with(prefix));
    RulePack::load(found.expect(prefix).files).expect("loads")
}

#[test]
fn validate_reports_every_svrl_finding_of_the_scenario() {
    let Some(documents) = corpus() else { return };
    let pack = embedded_pack("xrechnung-");
    let custom = pack.scenarios().custom_levels();
    let options = dated();
    let mut checked = BTreeSet::new();
    for (name, bytes) in documents {
        let syntax = match () {
            () if name.ends_with("_uncefact.xml") => "CII",
            () if name.ends_with("_ubl.xml") => "UBL",
            () => continue,
        };
        if !name.starts_with("xrechnung-testsuite") || checked.contains(syntax) {
            continue;
        }
        let document = notar_xml::parse(bytes, &options.parse).expect(name);
        let Some(scenario) = pack.scenarios().select(&document) else {
            continue;
        };
        let mut run_options = RunOptions::default();
        run_options.current_date_time = options.current_date_time;
        run_options.implicit_timezone = options.implicit_timezone;
        run_options.resolver = Some(pack.resolver());
        let svrl: Vec<_> = scenario
            .schematrons
            .iter()
            .map(|resource| {
                let stylesheet = pack.stylesheet(&resource.location).expect("compiled");
                let result = stylesheet.run(&document, &run_options).expect(name);
                notar_schematron::read(&result).expect(name)
            })
            .collect();
        let mut expected: Vec<_> = svrl
            .iter()
            .flat_map(|output| notar_report::findings(output, &document))
            .collect();
        if expected.is_empty() {
            continue;
        }
        for finding in &mut expected {
            let levels = custom.get(&scenario.name);
            let rule = finding.rule.as_ref();
            if let Some(level) = rule.and_then(|rule| levels?.get(rule)) {
                let custom = Severity::from_flag(Some(level));
                if custom != finding.severity {
                    finding.rule_severity = Some(finding.severity);
                    finding.severity = custom;
                }
            }
        }
        let report = EMBEDDED.validate(bytes, &options).expect(name);
        assert_eq!(report.scenario.as_ref(), Some(&scenario.name), "{name}");
        assert_eq!(report.findings, expected, "{name}");
        assert_eq!(report.svrl, svrl, "{name}");
        assert_eq!(svrl.len(), 2, "{name}");
        checked.insert(syntax);
    }
    assert_eq!(checked, BTreeSet::from(["CII", "UBL"]));
}

/// The position of every element, in the schxslt path form and in the skeleton's, and of every
/// attribute in the schxslt form, each written from the document itself.
fn path_positions(document: &Document) -> BTreeMap<String, (u32, u32)> {
    fn walk(
        document: &Document,
        node: NodeId,
        (schxslt, skeleton): (&str, &str),
        found: &mut BTreeMap<String, (u32, u32)>,
    ) {
        let place = |n: NodeId| {
            let at = document.position(n).expect("a parsed node has a position");
            (at.line, at.column)
        };
        let mut counts: BTreeMap<(Option<&str>, &str), usize> = BTreeMap::new();
        for child in document.children(node) {
            if document.kind(child) != NodeKind::Element {
                continue;
            }
            let namespace = document.namespace_uri(child);
            let local = document.local_name(child).expect("an element name");
            let count = counts.entry((namespace, local)).or_default();
            *count += 1;
            let uri = namespace.unwrap_or_default();
            let schxslt = format!("{schxslt}/Q{{{uri}}}{local}[{count}]");
            let skeleton = match namespace {
                None => format!(
                    "{skeleton}/{}[{count}]",
                    document.name(child).expect("a name")
                ),
                Some(uri) => format!("{skeleton}/*:{local}[namespace-uri()='{uri}'][{count}]"),
            };
            found.insert(schxslt.clone(), place(child));
            found.insert(skeleton.clone(), place(child));
            for attribute in document.attributes(child) {
                let uri = document.namespace_uri(attribute).unwrap_or_default();
                let local = document.local_name(attribute).expect("an attribute name");
                found.insert(format!("{schxslt}/@Q{{{uri}}}{local}"), place(attribute));
            }
            walk(document, child, (&schxslt, &skeleton), found);
        }
    }
    let mut found = BTreeMap::new();
    walk(document, document.root(), ("", ""), &mut found);
    found
}

/// `bytes` with the content of its first `PayableAmount` element replaced.
fn payable_amount_changed(bytes: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(bytes).ok()?;
    let name = text.find("PayableAmount")?;
    let start = name + text[name..].find('>')? + 1;
    let end = start + text[start..].find('<')?;
    Some([&text[..start], "0.01", &text[end..]].concat().into_bytes())
}

#[test]
fn corpus_schematron_findings_carry_positions() {
    let Some(documents) = corpus() else { return };
    let options = dated();
    // Per pack family: the findings whose location names an element or an attribute. Each family
    // is run alone, as a one-pack validator, over the documents its own scenarios select.
    let mut checked: BTreeMap<&str, usize> = BTreeMap::new();
    for family in ["xrechnung-", "en16931-", "facturx-"] {
        let pack = embedded_pack(family);
        let validator = Validator::new(vec![embedded_pack(family)]).expect("one pack");
        let mut with_findings = 0;
        // Each document as it is and with its payable amount changed, which breaks a rule
        // of the EN 16931 pack that the corpus invoices otherwise satisfy.
        let inputs = documents.iter().flat_map(|(name, bytes)| {
            let changed = payable_amount_changed(bytes);
            let both = [Some(bytes.clone()), changed];
            both.into_iter().flatten().map(move |input| (name, input))
        });
        for (name, bytes) in inputs {
            if with_findings == 20 {
                break;
            }
            let Ok(document) = notar_xml::parse(&bytes, &options.parse) else {
                continue;
            };
            if pack.scenarios().select(&document).is_none() {
                continue;
            }
            let Ok(report) = validator.validate(&bytes, &options) else {
                continue;
            };
            if report.svrl.is_empty() {
                continue;
            }
            with_findings += usize::from(!report.findings.is_empty());
            let reference = path_positions(&document);
            for finding in &report.findings {
                let location = finding.location.as_str();
                let steps_of_other_nodes = ["text()", "comment()", "processing-instruction("];
                let named = (location.starts_with("/Q{")
                    && !steps_of_other_nodes
                        .iter()
                        .any(|step| location.contains(step)))
                    || location.starts_with("/*:");
                if !named {
                    continue;
                }
                let expected = reference
                    .get(location)
                    .unwrap_or_else(|| panic!("{name}: {location} names no node"));
                let found = finding.line.zip(finding.column);
                assert_eq!(found, Some(*expected), "{name}: {location}");
                *checked.entry(family).or_default() += 1;
            }
        }
    }
    for family in ["xrechnung-", "en16931-", "facturx-"] {
        assert!(
            checked.get(family).is_some_and(|&n| n > 0),
            "{family}: {checked:?}"
        );
    }
}

#[test]
fn default_validator_selects_once_by_the_first_pack_with_a_scenario() {
    for names in [["first", "second"], ["second", "first"]] {
        let packs = names.map(|name| {
            let scenario = Fixture {
                name,
                family: name,
                ..PLAIN
            };
            load(&scenario, &[failing(&[])]).expect("the fixture loads")
        });
        let validator = Validator::new(packs.into()).expect("two families do not overlap");
        let report = run(&validator, "<r/>", &Options::default());
        assert_eq!(report.scenario.as_deref(), Some(names[0]));
    }
}

#[test]
fn default_validator_selects_once() {
    let Some(documents) = corpus() else { return };
    let packs: Vec<RulePack> = notar_rules::embedded()
        .iter()
        .map(|pack| RulePack::load(pack.files).expect("loads"))
        .collect();
    let [en16931, facturx, xrechnung] = ["en16931-", "facturx-", "xrechnung-"].map(|prefix| {
        let found = packs
            .iter()
            .find(|pack| pack.manifest().name.starts_with(prefix));
        found.expect(prefix)
    });
    let options = dated();
    let (mut en, mut xr, mut both) = (0, 0, 0);
    for (name, bytes) in documents {
        let Ok(document) = notar_xml::parse(bytes, &options.parse) else {
            continue;
        };
        let first = en16931.scenarios().select(&document);
        let second = xrechnung.scenarios().select(&document);
        // The Factur-X pack takes no document the KoSIT packs leave over.
        let own = facturx.scenarios().select(&document);
        assert!(
            own.is_none() || first.is_some() || second.is_some(),
            "{name}"
        );
        // Documents under an identifier that the Factur-X and XRechnung packs share.
        both += usize::from(own.is_some() && first.is_none());
        let expected = match (first, second) {
            (Some(first), second) => {
                en += 1;
                // The XRechnung pack holds the same scenario, never a different one.
                assert_eq!(second.map(|s| &s.name), Some(&first.name), "{name}");
                Some(&first.name)
            }
            (None, Some(second)) => {
                xr += 1;
                assert!(second.name.contains("XRechnung"), "{name}: {}", second.name);
                Some(&second.name)
            }
            (None, None) => None,
        };
        let report = EMBEDDED.validate(bytes, &options);
        let report = report.unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(report.scenario.as_ref(), expected, "{name}");
    }
    assert!(
        en > 0 && xr > 0 && both > 0,
        "{en} EN 16931, {xr} XRechnung and {both} shared documents"
    );
}

/// A CII invoice with one guideline parameter per element of `identifiers`, `None` for one
/// without an `ID`.
fn cii(identifiers: &[Option<&str>]) -> String {
    let parameters: String = identifiers
        .iter()
        .map(|identifier| {
            let id = identifier.map(|id| format!("<ram:ID>{id}</ram:ID>"));
            format!(
                "<ram:GuidelineSpecifiedDocumentContextParameter>{}\
                 </ram:GuidelineSpecifiedDocumentContextParameter>",
                id.unwrap_or_default()
            )
        })
        .collect();
    format!(
        "<rsm:CrossIndustryInvoice \
         xmlns:rsm=\"urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100\" \
         xmlns:ram=\"urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100\">\
         <rsm:ExchangedDocumentContext>{parameters}</rsm:ExchangedDocumentContext>\
         </rsm:CrossIndustryInvoice>"
    )
}

#[test]
fn profile_scenarios_unknown_identifier() {
    let alone = Validator::new(vec![embedded_pack("facturx-")]).expect("one pack");
    let options = dated();
    let minimum = "urn:factur-x.eu:1p0:minimum";
    for identifiers in [
        &[][..],
        &[None],
        &[Some("")],
        &[Some("urn:factur-x.eu:1p0:basic")],
        &[Some(" urn:factur-x.eu:1p0:minimum ")],
        &[Some("urn:example:minimum")],
        &[Some(minimum), Some("urn:factur-x.eu:1p0:basicwl")],
    ] {
        let input = cii(identifiers);
        for validator in [&*EMBEDDED, &alone] {
            let report = run(validator, &input, &options);
            assert_eq!(report.scenario, None, "{identifiers:?}");
            assert_eq!(report.verdict, Verdict::Invalid, "{identifiers:?}");
        }
    }

    let input = cii(&[Some(minimum), Some("urn:zugferd.de:2p0:minimum")]);
    for validator in [&*EMBEDDED, &alone] {
        let report = run(validator, &input, &options);
        assert_eq!(report.scenario.as_deref(), Some("Factur-X 1.09.2 MINIMUM"));
    }

    let input = cii(&[Some(
        "urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0",
    )]);
    let kosit = run(&EMBEDDED, &input, &options).scenario.expect("selected");
    assert!(
        kosit.contains("XRechnung") && kosit.contains("CII"),
        "{kosit}"
    );
    let own = run(&alone, &input, &options).scenario;
    assert_eq!(own.as_deref(), Some("Factur-X 1.09.2 XRECHNUNG"));
}

const EN16931_ID: &str = "urn:cen.eu:en16931:2017";
const XRECHNUNG_CII_ID: &str =
    "urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0";
const BASIC_ID: &str = "urn:cen.eu:en16931:2017#compliant#urn:factur-x.eu:1p0:basic";

fn with_rules(rules: Option<RuleFamily>) -> Options {
    let mut options = dated();
    options.rules = rules;
    options
}

/// The scenario and the name of the pack that judged `input`.
fn scenario_and_pack(
    validator: &Validator,
    input: &str,
    options: &Options,
) -> (Option<String>, String) {
    let report = run(validator, input, options);
    let pack = report.pack.map(|pack| pack.name);
    (report.scenario, pack.unwrap_or_default())
}

#[test]
fn rule_family_choice_picks_the_scenario_on_shared_identifiers() {
    let cases = [
        (
            EN16931_ID,
            "EN16931 (CII)",
            "en16931-",
            "Factur-X 1.09.2 EN16931",
        ),
        (
            XRECHNUNG_CII_ID,
            "XRechnung",
            "xrechnung-",
            "Factur-X 1.09.2 XRECHNUNG",
        ),
    ];
    for (id, kosit_scenario, kosit_pack, facturx_scenario) in cases {
        let input = cii(&[Some(id)]);
        let (scenario, pack) =
            scenario_and_pack(&EMBEDDED, &input, &with_rules(Some(RuleFamily::FacturX)));
        assert_eq!(scenario.as_deref(), Some(facturx_scenario), "{id}");
        assert_eq!(pack, "facturx-1.09.2", "{id}");
        let (scenario, pack) =
            scenario_and_pack(&EMBEDDED, &input, &with_rules(Some(RuleFamily::Kosit)));
        let scenario = scenario.expect("a KoSIT scenario");
        assert!(scenario.contains(kosit_scenario), "{id}: {scenario}");
        assert!(pack.starts_with(kosit_pack), "{id}: {pack}");
    }
}

#[test]
fn rule_family_choice_default_is_unchanged() {
    let documents = [
        cii(&[Some(EN16931_ID)]),
        cii(&[Some(XRECHNUNG_CII_ID)]),
        cii(&[Some(BASIC_ID)]),
        VALID_UBL.to_owned(),
    ];
    for input in &documents {
        let default = scenario_and_pack(&EMBEDDED, input, &dated());
        for rules in [None, Some(RuleFamily::Kosit)] {
            assert_eq!(
                scenario_and_pack(&EMBEDDED, input, &with_rules(rules)),
                default
            );
        }
    }
    assert_eq!(
        scenario_and_pack(&EMBEDDED, &documents[0], &dated())
            .0
            .as_deref(),
        Some("EN16931 (CII)")
    );
}

#[test]
fn rule_family_choice_falls_back_to_the_other_family() {
    let default = scenario_and_pack(&EMBEDDED, VALID_UBL, &dated());
    assert!(default.0.is_some());
    let chosen = scenario_and_pack(&EMBEDDED, VALID_UBL, &with_rules(Some(RuleFamily::FacturX)));
    assert_eq!(chosen, default);

    let basic = cii(&[Some(BASIC_ID)]);
    let (scenario, pack) =
        scenario_and_pack(&EMBEDDED, &basic, &with_rules(Some(RuleFamily::Kosit)));
    assert_eq!(scenario.as_deref(), Some("Factur-X 1.09.2 BASIC"));
    assert_eq!(pack, "facturx-1.09.2");

    for (rules, name) in [
        (RuleFamily::FacturX, "EN16931 (CII)"),
        (RuleFamily::Kosit, "Factur-X 1.09.2 MINIMUM"),
    ] {
        let mut options = with_rules(Some(rules));
        options.scenario = Some(name.to_owned());
        let (scenario, _) = scenario_and_pack(&EMBEDDED, VALID_UBL, &options);
        assert_eq!(scenario.as_deref(), Some(name));
    }
}

#[test]
fn rule_family_choice_orders_by_manifest_family() {
    let fixtures = |order: &[(&'static str, &'static str)]| {
        let packs = order.iter().map(|&(family, matcher)| {
            let scenario = Fixture {
                name: family,
                family,
                matcher,
                ..PLAIN
            };
            load(&scenario, &[failing(&[])]).expect("the fixture loads")
        });
        Validator::new(packs.collect()).expect("the families do not overlap")
    };
    let scenario_of =
        |validator: &Validator, rules| run(validator, "<r/>", &with_rules(rules)).scenario;
    let all = fixtures(&[
        ("peppol-bis3", "/r"),
        ("xrechnung-2.3", "/r"),
        ("fr-ctc", "/r"),
        ("facturx-xrechnung", "/r"),
    ]);
    for (rules, first) in [
        (None, "peppol-bis3"),
        (Some(RuleFamily::Kosit), "xrechnung-2.3"),
        (Some(RuleFamily::FacturX), "fr-ctc"),
    ] {
        assert_eq!(
            scenario_of(&all, rules).as_deref(),
            Some(first),
            "{rules:?}"
        );
    }
    let reversed = fixtures(&[
        ("facturx-xrechnung", "/r"),
        ("fr-ctc", "/r"),
        ("xrechnung-2.3", "/r"),
        ("peppol-bis3", "/r"),
    ]);
    for (rules, first) in [
        (None, "facturx-xrechnung"),
        (Some(RuleFamily::Kosit), "xrechnung-2.3"),
        (Some(RuleFamily::FacturX), "facturx-xrechnung"),
    ] {
        assert_eq!(
            scenario_of(&reversed, rules).as_deref(),
            Some(first),
            "{rules:?}"
        );
    }
    // The packs that were not chosen keep their order.
    let unmatched = fixtures(&[
        ("fr-ctc", "/r"),
        ("peppol-bis3", "/r"),
        ("xrechnung-2.3", "/x"),
    ]);
    let kosit = scenario_of(&unmatched, Some(RuleFamily::Kosit));
    assert_eq!(kosit.as_deref(), Some("fr-ctc"));
}

#[test]
fn validator_is_shared_across_threads() {
    let Some(documents) = corpus() else { return };
    let options = dated();
    let invoices: Vec<(&[u8], Report)> = documents
        .iter()
        .filter(|(name, _)| name.starts_with("xrechnung-testsuite"))
        .filter_map(|(name, bytes)| {
            let report = EMBEDDED.validate(bytes, &options).expect(name);
            report.scenario.is_some().then_some((&bytes[..], report))
        })
        .take(6)
        .collect();
    assert_eq!(invoices.len(), 6);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let options = dated();
                for (bytes, expected) in &invoices {
                    let report = EMBEDDED.validate(bytes, &options).expect("validates");
                    assert_eq!(&report, expected);
                }
            });
        }
    });
}

#[test]
fn validate_all_equals_validate_per_document() {
    let nested = "<a>".repeat(100_000);
    let cycle: [&[u8]; 5] = [
        VALID_UBL.as_bytes(),
        INCOMPLETE_CII.as_bytes(),
        SCHEMA_INVALID_UBL.as_bytes(),
        b"<a>",
        nested.as_bytes(),
    ];
    let documents: Vec<&[u8]> = (0..40).map(|index| cycle[index % cycle.len()]).collect();
    let options = dated();
    let all = EMBEDDED.validate_all(&documents, &options);
    assert_eq!(all.len(), documents.len());
    for (index, (document, result)) in documents.iter().zip(&all).enumerate() {
        match (EMBEDDED.validate(document, &options), result) {
            (Ok(expected), Ok(report)) => assert_eq!(&expected, report, "document {index}"),
            (Err(expected), Err(error)) => {
                assert_eq!(expected.to_string(), error.to_string(), "document {index}")
            }
            (expected, result) => panic!("document {index}: {expected:?} against {result:?}"),
        }
    }
    assert_eq!(all.iter().filter(|result| result.is_err()).count(), 8);
    assert!(EMBEDDED.validate_all(&[], &options).is_empty());
}

#[test]
fn schema_sets_load_once_per_pack() {
    for embedded in notar_rules::embedded() {
        let pack = RulePack::load(embedded.files).expect("loads");
        let mut sets = BTreeMap::new();
        for scenario in &pack.scenarios().scenarios {
            let location = &scenario.schemas[0].location;
            let set = pack.schema_set(location).expect(location);
            let first = *sets.entry(location).or_insert(set);
            assert!(std::ptr::eq(first, set), "{location}");
        }
        assert!(!sets.is_empty(), "{}", embedded.name);
    }
    let spelled = Fixture {
        schemas: &["./xsd/s.xsd"],
        ..PLAIN
    };
    let pack = load(&spelled, &[failing(&[])]).expect("the fixture loads");
    let set = pack
        .schema_set("./xsd/s.xsd")
        .expect("the spelled location");
    let plain = pack.schema_set("xsd/s.xsd").expect("the plain location");
    assert!(std::ptr::eq(set, plain));
}

const SCHEMA_INVALID_UBL: &str = include_str!("../../notar-cli/tests/data/schema-invalid-ubl.xml");

fn assert_schema_reject(report: &Report, scenario: &str) {
    assert_eq!(report.verdict, Verdict::Invalid, "{report:?}");
    assert_eq!(report.scenario.as_deref(), Some(scenario));
    assert!(report.svrl.is_empty(), "{report:?}");
    assert!(!report.findings.is_empty());
    for finding in &report.findings {
        let rule = finding.rule.as_deref().expect("a rule");
        assert!(rule.starts_with("cvc-"), "{finding:?}");
        assert_eq!(finding.severity, Severity::Fatal, "{finding:?}");
        assert_eq!(finding.cause, None, "{finding:?}");
    }
}

#[test]
fn schema_error_ends_the_run() {
    let closed = Fixture {
        accept: Some("true()"),
        custom_levels: "<customLevel level=\"warning\">cvc-complex-type.2.4.a</customLevel>",
        schema: CLOSED,
        ..PLAIN
    };
    let validator = validator(&closed, &[failing(&[("E", "error")])]);
    let valid = run(&validator, "<r><a/><b>1</b></r>", &Options::default());
    assert_eq!(rules(&valid), [("E", Severity::Error)]);
    assert_eq!(valid.verdict, Verdict::Valid);

    // Any stylesheet run would exceed this budget.
    let mut options = Options::default();
    options.step_budget = 0;
    for (input, codes) in [
        // Out of order.
        ("<r><b>1</b><a/></r>", &["cvc-complex-type.2.4.a"][..]),
        // A value its type refuses.
        (
            "<r><b>x</b></r>",
            &["cvc-datatype-valid.1.2.1", "cvc-type.3.1.3"],
        ),
        // An unknown element.
        ("<r><c/></r>", &["cvc-complex-type.2.4.a"]),
        // Three independent errors.
        (
            "<r z='1'><a><c/></a><b>1</b><d/></r>",
            &[
                "cvc-complex-type.3.2.2",
                "cvc-type.3.1.2",
                "cvc-complex-type.2.4.a",
            ],
        ),
    ] {
        let report = run(&validator, input, &options);
        assert_schema_reject(&report, "plain");
        let found = report.findings.iter().filter_map(|f| f.rule.as_deref());
        assert_eq!(found.collect::<Vec<_>>(), codes, "{input}");
    }

    let report = run(&EMBEDDED, SCHEMA_INVALID_UBL, &dated());
    let scenario = report.scenario.clone().expect("a scenario");
    assert!(scenario.contains("XRechnung"), "{scenario}");
    assert_schema_reject(&report, &scenario);
}

#[test]
fn named_scenario_runs_whatever_the_match() {
    const XRECHNUNG: &str = "EN16931 XRechnung (UBL Invoice)";
    let invoice = include_str!("../../notar-cli/tests/data/valid-xrechnung-ubl.xml");
    let plain = invoice.replace("#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0", "");
    let mut options = dated();

    let selected = run(&EMBEDDED, &plain, &options);
    assert_ne!(selected.scenario.as_deref(), Some(XRECHNUNG));

    options.scenario = Some(XRECHNUNG.to_owned());
    let named = run(&EMBEDDED, &plain, &options);
    assert_eq!(named.scenario.as_deref(), Some(XRECHNUNG));
    let rules = named.findings.iter().filter_map(|f| f.rule.as_deref());
    assert!(
        rules.clone().any(|rule| rule.starts_with("BR-DE")),
        "{:?}",
        rules.collect::<Vec<_>>()
    );

    options.scenario = Some("no such scenario".to_owned());
    let result = EMBEDDED.validate(plain.as_bytes(), &options);
    assert!(
        matches!(&result, Err(Error::UnknownScenario { name }) if name == "no such scenario"),
        "{result:?}"
    );
}

#[test]
fn schema_stage_boundaries() {
    let closed = Fixture {
        schema: CLOSED,
        ..PLAIN
    };
    let clock = output(r#"<xsl:if test="current-date()"/>"#);
    let validator = validator(&closed, std::slice::from_ref(&clock));
    let options = Options::default();
    assert_schema_reject(&run(&validator, "<r><c/></r>", &options), "plain");
    let result = validator.validate(b"<r/>", &options);
    assert!(
        matches!(result, Err(Error::DateNotSupplied { .. })),
        "{result:?}"
    );

    let notation = Fixture {
        schema: r#"<schema xmlns="http://www.w3.org/2001/XMLSchema">
<notation name="n" public="p"/></schema>"#,
        ..PLAIN
    };
    let two = Fixture {
        schemas: &["xsd/s.xsd", "xsd/s.xsd"],
        ..PLAIN
    };
    for (scenario, named) in [(notation, "xsd/s.xsd"), (two, "scenarios.xml")] {
        match load(&scenario, std::slice::from_ref(&clock)) {
            Err(notar_rules::Error::Pack { file, .. }) => assert_eq!(file, named),
            other => panic!("{named}: {other:?}"),
        }
    }
}

#[test]
fn schema_finding_location() {
    let closed = Fixture {
        schema: CLOSED,
        ..PLAIN
    };
    let validator = validator(&closed, &[failing(&[])]);
    let input = "<r>\n<a/><b>1</b>\n<b>x</b>\n</r>";
    let report = run(&validator, input, &Options::default());
    assert_schema_reject(&report, "plain");
    for finding in &report.findings {
        assert_eq!(
            finding.location,
            "/*:r[namespace-uri()=''][1]/*:b[namespace-uri()=''][2]"
        );
        // After the end tag.
        assert_eq!((finding.line, finding.column), (Some(3), Some(9)));
    }
    let json = report.to_json();
    assert!(json.contains("\"line\": 3,"), "{json}");
    assert!(json.contains("\"column\": 9"), "{json}");

    // A namespace name holding the quote of the literal it is written in.
    let input = r#"<r><c xmlns="urn:o'k"/></r>"#;
    let report = run(&validator, input, &Options::default());
    assert_eq!(
        report.findings[0].location,
        "/*:r[namespace-uri()=''][1]/*:c[namespace-uri()='urn:o''k'][1]"
    );
}

/// A valid UBL invoice with `content` in an extension element of a 1 MiB namespace. The schema
/// admits it undeclared, and the namespace name goes into the location of every finding below.
fn in_a_long_namespace(content: &str) -> String {
    let namespace = "n".repeat(1 << 20);
    let extension = format!(
        "<ext:UBLExtensions \
         xmlns:ext=\"urn:oasis:names:specification:ubl:schema:xsd:CommonExtensionComponents-2\">\
         <ext:UBLExtension><ext:ExtensionContent><x xmlns=\"urn:{namespace}\">{content}</x>\
         </ext:ExtensionContent></ext:UBLExtension></ext:UBLExtensions>"
    );
    let invoice = include_str!("../../notar-cli/tests/data/valid-xrechnung-ubl.xml");
    let first = "<cbc:CustomizationID>";
    invoice.replacen(first, &format!("{extension}{first}"), 1)
}

#[test]
fn schema_findings_are_cut_at_a_location_size() {
    let invoice = in_a_long_namespace(&"<cbc:IssueDate>x</cbc:IssueDate>".repeat(100));

    let report = run(&EMBEDDED, &invoice, &dated());
    assert_eq!(report.verdict, Verdict::Invalid);
    assert!(report.scenario.is_some() && report.svrl.is_empty());
    let (cut, listed) = report.findings.split_last().expect("findings");
    assert_eq!(cut.rule.as_deref(), Some("XSD-TRUNCATED"));
    assert_eq!(cut.severity, Severity::Fatal);
    assert_eq!(cut.location, "");
    assert!(!listed.is_empty());
    for finding in listed {
        let rule = finding.rule.as_deref().expect("a rule");
        assert!(rule.starts_with("cvc-"), "{rule}");
    }
    let size: usize = listed.iter().map(|f| f.location.len()).sum();
    assert!(size <= 8 << 20, "{size}");
}

#[test]
fn hostile_siblings_in_a_long_namespace() {
    let siblings = "<y/>".repeat(400_000);
    let invoice = in_a_long_namespace(&format!("{siblings}<cbc:IssueDate>x</cbc:IssueDate>"));
    let validator = &*EMBEDDED;

    let start = std::time::Instant::now();
    let report = run(validator, &invoice, &dated());
    let elapsed = start.elapsed();
    eprintln!("400,000 siblings in a 1 MiB namespace: {elapsed:?}");
    assert_schema_reject(&report, "EN16931 XRechnung (UBL Invoice)");
    // Hosted Windows runners are slower.
    let limit = if cfg!(windows) { 6 } else { 2 };
    assert!(elapsed.as_secs() < limit, "{elapsed:?}");
}

/// The day written `text`.
fn day(text: &str) -> Date {
    Date::parse(text).unwrap_or_else(|| panic!("{text} is a date"))
}

/// A version of the family `fixture` valid over `validity`, whose scenario `name` matches any
/// document.
fn version(name: &'static str, version: &'static str, validity: &'static str) -> RulePack {
    let scenario = Fixture {
        name,
        version,
        validity,
        matcher: "/*",
        ..PLAIN
    };
    load(&scenario, &[failing(&[])]).expect("the fixture loads")
}

fn on(date: &str) -> Options {
    let mut options = Options::default();
    options.as_of = Some(day(date));
    options
}

/// The scenario and the pack name of the report on `input`.
fn judged(validator: &Validator, input: &str, options: &Options) -> (String, String) {
    let report = run(validator, input, options);
    let pack = report.pack.expect("a pack judged the document");
    (report.scenario.expect("a scenario matched"), pack.name)
}

/// Two versions of one family: `old` (pack `fixture-1`) and `new` (pack `fixture-2`).
fn old_and_new(old: &'static str, new: &'static str) -> Vec<RulePack> {
    vec![version("old", "1", old), version("new", "2", new)]
}

fn versions(old: &'static str, new: &'static str) -> Validator {
    Validator::new(old_and_new(old, new)).expect("the periods do not overlap")
}

#[test]
fn as_of_selects_version_on_either_side_of_boundary() {
    // The validity of the old version, that of the new one, and the days either side of the
    // boundary.
    for (old, new, before, after) in [
        (
            r#"start="2026-01-01" end="2026-09-30""#,
            r#"start="2026-10-01""#,
            "2026-09-30",
            "2026-10-01",
        ),
        (
            r#"start="2026-01-01" end="2028-02-28""#,
            r#"start="2028-02-29""#,
            "2028-02-28",
            "2028-02-29",
        ),
        (
            r#"start="2026-01-01" end="2028-02-29""#,
            r#"start="2028-03-01""#,
            "2028-02-29",
            "2028-03-01",
        ),
    ] {
        for reversed in [false, true] {
            let mut packs = old_and_new(old, new);
            if reversed {
                packs.reverse();
            }
            let validator = Validator::new(packs).expect("adjacent periods do not overlap");
            for (date, scenario, pack) in
                [(before, "old", "fixture-1"), (after, "new", "fixture-2")]
            {
                let found = judged(&validator, "<r/>", &on(date));
                let expected = (scenario.to_owned(), pack.to_owned());
                assert_eq!(found, expected, "{before} {after} {reversed} {date}");
            }
        }
    }
}

const VALID_UBL: &str = include_str!("../../notar-cli/tests/data/valid-xrechnung-ubl.xml");
const INCOMPLETE_CII: &str = include_str!("../../notar-cli/tests/data/en16931-cii-incomplete.xml");
const VARL: &str = "http://www.xoev.de/de/validator/varl/1";

/// The `kosit_report` of `input` as text and parsed, and the `Report` beside it.
fn kosit(validator: &Validator, input: &str, options: &Options) -> (Report, String, Document) {
    let result = validator.kosit_report(input.as_bytes(), "docs/a.xml", options);
    let (report, text) = result.unwrap_or_else(|error| panic!("{input}: {error}"));
    let document = parsed(&text);
    (report, text, document)
}

/// The element children of `node` named `local` in the report namespace or the scenarios one, or
/// in none, all of them when `local` is `None`.
fn elements(document: &Document, node: NodeId, local: Option<&str>) -> Vec<NodeId> {
    let named = |&child: &NodeId| {
        document.kind(child) == NodeKind::Element
            && local.is_none_or(|local| document.local_name(child) == Some(local))
    };
    document.children(node).filter(named).collect()
}

fn root_element(document: &Document) -> NodeId {
    elements(document, document.root(), None)[0]
}

fn attribute(document: &Document, node: NodeId, name: &str) -> Option<String> {
    let mut attributes = document.attributes(node);
    let found = attributes.find(|&a| document.local_name(a) == Some(name));
    found.map(|a| document.string_value(a).into_owned())
}

/// The local names of the element children of `node`.
fn names(document: &Document, node: NodeId) -> Vec<String> {
    let all = elements(document, node, None);
    all.iter()
        .map(|&n| document.local_name(n).unwrap_or_default().to_owned())
        .collect()
}

/// The `id` of each validation step result of the report.
fn step_ids(document: &Document) -> Vec<String> {
    let root = root_element(document);
    let holder = elements(document, root, None)[3];
    let steps = elements(document, holder, Some("validationStepResult"));
    steps
        .iter()
        .filter_map(|&s| attribute(document, s, "id"))
        .collect()
}

fn clock(unix_seconds: i64) -> Options {
    let mut options = Options::default();
    options.set_clock(unix_seconds);
    options
}

#[test]
fn kosit_report_of_embedded_packs() {
    let options = clock(1_700_000_000);
    for (input, accepted) in [(VALID_UBL, true), (INCOMPLETE_CII, false)] {
        let (report, text, document) = kosit(&EMBEDDED, input, &options);
        assert!(
            text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?><rep:report"),
            "{text}"
        );
        let root = root_element(&document);
        assert_eq!(document.namespace_uri(root), Some(VARL));
        assert_eq!(
            attribute(&document, root, "varlVersion").as_deref(),
            Some("1.0.0")
        );
        assert_eq!(
            attribute(&document, root, "valid").as_deref(),
            Some(if accepted { "true" } else { "false" })
        );
        assert_eq!(
            names(&document, root),
            [
                "engine",
                "timestamp",
                "documentIdentification",
                "scenarioMatched",
                "assessment"
            ]
        );
        let engine = elements(&document, root, Some("engine"))[0];
        let name = elements(&document, engine, Some("name"))[0];
        assert_eq!(
            document.string_value(name),
            concat!("Notar ", env!("CARGO_PKG_VERSION"))
        );

        let scenario_matched = elements(&document, root, Some("scenarioMatched"))[0];
        let children = names(&document, scenario_matched);
        assert_eq!(&children[..2], ["scenario", "documentData"]);
        let ids = step_ids(&document);
        assert_eq!(ids.first().map(String::as_str), Some("val-xsd"));
        assert_eq!(ids.last().map(String::as_str), Some("val-xml"));
        let due = ids.iter().filter(|id| id.starts_with("val-sch.")).count();
        assert_eq!(
            due,
            if report.stage == Stage::Rules {
                report.svrl.len()
            } else {
                0
            },
            "{ids:?}"
        );

        let assessment = elements(&document, root, Some("assessment"))[0];
        let expected = if accepted { "accept" } else { "reject" };
        assert_eq!(names(&document, assessment), [expected]);
        assert_eq!(report.verdict == Verdict::Invalid, !accepted);
        if accepted {
            assert_eq!(report.stage, Stage::Rules);
            let data = elements(&document, scenario_matched, Some("documentData"))[0];
            assert_eq!(names(&document, data), ["seller", "id", "issueDate"]);
            let seller = elements(&document, data, Some("seller"))[0];
            assert_eq!(document.string_value(seller), "Beispiel Lieferant GmbH");
        }
    }
}

/// The XHTML `html` element of the explanation of the report `document`.
fn explanation_html(document: &Document) -> NodeId {
    let assessment = elements(document, root_element(document), Some("assessment"))[0];
    let verdict = elements(document, assessment, None)[0];
    let explanation = elements(document, verdict, Some("explanation"))[0];
    elements(document, explanation, Some("html"))[0]
}

#[test]
fn kosit_report_style_is_the_report_stylesheets() {
    const STYLESHEET: &str = include_str!(
        "../../notar-rules/packs/xrechnung-3.0.2+kosit-2026-08-31/resources/default-report.xsl"
    );
    let (_, _, document) = kosit(&EMBEDDED, VALID_UBL, &clock(0));
    let html = explanation_html(&document);
    let head = elements(&document, html, Some("head"))[0];
    let style = elements(&document, head, Some("style"))[0];
    let (_, after) = STYLESHEET.split_once("<style>").expect("a style element");
    let (written, _) = after.split_once("</style>").expect("the end of the style");
    assert_eq!(document.string_value(style), written);
}

#[test]
fn kosit_report_of_a_pack_with_another_report_stylesheet_has_no_document_data() {
    let validator = validator(&PLAIN, &[failing(&[("E", "warning")]), sheet("<o/>")]);
    let (_, _, document) = kosit(&validator, "<r/>", &clock(0));
    let root = root_element(&document);
    let scenario_matched = elements(&document, root, Some("scenarioMatched"))[0];
    assert_eq!(names(&document, scenario_matched)[0], "scenario");
    assert!(elements(&document, scenario_matched, Some("documentData")).is_empty());
    // The explanation has no list of the document's data.
    let html = explanation_html(&document);
    let body = elements(&document, html, Some("body"))[0];
    let metadata = elements(&document, body, Some("div"))[0];
    assert_eq!(elements(&document, metadata, Some("dl")).len(), 1);
    assert_eq!(
        step_ids(&document),
        ["val-xsd", "val-sch.1", "val-sch.2", "val-xml"]
    );
    // The step that produced no output is a processing error and the first step keeps its message.
    let steps = elements(&document, scenario_matched, Some("validationStepResult"));
    let messages = |step| elements(&document, step, Some("message"));
    let first = messages(steps[1]);
    assert_eq!(attribute(&document, first[0], "code").as_deref(), Some("E"));
    let second = messages(steps[2]);
    assert_eq!(
        attribute(&document, second[0], "code").as_deref(),
        Some("PROCESSING_ERROR")
    );
    assert_eq!(
        attribute(&document, steps[2], "valid").as_deref(),
        Some("false")
    );
}

#[test]
fn kosit_report_needs_the_supplied_time_and_gives_it_as_the_timestamp() {
    for (unix, day) in [(0, "1970-01-01"), (86_400 * 365, "1971-01-01")] {
        let (_, _, document) = kosit(&EMBEDDED, VALID_UBL, &clock(unix));
        let root = root_element(&document);
        let stamp = elements(&document, root, Some("timestamp"))[0];
        let text = document.string_value(stamp);
        assert!(text.starts_with(day), "{text}");
    }
    // Nothing is validated, and no timestamp is made up.
    for input in [VALID_UBL, "<other/>", "<r"] {
        let result = EMBEDDED.kosit_report(input.as_bytes(), "a", &Options::default());
        assert!(
            matches!(result, Err(Error::TimestampNotSupplied)),
            "{result:?}"
        );
    }
    let message = Error::TimestampNotSupplied.to_string();
    assert!(message.contains("current date and time"), "{message}");
}

#[test]
fn kosit_report_equals_the_validation_report() {
    let options = clock(1_700_000_000);
    for input in [
        VALID_UBL,
        INCOMPLETE_CII,
        SCHEMA_INVALID_UBL,
        "<other/>",
        "<r",
        "<!DOCTYPE r><r/>",
    ] {
        let (report, _, _) = kosit(&EMBEDDED, input, &options);
        assert_eq!(report, run(&EMBEDDED, input, &options), "{input}");
    }
}

#[test]
fn kosit_report_of_a_schema_error_holds_val_xsd_and_val_xml() {
    let (report, _, document) = kosit(&EMBEDDED, SCHEMA_INVALID_UBL, &clock(0));
    assert_eq!(report.stage, Stage::Schema);
    assert_eq!(step_ids(&document), ["val-xsd", "val-xml"]);
    let root = root_element(&document);
    let scenario_matched = elements(&document, root, Some("scenarioMatched"))[0];
    let steps = elements(&document, scenario_matched, Some("validationStepResult"));
    let messages = elements(&document, steps[0], Some("message"));
    assert_eq!(messages.len(), report.findings.len());
    assert_eq!(
        attribute(&document, steps[0], "valid").as_deref(),
        Some("false")
    );
    assert!(attribute(&document, messages[0], "lineNumber").is_some());
}

#[test]
fn kosit_report_of_unmatched_and_unreadable_input() {
    let options = clock(0);
    for (input, message, line) in [
        ("<other/>", false, false),
        ("<r", true, true),
        ("<!DOCTYPE r><r/>", true, false),
    ] {
        let (report, _, document) = kosit(&EMBEDDED, input, &options);
        assert_eq!(report.scenario, None, "{input}");
        let root = root_element(&document);
        assert_eq!(
            attribute(&document, root, "valid").as_deref(),
            Some("false")
        );
        let unmatched = elements(&document, root, Some("noScenarioMatched"))[0];
        let steps = elements(&document, unmatched, Some("validationStepResult"));
        assert_eq!(steps.len(), 1);
        let found = elements(&document, steps[0], Some("message"));
        assert_eq!(found.len(), usize::from(message), "{input}");
        if let Some(&found) = found.first() {
            assert_eq!(
                attribute(&document, found, "code").as_deref(),
                Some("generic-error")
            );
            assert_eq!(
                attribute(&document, found, "lineNumber").is_some(),
                line,
                "{input}"
            );
        }
        let assessment = elements(&document, root, Some("assessment"))[0];
        assert_eq!(names(&document, assessment), ["reject"]);
    }
}

#[test]
fn kosit_report_beyond_the_node_limit_is_a_limit_error() {
    let mut options = clock(0);
    options.parse.max_nodes = 5;
    let result = EMBEDDED.kosit_report(b"<other/>", "a", &options);
    assert!(matches!(result, Err(Error::Limit(_))), "{result:?}");
    assert!(EMBEDDED.validate(b"<other/>", &options).is_ok());
}

const UBL_NAMESPACES: &str =
    r#"xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2""#;

fn invoice(issue_date: &str) -> String {
    format!(
        r#"<Invoice xmlns="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2" {UBL_NAMESPACES}><cbc:ID>1</cbc:ID>{issue_date}</Invoice>"#
    )
}

fn credit_note(issue_date: &str) -> String {
    format!(
        r#"<CreditNote xmlns="urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2" {UBL_NAMESPACES}><cbc:ID>1</cbc:ID>{issue_date}</CreditNote>"#
    )
}

fn issued(text: &str) -> String {
    format!("<cbc:IssueDate>{text}</cbc:IssueDate>")
}

/// `CII` with its issue date element replaced by `element`.
fn cii_dated(element: &str) -> String {
    let close = "</ram:IssueDateTime>";
    let start = CII
        .find("<ram:IssueDateTime>")
        .expect("the fixture is dated");
    let end = CII.find(close).expect("and closes") + close.len();
    format!("{}{element}{}", &CII[..start], &CII[end..])
}

fn cii_issued(format: &str, text: &str) -> String {
    cii_dated(&format!(
        r#"<ram:IssueDateTime><udt:DateTimeString format="{format}"
xmlns:udt="urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100">{text}</udt:DateTimeString></ram:IssueDateTime>"#
    ))
}

#[test]
fn as_of_defaults_to_issue_date() {
    let versions = versions(
        r#"start="2026-01-01" end="2026-09-30""#,
        r#"start="2026-10-01""#,
    );
    let scenario = |input: &str, options: &Options| judged(&versions, input, options).0;
    let own = Options::default();
    let ubl = |date: &str| invoice(&issued(date));
    let note = |date: &str| credit_note(&issued(date));
    let cii = |date: &str| cii_issued("102", &date.replace('-', ""));
    let documents: [&dyn Fn(&str) -> String; 3] = [&ubl, &note, &cii];
    for (before, after) in [("2026-09-30", "2026-10-01"), ("2026-01-01", "2026-12-31")] {
        for (kind, document) in documents.iter().enumerate() {
            assert_eq!(scenario(&document(before), &own), "old", "{kind} {before}");
            assert_eq!(scenario(&document(after), &own), "new", "{kind} {after}");
        }
    }
    // A timezone suffix is ignored and the text is trimmed.
    for (text, expected) in [
        ("2026-09-30+01:00", "old"),
        ("2026-09-30Z", "old"),
        ("2026-10-01-05:00", "new"),
        ("\n 2026-09-30 \n", "old"),
    ] {
        assert_eq!(scenario(&ubl(text), &own), expected, "{text:?}");
    }
    // An explicit `as_of` wins over the date of the document.
    let late = ubl("2026-12-31");
    assert_eq!(scenario(&late, &own), "new");
    assert_eq!(scenario(&late, &on("2026-09-30")), "old");
    let early = cii("2026-01-01");
    assert_eq!(scenario(&early, &own), "old");
    assert_eq!(scenario(&early, &on("2026-10-01")), "new");
}

fn expired(report: &Report) -> Vec<&str> {
    let found = report.findings.iter();
    let found = found.filter(|f| f.rule.as_deref() == Some("PACK-EXPIRED"));
    found.map(|f| f.text.as_str()).collect()
}

#[test]
fn as_of_unreadable_issue_date_uses_newest() {
    // The newest version has ended: with no date there is nothing to warn about.
    let versions = versions(
        r#"start="2026-01-01" end="2026-09-30""#,
        r#"start="2026-10-01" end="2026-12-31""#,
    );
    let own = Options::default();
    let documents = [
        invoice(""),
        invoice(&issued("")),
        invoice(&issued("x")),
        invoice(&issued("2026-02-30")),
        invoice(&issued("20260930")),
        credit_note(&issued("2026-9-30")),
        cii_dated(""),
        cii_issued("610", "202609"),
        cii_issued("102", "20260230"),
        cii_issued("102", "2026093"),
        cii_issued("102", "２０２６０９３０"),
        // The date is no child of the document element.
        "<Invoice><IssueDate>2026-09-30</IssueDate></Invoice>".to_owned(),
    ];
    for input in &documents {
        let report = run(&versions, input, &own);
        assert_eq!(report.scenario.as_deref(), Some("new"), "{input}");
        assert!(expired(&report).is_empty(), "{input}");
    }
    // Before every period the earliest version runs, with no warning.
    for report in [
        run(&versions, "<r/>", &on("2025-06-01")),
        run(&versions, &invoice(&issued("2025-06-01")), &own),
    ] {
        assert_eq!(report.scenario.as_deref(), Some("old"));
        assert!(expired(&report).is_empty());
    }
}

/// Accepts a UBL Invoice with any content.
const ANY_INVOICE: &str = r#"<schema xmlns="http://www.w3.org/2001/XMLSchema"
targetNamespace="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2" elementFormDefault="qualified">
<element name="Invoice"><complexType><sequence><any processContents="skip" minOccurs="0" maxOccurs="unbounded"/></sequence></complexType></element></schema>"#;

#[test]
fn as_of_after_every_period_warns_expired() {
    // Versions that meet, then versions with a gap between them.
    for (old, last) in [
        (r#"start="2026-01-01" end="2026-09-30""#, "2026-09-30"),
        (r#"start="2026-01-01" end="2026-03-31""#, "2026-03-31"),
    ] {
        let versions = versions(old, r#"start="2026-10-01" end="2026-12-31""#);

        // After every period the newest version runs, and the report says that it ended.
        let report = run(&versions, "<r/>", &on("2027-01-01"));
        assert_eq!(report.scenario.as_deref(), Some("new"));
        let [text] = &expired(&report)[..] else {
            panic!("one warning: {:?}", report.findings)
        };
        assert!(
            text.contains("fixture-2") && text.contains("2026-12-31"),
            "{text}"
        );
        assert_eq!(report.verdict, Verdict::ValidWithWarnings);
        let warning = report
            .findings
            .iter()
            .find(|f| f.rule.as_deref() == Some("PACK-EXPIRED"));
        let warning = warning.expect("the warning");
        assert_eq!(
            (warning.severity, warning.location.as_str()),
            (Severity::Warning, "")
        );

        // The last valid day is still valid.
        let report = run(&versions, "<r/>", &on("2026-12-31"));
        assert!(expired(&report).is_empty());
        assert_eq!(report.verdict, Verdict::Valid);

        // Between the versions the older one runs, and it has ended.
        if last == "2026-03-31" {
            let report = run(&versions, "<r/>", &on("2026-06-01"));
            assert_eq!(report.scenario.as_deref(), Some("old"));
            let [text] = &expired(&report)[..] else {
                panic!("one warning: {:?}", report.findings)
            };
            assert!(text.contains("fixture-1") && text.contains(last), "{text}");
        }
    }

    // A version without an end never expires.
    let open = versions(
        r#"start="2026-01-01" end="2026-09-30""#,
        r#"start="2026-10-01""#,
    );
    assert!(expired(&run(&open, "<r/>", &on("2099-01-01"))).is_empty());

    // The issue date of a document that its schema accepts decides as well.
    let accepting = Fixture {
        validity: r#"start="2026-01-01" end="2026-03-31""#,
        schema: ANY_INVOICE,
        matcher: "/*",
        ..PLAIN
    };
    let accepting = validator(&accepting, &[failing(&[])]);
    let report = run(
        &accepting,
        &invoice(&issued("2026-03-31")),
        &Options::default(),
    );
    assert!(expired(&report).is_empty(), "{:?}", report.findings);
    let report = run(
        &accepting,
        &invoice(&issued("2026-04-01")),
        &Options::default(),
    );
    assert_eq!(expired(&report).len(), 1, "{:?}", report.findings);
    assert_eq!(report.verdict, Verdict::ValidWithWarnings);

    // The warning does not decide acceptance, and a schema refusal holds schema findings only.
    let ended = Fixture {
        validity: r#"start="2026-01-01" end="2026-03-31""#,
        schema: CLOSED,
        ..PLAIN
    };
    let ended = validator(&ended, &[failing(&[("E", "error")])]);
    let report = run(&ended, "<r/>", &on("2027-01-01"));
    assert_eq!(report.verdict, Verdict::Invalid);
    assert_eq!(expired(&report).len(), 1);
    let report = run(&ended, "<r><c/></r>", &on("2027-01-01"));
    assert_eq!(report.verdict, Verdict::Invalid);
    assert!(expired(&report).is_empty());
    assert!(
        report
            .findings
            .iter()
            .all(|f| f.severity == Severity::Fatal)
    );
}

#[test]
fn as_of_overlapping_periods_refused() {
    for (old, new) in [
        (
            r#"start="2026-01-01" end="2026-10-01""#,
            r#"start="2026-10-01""#,
        ),
        (r#"start="2026-01-01""#, r#"start="2026-10-01""#),
        (
            r#"start="2026-01-01" end="2026-12-31""#,
            r#"start="2026-10-01" end="2027-01-31""#,
        ),
        (r#"start="2026-10-01""#, r#"start="2026-10-01""#),
    ] {
        for reversed in [false, true] {
            let mut packs = old_and_new(old, new);
            if reversed {
                packs.reverse();
            }
            let case = format!("{old} {new} {reversed}");
            match Validator::new(packs) {
                Err(error @ Error::Overlap { .. }) => {
                    let text = error.to_string();
                    for named in ["fixture", "fixture-1", "fixture-2"] {
                        assert!(text.contains(named), "{case}: {text}");
                    }
                }
                other => panic!("{case}: {other:?}"),
            }
        }
    }
    // Two families may share their dates.
    let other = Fixture {
        family: "other",
        ..PLAIN
    };
    let packs = vec![
        version("old", "1", r#"start="2026-08-31""#),
        load(&other, &[failing(&[])]).expect("the fixture loads"),
    ];
    Validator::new(packs).expect("families do not overlap one another");
}

#[test]
fn report_names_pack() {
    let first = Fixture {
        name: "one",
        version: "7",
        ..PLAIN
    };
    let solo = validator(&first, &[failing(&[])]);
    let report = run(&solo, "<r/>", &Options::default());
    let pack = report.pack.clone().expect("a pack");
    assert_eq!(
        (pack.name.as_str(), pack.version.as_str()),
        ("fixture-7", "7")
    );
    let json = report.to_json();
    assert!(json.contains("\"pack\": {"), "{json}");

    // The schema refusal names it as well.
    let closed = Fixture {
        schema: CLOSED,
        ..first
    };
    let report = run(
        &validator(&closed, &[failing(&[])]),
        "<r><c/></r>",
        &Options::default(),
    );
    assert_eq!(report.verdict, Verdict::Invalid);
    assert_eq!(
        report.pack.map(|pack| pack.name),
        Some("fixture-7".to_owned())
    );

    // No scenario, no pack.
    for input in ["<other/>", "<r>", ""] {
        let report = run(&solo, input, &Options::default());
        assert_eq!(report.pack, None, "{input}");
        assert!(report.to_json().contains("\"pack\": null"), "{input}");
    }
}

#[test]
fn as_of_named_scenario_is_looked_up_among_the_chosen_versions() {
    let versions = versions(
        r#"start="2026-01-01" end="2026-09-30""#,
        r#"start="2026-10-01""#,
    );
    let mut options = on("2026-09-30");
    options.scenario = Some("old".to_owned());
    assert_eq!(
        run(&versions, "<r/>", &options).scenario.as_deref(),
        Some("old")
    );
    options.scenario = Some("new".to_owned());
    match versions.validate(b"<r/>", &options) {
        Err(Error::UnknownScenario { name }) => assert_eq!(name, "new"),
        other => panic!("{other:?}"),
    }
}

/// `text` with `{a}` and `{b}` replaced by the attributes of `r`, computed.
fn computed(text: &str) -> String {
    text.replace("{a}", r#"<xsl:value-of select="/r/@a"/>"#)
        .replace("{b}", r#"<xsl:value-of select="/r/@b"/>"#)
}

/// A stylesheet with one failed assertion per (id, text); `{a}` and `{b}` in a text are computed.
fn worded(assertions: &[(Option<&str>, &str)]) -> String {
    let content: String = assertions
        .iter()
        .map(|(id, text)| {
            let id = id.map_or_else(String::new, |id| format!(" id=\"{id}\""));
            format!(
                "<svrl:failed-assert{id} flag=\"error\" location=\"/r\" test=\"t\">\
                 <svrl:text>{}</svrl:text></svrl:failed-assert>",
                computed(text)
            )
        })
        .collect();
    output(&content)
}

/// A validator over `sheets` whose pack holds the German texts `german`.
fn german_validator(sheets: &[String], german: &str) -> Validator {
    let pack = load_files(&files(&PLAIN, sheets, None, Some(german))).expect("the fixture loads");
    Validator::new(vec![pack]).expect("a single pack has no overlap")
}

/// A dated run in `language`; a clock is what the KoSIT report needs.
fn speaking(language: Language) -> Options {
    let mut options = dated();
    options.language = language;
    options
}

const PACK_GERMAN: &str = r#"<messages>
<message rule="R-1" text="Value {1} is not in {2}">{2} enthält den Wert {1} nicht</message>
<message rule="R-1" text="The value {1} is not in {2}">Der Wert {1} fehlt in {2}</message>
</messages>"#;

fn worded_findings() -> Vec<String> {
    vec![worded(&[
        (Some("R-1"), "Value {a} is not in {b}"),
        (Some("R-1"), "The value {a} is not in {b}"),
        (Some("R-2"), "Value {a} is not in {b}"),
        (None, "Value {a} is not in {b}"),
        (Some("R-1"), "Value {a} differs from {b}"),
    ])]
}

fn messages(report: &Report) -> Vec<&str> {
    report.findings.iter().map(|f| f.message.as_str()).collect()
}

#[cfg(feature = "i18n-de")]
#[test]
fn language_german_fills_the_values_the_text_computed() {
    let validator = german_validator(&worded_findings(), PACK_GERMAN);
    let report = run(
        &validator,
        r#"<r a="12" b="the list"/>"#,
        &speaking(Language::German),
    );
    assert_eq!(
        messages(&report),
        [
            "the list enthält den Wert 12 nicht",
            // The second wording of the rule is the one that matches.
            "Der Wert 12 fehlt in the list",
            // The same wording under another rule, without a rule, and other literals.
            "Value 12 is not in the list",
            "Value 12 is not in the list",
            "Value 12 differs from the list",
        ]
    );
    let texts: Vec<_> = report.findings.iter().map(|f| f.text.as_str()).collect();
    assert_eq!(texts[0], "Value 12 is not in the list");
    assert_eq!(texts[1], "The value 12 is not in the list");
}

#[cfg(feature = "i18n-de")]
#[test]
fn language_german_gives_the_pack_text_for_an_empty_computed_value() {
    let validator = german_validator(&worded_findings(), PACK_GERMAN);
    let input = r#"<r a="" b="the list"/>"#;
    let report = run(&validator, input, &speaking(Language::German));
    for finding in &report.findings {
        assert_eq!(finding.message, finding.text, "{finding:?}");
    }
}

#[test]
fn language_english_gives_the_pack_text() {
    let validator = german_validator(&worded_findings(), PACK_GERMAN);
    let input = r#"<r a="12" b="the list"/>"#;
    let report = run(&validator, input, &speaking(Language::English));
    for finding in &report.findings {
        assert_eq!(finding.message, finding.text, "{finding:?}");
    }
    let by_default = run(&validator, input, &dated());
    assert_eq!(by_default, report);
}

#[cfg(feature = "i18n-de")]
#[test]
fn language_pack_german_comes_before_the_shared_catalogue() {
    let broken = output(r#"<xsl:value-of select="xs:integer(string(r/@v))"/>"#);
    let german = r#"<messages><message rule="PROCESSING_ERROR"
        text="The rules of a validation step could not be evaluated.">Paketdeutsch</message></messages>"#;
    let input = "<r v='x'/>";
    let packed = german_validator(std::slice::from_ref(&broken), german);
    let plain = validator(&PLAIN, &[broken]);
    let german = speaking(Language::German);
    assert_eq!(messages(&run(&packed, input, &german)), ["Paketdeutsch"]);
    assert_eq!(
        messages(&run(&plain, input, &german)),
        ["Die Regeln eines Prüfschritts konnten nicht ausgewertet werden."]
    );
    let english = speaking(Language::English);
    let report = run(&packed, input, &english);
    assert_eq!(messages(&report), [report.findings[0].text.as_str()]);
}

#[cfg(feature = "i18n-de")]
#[test]
fn language_leaves_svrl_text() {
    let validator = german_validator(&worded_findings(), PACK_GERMAN);
    let input = r#"<r a="12" b="the list"/>"#;
    let (english, english_kosit) = validator
        .kosit_report(input.as_bytes(), "in.xml", &speaking(Language::English))
        .expect("a report");
    let (german, german_kosit) = validator
        .kosit_report(input.as_bytes(), "in.xml", &speaking(Language::German))
        .expect("a report");
    assert_eq!(german_kosit, english_kosit);
    let max = Options::default().parse.max_nodes;
    assert_eq!(german.svrl_output(max).ok(), english.svrl_output(max).ok());
    assert!(
        german
            .svrl_output(max)
            .expect("SVRL")
            .contains("Value 12 is not in the list")
    );
    let found = german.findings.iter().zip(&english.findings);
    for (german, english) in found.clone() {
        assert_eq!(german.text, english.text);
    }
    assert_ne!(german.findings[0].message, german.findings[0].text);
}

#[cfg(feature = "i18n-de")]
#[test]
fn own_findings_in_german() {
    let german = speaking(Language::German);
    let plain = validator(&PLAIN, &[failing(&[])]);

    for input in ["", "<r>", "%PDF-1.7"] {
        let finding = &run(&plain, input, &german).findings[0];
        let expected = format!("Das Dokument ist nicht wohlgeformt: {}", finding.text);
        assert_eq!(finding.message, expected, "{input:?}");
    }
    let doctype = "<!DOCTYPE r [<!ENTITY e SYSTEM \"file:///x\">]><r>&e;</r>";
    let finding = &run(&plain, doctype, &german).findings[0];
    let (position, _) = finding.text.split_once(": ").expect("a position");
    assert_eq!(
        finding.message,
        format!(
            "{position}: Dokumenttypdeklaration abgelehnt (disallow-doctype-decl): \
             Ein Dokument mit DOCTYPE wird nicht verarbeitet"
        )
    );

    let broken = output(r#"<xsl:value-of select="xs:integer(string(r/@v))"/>"#);
    let report = run(&validator(&PLAIN, &[broken]), "<r v='x'/>", &german);
    assert_eq!(
        messages(&report),
        ["Die Regeln eines Prüfschritts konnten nicht ausgewertet werden."]
    );

    // Two packs and two dates: the older version after a gap, the newest after its end.
    let met = (
        r#"start="2026-01-01" end="2026-09-30""#,
        r#"start="2026-10-01" end="2026-12-31""#,
    );
    let gap = (
        r#"start="2026-01-01" end="2026-03-31""#,
        r#"start="2026-10-01" end="2026-12-31""#,
    );
    for ((old, new), as_of, pack, end) in [
        (met, "2027-01-01", "fixture-2", "2026-12-31"),
        (gap, "2026-06-30", "fixture-1", "2026-03-31"),
    ] {
        let mut options = on(as_of);
        options.language = Language::German;
        let report = run(&versions(old, new), "<r/>", &options);
        let expired = report
            .findings
            .iter()
            .find(|f| f.rule.as_deref() == Some("PACK-EXPIRED"));
        assert_eq!(
            expired.expect("the warning").message,
            format!(
                "Das Regelpaket {pack} gilt bis {end}; für den {as_of} gilt keine Version seiner Familie."
            )
        );
    }

    let cut = in_a_long_namespace(&"<cbc:IssueDate>x</cbc:IssueDate>".repeat(100));
    let report = run(&EMBEDDED, &cut, &german);
    let last = report.findings.last().expect("findings");
    assert_eq!(last.rule.as_deref(), Some("XSD-TRUNCATED"));
    assert_eq!(
        last.message,
        "Weitere Schemafehler werden nicht aufgeführt."
    );
    let first = &report.findings[0];
    assert_eq!(
        first.message, first.text,
        "the engine's schema message stays English"
    );
}
