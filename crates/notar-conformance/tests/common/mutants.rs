// Each test binary uses its own part of this module.
#![allow(dead_code)]

//! The mutants on disk below `<corpus>/mutants`, the recordings made of them, and the checks that
//! tie the two together.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use notar_conformance::{Expectation, Reference, read_reference};

use crate::common::{Members, files_below, manifest_sha256, sha256_hex};

/// The command that writes the recordings of the mutants.
pub const RECORD_COMMAND: &str = "python3 tools/record/all.py";

/// The keys and claimed packs of every mutant `mutants/index.json` lists; `None`, after a `skipped:`
/// line, when there is no index.
fn index(mutants: &Path) -> Option<Vec<(String, Vec<String>)>> {
    let path = mutants.join("index.json");
    let Ok(bytes) = fs::read(&path) else {
        eprintln!("skipped: no mutants below {}", mutants.display());
        return None;
    };
    let entries: Vec<serde_json::Value> =
        serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let entry = |entry: &serde_json::Value| {
        let key = entry["key"].as_str().unwrap_or_else(|| {
            panic!("{}: an entry without a key: {entry}", path.display());
        });
        let claims = entry["claims"].as_array().unwrap_or_else(|| {
            panic!("{}: {key}: no list of claims", path.display());
        });
        let pack = |claim: &serde_json::Value| {
            claim[0]
                .as_str()
                .unwrap_or_else(|| panic!("{}: {key}: a claim without a pack", path.display()))
                .to_owned()
        };
        (key.to_owned(), claims.iter().map(pack).collect())
    };
    Some(entries.iter().map(entry).collect())
}

/// Every mutant of the directory `own` (when given) and every mutant of the other directories that
/// claims one of `packs`, by key, `<directory>/<seed key>/<name>.xml`. `None`, after a `skipped:`
/// line, when the corpus has no mutants.
pub fn mutant_set(corpus: &Path, own: Option<&str>, packs: &[&str]) -> Option<Members> {
    let root = corpus.join("mutants");
    let index = index(&root)?;
    let mut set = Members::new();
    if let Some(directory) = own {
        let mut files = Vec::new();
        files_below(&root.join(directory), &mut files);
        for path in files
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "xml"))
        {
            let relative = path.strip_prefix(&root).expect("below the mutants");
            let key: Vec<_> = relative.iter().map(|part| part.to_string_lossy()).collect();
            let bytes = fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            set.insert(key.join("/"), bytes);
        }
    }
    for (key, claims) in index {
        if claims.iter().any(|claim| packs.contains(&claim.as_str())) && !set.contains_key(&key) {
            let path = root.join(&key);
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            set.insert(key, bytes);
        }
    }
    Some(set)
}

/// Every mutant `mutants/index.json` lists, by key. `None`, after a `skipped:` line, when the corpus
/// has no mutants.
pub fn all_mutants(corpus: &Path) -> Option<Members> {
    let root = corpus.join("mutants");
    let index = index(&root)?;
    let read = |key: &str| {
        let path = root.join(key);
        fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    };
    let mutants = index.into_iter().map(|(key, _)| {
        let bytes = read(&key);
        (key, bytes)
    });
    Some(mutants.collect())
}

/// What `reference` recorded of the mutants, below `expectations/documents` or, for an earlier
/// release, `expectations/releases/<release>/documents`. A missing or empty recording names the
/// command that writes it.
pub fn mutant_recordings(
    corpus: &Path,
    release: Option<&str>,
    reference: Reference,
) -> Vec<Expectation> {
    let expectations = corpus.join("expectations");
    let root = match release {
        Some(release) => expectations
            .join("releases")
            .join(release)
            .join("documents"),
        None => expectations.join("documents"),
    };
    let missing = |what: &str| {
        panic!(
            "{what} below {}; record the mutants with `{RECORD_COMMAND}`",
            root.display()
        )
    };
    if !root.join(reference.as_str()).is_dir() {
        missing(&format!("no {reference:?} recording"));
    }
    let mut recorded = read_reference(&root, reference, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded tree refused: {e}"));
    recorded.retain(|expectation| expectation.document.starts_with("mutants-"));
    if recorded.is_empty() {
        missing(&format!("no {reference:?} recording of a mutant"));
    }
    recorded
}

/// The recordings that were not made from their mutant's bytes: one without a `document_sha256`,
/// or with the digest of other bytes, each named. A recording without a mutant is no concern of
/// this check; the comparison reports it as a missing document.
pub fn stale(recorded: &[Expectation], mutants: &Members) -> Vec<String> {
    let problem = |recording: &Expectation| {
        let bytes = mutants.get(&recording.document)?;
        match &recording.document_sha256 {
            None => Some("recorded without a document_sha256"),
            Some(digest) if *digest != sha256_hex(bytes) => Some("recorded from other bytes"),
            Some(_) => None,
        }
    };
    recorded
        .iter()
        .filter_map(|recording| Some(format!("{}: {}", recording.document, problem(recording)?)))
        .collect()
}

/// `work` over the elements of `items` on all host threads, the results in their order.
pub fn par_map<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let done: Vec<Vec<(usize, R)>> = std::thread::scope(|scope| {
        let (next, work) = (&next, &work);
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(move || {
                    let mut done = Vec::new();
                    loop {
                        let at = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(at) else { break };
                        done.push((at, work(item)));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e))
            })
            .collect()
    });
    let mut ordered: Vec<(usize, R)> = done.into_iter().flatten().collect();
    ordered.sort_by_key(|(at, _)| *at);
    ordered.into_iter().map(|(_, result)| result).collect()
}
