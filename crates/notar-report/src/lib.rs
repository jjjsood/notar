//! The result of validating an invoice.

#![forbid(unsafe_code)]

#[cfg(feature = "html")]
mod html;
mod json;
mod junit;
pub mod kosit;
mod locate;
mod svrl;

#[cfg(feature = "html")]
pub use html::html_page;
pub use json::json_lines;
pub use junit::junit;
use notar_schematron::{Entry, SchematronOutput};
use notar_xml::Document;
use serde::Serialize;

/// How much a finding weighs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// The run stopped on it. No SVRL flag maps to this.
    Fatal,
    Error,
    Warning,
    Information,
}

impl Severity {
    /// The severity of an SVRL `flag`, by the level mapping of the KoSIT validator: a flag it
    /// does not name, `fatal` included, and an absent one are errors.
    pub fn from_flag(flag: Option<&str>) -> Self {
        match flag {
            Some("warning" | "warn") => Self::Warning,
            Some("information" | "info") => Self::Information,
            _ => Self::Error,
        }
    }
}

/// One thing a validation found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// The rule identifier, `None` for an assertion without one.
    pub rule: Option<String>,
    /// The effective level: the one a scenario's `customLevel` gave the rule, else its own.
    pub severity: Severity,
    /// The level the rule itself gave, set only where a `customLevel` changed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule_severity: Option<Severity>,
    /// The XPath of the place in the document.
    pub location: String,
    /// The original text of the rule, in its own wording (English for the engine's own
    /// findings), whatever the language of `message`. SVRL and the KoSIT report keep it.
    pub text: String,
    /// The text in the language the run asked for; the rule's own text where no translation
    /// exists.
    pub message: String,
    /// What went wrong, for a finding that reports a failure to evaluate rules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// The line of the finding in the document, where one is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    /// The column of the finding in the document, where one is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
    /// The `role` of the assertion that fired. An empty role stays apart from an absent one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The named phase the step that produced the finding ran, as its SVRL gives it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// The business terms and groups (BT/BG identifiers) the rule's text names, in the order it
    /// names them; empty where the pack maps none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub business_terms: Vec<String>,
    /// The diagnostics the assertion names, in SVRL order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
    /// The properties the assertion names, in SVRL order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<Property>,
}

impl Finding {
    /// A finding with no rule level, cause, position or SVRL detail, whose `message` is its `text`.
    pub fn new(rule: Option<String>, severity: Severity, location: String, text: String) -> Self {
        Self {
            rule,
            severity,
            rule_severity: None,
            location,
            message: text.clone(),
            text,
            cause: None,
            line: None,
            column: None,
            role: None,
            phase: None,
            business_terms: Vec::new(),
            diagnostics: Vec::new(),
            properties: Vec::new(),
        }
    }
}

/// A diagnostic an assertion names, with its text for the failing node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub id: String,
    pub text: String,
}

/// A property an assertion names, with its text for the failing node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Property {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
    pub text: String,
}

/// The overall result for a document.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Valid,
    Invalid,
    ValidWithWarnings,
}

/// The stage at which a run stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// The input is not a readable document.
    WellFormedness,
    /// No scenario matched the document.
    Scenario,
    /// A schema error ended the run before the rules.
    Schema,
    /// The Schematron steps ran.
    Rules,
}

/// The rule pack that judged a document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PackId {
    pub name: String,
    pub version: String,
}

/// The result of validating one document.
///
/// A document with an XML schema error gets an invalid report that holds its schema findings
/// only: no Schematron step runs, and `svrl` is empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub verdict: Verdict,
    /// The stage at which the run stopped.
    pub stage: Stage,
    /// The name of the matched scenario, `None` when none matched.
    pub scenario: Option<String>,
    /// The pack the matched scenario belongs to, `None` when no scenario matched.
    pub pack: Option<PackId>,
    /// In the order they were produced.
    pub findings: Vec<Finding>,
    /// The output of each Schematron step that ran, in step order.
    #[serde(skip)]
    pub svrl: Vec<SchematronOutput>,
}

impl Report {
    /// A report whose verdict is invalid when the document was not accepted, valid with
    /// warnings when an accepted one has a warning finding, and valid otherwise. It names no pack.
    pub fn new(
        stage: Stage,
        scenario: Option<String>,
        accepted: bool,
        findings: Vec<Finding>,
        svrl: Vec<SchematronOutput>,
    ) -> Self {
        let verdict = if !accepted {
            Verdict::Invalid
        } else if findings.iter().any(|f| f.severity == Severity::Warning) {
            Verdict::ValidWithWarnings
        } else {
            Verdict::Valid
        };
        Self {
            verdict,
            stage,
            scenario,
            pack: None,
            findings,
            svrl,
        }
    }
}

/// One finding for each `failed-assert` and `successful-report`, in document order.
///
/// `document` is the one the rules ran on. A finding whose location addresses a node of it, as an
/// absolute path in the form of the schxslt stylesheets or of the ISO Schematron skeleton, carries
/// that node's line and column; any other location leaves both absent.
pub fn findings(output: &SchematronOutput, document: &Document) -> Vec<Finding> {
    output
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::FailedAssert(assertion) | Entry::SuccessfulReport(assertion) => {
                let at = locate::node(document, &assertion.location)
                    .and_then(|node| document.position(node));
                Some(Finding {
                    line: at.map(|at| at.line),
                    column: at.map(|at| at.column),
                    role: assertion.role.clone(),
                    phase: output.phase.clone(),
                    diagnostics: assertion
                        .diagnostic_references
                        .iter()
                        .map(|d| Diagnostic {
                            id: d.diagnostic.clone(),
                            text: d.text.clone(),
                        })
                        .collect(),
                    properties: assertion
                        .property_references
                        .iter()
                        .map(|p| Property {
                            id: p.property.clone(),
                            role: p.role.clone(),
                            scheme: p.scheme.clone(),
                            text: p.text.clone(),
                        })
                        .collect(),
                    ..Finding::new(
                        assertion.id.clone(),
                        Severity::from_flag(assertion.flag.as_deref()),
                        assertion.location.clone(),
                        assertion.text.clone(),
                    )
                })
            }
            Entry::ActivePattern(_) | Entry::FiredRule(_) | Entry::SuppressedRule(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use notar_schematron::{
        ActivePattern, Assertion, DiagnosticReference, PropertyReference, Rule,
    };

    fn assertion(id: Option<&str>, flag: Option<&str>, location: &str, text: &str) -> Assertion {
        Assertion {
            id: id.map(Into::into),
            flag: flag.map(Into::into),
            location: location.into(),
            test: "t".into(),
            text: text.into(),
            ..Assertion::default()
        }
    }

    fn parse(xml: &str) -> Document {
        notar_xml::parse(xml.as_bytes(), &notar_xml::Options::default()).expect("well-formed")
    }

    pub(crate) fn step(entries: Vec<Entry>) -> SchematronOutput {
        SchematronOutput {
            entries,
            ..SchematronOutput::default()
        }
    }

    pub(crate) fn finding(
        rule: Option<&str>,
        severity: Severity,
        location: &str,
        text: &str,
    ) -> Finding {
        Finding::new(rule.map(Into::into), severity, location.into(), text.into())
    }

    #[test]
    fn findings_from_svrl_keeps_every_assertion_verbatim_in_document_order() {
        let rule = Rule {
            context: "/a".into(),
            flag: Some("warning".into()),
            ..Rule::default()
        };
        let output = step(vec![
            Entry::ActivePattern(ActivePattern {
                id: Some("p".into()),
                ..ActivePattern::default()
            }),
            Entry::FiredRule(rule.clone()),
            Entry::SuccessfulReport(assertion(
                Some("R-2"),
                Some("warning"),
                " /*:a[1] ",
                "  two\n lines ",
            )),
            Entry::SuppressedRule(rule),
            Entry::FailedAssert(assertion(None, None, "", "")),
            Entry::FailedAssert(assertion(Some(""), Some("fatal"), "/a", "x")),
            Entry::FailedAssert(assertion(Some(""), Some("fatal"), "/a", "x")),
        ]);
        assert_eq!(
            findings(&output, &parse("<a/>")),
            [
                finding(
                    Some("R-2"),
                    Severity::Warning,
                    " /*:a[1] ",
                    "  two\n lines "
                ),
                finding(None, Severity::Error, "", ""),
                finding(Some(""), Severity::Error, "/a", "x"),
                finding(Some(""), Severity::Error, "/a", "x"),
            ]
        );
    }

    #[test]
    fn findings_carry_svrl_detail() {
        let diagnostic = |id: &str, text: &str| DiagnosticReference {
            diagnostic: id.into(),
            text: text.into(),
        };
        let property =
            |id: &str, role: Option<&str>, scheme: Option<&str>, text: &str| PropertyReference {
                property: id.into(),
                role: role.map(Into::into),
                scheme: scheme.map(Into::into),
                text: text.into(),
            };
        let detailed = Assertion {
            role: Some(String::new()),
            diagnostic_references: vec![diagnostic("d2", " second\n"), diagnostic("d1", "")],
            property_references: vec![
                property("p2", None, Some(""), "x"),
                property("p1", Some("r"), None, "\"y\""),
            ],
            ..assertion(Some("R"), None, "/a", "t")
        };
        let plain = assertion(Some("S"), Some("warning"), "/a", "t");
        for phase in [None, Some(""), Some("ph")] {
            let mut output = step(vec![
                Entry::FailedAssert(detailed.clone()),
                Entry::SuccessfulReport(Assertion {
                    role: Some("info".into()),
                    ..plain.clone()
                }),
                Entry::FailedAssert(plain.clone()),
            ]);
            output.phase = phase.map(Into::into);
            let found = findings(&output, &parse("<a/>"));
            let phase = phase.map(String::from);
            assert_eq!(
                found[0],
                Finding {
                    role: Some(String::new()),
                    phase: phase.clone(),
                    diagnostics: vec![
                        Diagnostic {
                            id: "d2".into(),
                            text: " second\n".into()
                        },
                        Diagnostic {
                            id: "d1".into(),
                            text: String::new()
                        },
                    ],
                    properties: vec![
                        Property {
                            id: "p2".into(),
                            role: None,
                            scheme: Some(String::new()),
                            text: "x".into()
                        },
                        Property {
                            id: "p1".into(),
                            role: Some("r".into()),
                            scheme: None,
                            text: "\"y\"".into()
                        },
                    ],
                    ..finding(Some("R"), Severity::Error, "/a", "t")
                }
            );
            let bare = |role| Finding {
                role,
                phase: phase.clone(),
                ..finding(Some("S"), Severity::Warning, "/a", "t")
            };
            assert_eq!(found[1], bare(Some("info".into())));
            assert_eq!(found[2], bare(None));
        }
    }

    /// The (line, column) of each finding that `locations` produce on `document`.
    fn positions(document: &Document, locations: &[&str]) -> Vec<Option<(u32, u32)>> {
        let entries = locations
            .iter()
            .map(|location| Entry::FailedAssert(assertion(None, None, location, "")))
            .collect();
        findings(&step(entries), document)
            .into_iter()
            .map(|f| {
                assert_eq!(f.line.is_some(), f.column.is_some());
                f.line.zip(f.column)
            })
            .collect()
    }

    fn at(document: &Document, node: notar_xml::NodeId) -> Option<(u32, u32)> {
        document.position(node).map(|at| (at.line, at.column))
    }

    fn child(document: &Document, parent: notar_xml::NodeId, index: usize) -> notar_xml::NodeId {
        document.children(parent).nth(index).expect("a child")
    }

    fn attribute(document: &Document, element: notar_xml::NodeId, name: &str) -> notar_xml::NodeId {
        document
            .attributes(element)
            .find(|&a| document.name(a) == Some(name))
            .expect("an attribute")
    }

    #[test]
    fn finding_position_from_schxslt_location() {
        let document = parse(
            "<?xml version=\"1.0\"?>\n<a xmlns=\"urn:d\" xmlns:p=\"urn:p\" k=\"v\" p:k=\"w\">t1<!--c--><?pi d?>t2\n\
             <b/><p:b/><b>x<!--c2-->y</b></a>",
        );
        let a = child(&document, document.root(), 0);
        let second_b = child(&document, a, 6);
        let expected = [
            at(&document, document.root()),
            at(&document, a),
            at(&document, child(&document, a, 0)),
            at(&document, child(&document, a, 1)),
            at(&document, child(&document, a, 2)),
            at(&document, child(&document, a, 3)),
            at(&document, child(&document, a, 4)),
            at(&document, child(&document, a, 5)),
            at(&document, second_b),
            at(&document, attribute(&document, a, "k")),
            at(&document, attribute(&document, a, "p:k")),
            at(&document, child(&document, second_b, 2)),
            at(&document, child(&document, second_b, 1)),
        ];
        assert_eq!(expected[0], Some((1, 1)));
        assert_eq!(expected[1], Some((2, 1)));
        assert_eq!(expected[9], Some((2, 34)));
        let locations = [
            "/",
            "/Q{urn:d}a[1]",
            "/Q{urn:d}a[1]/text()[1]",
            "/Q{urn:d}a[1]/comment()[1]",
            "/Q{urn:d}a[1]/processing-instruction(\"pi\")[1]",
            "/Q{urn:d}a[1]/text()[2]",
            "/Q{urn:d}a[1]/Q{urn:d}b[1]",
            "/Q{urn:d}a[1]/Q{urn:p}b[1]",
            "/Q{urn:d}a[1]/Q{urn:d}b[2]",
            "/Q{urn:d}a[1]/@Q{}k",
            "/Q{urn:d}a[1]/@Q{urn:p}k",
            "/Q{urn:d}a[1]/Q{urn:d}b[2]/text()[2]",
            "/Q{urn:d}a[1]/Q{urn:d}b[2]/comment()[1]",
        ];
        let found = positions(&document, &locations);
        assert!(expected.iter().all(Option::is_some));
        assert_eq!(found, expected);
        // The location is left as written.
        let output = step(vec![Entry::FailedAssert(assertion(
            None,
            None,
            locations[8],
            "",
        ))]);
        assert_eq!(findings(&output, &document)[0].location, locations[8]);
    }

    #[test]
    fn finding_position_from_skeleton_location() {
        let document =
            parse("<r xmlns:d=\"urn:d\">\n<z/><z/><d:z/><z/><e xmlns=\"it's\"><e/></e><d:z/></r>");
        let r = child(&document, document.root(), 0);
        let nested = child(&document, child(&document, r, 5), 0);
        let expected = [
            at(&document, r),
            at(&document, child(&document, r, 1)),
            at(&document, child(&document, r, 2)),
            at(&document, child(&document, r, 4)),
            at(&document, child(&document, r, 3)),
            at(&document, child(&document, r, 6)),
            at(&document, child(&document, r, 5)),
            at(&document, nested),
        ];
        assert_eq!(expected[0], Some((1, 1)));
        let found = positions(
            &document,
            &[
                "/r[1]",
                "/r[1]/z[1]",
                "/r[1]/z[2]",
                "/r[1]/z[3]",
                "/r[1]/*:z[namespace-uri()='urn:d'][1]",
                "/r[1]/*:z[namespace-uri()='urn:d'][2]",
                "/r[1]/*:e[namespace-uri()='it's'][1]",
                "/r[1]/*:e[namespace-uri()='it's'][1]/*:e[namespace-uri()='it's'][1]",
            ],
        );
        assert!(expected.iter().all(Option::is_some));
        assert_eq!(found, expected);
    }

    #[test]
    fn finding_position_unresolved() {
        let document = parse("<r xmlns:d=\"urn:d\" k=\"v\"><z/><z/><d:z/>t</r>");
        let big = "9".repeat(1 << 20);
        let long_path = "/z[1]".repeat(1 << 18);
        let slashes = "/".repeat(1 << 20);
        let unresolved = [
            "",
            " ",
            "text value",
            "v",
            "r[1]",
            " /r[1]",
            "/r[1] ",
            "/r[0]",
            "/r[2]",
            "/r[1]/z[0]",
            "/r[1]/z[3]",
            "/r[1]/z[+1]",
            "/r[1]/z[-1]",
            "/r[1]/z[1.0]",
            "/r[1]/z[ 1]",
            "/r[1]/z[]",
            "/r[1]/z[1",
            "/r[1]/z[1]]",
            "/r[1]/z[1]x",
            "/r[1]/z[1]/",
            "/r[1]/z[1]/z[1]",
            "/r[1]/w[1]",
            "/r[1]/z",
            "/r[1]//z[1]",
            "/r[1]/@k",
            "/r[1]/@Q{}missing",
            "/r[1]/@Q{}k/text()[1]",
            "/r[1]/@Q{urn:d}k",
            "/Q{urn:x}r[1]",
            "/Q{}r",
            "/*:r[namespace-uri()='urn:x'][1]",
            "/*:z[namespace-uri()='urn:d'][1]",
            "/r[1]/*:z[namespace-uri()='urn:d'][2]",
            "/r[1]/*:z[namespace-uri()='urn:d'][1]/z[1]",
            "/r[1]/text()[2]",
            "/r[1]/comment()[1]",
            "/r[1]/processing-instruction(\"x\")[1]",
            "/r[1]/processing-instruction(x)[1]",
            "/Q{",
            "/@",
            "/text()[1]",
            "/*:",
            "[1]",
            &format!("/r[1]/z[{big}]"),
            &format!("/r[1]{long_path}"),
            &slashes,
            &big,
        ];
        let found = positions(&document, &unresolved);
        assert!(found.iter().all(Option::is_none), "{found:?}");
        let output = step(
            unresolved
                .iter()
                .map(|location| Entry::FailedAssert(assertion(None, None, location, "t")))
                .collect(),
        );
        for (f, location) in findings(&output, &document).iter().zip(unresolved) {
            assert_eq!(f, &finding(None, Severity::Error, location, "t"));
        }

        // A tree built without parsing has no positions.
        let mut builder = notar_xml::TreeBuilder::new(16);
        builder.start_element("r", None, &[]).expect("room");
        builder.end_element();
        let built = builder.finish();
        assert_eq!(positions(&built, &["/", "/r[1]", "/Q{}r[1]"]), [None; 3]);
    }

    #[test]
    fn verdict_follows_acceptance_then_warnings() {
        use Severity::{Error, Fatal, Information, Warning};
        for (accepted, severities, verdict) in [
            (false, &[][..], Verdict::Invalid),
            (false, &[Warning], Verdict::Invalid),
            (false, &[Information], Verdict::Invalid),
            (true, &[], Verdict::Valid),
            (true, &[Information, Information], Verdict::Valid),
            // Acceptance, not severity, decides invalidity.
            (true, &[Error, Fatal], Verdict::Valid),
            (true, &[Warning], Verdict::ValidWithWarnings),
            (true, &[Information, Warning], Verdict::ValidWithWarnings),
        ] {
            let found: Vec<_> = severities
                .iter()
                .map(|&severity| finding(None, severity, "/a", ""))
                .collect();
            let report = Report::new(
                Stage::Rules,
                Some("s".into()),
                accepted,
                found.clone(),
                vec![step(vec![])],
            );
            assert_eq!(report.verdict, verdict, "{accepted} {severities:?}");
            assert_eq!(report.stage, Stage::Rules);
            assert_eq!(report.scenario.as_deref(), Some("s"));
            assert_eq!(report.pack, None);
            assert_eq!(report.findings, found);
            assert_eq!(report.svrl, [step(vec![])]);
        }
    }

    #[test]
    fn severity_from_flag_follows_the_level_mapping() {
        for (flag, severity) in [
            (Some("fatal"), Severity::Error),
            (Some("error"), Severity::Error),
            (Some("warning"), Severity::Warning),
            (Some("warn"), Severity::Warning),
            (Some("information"), Severity::Information),
            (Some("info"), Severity::Information),
            (Some("Warning"), Severity::Error),
            (Some(" info"), Severity::Error),
            (Some("other"), Severity::Error),
            (Some(""), Severity::Error),
            (None, Severity::Error),
        ] {
            assert_eq!(Severity::from_flag(flag), severity, "{flag:?}");
        }
    }
}
