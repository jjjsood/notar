// Each test binary uses its own part of this module.
#![allow(dead_code)]

use std::fs;
use std::path::Path;

use notar::{Report, RulePack};
use notar_conformance::{Expectation, Reference, read_reference};

use crate::common::manifest_sha256;

const PACK_FILE_MAGIC: &[u8] = b"notar-pack 1\n";

/// The (path, content) entries of the pack file `path`, whose content is `bytes`: the magic
/// line, then per entry the length of its path as a big-endian `u32`, the path, the length of its
/// content as a big-endian `u64` and the content. Panics, naming `path`, on a cut-short file.
pub fn pack_file_entries(path: &Path, bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let take = |rest: &mut &'_ [u8], length: u64| -> Vec<u8> {
        let held = usize::try_from(length)
            .ok()
            .and_then(|length| rest.split_at_checked(length));
        let (head, tail) =
            held.unwrap_or_else(|| panic!("{}: the pack file is cut short", path.display()));
        let head = head.to_vec();
        *rest = tail;
        head
    };
    let mut rest = bytes
        .strip_prefix(PACK_FILE_MAGIC)
        .unwrap_or_else(|| panic!("{}: not a pack file", path.display()));
    let mut entries = Vec::new();
    while !rest.is_empty() {
        let length = take(&mut rest, 4);
        let length = u32::from_be_bytes(length.try_into().expect("four bytes"));
        let name = take(&mut rest, length.into());
        let name = String::from_utf8(name)
            .unwrap_or_else(|_| panic!("{}: a path is not UTF-8", path.display()));
        let length = take(&mut rest, 8);
        let length = u64::from_be_bytes(length.try_into().expect("eight bytes"));
        entries.push((name, take(&mut rest, length)));
    }
    entries
}

/// The pack `name` as `--load-only` wrote it below the corpus.
pub fn loaded_pack(corpus: &Path, name: &str) -> RulePack {
    let path = corpus.join("packs").join(format!("{name}.pack"));
    let bytes = fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}; write it with `python3 tools/packs/build.py --load-only`",
            path.display()
        )
    });
    RulePack::from_pack_file(&bytes).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// What `reference` recorded for `release` below `corpus/expectations/releases`. An absent or empty
/// recording is an error that starts with the release.
pub fn release_recordings(
    corpus: &Path,
    release: &str,
    reference: Reference,
) -> Result<Vec<Expectation>, String> {
    let root = corpus.join("expectations/releases").join(release);
    if !root.join(reference.as_str()).is_dir() {
        return Err(format!("{release}: no recording below {}", root.display()));
    }
    let recorded = read_reference(&root, reference, &manifest_sha256())
        .map_err(|e| format!("{release}: recorded tree refused: {e}"))?;
    if recorded.is_empty() {
        return Err(format!(
            "{release}: the recording below {} holds no document",
            root.display()
        ));
    }
    Ok(recorded)
}

/// The name of the pack that judged the document, and whether the report warns that it expired.
pub fn judged_by(report: &Report) -> (&str, Option<&str>) {
    let pack = report.pack.as_ref().expect("a pack judged the document");
    let first = report.findings.first();
    let warned = first.filter(|f| f.rule.as_deref() == Some("PACK-EXPIRED"));
    assert!(
        report
            .findings
            .iter()
            .skip(1)
            .all(|f| f.rule.as_deref() != Some("PACK-EXPIRED")),
        "PACK-EXPIRED is the leading finding"
    );
    (&pack.name, warned.map(|f| f.text.as_str()))
}
