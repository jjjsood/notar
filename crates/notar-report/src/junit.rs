use notar_xml::{Error, TreeBuilder, is_char};
use serde::Serialize;

use crate::{Finding, Report, Severity, Verdict};

/// A JUnit XML test report of named reports: a `testsuite` per report, a `testcase` per finding,
/// then a `verdict` test case. Error and fatal findings and an invalid verdict carry a `failure`.
/// Labels are fixed English; characters XML 1.0 forbids become U+FFFD. A tree of more than
/// `max_nodes` nodes yields [`notar_xml::Error::Limit`].
pub fn junit(documents: &[(&str, &Report)], max_nodes: u32) -> Result<String, Error> {
    let failures = |report: &Report| {
        let found = report.findings.iter().filter(|f| fails(f)).count();
        found + usize::from(report.verdict == Verdict::Invalid)
    };
    let tests: usize = documents.iter().map(|(_, r)| r.findings.len() + 1).sum();
    let failed: usize = documents.iter().map(|(_, r)| failures(r)).sum();

    let mut tree = TreeBuilder::new(max_nodes);
    start(&mut tree, "testsuites", &counts(tests, failed))?;
    for (name, report) in documents {
        let mut attributes = vec![("name", *name)];
        let count = counts(report.findings.len() + 1, failures(report));
        attributes.extend(count.iter().map(|(k, v)| (*k, v.as_str())));
        start(&mut tree, "testsuite", &attributes)?;
        for finding in &report.findings {
            let rule = finding.rule.as_deref().unwrap_or("UNSPECIFIC");
            start(
                &mut tree,
                "testcase",
                &[("name", rule), ("classname", name)],
            )?;
            if fails(finding) {
                let kind = if finding.severity == Severity::Fatal {
                    "fatal"
                } else {
                    "error"
                };
                failure(&mut tree, kind, &finding.message, &finding_body(finding))?;
            }
            tree.end_element();
        }
        start(
            &mut tree,
            "testcase",
            &[("name", "verdict"), ("classname", name)],
        )?;
        if report.verdict == Verdict::Invalid {
            let verdict = token(&report.verdict);
            failure(
                &mut tree,
                "verdict",
                &verdict,
                &verdict_body(report, &verdict),
            )?;
        }
        tree.end_element();
        tree.end_element();
    }
    tree.end_element();
    Ok(notar_xml::serialize(&tree.finish()))
}

fn fails(finding: &Finding) -> bool {
    matches!(finding.severity, Severity::Fatal | Severity::Error)
}

/// The count attributes of a `testsuites` or `testsuite` element, in order.
fn counts(tests: usize, failures: usize) -> [(&'static str, String); 4] {
    [
        ("tests", tests.to_string()),
        ("failures", failures.to_string()),
        ("errors", "0".into()),
        ("skipped", "0".into()),
    ]
}

/// The serialized token of a unit enum value, as the JSON report writes it.
fn token<T: Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(token)) => token,
        other => unreachable!("a unit enum variant serializes to a string, got {other:?}"),
    }
}

fn finding_body(finding: &Finding) -> String {
    let mut body = finding.message.clone();
    let mut line = |label: &str, value: &str| {
        body.push_str(&format!("\n{label}: {value}"));
    };
    if let Some(rule) = &finding.rule {
        line("rule", rule);
    }
    if !finding.location.is_empty() {
        line("location", &finding.location);
    }
    match (finding.line, finding.column) {
        (Some(l), Some(c)) => line("line", &format!("{l}, column: {c}")),
        (Some(l), None) => line("line", &l.to_string()),
        _ => {}
    }
    if !finding.business_terms.is_empty() {
        line("BT/BG", &finding.business_terms.join(", "));
    }
    if let Some(cause) = &finding.cause {
        line("cause", cause);
    }
    body
}

fn verdict_body(report: &Report, verdict: &str) -> String {
    let pack = report
        .pack
        .as_ref()
        .map_or("none".into(), |p| format!("{} {}", p.name, p.version));
    format!(
        "verdict: {verdict}\nstage: {}\nscenario: {}\npack: {pack}",
        token(&report.stage),
        report.scenario.as_deref().unwrap_or("none"),
    )
}

/// `text` with each character XML 1.0 forbids replaced by U+FFFD.
fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if is_char(c) { c } else { '\u{FFFD}' })
        .collect()
}

/// Starts an element with the given attributes, every value cleaned.
fn start(
    tree: &mut TreeBuilder,
    name: &str,
    attributes: &[(&str, impl AsRef<str>)],
) -> Result<(), Error> {
    tree.start_element(name, None, &[])?;
    for (key, value) in attributes {
        tree.attribute(key, None, &clean(value.as_ref()))?;
    }
    Ok(())
}

/// A complete `failure` element: its `message` attribute and its body.
fn failure(tree: &mut TreeBuilder, kind: &str, message: &str, body: &str) -> Result<(), Error> {
    start(tree, "failure", &[("type", kind), ("message", message)])?;
    tree.text(&clean(body))?;
    tree.end_element();
    Ok(())
}

#[cfg(test)]
mod tests {
    use notar_xml::{Document, Limit, NodeId, NodeKind};

    use super::junit;
    use crate::tests::finding;
    use crate::{Finding, PackId, Report, Severity, Stage};

    fn parse(text: &str) -> Document {
        notar_xml::parse(text.as_bytes(), &notar_xml::Options::default())
            .unwrap_or_else(|e| panic!("{e}: {text}"))
    }

    fn top(doc: &Document) -> NodeId {
        doc.children(doc.root()).next().expect("a root element")
    }

    fn elements(doc: &Document, parent: NodeId, name: &str) -> Vec<NodeId> {
        doc.children(parent)
            .filter(|&n| doc.kind(n) == NodeKind::Element && doc.name(n) == Some(name))
            .collect()
    }

    fn attr(doc: &Document, element: NodeId, name: &str) -> String {
        doc.attributes(element)
            .find(|&a| doc.name(a) == Some(name))
            .and_then(|a| doc.value(a))
            .unwrap_or_else(|| panic!("attribute {name}"))
            .to_owned()
    }

    fn report(accepted: bool, findings: Vec<Finding>) -> Report {
        Report::new(
            Stage::Rules,
            Some("scenario".into()),
            accepted,
            findings,
            vec![],
        )
    }

    fn written(documents: &[(&str, &Report)]) -> Document {
        parse(&junit(documents, 10_000).expect("below the node limit"))
    }

    #[test]
    fn junit_suites_and_counts() {
        let none = written(&[]);
        let root = top(&none);
        assert_eq!(none.name(root), Some("testsuites"));
        for (name, value) in [
            ("tests", "0"),
            ("failures", "0"),
            ("errors", "0"),
            ("skipped", "0"),
        ] {
            assert_eq!(attr(&none, root, name), value);
        }
        assert!(elements(&none, root, "testsuite").is_empty());

        let a = report(
            false,
            vec![
                finding(Some("R-1"), Severity::Error, "/a", "one"),
                finding(None, Severity::Warning, "/b", "two"),
            ],
        );
        let b = report(true, vec![]);
        let c = report(
            true,
            vec![
                finding(Some("R-2"), Severity::Information, "/a", "one"),
                finding(Some("R-3"), Severity::Fatal, "/a", "two"),
                finding(Some("R-4"), Severity::Error, "/a", "three"),
            ],
        );
        for documents in [
            vec![("a.xml", &a)],
            vec![("a.xml", &a), ("b.xml", &b), ("c.xml", &c)],
        ] {
            let doc = written(&documents);
            let root = top(&doc);
            let suites = elements(&doc, root, "testsuite");
            assert_eq!(suites.len(), documents.len());
            let (mut tests, mut failures) = (0, 0);
            for (&suite, (name, report)) in suites.iter().zip(&documents) {
                assert_eq!(attr(&doc, suite, "name"), *name);
                let cases = elements(&doc, suite, "testcase");
                let expected: Vec<String> = report
                    .findings
                    .iter()
                    .map(|f| f.rule.clone().unwrap_or_else(|| "UNSPECIFIC".into()))
                    .chain(["verdict".into()])
                    .collect();
                let names: Vec<String> = cases.iter().map(|&c| attr(&doc, c, "name")).collect();
                assert_eq!(names, expected);
                for &case in &cases {
                    assert_eq!(attr(&doc, case, "classname"), *name);
                }
                let failing = cases
                    .iter()
                    .filter(|&&c| !elements(&doc, c, "failure").is_empty())
                    .count();
                assert_eq!(attr(&doc, suite, "tests"), cases.len().to_string());
                assert_eq!(cases.len(), report.findings.len() + 1);
                assert_eq!(attr(&doc, suite, "failures"), failing.to_string());
                assert_eq!(attr(&doc, suite, "errors"), "0");
                assert_eq!(attr(&doc, suite, "skipped"), "0");
                tests += cases.len();
                failures += failing;
            }
            assert_eq!(attr(&doc, root, "tests"), tests.to_string());
            assert_eq!(attr(&doc, root, "failures"), failures.to_string());
            assert_eq!(attr(&doc, root, "errors"), "0");
            assert_eq!(attr(&doc, root, "skipped"), "0");
        }
        let doc = written(&[("a.xml", &a), ("b.xml", &b), ("c.xml", &c)]);
        assert_eq!(attr(&doc, top(&doc), "tests"), "8");
        assert_eq!(attr(&doc, top(&doc), "failures"), "4");
    }

    #[test]
    fn junit_failure_per_error_and_fatal() {
        let mut fatal = finding(Some("F-1"), Severity::Fatal, "/f", "fatal text");
        fatal.message = "fatal message".into();
        fatal.line = Some(3);
        fatal.column = Some(4);
        fatal.business_terms = vec!["BT-1".into(), "BG-2".into()];
        fatal.cause = Some("boom".into());
        let mut error = finding(Some("E-1"), Severity::Error, "/e", "error text");
        error.line = Some(7);
        let plain = finding(None, Severity::Error, "/p", "plain");
        let warning = finding(Some("W-1"), Severity::Warning, "/w", "warning");
        let info = finding(Some("I-1"), Severity::Information, "/i", "info");
        let report = report(false, vec![fatal, error, plain, warning, info]);
        let doc = written(&[("d.xml", &report)]);
        let suite = elements(&doc, top(&doc), "testsuite")[0];
        let cases = elements(&doc, suite, "testcase");
        let failure = |case: usize| {
            let failures = elements(&doc, cases[case], "failure");
            assert!(failures.len() <= 1);
            failures.first().map(|&f| {
                (
                    attr(&doc, f, "type"),
                    attr(&doc, f, "message"),
                    doc.string_value(f).into_owned(),
                )
            })
        };
        let expected = [
            (
                "fatal",
                "fatal message",
                "fatal message\nrule: F-1\nlocation: /f\nline: 3, column: 4\nBT/BG: BT-1, BG-2\ncause: boom",
            ),
            (
                "error",
                "error text",
                "error text\nrule: E-1\nlocation: /e\nline: 7",
            ),
            ("error", "plain", "plain\nlocation: /p"),
        ];
        for (case, (kind, message, body)) in expected.into_iter().enumerate() {
            assert_eq!(
                failure(case),
                Some((kind.into(), message.into(), body.into()))
            );
        }
        assert_eq!(failure(3), None);
        assert_eq!(failure(4), None);
    }

    #[test]
    fn junit_escapes_and_limits() {
        let hostile = "<&\"'>]]>\r\n\t ä€\u{1F600}";
        let forbidden = "a\u{0}b\u{7}c\u{1b}d\u{FFFE}e";
        let cleaned = "a\u{FFFD}b\u{FFFD}c\u{FFFD}d\u{FFFD}e";
        for (given, expected) in [(hostile, hostile), (forbidden, cleaned)] {
            let mut f = finding(Some(given), Severity::Error, given, given);
            f.cause = Some(given.into());
            f.business_terms = vec![given.into()];
            f.line = Some(1);
            let mut report = Report::new(Stage::Rules, Some(given.into()), false, vec![f], vec![]);
            report.pack = Some(PackId {
                name: given.into(),
                version: given.into(),
            });
            let doc = written(&[(given, &report)]);
            let suite = elements(&doc, top(&doc), "testsuite")[0];
            assert_eq!(attr(&doc, suite, "name"), expected);
            let cases = elements(&doc, suite, "testcase");
            assert_eq!(attr(&doc, cases[0], "name"), expected);
            assert_eq!(attr(&doc, cases[0], "classname"), expected);
            let failure = elements(&doc, cases[0], "failure")[0];
            assert_eq!(attr(&doc, failure, "message"), expected);
            assert_eq!(
                doc.string_value(failure),
                format!(
                    "{e}\nrule: {e}\nlocation: {e}\nline: 1\nBT/BG: {e}\ncause: {e}",
                    e = expected
                )
            );
            let verdict = elements(&doc, cases[1], "failure")[0];
            assert_eq!(
                doc.string_value(verdict),
                format!(
                    "verdict: invalid\nstage: rules\nscenario: {e}\npack: {e} {e}",
                    e = expected
                )
            );
        }

        let one = report(false, vec![finding(Some("R"), Severity::Error, "/a", "t")]);
        let limit = (1..)
            .find(|&limit| junit(&[("a", &one)], limit).is_ok())
            .expect("some limit fits one document");
        let error = junit(&[("a", &one), ("b", &one)], limit).unwrap_err();
        assert!(
            matches!(
                error,
                notar_xml::Error::Limit {
                    limit: Limit::Nodes,
                    maximum,
                    ..
                } if maximum == limit
            ),
            "{error}"
        );
    }

    #[test]
    fn junit_document_without_findings() {
        let valid = Report::new(Stage::Rules, Some("s".into()), true, vec![], vec![]);
        let unmatched = Report::new(Stage::Scenario, None, false, vec![], vec![]);
        let doc = written(&[("v.xml", &valid), ("n.xml", &unmatched)]);
        let suites = elements(&doc, top(&doc), "testsuite");
        let facts = |suite: NodeId| {
            let cases = elements(&doc, suite, "testcase");
            assert_eq!(cases.len(), 1);
            assert_eq!(attr(&doc, cases[0], "name"), "verdict");
            let failure = elements(&doc, cases[0], "failure")
                .first()
                .map(|&f| (attr(&doc, f, "message"), doc.string_value(f).into_owned()));
            (
                attr(&doc, suite, "tests"),
                attr(&doc, suite, "failures"),
                failure,
            )
        };
        assert_eq!(facts(suites[0]), ("1".into(), "0".into(), None));
        assert_eq!(
            facts(suites[1]),
            (
                "1".into(),
                "1".into(),
                Some((
                    "invalid".into(),
                    "verdict: invalid\nstage: scenario\nscenario: none\npack: none".into()
                ))
            )
        );
    }
}
