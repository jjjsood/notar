//! Differences that wait for an upstream ticket nobody has filed yet.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::compare::{Difference, Exception};
use crate::expectation::Error;

/// A difference whose upstream ticket is still to be filed. It is expected like an exception, but
/// it names no ticket; once one exists the line moves to the exception list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Awaiting {
    /// Recording key of the difference.
    pub document: String,
    /// Rule of the difference.
    pub rule: String,
    /// The release whose comparison the line belongs to.
    pub release: String,
    /// Why the difference stands.
    pub reason: String,
    /// The title of the ticket still to be filed.
    pub draft: String,
}

/// Parses the list of lines that wait for a ticket. `path` only names the file in errors.
pub fn parse_awaiting(path: &Path, bytes: &[u8]) -> Result<Vec<Awaiting>, Error> {
    let malformed = |detail: String| Error::Malformed {
        path: path.to_path_buf(),
        detail,
    };
    let values: Vec<Value> = serde_json::from_slice(bytes).map_err(|e| malformed(e.to_string()))?;
    if let Some(value) = values.iter().find(|v| !v.is_object()) {
        return Err(malformed(format!("entry {value} is not an object")));
    }
    let entries: Vec<Awaiting> = serde_json::from_slice(bytes).map_err(|error| {
        match values.iter().find(|v| Awaiting::deserialize(*v).is_err()) {
            Some(v) => malformed(format!(
                "entry (document {}, rule {}): {error}; a line with a ticket belongs in exceptions.json",
                v["document"], v["rule"]
            )),
            None => malformed(error.to_string()),
        }
    })?;
    let mut seen = BTreeSet::new();
    for entry in &entries {
        let refused = |problem: &str| {
            malformed(format!(
                "entry (document {:?}, rule {:?}): {problem}",
                entry.document, entry.rule
            ))
        };
        let fields = [
            &entry.document,
            &entry.rule,
            &entry.release,
            &entry.reason,
            &entry.draft,
        ];
        if fields.iter().any(|field| field.is_empty()) {
            return Err(refused("empty field"));
        }
        if !seen.insert((&entry.document, &entry.rule, &entry.release)) {
            return Err(refused("second entry"));
        }
    }
    Ok(entries)
}

/// Reads and parses the list of lines that wait for a ticket.
pub fn read_awaiting(path: &Path) -> Result<Vec<Awaiting>, Error> {
    let bytes = fs::read(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_awaiting(path, &bytes)
}

/// Leaves out of `differences`, the result of a comparison that already applied `exceptions`, those
/// the lines of `awaiting` name, and returns the rest with the number left out. A line that names
/// no difference is an [`Error::StaleAwaiting`]; one an exception also names is an
/// [`Error::ListedTwice`].
pub fn settle(
    mut differences: Vec<Difference>,
    awaiting: &[Awaiting],
    exceptions: &[Exception],
) -> Result<(Vec<Difference>, usize), Error> {
    for line in awaiting {
        let (document, rule) = (line.document.clone(), line.rule.clone());
        if exceptions
            .iter()
            .any(|e| e.document == line.document && e.rule == line.rule)
        {
            return Err(Error::ListedTwice { document, rule });
        }
        let before = differences.len();
        differences.retain(|d| d.document != line.document || d.rule != line.rule);
        if differences.len() == before {
            return Err(Error::StaleAwaiting { document, rule });
        }
    }
    Ok((differences, awaiting.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(document: &str, rule: &str) -> Awaiting {
        Awaiting {
            document: document.into(),
            rule: rule.into(),
            release: "r".into(),
            reason: "why".into(),
            draft: "notes".into(),
        }
    }

    fn difference(document: &str, rule: &str) -> Difference {
        Difference {
            document: document.into(),
            rule: rule.into(),
            recorded: "a".into(),
            actual: "b".into(),
        }
    }

    fn exception(document: &str, rule: &str) -> Exception {
        Exception {
            document: document.into(),
            rule: rule.into(),
            reason: "why".into(),
            ticket: "https://example.org/t".into(),
            release: None,
        }
    }

    #[test]
    fn listed_differences_are_left_out_and_counted() {
        let differences = vec![
            difference("c/a.xml", "R1"),
            difference("c/a.xml", "verdict"),
            difference("c/b.xml", "R1"),
        ];
        let lines = [line("c/a.xml", "R1"), line("c/b.xml", "R1")];
        let (rest, counted) = settle(differences, &lines, &[]).unwrap();
        assert_eq!(rest, [difference("c/a.xml", "verdict")]);
        assert_eq!(counted, 2);
    }

    #[test]
    fn a_line_matching_no_difference_is_an_error() {
        for (document, rule) in [("c/a.xml", "R2"), ("c/z.xml", "R1")] {
            let differences = vec![difference("c/a.xml", "R1")];
            let error = settle(differences, &[line(document, rule)], &[]).unwrap_err();
            assert!(
                matches!(&error, Error::StaleAwaiting { document: d, rule: r }
                    if d == document && r == rule),
                "{error:?}"
            );
            let text = error.to_string();
            assert!(text.contains(document) && text.contains(rule), "{text}");
        }
    }

    #[test]
    fn a_line_on_the_exception_list_too_is_an_error() {
        let differences = vec![difference("c/a.xml", "R1")];
        let error = settle(
            differences,
            &[line("c/a.xml", "R1")],
            &[exception("c/a.xml", "R1")],
        )
        .unwrap_err();
        assert!(
            matches!(&error, Error::ListedTwice { document, rule }
                if document == "c/a.xml" && rule == "R1"),
            "{error:?}"
        );
        assert!(error.to_string().contains("both"), "{error}");
    }

    const ENTRY: &str =
        r#"{"document":"c/a.xml","rule":"R1","release":"r","reason":"why","draft":"notes"}"#;

    fn refused(text: &str) -> String {
        match parse_awaiting(Path::new("dir/awaiting_ticket.json"), text.as_bytes()) {
            Err(e @ Error::Malformed { .. }) => e.to_string(),
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn the_reader_takes_a_valid_list() {
        let parsed = parse_awaiting(Path::new("a.json"), format!("[{ENTRY}]").as_bytes()).unwrap();
        assert_eq!(parsed, [line("c/a.xml", "R1")]);
        assert_eq!(parse_awaiting(Path::new("a.json"), b"[]").unwrap(), []);
    }

    #[test]
    fn the_reader_refuses_a_ticket_and_any_other_malformed_entry() {
        let with_ticket =
            ENTRY.replace(r#""draft""#, r#""ticket":"https://example.org/t","draft""#);
        let text = refused(&format!("[{with_ticket}]"));
        assert!(
            text.contains("ticket") && text.contains("exceptions.json"),
            "{text}"
        );
        for (what, entry) in [
            ("release", ENTRY.replace(r#""release":"r","#, "")),
            ("draft", ENTRY.replace(r#","draft":"notes""#, "")),
            (
                "empty field",
                ENTRY.replace(r#""draft":"notes""#, r#""draft":"""#),
            ),
            (
                "empty field",
                ENTRY.replace(r#""release":"r""#, r#""release":"""#),
            ),
            (
                "unknown field",
                ENTRY.replace(r#""rule""#, r#""extra":1,"rule""#),
            ),
        ] {
            let text = refused(&format!("[{entry}]"));
            assert!(text.contains(what), "{what}: {text}");
        }
        assert!(refused(&format!("[{ENTRY},{ENTRY}]")).contains("second entry"));
        assert!(refused("[1]").contains("not an object"));
        assert!(refused("{}").contains("malformed"));
    }
}
