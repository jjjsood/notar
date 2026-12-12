//! Checks the findings against the recorded SVRL below `$NOTAR_CORPUS/expectations/saxon`.

use std::path::{Path, PathBuf};

use notar_conformance::{Outcome, Reference, SaxonResult, read_reference};
use notar_report::{Severity, findings};

/// The manifest hash recordings carry.
fn manifest_sha256() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/corpus/manifest.json");
    let manifest = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    notar_conformance::manifest_sha256(&manifest).expect("the manifest is JSON")
}

#[test]
fn recorded_svrl_findings_match_the_recording() {
    let Some(corpus) = std::env::var_os("NOTAR_CORPUS") else {
        eprintln!("skipped: NOTAR_CORPUS is not set");
        return;
    };
    let root = PathBuf::from(corpus).join("expectations");
    if !root.join("saxon").is_dir() {
        eprintln!("skipped: no recorded saxon tree below {}", root.display());
        return;
    }
    let read = read_reference(&root, Reference::Saxon, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded tree refused: {e}"));
    let (mut documents, mut compared) = (0, 0);
    for expectation in read {
        let name = expectation.key();
        let Outcome::Saxon {
            result: SaxonResult::Svrl(svrl),
            ..
        } = expectation.outcome
        else {
            continue;
        };
        let doc = notar_xml::parse(svrl.as_bytes(), &notar_xml::Options::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let model = notar_schematron::read(&doc).unwrap_or_else(|e| panic!("{name}: {e}"));

        // The recording writes an absent attribute as an empty string.
        let unpositioned = notar_xml::TreeBuilder::new(1).finish();
        let mut built: Vec<_> = findings(&model, &unpositioned)
            .into_iter()
            .map(|f| {
                let severity = format!("{:?}", f.severity);
                (f.rule.unwrap_or_default(), f.location, severity)
            })
            .collect();
        let mut recorded: Vec<_> = expectation
            .findings
            .into_iter()
            .map(|f| {
                let severity = format!("{:?}", Severity::from_flag(Some(&f.severity)));
                (f.rule, f.location, severity)
            })
            .collect();
        built.sort();
        recorded.sort();
        assert_eq!(built, recorded, "{name}");
        documents += 1;
        compared += built.len();
    }
    assert!(documents > 0, "the recorded tree holds no SVRL");
    eprintln!("{compared} findings of {documents} recorded SVRL documents match");
}
