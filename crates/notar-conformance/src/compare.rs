//! The comparison of results against recordings, and its exception list.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::expectation::{
    Error, Expectation, MustangVerdict, Outcome, PhiveVerdict, SaxonResult, Verdict,
};

/// One way a result disagrees with its recording. Ordered by document, then rule.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Difference {
    /// Recording key, see [`Expectation::key`].
    pub document: String,
    /// Rule identifier, `(none)` for findings without one, or `(svrl)`, `document`,
    /// `verdict` or `scenario`.
    pub rule: String,
    /// What the recording says.
    pub recorded: String,
    /// What the result says.
    pub actual: String,
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Difference {
            document,
            rule,
            recorded,
            actual,
        } = self;
        write!(
            f,
            "{document}: {rule}: recorded {recorded}, actual {actual}"
        )
    }
}

/// A justified difference: it is not reported.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    /// Recording key of the difference.
    pub document: String,
    /// Rule of the difference.
    pub rule: String,
    /// Why the difference stands.
    pub reason: String,
    /// The upstream ticket for it.
    pub ticket: String,
    /// The release whose comparison the entry belongs to; without it the entry serves every
    /// comparison that holds its document.
    #[serde(default)]
    pub release: Option<String>,
}

/// Parses an exception list. `path` only names the file in errors.
pub fn parse_exceptions(path: &Path, bytes: &[u8]) -> Result<Vec<Exception>, Error> {
    let malformed = |detail: String| Error::Malformed {
        path: path.to_path_buf(),
        detail,
    };
    let named = |document: &Value, rule: &Value, problem: &str| {
        malformed(format!(
            "entry (document {document}, rule {rule}): {problem}"
        ))
    };
    let values: Vec<Value> = serde_json::from_slice(bytes).map_err(|e| malformed(e.to_string()))?;
    // The derived reader would also take an array of the four values.
    if let Some(value) = values.iter().find(|v| !v.is_object()) {
        return Err(malformed(format!("entry {value} is not an object")));
    }
    let entries: Vec<Exception> = serde_json::from_slice(bytes).map_err(|error| {
        match values.iter().find(|v| Exception::deserialize(*v).is_err()) {
            Some(v) => named(&v["document"], &v["rule"], &error.to_string()),
            None => malformed(error.to_string()),
        }
    })?;
    let mut seen = BTreeSet::new();
    for entry in &entries {
        let refused = |problem| {
            named(
                &Value::from(entry.document.as_str()),
                &Value::from(entry.rule.as_str()),
                problem,
            )
        };
        let fields = [&entry.document, &entry.rule, &entry.reason, &entry.ticket];
        if fields.iter().any(|field| field.is_empty()) {
            return Err(refused("empty field"));
        }
        let host = entry.ticket.strip_prefix("https://").unwrap_or("");
        if host.is_empty() || entry.ticket.chars().any(char::is_whitespace) {
            return Err(refused("ticket is not an https:// URL"));
        }
        if entry.release.as_deref() == Some("") {
            return Err(refused("empty field"));
        }
        if !seen.insert((&entry.document, &entry.rule, &entry.release)) {
            return Err(refused("second entry"));
        }
    }
    Ok(entries)
}

/// Reads and parses an exception list.
pub fn read_exceptions(path: &Path) -> Result<Vec<Exception>, Error> {
    let bytes = fs::read(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_exceptions(path, &bytes)
}

/// Compares results with recordings, matched by [`Expectation::key`], and returns
/// every difference in verdict, scenario and, per rule, the severities of its
/// findings, sorted by document and rule. KoSIT and Mustang results also compare the location of
/// each finding. Two Saxon results that both hold SVRL are also compared by its text: a difference
/// there is one `(svrl)` entry with an excerpt of each side from the first differing byte;
/// their locations are compared only as part of that text.
///
/// `levels` maps scenario name to rule ID to custom level. A recorded finding of a
/// rule its scenario lists is compared with that level. `actual` is not mapped: it
/// carries effective severities.
///
/// A difference an entry of `exceptions` names is left out; an entry that names
/// none is an [`Error::UnusedException`].
///
/// # Panics
///
/// When one side holds two values with the same key.
pub fn compare(
    recorded: &[Expectation],
    actual: &[Expectation],
    levels: &BTreeMap<String, BTreeMap<String, String>>,
    exceptions: &[Exception],
) -> Result<Vec<Difference>, Error> {
    let recorded = by_key(recorded);
    let actual = by_key(actual);
    let keys: BTreeSet<&String> = recorded.keys().chain(actual.keys()).collect();
    let mut differences = Vec::new();
    for key in keys {
        let mut differ = |rule: &str, recorded: &str, actual: &str| {
            differences.push(Difference {
                document: key.clone(),
                rule: rule.to_string(),
                recorded: recorded.to_string(),
                actual: actual.to_string(),
            });
        };
        match (recorded.get(key), actual.get(key)) {
            (Some(was), Some(is)) => {
                if verdict(was) != verdict(is) {
                    differ("verdict", &verdict(was), &verdict(is));
                }
                if scenario(was) != scenario(is) {
                    differ(
                        "scenario",
                        scenario(was).unwrap_or("none"),
                        scenario(is).unwrap_or("none"),
                    );
                }
                let custom = scenario(was).and_then(|name| levels.get(name));
                let was = severities(was, custom);
                let is = severities(is, None);
                let rules: BTreeSet<&str> = was.keys().chain(is.keys()).copied().collect();
                for rule in rules {
                    if was.get(rule) != is.get(rule) {
                        // Parentheses cannot occur in an XML ID.
                        let name = if rule.is_empty() { "(none)" } else { rule };
                        differ(name, &list(was.get(rule)), &list(is.get(rule)));
                    }
                }
                if let (Some(was), Some(is)) = (svrl(recorded[key]), svrl(actual[key]))
                    && was != is
                {
                    let same = was.bytes().zip(is.bytes()).take_while(|(a, b)| a == b);
                    let at = same.count();
                    differ("(svrl)", &excerpt(was, at), &excerpt(is, at));
                }
            }
            (Some(_), None) => differ("document", "present", "absent"),
            (None, _) => differ("document", "absent", "present"),
        }
    }
    for entry in exceptions {
        let before = differences.len();
        differences.retain(|d| d.document != entry.document || d.rule != entry.rule);
        if differences.len() == before {
            return Err(Error::UnusedException {
                document: entry.document.clone(),
                rule: entry.rule.clone(),
            });
        }
    }
    differences.sort();
    Ok(differences)
}

fn by_key(side: &[Expectation]) -> BTreeMap<String, &Expectation> {
    let mut map = BTreeMap::new();
    for value in side {
        let key = value.key();
        assert!(
            map.insert(key.clone(), value).is_none(),
            "one result per recording key, found two for {key}"
        );
    }
    map
}

fn verdict(value: &Expectation) -> String {
    match &value.outcome {
        Outcome::Kosit {
            verdict: Verdict::Accept,
            ..
        } => "accept".to_string(),
        Outcome::Kosit {
            verdict: Verdict::Reject,
            ..
        } => "reject".to_string(),
        Outcome::Saxon {
            result: SaxonResult::Svrl(_),
            ..
        } => "svrl".to_string(),
        Outcome::Saxon {
            result: SaxonResult::Refusal(code),
            ..
        } => format!("refusal {code}"),
        Outcome::Mustang {
            verdict: MustangVerdict::Valid,
            ..
        } => "valid".to_string(),
        Outcome::Mustang {
            verdict: MustangVerdict::Invalid,
            ..
        } => "invalid".to_string(),
        Outcome::Phive {
            verdict: PhiveVerdict::Valid,
            ..
        } => "valid".to_string(),
        Outcome::Phive {
            verdict: PhiveVerdict::Invalid,
            ..
        } => "invalid".to_string(),
    }
}

fn svrl(value: &Expectation) -> Option<&str> {
    match &value.outcome {
        Outcome::Saxon {
            result: SaxonResult::Svrl(text),
            ..
        } => Some(text),
        _ => None,
    }
}

/// Up to 80 characters of `text` from the character that holds the byte `at`.
fn excerpt(text: &str, at: usize) -> String {
    let from = text.floor_char_boundary(at);
    text[from..].chars().take(80).collect()
}

fn scenario(value: &Expectation) -> Option<&str> {
    match &value.outcome {
        Outcome::Kosit { scenario, .. } => scenario.as_deref(),
        Outcome::Mustang { profile, .. } => profile.as_deref(),
        Outcome::Phive { vesid, .. } => Some(vesid),
        Outcome::Saxon { .. } => None,
    }
}

/// The sorted (severity, location) pairs of each rule that fires, a rule in `custom` taking its
/// level. Only KoSIT and Mustang results carry the location; for Saxon it is empty.
fn severities<'a>(
    value: &'a Expectation,
    custom: Option<&'a BTreeMap<String, String>>,
) -> BTreeMap<&'a str, Vec<(&'a str, &'a str)>> {
    let located = !matches!(value.outcome, Outcome::Saxon { .. });
    let mut rules: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for finding in &value.findings {
        let level = custom.and_then(|c| c.get(&finding.rule));
        let location = if located { &finding.location } else { "" };
        rules
            .entry(&finding.rule)
            .or_default()
            .push((level.unwrap_or(&finding.severity), location));
    }
    for list in rules.values_mut() {
        list.sort_unstable();
    }
    rules
}

/// An empty severity is spelled `""` so it stays visible.
fn visible(text: &str) -> &str {
    if text.is_empty() { "\"\"" } else { text }
}

fn list(findings: Option<&Vec<(&str, &str)>>) -> String {
    let items: Vec<String> = findings
        .into_iter()
        .flatten()
        .map(|(severity, location)| match *location {
            "" => visible(severity).to_string(),
            _ => format!("{} {location}", visible(severity)),
        })
        .collect();
    format!("[{}]", items.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expectation::Finding;

    const ACCEPT: Verdict = Verdict::Accept;
    const REJECT: Verdict = Verdict::Reject;

    fn findings(list: &[(&str, &str)]) -> Vec<Finding> {
        list.iter()
            .map(|(rule, severity)| Finding {
                rule: rule.to_string(),
                location: format!("/{rule}"),
                severity: severity.to_string(),
                message_type: None,
            })
            .collect()
    }

    fn kosit(
        document: &str,
        verdict: Verdict,
        scenario: Option<&str>,
        list: &[(&str, &str)],
    ) -> Expectation {
        Expectation {
            document: document.into(),
            manifest_sha256: "0".repeat(64),
            document_sha256: None,
            findings: findings(list),
            outcome: Outcome::Kosit {
                verdict,
                scenario: scenario.map(str::to_string),
                report: None,
            },
        }
    }

    fn saxon(
        stylesheet: &str,
        document: &str,
        result: SaxonResult,
        list: &[(&str, &str)],
    ) -> Expectation {
        Expectation {
            document: document.into(),
            manifest_sha256: "0".repeat(64),
            document_sha256: None,
            findings: findings(list),
            outcome: Outcome::Saxon {
                stylesheet: stylesheet.into(),
                result,
            },
        }
    }

    fn svrl(text: &str) -> SaxonResult {
        SaxonResult::Svrl(text.into())
    }

    fn refusal(code: &str) -> SaxonResult {
        SaxonResult::Refusal(code.into())
    }

    fn difference(document: &str, rule: &str, recorded: &str, actual: &str) -> Difference {
        Difference {
            document: document.into(),
            rule: rule.into(),
            recorded: recorded.into(),
            actual: actual.into(),
        }
    }

    fn run(recorded: &[Expectation], actual: &[Expectation]) -> Vec<Difference> {
        compare(recorded, actual, &BTreeMap::new(), &[]).unwrap_or_else(|e| panic!("{e}"))
    }

    fn corpus() -> Vec<Expectation> {
        vec![
            kosit(
                "c/a.xml",
                ACCEPT,
                Some("S"),
                &[("R1", "warning"), ("R1", "error"), ("R2", "information")],
            ),
            kosit("c/b.xml", REJECT, None, &[]),
            saxon(
                "x/one.xsl",
                "c/a.xml",
                svrl("<a/>"),
                &[("R1", ""), ("R2", "fatal")],
            ),
            saxon("x/two.xsl", "c/a.xml", refusal("SXXP0003"), &[]),
        ]
    }

    #[test]
    fn equal_results_give_no_differences() {
        let recorded = corpus();
        let mut actual = corpus();
        actual.reverse();
        for result in &mut actual {
            result.findings.reverse();
        }
        assert_eq!(run(&recorded, &recorded), []);
        assert_eq!(run(&recorded, &actual), []);
        assert_eq!(run(&[], &[]), []);
    }

    #[test]
    fn phive_verdict_and_vesid_are_compared() {
        let phive = |verdict, vesid: &str| Expectation {
            document: "c/a.xml/test-1".into(),
            manifest_sha256: "0".repeat(64),
            document_sha256: None,
            findings: Vec::new(),
            outcome: Outcome::Phive {
                verdict,
                vesid: vesid.into(),
            },
        };
        let recorded = [phive(PhiveVerdict::Valid, "eu.peppol.bis3:invoice:2026.5")];
        assert_eq!(
            run(
                &recorded,
                &[phive(
                    PhiveVerdict::Invalid,
                    "eu.peppol.bis3:invoice:2026.5"
                )]
            ),
            [difference("c/a.xml/test-1", "verdict", "valid", "invalid")]
        );
        assert_eq!(
            run(
                &recorded,
                &[phive(
                    PhiveVerdict::Valid,
                    "eu.peppol.bis3:creditnote:2026.5"
                )]
            ),
            [difference(
                "c/a.xml/test-1",
                "scenario",
                "eu.peppol.bis3:invoice:2026.5",
                "eu.peppol.bis3:creditnote:2026.5"
            )]
        );
    }

    #[test]
    fn mustang_verdict_and_profile_are_compared() {
        let mustang = |verdict, profile: &str| Expectation {
            document: "c/a.xml".into(),
            manifest_sha256: "0".repeat(64),
            document_sha256: None,
            findings: Vec::new(),
            outcome: Outcome::Mustang {
                verdict,
                profile: Some(profile.into()),
            },
        };
        let recorded = [mustang(MustangVerdict::Valid, "p")];
        assert_eq!(
            run(&recorded, &[mustang(MustangVerdict::Invalid, "p")]),
            [difference("c/a.xml", "verdict", "valid", "invalid")]
        );
        assert_eq!(
            run(&recorded, &[mustang(MustangVerdict::Valid, "q")]),
            [difference("c/a.xml", "scenario", "p", "q")]
        );
    }

    #[test]
    fn mustang_locations_are_compared() {
        let mustang = |locations: &[&str]| {
            let found = locations.iter().map(|location| Finding {
                rule: "R1".into(),
                location: location.to_string(),
                severity: "error".into(),
                message_type: Some("4".into()),
            });
            [Expectation {
                document: "c/a.xml".into(),
                manifest_sha256: "0".repeat(64),
                document_sha256: None,
                findings: found.collect(),
                outcome: Outcome::Mustang {
                    verdict: MustangVerdict::Invalid,
                    profile: None,
                },
            }]
        };
        assert_eq!(
            run(&mustang(&["/a"]), &mustang(&["/b"])),
            [difference("c/a.xml", "R1", "[error /a]", "[error /b]")]
        );
        assert_eq!(run(&mustang(&["/a", "/b"]), &mustang(&["/b", "/a"])), []);
    }

    #[test]
    fn each_compared_field_is_one_difference() {
        let base = [("R1", "error"), ("R2", "warning")];
        let recorded = [kosit("c/a.xml", ACCEPT, Some("S"), &base)];
        let with = |list: &[(&str, &str)]| kosit("c/a.xml", ACCEPT, Some("S"), list);
        let cases = [
            (
                kosit("c/a.xml", REJECT, Some("S"), &base),
                ("verdict", "accept", "reject"),
            ),
            (
                kosit("c/a.xml", ACCEPT, Some("T"), &base),
                ("scenario", "S", "T"),
            ),
            (
                kosit("c/a.xml", ACCEPT, None, &base),
                ("scenario", "S", "none"),
            ),
            (
                with(&[("R1", "error"), ("R2", "warning"), ("R3", "error")]),
                ("R3", "[]", "[error /R3]"),
            ),
            (with(&[("R1", "error")]), ("R2", "[warning /R2]", "[]")),
            (
                with(&[("R1", "warning"), ("R2", "warning")]),
                ("R1", "[error /R1]", "[warning /R1]"),
            ),
            (
                with(&[("R1", "error"), ("R1", "error"), ("R2", "warning")]),
                ("R1", "[error /R1]", "[error /R1, error /R1]"),
            ),
            (
                with(&[("R1", "warning"), ("R1", "fatal"), ("R2", "warning")]),
                ("R1", "[error /R1]", "[fatal /R1, warning /R1]"),
            ),
        ];
        for (actual, (rule, was, is)) in cases {
            assert_eq!(
                run(&recorded, &[actual]),
                [difference("c/a.xml", rule, was, is)]
            );
        }
    }

    #[test]
    fn kosit_locations_are_compared_saxon_not() {
        let at = |mut result: Expectation, location: &str| {
            result.findings[0].location = location.into();
            [result]
        };
        let list = [("R1", "error")];
        let one = |location| at(kosit("c/a.xml", REJECT, None, &list), location);
        assert_eq!(
            run(&one("7:44"), &one("7:45")),
            [difference("c/a.xml", "R1", "[error 7:44]", "[error 7:45]")]
        );
        assert_eq!(run(&one(""), &one("")), []);
        assert_eq!(
            run(&one(""), &one("7:44")),
            [difference("c/a.xml", "R1", "[error]", "[error 7:44]")]
        );
        let one = |location| at(saxon("x.xsl", "c/a.xml", svrl("<a/>"), &list), location);
        assert_eq!(run(&one("7:44"), &one("7:45")), []);
    }

    #[test]
    fn svrl_text_is_compared() {
        let result = |text: &str, location: &str| {
            let mut result = saxon("x.xsl", "c/a.xml", svrl(text), &[("R1", "fatal")]);
            result.findings[0].location = location.into();
            [result]
        };
        // The first differing byte is inside a two-byte character.
        let tail = "x".repeat(100);
        let was = result(&format!("<a>shared \u{e4}{tail}</a>"), "/a");
        let is = result(&format!("<a>shared \u{f6}{tail}</a>"), "/b");
        let short = "x".repeat(79);
        assert_eq!(
            run(&was, &is),
            [difference(
                "x.xsl/c/a.xml",
                "(svrl)",
                &format!("\u{e4}{short}"),
                &format!("\u{f6}{short}")
            )]
        );
        assert_eq!(
            run(&result("<a/>", "/a"), &result("<a/> ", "/a")),
            [difference("x.xsl/c/a.xml", "(svrl)", "", " ")]
        );
        assert_eq!(
            run(&was, &result(&format!("<a>shared \u{e4}{tail}</a>"), "/b")),
            []
        );
        let entry = Exception {
            document: "x.xsl/c/a.xml".into(),
            rule: "(svrl)".into(),
            reason: "upstream bug".into(),
            ticket: "https://example.org/1".into(),
            release: None,
        };
        let left = compare(&was, &is, &BTreeMap::new(), &[entry]);
        assert_eq!(left.unwrap_or_else(|e| panic!("{e}")), []);
    }

    #[test]
    fn an_empty_severity_is_visible() {
        let recorded = [saxon("x.xsl", "c/a.xml", svrl("<a/>"), &[("R1", "")])];
        let actual = [saxon("x.xsl", "c/a.xml", svrl("<a/>"), &[])];
        assert_eq!(
            run(&recorded, &actual),
            [difference("x.xsl/c/a.xml", "R1", r#"[""]"#, "[]")]
        );
    }

    #[test]
    fn a_saxon_refusal_is_a_verdict_difference() {
        let result = |result| [saxon("x.xsl", "c/a.xml", result, &[])];
        assert_eq!(
            run(&result(refusal("SXXP0003")), &result(svrl("<a/>"))),
            [difference(
                "x.xsl/c/a.xml",
                "verdict",
                "refusal SXXP0003",
                "svrl"
            )]
        );
        assert_eq!(
            run(&result(refusal("SXXP0003")), &result(refusal("FOAR0001"))),
            [difference(
                "x.xsl/c/a.xml",
                "verdict",
                "refusal SXXP0003",
                "refusal FOAR0001"
            )]
        );
    }

    #[test]
    fn saxon_results_are_keyed_by_stylesheet_and_document() {
        let both = |one: &str, two: &str| {
            [
                saxon("x/one.xsl", "c/a.xml", svrl("<a/>"), &[("R1", one)]),
                saxon("x/two.xsl", "c/a.xml", svrl("<a/>"), &[("R1", two)]),
            ]
        };
        assert_eq!(
            run(&both("fatal", "fatal"), &both("fatal", "warning")),
            [difference(
                "x/two.xsl/c/a.xml",
                "R1",
                "[fatal]",
                "[warning]"
            )]
        );
        assert_eq!(kosit("c/a.xml", ACCEPT, None, &[]).key(), "c/a.xml");
    }

    #[test]
    fn differences_are_sorted_whatever_the_input_order() {
        let mut recorded = corpus();
        let mut actual = vec![
            kosit("c/b.xml", ACCEPT, Some("S"), &[("Z9", "error")]),
            kosit("c/a.xml", REJECT, Some("T"), &[]),
        ];
        let first = run(&recorded, &actual);
        recorded.reverse();
        actual.reverse();
        let second = run(&recorded, &actual);

        let keys: Vec<_> = first
            .iter()
            .map(|d| (d.document.as_str(), d.rule.as_str()))
            .collect();
        assert_eq!(
            keys,
            [
                ("c/a.xml", "R1"),
                ("c/a.xml", "R2"),
                ("c/a.xml", "scenario"),
                ("c/a.xml", "verdict"),
                ("c/b.xml", "Z9"),
                ("c/b.xml", "scenario"),
                ("c/b.xml", "verdict"),
                ("x/one.xsl/c/a.xml", "document"),
                ("x/two.xsl/c/a.xml", "document"),
            ]
        );
        let render =
            |list: &[Difference]| list.iter().map(|d| format!("{d}\n")).collect::<String>();
        assert_eq!(render(&first), render(&second));
        assert_eq!(
            first[0].to_string(),
            "c/a.xml: R1: recorded [error /R1, warning /R1], actual []"
        );
    }

    #[test]
    fn a_one_sided_document_is_one_difference() {
        let one = [kosit("c/a.xml", REJECT, Some("S"), &[("R1", "error")])];
        assert_eq!(
            run(&one, &[]),
            [difference("c/a.xml", "document", "present", "absent")]
        );
        assert_eq!(
            run(&[], &one),
            [difference("c/a.xml", "document", "absent", "present")]
        );
    }

    fn levels(table: &[(&str, &str, &str)]) -> BTreeMap<String, BTreeMap<String, String>> {
        let mut levels: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for (scenario, rule, level) in table {
            levels
                .entry(scenario.to_string())
                .or_default()
                .insert(rule.to_string(), level.to_string());
        }
        levels
    }

    #[test]
    fn custom_levels_apply_to_the_recorded_side_of_the_listing_scenario() {
        let levels = levels(&[("S", "R1", "information"), ("T", "R2", "information")]);
        let one = |scenario, list: &[(&str, &str)]| [kosit("c/a.xml", ACCEPT, scenario, list)];
        let run = |recorded: &[Expectation], actual: &[Expectation]| {
            compare(recorded, actual, &levels, &[]).unwrap_or_else(|e| panic!("{e}"))
        };
        let raw = [("R1", "warning"), ("R2", "error")];
        let mapped = [("R1", "information"), ("R2", "error")];

        assert_eq!(run(&one(Some("S"), &raw), &one(Some("S"), &mapped)), []);
        assert_eq!(
            run(&one(Some("S"), &raw), &one(Some("S"), &raw)),
            [difference(
                "c/a.xml",
                "R1",
                "[information /R1]",
                "[warning /R1]"
            )]
        );
        assert_eq!(
            run(&one(Some("T"), &raw), &one(Some("T"), &raw)),
            [difference(
                "c/a.xml",
                "R2",
                "[information /R2]",
                "[error /R2]"
            )]
        );
        assert_eq!(run(&one(Some("U"), &raw), &one(Some("U"), &raw)), []);
        assert_eq!(run(&one(None, &raw), &one(None, &raw)), []);
        assert_eq!(
            run(&one(None, &raw), &one(Some("S"), &raw)),
            [difference("c/a.xml", "scenario", "none", "S")]
        );

        // Every finding of a listed rule takes the level, whatever it was recorded as.
        let twice = [("R1", "error"), ("R1", "warning")];
        let both = [("R1", "information"), ("R1", "information")];
        assert_eq!(run(&one(Some("S"), &twice), &one(Some("S"), &both)), []);
    }

    #[test]
    fn exception_ticket_is_a_url() {
        let entry = |ticket: &str| {
            format!(r#"[{{"document":"c/a.xml","rule":"R1","reason":"why","ticket":"{ticket}"}}]"#)
        };
        let parse =
            |ticket: &str| parse_exceptions(Path::new("dir/e.json"), entry(ticket).as_bytes());
        for ticket in [
            "http://example.org/1",
            "example.org/issues/1",
            "https://",
            "https:// ",
            " https://example.org/1",
            "https://example.org/1 ",
            "https://example.org/ 1",
            "T-1",
        ] {
            let text = match parse(ticket) {
                Err(e @ Error::Malformed { .. }) => e.to_string(),
                other => panic!("{ticket:?}: {other:?}"),
            };
            assert!(text.contains("ticket is not an https:// URL"), "{text}");
            assert!(
                text.contains(r#"document "c/a.xml""#) && text.contains("R1"),
                "{text}"
            );
        }
        assert_eq!(parse("https://example.org/1").unwrap().len(), 1);
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("exceptions.json");
        read_exceptions(&path).unwrap_or_else(|e| panic!("{e}"));
    }

    #[test]
    fn exception_release_scopes_an_entry() {
        let entry = |release: &str| {
            format!(
                r#"{{"document":"c/a.xml","rule":"R1","reason":"why","ticket":"https://example.org/1"{release}}}"#
            )
        };
        let parse = |entries: &[String]| {
            parse_exceptions(
                Path::new("dir/e.json"),
                format!("[{}]", entries.join(",")).as_bytes(),
            )
        };
        let one = entry(r#","release":"r1""#);
        let two = entry(r#","release":"r2""#);
        let list = parse(&[one.clone(), two, entry("")]).unwrap();
        let releases: Vec<_> = list.iter().map(|e| e.release.as_deref()).collect();
        assert_eq!(releases, [Some("r1"), Some("r2"), None]);
        let text = parse(&[one.clone(), one]).unwrap_err().to_string();
        assert!(text.contains("second entry"), "{text}");
        let text = parse(&[entry(r#","release":"""#)]).unwrap_err().to_string();
        assert!(text.contains("empty field"), "{text}");
    }

    mod exceptions {
        use super::*;

        fn exception(document: &str, rule: &str) -> Exception {
            Exception {
                document: document.into(),
                rule: rule.into(),
                reason: "upstream bug".into(),
                ticket: "https://example.org/1".into(),
                release: None,
            }
        }

        fn sides() -> (Vec<Expectation>, Vec<Expectation>) {
            let one = |severity, text| {
                vec![
                    saxon("x/one.xsl", "c/a.xml", svrl("<a/>"), &[("R1", severity)]),
                    saxon(
                        "x/two.xsl",
                        "c/a.xml",
                        svrl(text),
                        &[("R1", severity), ("R2", severity)],
                    ),
                    kosit("c/b.xml", ACCEPT, Some("S"), &[("R1", severity)]),
                ]
            };
            let mut actual = one("warning", "<b/>");
            actual[2] = kosit("c/b.xml", REJECT, Some("T"), &[("R1", "warning")]);
            actual.push(kosit("c/c.xml", ACCEPT, None, &[]));
            (one("fatal", "<a/>"), actual)
        }

        #[test]
        fn an_entry_suppresses_exactly_its_document_and_rule() {
            let (recorded, actual) = sides();
            let all = run(&recorded, &actual);
            assert_eq!(all.len(), 8);
            // Covers a rule firing elsewhere, the other stylesheet and the pseudo-rules.
            for named in &all {
                let entry = exception(&named.document, &named.rule);
                let left = compare(&recorded, &actual, &BTreeMap::new(), &[entry])
                    .unwrap_or_else(|e| panic!("{e}"));
                let expected: Vec<_> = all.iter().filter(|d| *d != named).cloned().collect();
                assert_eq!(left, expected);
            }
            let entries: Vec<_> = all
                .iter()
                .map(|d| exception(&d.document, &d.rule))
                .collect();
            assert_eq!(
                compare(&recorded, &actual, &BTreeMap::new(), &entries).unwrap(),
                []
            );
            for rule in ["(svrl)", "verdict", "scenario", "document"] {
                assert!(all.iter().any(|d| d.rule == rule), "{rule} is covered");
            }
        }

        #[test]
        fn an_entry_can_name_the_findings_without_a_rule_id() {
            let one = |severity| {
                let list = [("", severity), ("", severity)];
                [saxon("x.xsl", "c/a.xml", svrl("<a/>"), &list)]
            };
            let (recorded, actual) = (one("fatal"), one("warning"));
            assert_eq!(
                run(&recorded, &actual),
                [difference(
                    "x.xsl/c/a.xml",
                    "(none)",
                    "[fatal, fatal]",
                    "[warning, warning]"
                )]
            );
            let entry = exception("x.xsl/c/a.xml", "(none)");
            assert_eq!(
                compare(&recorded, &actual, &BTreeMap::new(), &[entry]).unwrap(),
                []
            );
        }

        #[test]
        fn an_entry_matching_no_difference_is_an_error() {
            let (recorded, actual) = sides();
            for (document, rule) in [
                ("x/one.xsl/c/a.xml", "R2"),
                ("c/a.xml", "R1"),
                ("c/b.xml", "document"),
            ] {
                let entries = [
                    exception("x/one.xsl/c/a.xml", "R1"),
                    exception(document, rule),
                ];
                let error = compare(&recorded, &actual, &BTreeMap::new(), &entries).unwrap_err();
                assert!(
                    matches!(&error, Error::UnusedException { document: d, rule: r }
                        if d == document && r == rule),
                    "{error:?}"
                );
                let text = error.to_string();
                assert!(text.contains(document) && text.contains(rule), "{text}");
            }
        }

        const ENTRY: &str = r#"{"document":"c/a.xml","rule":"R1","reason":"why","ticket":"https://example.org/t1"}"#;

        fn refused(text: &str) -> String {
            match parse_exceptions(Path::new("dir/exceptions.json"), text.as_bytes()) {
                Err(e @ Error::Malformed { .. }) => e.to_string(),
                other => panic!("{text}: {other:?}"),
            }
        }

        #[test]
        fn reads_every_entry() {
            let other = ENTRY.replace("R1", "verdict");
            let list =
                parse_exceptions(Path::new("x"), format!("[{ENTRY},{other}]").as_bytes()).unwrap();
            assert_eq!(
                list[0],
                Exception {
                    document: "c/a.xml".into(),
                    rule: "R1".into(),
                    reason: "why".into(),
                    ticket: "https://example.org/t1".into(),
                    release: None,
                }
            );
            assert_eq!(list[1].rule, "verdict");
            assert_eq!(list.len(), 2);
        }

        #[test]
        fn refuses_a_bad_list_naming_the_file_and_entry() {
            let positional = r#"[["c/a.xml","R1","why","https://example.org/t1"]]"#;
            for text in ["[", "{}", "", "[1]", positional] {
                assert!(refused(text).starts_with("dir/exceptions.json: "), "{text}");
            }
            let second = ENTRY.replace("c/a.xml", "c/z.xml");
            let mut bad = vec![
                second.replace("}", r#","note":"x"}"#),
                second.replace(r#","ticket":"https://example.org/t1""#, ""),
                second.replace(r#""reason":"why""#, r#""reason":"why","reason":"b""#),
                second.replace("\"https://example.org/t1\"", "7"),
            ];
            for field in ["c/z.xml", "R1", "why", "https://example.org/t1"] {
                bad.push(second.replace(&format!("\"{field}\""), "\"\""));
            }
            for entry in bad {
                let text = refused(&format!("[{ENTRY},{entry}]"));
                assert!(text.starts_with("dir/exceptions.json: "), "{text}");
                // A duplicated field is located by line and column only.
                if !text.contains("duplicate field") {
                    assert!(
                        text.contains("c/z.xml") || entry.contains(r#""document":"""#),
                        "{text}"
                    );
                    assert!(
                        text.contains("R1") || entry.contains(r#""rule":"""#),
                        "{text}"
                    );
                }
            }
            let again = ENTRY.replace("why", "another reason");
            let fifth = ENTRY.replace('}', r#","note":"x"}"#);
            for text in [format!("[{ENTRY},{again}]"), format!("[{fifth}]")] {
                let text = refused(&text);
                assert!(
                    text.contains(r#"entry (document "c/a.xml", rule "R1"): "#),
                    "{text}"
                );
            }
        }

        #[test]
        fn the_checked_in_list_is_read() {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("exceptions.json");
            read_exceptions(&path).unwrap_or_else(|e| panic!("{e}"));
        }

        #[test]
        fn a_missing_list_is_an_error() {
            let error = read_exceptions(Path::new("no/such/exceptions.json")).unwrap_err();
            assert!(matches!(error, Error::Io { .. }), "{error:?}");
        }
    }

    #[test]
    #[should_panic(expected = "one result per recording key")]
    fn two_results_for_one_key_are_refused() {
        let one = kosit("c/a.xml", ACCEPT, None, &[]);
        let two = kosit("c/a.xml", REJECT, None, &[]);
        run(&[], &[one, two]);
    }
}
