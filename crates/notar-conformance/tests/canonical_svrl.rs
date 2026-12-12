//! The canonical SVRL of the inputs the Saxon recorder's self-test reads too.

use notar_conformance::{Error, canonical_svrl};
use serde::Deserialize;

#[derive(Deserialize)]
struct Case {
    name: String,
    raw: String,
    canonical: Option<String>,
    refused: Option<String>,
}

fn cases() -> Vec<Case> {
    serde_json::from_str(include_str!("data/canonical-svrl.json")).expect("the fixture file")
}

fn canonical(raw: &str) -> Result<String, Error> {
    let doc = notar_xml::parse(raw.as_bytes(), &notar_xml::Options::default()).expect(raw);
    canonical_svrl(&doc)
}

#[test]
fn canonical_svrl_fixtures() {
    for case in cases() {
        let name = &case.name;
        match (case.canonical, case.refused, canonical(&case.raw)) {
            (Some(expected), None, Ok(got)) => assert_eq!(got, expected, "{name}"),
            (None, Some(bad), Err(Error::ForbiddenSvrl { found })) => {
                assert_eq!(found, bad, "{name}");
            }
            (expected, refused, got) => {
                panic!("{name}: want {expected:?} or refusal {refused:?}, got {got:?}")
            }
        }
    }
}

#[test]
fn canonical_svrl_whitespace() {
    let of = |name: &str| {
        let case = cases().into_iter().find(|c| c.name == name).expect(name);
        canonical(&case.raw).expect(name)
    };
    let (indented, unindented) = (of("indented"), of("unindented"));
    assert_ne!(indented, unindented);
    assert!(
        indented.contains("</svrl:fired-rule>\n   \n   <svrl:failed-assert"),
        "{indented}"
    );
    for svrl in [indented, unindented] {
        assert!(
            svrl.contains("<svrl:text> [BR-01] An invoice shall have an identifier.\n      </"),
            "{svrl}"
        );
    }
}
