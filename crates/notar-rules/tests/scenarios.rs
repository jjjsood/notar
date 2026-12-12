//! The scenario reader against inline files and the published XRechnung configuration.

#[path = "../../notar-conformance/tests/common/mod.rs"]
mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{
    Members, corpus_root, entry, manifest_entries, manifest_sha256, member, pinned_members,
};
use notar_conformance::{Expectation, Outcome, Reference, compare, read_reference};
use notar_rules::{Error, ScenarioSet};
use notar_xml::{Options, Position};
use notar_xpath::StaticContext;

/// A small complete file, one element per line.
const BASE: &str = r#"<scenarios xmlns="http://www.xoev.de/de/validator/framework/1/scenarios" frameworkVersion="1.0.0">
 <name>pack</name>
 <date>2026-01-01</date>
 <description><p>d</p></description>
 <scenario>
  <name>one</name>
  <namespace prefix="a">urn:a</namespace>
  <match>/a:doc</match>
  <validateWithXmlSchema><resource><name>s</name><location>s.xsd</location></resource></validateWithXmlSchema>
  <validateWithSchematron><resource><name>t</name><location>t.xsl</location></resource></validateWithSchematron>
  <createReport><resource><name>r</name><location>r.xsl</location></resource><customLevel level="warning">R-1</customLevel></createReport>
  <acceptMatch>/a:ok</acceptMatch>
 </scenario>
 <noScenarioReport><resource><name>n</name><location>n.xsl</location></resource></noScenarioReport>
</scenarios>
"#;

/// `BASE` with `from`, which it holds, replaced by `to`.
fn changed(from: &str, to: &str) -> String {
    assert!(BASE.contains(from), "the base file holds {from}");
    BASE.replacen(from, to, 1)
}

/// A scenario of the required elements only.
fn minimal_scenario(name: &str, expression: &str) -> String {
    format!(
        "<scenario><name>{name}</name><match>{expression}</match><validateWithXmlSchema>\
         <resource><name>s</name><location>s.xsd</location></resource>\
         </validateWithXmlSchema></scenario>"
    )
}

/// `BASE` with its scenario replaced by `scenarios`.
fn with_scenarios(scenarios: &str) -> String {
    let start = BASE.find("<scenario>").expect("a scenario");
    let end = BASE.find("<noScenarioReport>").expect("a report");
    format!("{}{scenarios}{}", &BASE[..start], &BASE[end..])
}

fn read(text: &str) -> ScenarioSet {
    ScenarioSet::read(text.as_bytes()).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

#[test]
fn scenarios_keep_the_file_and_their_elements() {
    let both = format!(
        "{}{}",
        minimal_scenario("first", "/a"),
        minimal_scenario("second", "/b")
    );
    let set = read(&with_scenarios(&both));
    assert_eq!(set.scenarios.len(), 2);
    for scenario in &set.scenarios {
        let element = scenario.element;
        assert_eq!(set.document.local_name(element), Some("scenario"));
        let name = set
            .document
            .children(element)
            .find(|&child| set.document.local_name(child) == Some("name"))
            .expect("a name");
        assert_eq!(set.document.string_value(name), scenario.name);
    }
}

fn defect(text: &str) -> (Option<Position>, String) {
    match ScenarioSet::read(text.as_bytes()) {
        Err(Error::Defective { position, message }) => (position, message),
        other => panic!("not refused: {other:?}\n{text}"),
    }
}

/// The position of the last occurrence of `marker` in the ASCII text.
fn position_of(text: &str, marker: &str) -> Position {
    let before = &text[..text.rfind(marker).expect("the marker")];
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    Position {
        line: before.matches('\n').count() as u32 + 1,
        column: (before.len() - line_start) as u32 + 1,
    }
}

/// `text` is refused with a message holding `named`, at the last `marker`.
#[track_caller]
fn refused(text: &str, named: &str, marker: &str) {
    let (position, message) = defect(text);
    assert!(message.contains(named), "{message:?} does not name {named}");
    assert_eq!(position, Some(position_of(text, marker)), "{message}");
}

fn published(corpus: &std::path::Path) -> ScenarioSet {
    let entries = manifest_entries();
    let members = pinned_members(corpus, entry(&entries, "xrechnung-config-2026-08-31"));
    ScenarioSet::read(member(&members, "scenarios.xml")).unwrap_or_else(|e| panic!("{e}"))
}

fn recordings(corpus: &std::path::Path) -> Vec<Expectation> {
    read_reference(
        &corpus.join("expectations"),
        Reference::Kosit,
        &manifest_sha256(),
    )
    .unwrap_or_else(|e| panic!("{e}"))
}

fn recorded_scenario(recording: &Expectation) -> Option<&str> {
    match &recording.outcome {
        Outcome::Kosit { scenario, .. } => scenario.as_deref(),
        Outcome::Saxon { .. } | Outcome::Mustang { .. } | Outcome::Phive { .. } => {
            panic!("a KoSIT recording")
        }
    }
}

#[test]
fn scenarios_published_configuration() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let set = published(&corpus);
    assert_eq!(set.name, "Validator Configuration XRechnung 3.0.2");
    assert_eq!(
        set.author.as_deref(),
        Some("Coordination Office for IT Standards (KoSIT)")
    );
    assert_eq!(set.date, "2026-09-02");
    assert_eq!(set.description.len(), 3);
    assert_eq!(
        set.no_scenario_report.location,
        "resources/default-report.xsl"
    );
    let names: Vec<&str> = set.scenarios.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "EN16931 XRechnung (UBL Invoice)",
            "EN16931 XRechnung Extension (UBL Invoice)",
            "EN16931 XRechnung CVD (UBL Invoice)",
            "EN16931 XRechnung (UBL CreditNote)",
            "EN16931 XRechnung CVD (UBL CreditNote)",
            "EN16931 XRechnung (CII)",
            "EN16931 XRechnung Extension (CII)",
            "EN16931 XRechnung CVD (CII)",
            "EN16931 (UBL Invoice)",
            "EN16931 (UBL CreditNote)",
            "EN16931 (CII)",
        ]
    );
    let count = |of: fn(&notar_rules::Scenario) -> usize| set.scenarios.iter().map(of).sum();
    let namespaces: usize = count(|s| s.namespaces.len());
    assert_eq!(namespaces, 33);
    let schemas: usize = count(|s| s.schemas.len());
    assert_eq!(schemas, 11);
    let schematrons: Vec<usize> = set.scenarios.iter().map(|s| s.schematrons.len()).collect();
    assert_eq!(schematrons, [2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1]);
    let first: Vec<&str> = set.scenarios[0]
        .schematrons
        .iter()
        .map(|r| r.location.as_str())
        .collect();
    assert_eq!(
        first,
        [
            "resources/ubl/2.1/xsl/EN16931-UBL-validation.xsl",
            "resources/xrechnung/3.0.2/xsl/XRechnung-UBL-validation.xsl",
        ]
    );
    // Both are wrapped over two lines in the file.
    assert_eq!(
        set.scenarios[5].schemas[0].name,
        "XML Schema for UN/CEFACT XML (SCRDM - CII uncoupled)"
    );
    assert_eq!(
        set.scenarios[0].namespaces[0].1,
        "urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2"
    );
    assert_eq!(count(|s| usize::from(s.report.is_some())), 11usize);
    assert_eq!(count(|s| usize::from(s.accept.is_some())), 11usize);
    let mut levels = BTreeMap::new();
    for report in set.scenarios.iter().filter_map(|s| s.report.as_ref()) {
        for (_, level) in &report.custom_levels {
            *levels.entry(level.as_str()).or_insert(0) += 1;
        }
    }
    assert_eq!(
        levels,
        BTreeMap::from([("error", 18), ("information", 24), ("warning", 14)])
    );
}

#[test]
fn scenarios_expression_uses_only_its_own_namespaces() {
    let sibling = minimal_scenario("two", "/a:doc") + "\n <noScenarioReport>";
    let text = changed("<noScenarioReport>", &sibling);
    let (position, message) = defect(&text);
    for named in ["two", "match", "XPST0081"] {
        assert!(message.contains(named), "{message:?} does not name {named}");
    }
    assert_eq!(position, Some(position_of(&text, "<match>")));

    let text = changed("/a:ok", "/b:ok");
    refused(&text, "acceptMatch: XPST0081", "<acceptMatch>");

    read(&changed(
        "/a:doc",
        "fn:exists(/a:doc) and xs:integer(1) = 1",
    ));
}

#[test]
fn scenarios_expression_syntax_error() {
    let parse_message = StaticContext::default()
        .compile("/doc[")
        .expect_err("a broken expression")
        .to_string();
    let text = changed("/a:doc", "/doc[");
    let (position, message) = defect(&text);
    for named in ["one", "match", "XPST0003", parse_message.as_str()] {
        assert!(message.contains(named), "{message:?} does not name {named}");
    }
    assert_eq!(position, Some(position_of(&text, "<match>")));
}

#[test]
fn scenarios_defective_unknown_names() {
    let text = changed("<match>", "<bogus/><match>");
    refused(&text, "bogus", "<bogus");
    let text = changed("<match>", "<x:other xmlns:x=\"urn:x\"/><match>");
    refused(&text, "other", "<x:other");
    let text = changed("<match>", "<match xmlns=\"urn:x\">");
    refused(&text, "match", "<match");
    let text = changed("<match>", "<match lax=\"1\">");
    refused(&text, "lax", "lax");
    let text = changed("<scenario>", "<scenario xml:lang=\"de\">");
    refused(&text, "lang", "xml:lang");
    let text = changed("<resource>", "<resource id=\"1\">");
    refused(&text, "id", "id=");
}

#[test]
fn scenarios_defective_missing_names() {
    for (from, to, named, at) in [
        ("<match>/a:doc</match>", "", "match", "<scenario>"),
        ("<date>2026-01-01</date>", "", "date", "<scenarios"),
        (
            "<noScenarioReport><resource><name>n</name><location>n.xsl</location></resource></noScenarioReport>",
            "",
            "noScenarioReport",
            "<scenarios",
        ),
        (
            "<location>n.xsl</location>",
            "",
            "location",
            "<resource><name>n",
        ),
        (
            "<validateWithXmlSchema><resource><name>s</name><location>s.xsd</location></resource></validateWithXmlSchema>",
            "<validateWithXmlSchema/>",
            "resource",
            "<validateWithXmlSchema",
        ),
        ("<p>d</p>", "", "p", "<description"),
        ("<p>d</p>", "<ul/>", "li", "<ul"),
        (" level=\"warning\"", "", "level", "<customLevel"),
        (" prefix=\"a\"", "", "prefix", "<namespace"),
        (
            " frameworkVersion=\"1.0.0\"",
            "",
            "frameworkVersion",
            "<scenarios",
        ),
    ] {
        refused(&changed(from, to), named, at);
    }
    refused(&with_scenarios(""), "scenario", "<scenarios");
}

#[test]
fn scenarios_defective_order() {
    let text = changed(
        "<name>pack</name>\n <date>2026-01-01</date>",
        "<date>2026-01-01</date>\n <name>pack</name>",
    );
    refused(&text, "date", "<date");
    let text = changed("<acceptMatch>/a:ok</acceptMatch>", "").replacen(
        "<createReport>",
        "<acceptMatch>/a:ok</acceptMatch><createReport>",
        1,
    );
    refused(&text, "createReport", "<createReport");
    let text = changed(
        "<match>/a:doc</match>",
        "<match>/a:doc</match><match>/a:doc</match>",
    );
    refused(&text, "match", "<match>");
}

#[test]
fn scenarios_defective_values() {
    let root = "<scenarios xmlns=\"http://www.xoev.de/de/validator/framework/1/scenarios\"";
    refused(
        &changed(root, "<scenarios xmlns=\"urn:other\""),
        "scenarios",
        "<scenarios",
    );
    for version in ["2.0.0", "10.0"] {
        refused(
            &changed("\"1.0.0\"", &format!("\"{version}\"")),
            "frameworkVersion",
            "frameworkVersion",
        );
    }
    refused(&changed("\"warning\"", "\"fatal\""), "level", "level=");
    for value in ["true", "1", "yes"] {
        let to = format!("<validateWithSchematron psvi=\"{value}\">");
        refused(&changed("<validateWithSchematron>", &to), "psvi", "psvi=");
    }
    let second = minimal_scenario(" one ", "/*") + "\n <noScenarioReport>";
    refused(
        &changed("<noScenarioReport>", &second),
        "one",
        "<name> one ",
    );
}

#[test]
fn scenarios_defective_content() {
    refused(
        &changed("<scenario>", "<scenario>stray"),
        "scenario",
        "stray",
    );
    refused(&changed("/a:doc", "/a:doc<b/>"), "b", "<b/>");
    let (position, _) = defect(&changed("</scenarios>", ""));
    assert!(position.is_some());
    let (position, message) = defect(&format!("<!DOCTYPE scenarios>{BASE}"));
    assert_eq!(position, Some(Position { line: 1, column: 1 }));
    assert!(message.starts_with("document type"), "{message}");
}

#[test]
fn scenarios_tolerated_input() {
    let text = BASE
        .replacen(
            "<name>pack</name>",
            "<name>\n  a\t wrapped\n name </name><author> A  B </author>",
            1,
        )
        .replacen(
            "<p>d</p>",
            "<p>d</p><ol><li>x</li></ol><ul><li>y</li><li>z</li></ul>",
            1,
        )
        .replacen(
            "<match>/a:doc</match>",
            "<!-- c --><?pi x?>\n<match>\n /a:doc<!-- c -->\t </match>",
            1,
        )
        .replacen(">urn:a<", ">\n  urn:a\n <", 1)
        .replacen(
            "<location>t.xsl</location>",
            "<location>\n t.xsl </location>",
            1,
        )
        .replacen(
            "<validateWithSchematron>",
            "<validateWithSchematron psvi=\"false\">",
            1,
        )
        .replacen(
            "<createReport>",
            "<validateWithSchematron psvi=\"0\"><resource><name>XML (CII\n      uncoupled)</name>\
             <location>u.xsl</location></resource></validateWithSchematron><createReport>",
            1,
        )
        .replacen(">R-1<", ">\n R-1 \t R-2 \n<", 1)
        .replacen("/a:ok", " /a:ok\n", 1);
    let set = read(&format!("<?pi?><!-- c -->\n{text}"));
    assert_eq!(set.name, "a wrapped name");
    assert_eq!(set.author.as_deref(), Some("A B"));
    assert_eq!(set.description, ["d"]);
    let scenario = &set.scenarios[0];
    assert_eq!(scenario.namespaces, [("a".to_owned(), "urn:a".to_owned())]);
    assert_eq!(scenario.matcher.text, "/a:doc");
    assert_eq!(scenario.accept.as_ref().expect("acceptMatch").text, "/a:ok");
    assert_eq!(scenario.schematrons[0].location, "t.xsl");
    assert_eq!(scenario.schematrons[1].name, "XML (CII uncoupled)");
    let report = scenario.report.as_ref().expect("createReport");
    let levels = ["R-1", "R-2"].map(|rule| (rule.to_owned(), "warning".to_owned()));
    assert_eq!(report.custom_levels, levels);
}

#[test]
fn scenarios_level_table_later_entry_wins() {
    let text = changed(
        "</createReport>",
        "<customLevel level=\"error\">R-1</customLevel></createReport>",
    );
    let one = BTreeMap::from([("R-1".to_owned(), "error".to_owned())]);
    assert_eq!(
        read(&text).custom_levels(),
        BTreeMap::from([("one".to_owned(), one)])
    );
    let none = changed("<customLevel level=\"warning\">R-1</customLevel>", "");
    assert!(read(&none).custom_levels().is_empty());
}

#[test]
fn scenarios_level_table() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let set = published(&corpus);
    let table = set.custom_levels();
    let ubl = &table["EN16931 XRechnung (UBL Invoice)"];
    assert_eq!(ubl["BR-CL-23"], "warning");
    assert_eq!(ubl["BR-CL-21"], "warning");
    assert_eq!(ubl["UBL-CR-646"], "error");
    let extension = &table["EN16931 XRechnung Extension (UBL Invoice)"];
    assert_eq!(extension["UBL-CR-646"], "information");
    for scenario in &set.scenarios {
        let levelled = scenario
            .report
            .as_ref()
            .is_some_and(|r| !r.custom_levels.is_empty());
        assert_eq!(table.contains_key(&scenario.name), levelled);
    }

    let recorded = recordings(&corpus);
    let named: BTreeSet<&str> = recorded.iter().filter_map(recorded_scenario).collect();
    assert_eq!(named.len(), 7);
    for name in named {
        assert!(set.scenarios.iter().any(|s| s.name == name), "{name}");
    }

    // A recording keeps the level each rule fired with, and `compare` applies the table to
    // the recorded side only: against themselves, the recordings differ where a level moves.
    let moved = compare(&recorded, &recorded, &table, &[]).expect("no exceptions");
    let documents: BTreeSet<&str> = moved.iter().map(|d| d.document.as_str()).collect();
    assert_eq!((documents.len(), moved.len()), (11, 15), "{moved:?}");

    let mut actual = recorded.clone();
    let mut changed_findings = 0;
    for recording in &mut actual {
        let Some(levels) = recorded_scenario(recording).and_then(|name| table.get(name)) else {
            continue;
        };
        for finding in &mut recording.findings {
            if let Some(level) = levels.get(&finding.rule)
                && finding.severity != *level
            {
                finding.severity.clone_from(level);
                changed_findings += 1;
            }
        }
    }
    assert_eq!(changed_findings, 17);
    let same = compare(&recorded, &actual, &table, &[]).expect("no exceptions");
    assert_eq!(same, []);

    let (document, rule) = actual
        .iter_mut()
        .find_map(|recording| {
            let levels = table.get(recorded_scenario(recording)?)?;
            let document = recording.document.clone();
            let finding = recording
                .findings
                .iter_mut()
                .find(|f| levels.contains_key(&f.rule))?;
            let other = if levels[&finding.rule] == "error" {
                "warning"
            } else {
                "error"
            };
            finding.severity = other.to_owned();
            Some((document, finding.rule.clone()))
        })
        .expect("a recorded finding of a listed rule");
    let planted = compare(&recorded, &actual, &table, &[]).expect("no exceptions");
    assert_eq!(planted.len(), 1, "{planted:?}");
    assert_eq!((&planted[0].document, &planted[0].rule), (&document, &rule));
}

#[test]
fn scenarios_select_exactly_one_match() {
    let document = notar_xml::parse(b"<doc/>", &Options::default()).expect("XML");
    let selected = |scenarios: &[(&str, &str)]| {
        let scenarios: String = scenarios
            .iter()
            .map(|(name, expression)| minimal_scenario(name, expression))
            .collect();
        read(&with_scenarios(&scenarios))
            .select(&document)
            .map(|s| s.name.clone())
    };
    assert_eq!(
        selected(&[("a", "/doc"), ("b", "/other")]).as_deref(),
        Some("a")
    );
    assert_eq!(selected(&[("a", "/doc"), ("b", "/*")]), None);
    assert_eq!(selected(&[("a", "/other")]), None);
    assert_eq!(selected(&[("a", "1 idiv 0")]), None);
    // No effective boolean value.
    assert_eq!(selected(&[("a", "(1, 2)")]), None);
    for failing in ["1 idiv 0", "(1, 2)"] {
        let selected = selected(&[("a", failing), ("b", "/doc")]);
        assert_eq!(selected.as_deref(), Some("b"), "{failing}");
    }
}

#[test]
fn scenarios_select_as_recorded() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let set = published(&corpus);
    let entries = manifest_entries();
    let mut artefacts: BTreeMap<String, Members> = BTreeMap::new();
    let (mut named, mut unnamed) = (0, 0);
    let mut wrong = Vec::new();
    for recording in recordings(&corpus) {
        let (id, name) = recording
            .document
            .split_once('/')
            .expect("<manifest id>/<member>");
        let members = artefacts
            .entry(id.to_owned())
            .or_insert_with(|| pinned_members(&corpus, entry(&entries, id)));
        let parsed = notar_xml::parse(member(members, name), &Options::default());
        let selected = parsed
            .as_ref()
            .ok()
            .and_then(|document| set.select(document))
            .map(|s| s.name.as_str());
        let expected = recorded_scenario(&recording);
        if expected.is_some() {
            named += 1;
        } else {
            unnamed += 1;
        }
        if selected != expected {
            wrong.push(format!(
                "{}: recorded {expected:?}, selected {selected:?}, parse {:?}",
                recording.document,
                parsed.err()
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!((named, unnamed), (88, 614));
}
