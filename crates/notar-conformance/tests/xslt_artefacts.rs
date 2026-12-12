//! Compiles every pinned stylesheet below `$NOTAR_CORPUS`.

mod common;

use std::path::Path;

use common::{corpus_root, pinned_stylesheets, read_xml};
use notar_xslt::{CompileError, Stylesheet};

/// Every pinned stylesheet, named `artefact/member`, as compiled.
fn compiled_stylesheets(corpus: &Path) -> Vec<(String, Result<Stylesheet, Vec<CompileError>>)> {
    pinned_stylesheets(corpus)
        .into_iter()
        .map(|pinned| {
            let document = read_xml(&pinned.directory, &pinned.member);
            (pinned.key, Stylesheet::compile(&document))
        })
        .collect()
}

#[test]
fn pinned_stylesheets_compile() {
    let Some(corpus) = corpus_root() else { return };
    let mut failures = Vec::new();
    let mut regex = (0, 0);
    for (name, compiled) in compiled_stylesheets(&corpus) {
        match compiled {
            Err(errors) => failures.extend(errors.iter().map(|error| format!("{name}:{error}"))),
            Ok(stylesheet) => {
                for expression in stylesheet.expressions() {
                    let (calls, folded) = expression.regex_calls();
                    regex = (regex.0 + calls, regex.1 + folded);
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(regex, (32, 32), "regex calls and the folded ones");
}

#[test]
fn pinned_stylesheets_clock() {
    let Some(corpus) = corpus_root() else { return };
    let (mut kosit, mut cen) = (0, 0);
    for (name, compiled) in compiled_stylesheets(&corpus) {
        let stylesheet = compiled.unwrap_or_else(|errors| panic!("{name}: {errors:?}"));
        let reads = stylesheet.reads_clock();
        println!("{name}: reads the clock: {reads}");
        if name.starts_with("xrechnung-config-") {
            assert!(reads, "{name}");
            kosit += 1;
        } else if name.starts_with("en16931-") {
            assert!(!reads, "{name}");
            cen += 1;
        }
    }
    assert_eq!((kosit, cen), (4, 4));
}
