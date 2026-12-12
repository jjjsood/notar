//! The comparison of one schema run through the source route and through its compiled
//! stylesheet: the two outputs compared field by field, and the totals of a pair over its
//! documents. A difference is a defect of the source route; none is excused.

use std::fmt::Debug;
use std::time::Duration;

use notar_schematron::{
    ActivePattern, Assertion, Entry, NsPrefix, Rule, RunOptions, Schema, SchematronOutput,
};
use notar_xml::Document;
use notar_xslt::Stylesheet;

/// The most differences a failure lists.
const LISTED: usize = 40;

/// The kind of an entry as SVRL names its element.
fn kind(entry: &Entry) -> &'static str {
    match entry {
        Entry::ActivePattern(_) => "active-pattern",
        Entry::FiredRule(_) => "fired-rule",
        Entry::SuppressedRule(_) => "suppressed-rule",
        Entry::FailedAssert(_) => "failed-assert",
        Entry::SuccessfulReport(_) => "successful-report",
    }
}

fn differing<T: PartialEq + Debug>(
    found: &mut Vec<String>,
    place: &str,
    field: &str,
    compiled: &T,
    source: &T,
) {
    if compiled != source {
        found.push(format!(
            "{place} {field}: compiled {compiled:?}, source {source:?}"
        ));
    }
}

/// The field-by-field comparison below destructures each model struct without `..`, so a field
/// added to the model fails to compile until it is compared.
fn rule_differences(found: &mut Vec<String>, place: &str, compiled: &Rule, source: &Rule) {
    let Rule {
        context,
        flag,
        role,
    } = compiled;
    let Rule {
        context: source_context,
        flag: source_flag,
        role: source_role,
    } = source;
    // A context the schema wrote over several lines reads with its line breaks in a compiled
    // stylesheet (as character references) and as one space in the source route (XML attribute
    // normalisation): the same expression.
    let squeezed = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    differing(
        found,
        place,
        "context",
        &squeezed(context),
        &squeezed(source_context),
    );
    differing(found, place, "flag", flag, source_flag);
    differing(found, place, "role", role, source_role);
}

fn assertion_differences(
    found: &mut Vec<String>,
    place: &str,
    compiled: &Assertion,
    source: &Assertion,
) {
    let Assertion {
        id,
        flag,
        location,
        test,
        role,
        diagnostic_references,
        property_references,
        text,
    } = compiled;
    let Assertion {
        id: source_id,
        flag: source_flag,
        location: source_location,
        test: source_test,
        role: source_role,
        diagnostic_references: source_diagnostics,
        property_references: source_properties,
        text: source_text,
    } = source;
    differing(found, place, "id", id, source_id);
    differing(found, place, "flag", flag, source_flag);
    differing(found, place, "location", location, source_location);
    differing(found, place, "test", test, source_test);
    differing(found, place, "role", role, source_role);
    let field = "diagnostic-reference";
    differing(
        found,
        place,
        field,
        diagnostic_references,
        source_diagnostics,
    );
    let field = "property-reference";
    differing(found, place, field, property_references, source_properties);
    differing(found, place, "text", text, source_text);
}

/// Where the two outputs differ, one line per differing field, each naming the entry's index and
/// kind (and its rule id for an assertion) and the field. A surplus entry is one difference.
///
/// The second value counts the active patterns whose `document` and `documents` attributes are
/// spelled differently but name the same document.
pub fn differences(compiled: &SchematronOutput, source: &SchematronOutput) -> (Vec<String>, usize) {
    let mut found = Vec::new();
    let mut recorded = 0;
    let SchematronOutput {
        title,
        schema_version,
        phase,
        ns_prefixes,
        entries,
    } = compiled;
    let SchematronOutput {
        title: source_title,
        schema_version: source_version,
        phase: source_phase,
        ns_prefixes: source_prefixes,
        entries: source_entries,
    } = source;
    let header = "header";
    differing(&mut found, header, "title", title, source_title);
    differing(
        &mut found,
        header,
        "schemaVersion",
        schema_version,
        source_version,
    );
    differing(&mut found, header, "phase", phase, source_phase);
    for (index, (compiled, source)) in ns_prefixes.iter().zip(source_prefixes).enumerate() {
        let place = format!("ns-prefix {index}");
        let NsPrefix { prefix, uri } = compiled;
        let NsPrefix {
            prefix: source_prefix,
            uri: source_uri,
        } = source;
        differing(&mut found, &place, "prefix", prefix, source_prefix);
        differing(&mut found, &place, "uri", uri, source_uri);
    }
    let (prefixes, others) = (ns_prefixes.len(), source_prefixes.len());
    if prefixes != others {
        let index = prefixes.min(others);
        let side = if prefixes > others {
            "compiled"
        } else {
            "source"
        };
        found.push(format!("ns-prefix {index}: only the {side} route has it"));
    }

    for (index, (compiled, source)) in entries.iter().zip(source_entries).enumerate() {
        let place = format!("entry {index} {}", kind(compiled));
        match (compiled, source) {
            (Entry::ActivePattern(compiled), Entry::ActivePattern(source)) => {
                let ActivePattern {
                    id,
                    name,
                    document,
                    documents,
                    role,
                } = compiled;
                let ActivePattern {
                    id: source_id,
                    name: source_name,
                    document: source_document,
                    documents: source_documents,
                    role: source_role,
                } = source;
                let place = format!("{place} {id:?}");
                differing(&mut found, &place, "id", id, source_id);
                differing(&mut found, &place, "name", name, source_name);
                // `document` is the older spelling of `documents`: a compiled stylesheet writes
                // either or both, the source route the latter only, naming the same document.
                // A side writing both with different values is a difference of its own.
                for (side, written) in [
                    ("compiled", (document, documents)),
                    ("source", (source_document, source_documents)),
                ] {
                    if let (Some(old), Some(new)) = written
                        && old != new
                    {
                        found.push(format!(
                            "{place} document: the {side} route writes {old:?} and {new:?}"
                        ));
                    }
                }
                differing(
                    &mut found,
                    &place,
                    "document",
                    &documents.as_ref().or(document.as_ref()),
                    &source_documents.as_ref().or(source_document.as_ref()),
                );
                recorded +=
                    usize::from(document != source_document || documents != source_documents);
                differing(&mut found, &place, "role", role, source_role);
            }
            (Entry::FiredRule(compiled), Entry::FiredRule(source))
            | (Entry::SuppressedRule(compiled), Entry::SuppressedRule(source)) => {
                rule_differences(&mut found, &place, compiled, source);
            }
            (Entry::FailedAssert(compiled), Entry::FailedAssert(source))
            | (Entry::SuccessfulReport(compiled), Entry::SuccessfulReport(source)) => {
                let place = format!("{place} {:?}", compiled.id);
                assertion_differences(&mut found, &place, compiled, source);
            }
            _ => found.push(format!("{place}: the source route has a {}", kind(source))),
        }
    }
    let (count, others) = (entries.len(), source_entries.len());
    if count != others {
        let index = count.min(others);
        let (side, surplus) = if count > others {
            ("compiled", &entries[index])
        } else {
            ("source", &source_entries[index])
        };
        found.push(format!(
            "entry {index}: only the {side} route has it, a {}",
            kind(surplus)
        ));
    }
    (found, recorded)
}

/// The number of failed assertions and successful reports.
fn findings(output: &SchematronOutput) -> usize {
    output
        .entries
        .iter()
        .filter(|entry| matches!(entry, Entry::FailedAssert(_) | Entry::SuccessfulReport(_)))
        .count()
}

pub fn median(mut times: Vec<Duration>) -> Duration {
    times.sort_unstable();
    times.get(times.len() / 2).copied().unwrap_or_default()
}

pub fn run_compiled(
    stylesheet: &Stylesheet,
    options: &notar_xslt::RunOptions,
    tree: &Document,
) -> Result<SchematronOutput, String> {
    let result = stylesheet.run(tree, options).map_err(|e| e.to_string())?;
    notar_schematron::read(&result).map_err(|e| e.to_string())
}

pub fn run_source(
    schema: &Schema,
    options: &RunOptions,
    tree: &Document,
) -> Result<SchematronOutput, String> {
    let mut steps = u64::MAX;
    schema
        .run_within(tree, options, &mut steps)
        .map_err(|e| e.to_string())
}

/// What one pair gave over its documents.
#[derive(Default)]
pub struct Totals {
    pub compared: usize,
    pub findings: usize,
    pub refused_by_both: usize,
    pub differences: Vec<String>,
    /// The active patterns whose `document` attributes are spelled differently.
    pub recorded: usize,
}

impl Totals {
    /// Counts the two results for the document at `place`. Both running compares them; both
    /// refusing is agreement and prints both messages, which are not compared as text; one
    /// refusing is a difference.
    pub fn record(
        &mut self,
        place: &str,
        compiled: Result<SchematronOutput, String>,
        source: Result<SchematronOutput, String>,
    ) {
        self.compared += 1;
        match (compiled, source) {
            (Ok(compiled), Ok(source)) => {
                self.findings += findings(&compiled);
                let (found, recorded) = differences(&compiled, &source);
                self.recorded += recorded;
                self.differences
                    .extend(found.iter().map(|d| format!("{place}: {d}")));
            }
            (Err(compiled), Err(source)) => {
                self.refused_by_both += 1;
                eprintln!("{place}: both routes refuse: {compiled} | {source}");
            }
            (Err(compiled), Ok(_)) => self.differences.push(format!(
                "{place}: the compiled route refuses ({compiled}), the source route runs"
            )),
            (Ok(_), Err(source)) => self.differences.push(format!(
                "{place}: the source route refuses ({source}), the compiled route runs"
            )),
        }
    }
}

pub fn assert_no_differences(failures: &[String]) {
    let listed: Vec<&String> = failures.iter().take(LISTED).collect();
    assert!(
        failures.is_empty(),
        "{} differences, the first {}:\n{listed:#?}",
        failures.len(),
        listed.len()
    );
}
