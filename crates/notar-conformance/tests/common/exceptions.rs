#![allow(dead_code)]
use std::collections::BTreeSet;
use std::path::Path;

use notar_conformance::{Awaiting, Exception, Expectation, read_awaiting, read_exceptions};

/// The exception entries that name a result of either side and belong to no release. The list
/// serves several comparisons.
pub fn exceptions_for(recorded: &[Expectation], actual: &[Expectation]) -> Vec<Exception> {
    exceptions_in(None, recorded, actual)
}

/// The entries of `release` and those that belong to no release, that name a result of either
/// side; with `None` only the latter.
pub fn exceptions_in(
    release: Option<&str>,
    recorded: &[Expectation],
    actual: &[Expectation],
) -> Vec<Exception> {
    let both = recorded.iter().chain(actual);
    let keys: BTreeSet<String> = both.map(Expectation::key).collect();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("exceptions.json");
    let mut exceptions = read_exceptions(&path).unwrap_or_else(|e| panic!("{e}"));
    exceptions.retain(|entry| {
        keys.contains(&entry.document)
            && (entry.release.is_none() || entry.release.as_deref() == release)
    });
    exceptions
}

/// The lines that wait for an upstream ticket and belong to `release`, that name a result of
/// either side.
pub fn awaiting_in(
    release: &str,
    recorded: &[Expectation],
    actual: &[Expectation],
) -> Vec<Awaiting> {
    let both = recorded.iter().chain(actual);
    let keys: BTreeSet<String> = both.map(Expectation::key).collect();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("awaiting_ticket.json");
    let mut lines = read_awaiting(&path).unwrap_or_else(|e| panic!("{e}"));
    lines.retain(|line| line.release == release && keys.contains(&line.document));
    lines
}
