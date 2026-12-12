//! Runs `notar-xml` over the pinned W3C XML suite and test corpora below `$NOTAR_CORPUS`.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::{Members, assert_skip_list, corpus_root, field, manifest_entries, pinned_members};
use notar_xml::{Document, Error, Options, parse, serialize};

type Attributes<'a> = BTreeMap<&'a str, &'a str>;

/// Why a suite test with these catalog attributes and these bytes is not run, if it is not.
fn classify(attributes: &Attributes, bytes: &[u8]) -> Option<&'static str> {
    let is = |name: &str, value: &str| attributes.get(name) == Some(&value);
    if is("VERSION", "1.1") || is("RECOMMENDATION", "XML1.1") || is("RECOMMENDATION", "NS1.1") {
        Some("XML 1.1")
    } else if attributes
        .get("EDITION")
        .is_some_and(|editions| !editions.split_whitespace().any(|e| e == "5"))
    {
        Some("earlier edition only")
    } else if has_doctype(bytes) {
        Some("DOCTYPE")
    } else if is("NAMESPACE", "no") {
        Some("namespace processing off")
    } else if is("TYPE", "error") {
        Some("optional error")
    } else {
        None
    }
}

/// Whether `bytes`, UTF-8 or UTF-16, hold `<!DOCTYPE` outside comments, processing
/// instructions and CDATA sections.
fn has_doctype(bytes: &[u8]) -> bool {
    // Without its zero bytes, UTF-16 of either byte order reads as ASCII where it matters.
    let narrow: Vec<u8> = bytes.iter().copied().filter(|&b| b != 0).collect();
    let text = String::from_utf8_lossy(&narrow);
    let mut rest: &str = &text;
    while let Some(at) = rest.find('<') {
        rest = &rest[at..];
        if rest.starts_with("<!DOCTYPE") {
            return true;
        }
        let past_opaque = [("<!--", "-->"), ("<?", "?>"), ("<![CDATA[", "]]>")]
            .into_iter()
            .find_map(|(open, close)| rest.strip_prefix(open)?.split_once(close));
        rest = past_opaque.map_or(&rest[1..], |(_, after)| after);
    }
    false
}

/// Whether `result` is the outcome a suite test of type `kind` demands.
fn check(kind: &str, result: &Result<Document, Error>) -> Result<(), String> {
    match (kind, result) {
        ("not-wf", Err(Error::WellFormedness { .. } | Error::Doctype { .. }))
        | ("valid" | "invalid", Ok(_)) => Ok(()),
        (_, Ok(_)) => Err(format!("{kind}: accepted")),
        (_, Err(e)) => Err(format!("{kind}: {e}")),
    }
}

/// One suite test: its type, why it is skipped, and its document.
struct SuiteTest<'a> {
    kind: String,
    skip: Option<&'static str>,
    data: &'a [u8],
}

/// Every `TEST` of the suite by id.
fn suite_tests(suite: &Members) -> BTreeMap<String, SuiteTest<'_>> {
    let member = |name: &str| {
        let data = suite.get(name);
        data.unwrap_or_else(|| panic!("{name}: not in the suite"))
    };
    let root = String::from_utf8_lossy(member("xmlconf/xmlconf.xml"));
    let catalogs: Vec<&str> = root
        .lines()
        .filter(|line| line.trim_start().starts_with("<!ENTITY") && line.contains("SYSTEM"))
        .map(|line| line.split('"').nth(1).expect("a quoted path"))
        .collect();
    assert_eq!(catalogs.len(), 21, "sub-catalogs: {catalogs:?}");

    let mut tests = BTreeMap::new();
    for catalog in catalogs {
        let path = format!("xmlconf/{catalog}");
        let mut body = member(&path).as_slice();
        if body.starts_with(b"<?xml ") {
            let end = body.windows(2).position(|w| w == b"?>");
            body = &body[end.expect("a closed XML declaration") + 2..];
        }
        // Some sub-catalogs are fragments without a root element.
        let wrapped = [b"<catalog>", body, b"</catalog>"].concat();
        let doc = parse(&wrapped, &Options::default()).unwrap_or_else(|e| panic!("{path}: {e}"));
        let dir = &path[..=path.rfind('/').expect("a directory")];
        let mut nodes = vec![doc.root()];
        while let Some(node) = nodes.pop() {
            nodes.extend(doc.children(node));
            if doc.name(node) != Some("TEST") {
                continue;
            }
            let attributes: Attributes = doc
                .attributes(node)
                .filter_map(|a| doc.name(a).zip(doc.value(a)))
                .collect();
            let id = attributes["ID"];
            let data = member(&format!("{dir}{}", attributes["URI"]));
            let test = SuiteTest {
                kind: attributes["TYPE"].to_owned(),
                skip: classify(&attributes, data),
                data,
            };
            assert!(tests.insert(id.to_owned(), test).is_none(), "{id}: twice");
        }
    }
    tests
}

#[test]
fn w3c_xml_suite() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let entries = manifest_entries();
    let entry = entries
        .iter()
        .find(|e| e["id"] == "w3c-xml-20130923")
        .expect("the W3C XML suite is in the manifest");
    let suite = pinned_members(&corpus, entry);
    let tests = suite_tests(&suite);
    assert_eq!(tests.len(), 2585, "tests of the pinned suite");

    let mut run = BTreeMap::<&str, u32>::new();
    let mut skipped = BTreeMap::<&str, u32>::new();
    let mut refused = BTreeMap::<&str, u32>::new();
    let mut skip_list = String::new();
    let mut failures = Vec::new();
    for (id, test) in &tests {
        let result = || parse(test.data, &Options::default());
        let Some(reason) = test.skip else {
            *run.entry(&test.kind).or_default() += 1;
            if let Err(e) = check(&test.kind, &result()) {
                failures.push(format!("{id}: {e}"));
            }
            continue;
        };
        *skipped.entry(reason).or_default() += 1;
        skip_list += &format!("{id}\t{reason}\n");
        if has_doctype(test.data) {
            // A document type declaration is refused like a not-well-formed document.
            let result = result();
            if let Err(e) = check("not-wf", &result) {
                failures.push(format!("{id}: DOCTYPE not refused, {e}"));
            } else if matches!(result, Err(Error::Doctype { .. })) {
                *refused.entry("Doctype").or_default() += 1;
            } else {
                *refused.entry("WellFormedness").or_default() += 1;
            }
        }
    }
    let total: u32 = run.values().sum();
    eprintln!("run {total} {run:?}, failures {}", failures.len());
    eprintln!("skipped {skipped:?}");
    eprintln!(
        "DOCTYPE documents refused {} {refused:?}",
        refused.values().sum::<u32>()
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_skip_list("w3c-xml-skipped.txt", &skip_list);
}

/// Every `.xml` member of every test corpus, keyed `<artefact id>/<member>`.
fn corpus_documents(corpus: &Path) -> Members {
    let mut documents = Members::new();
    for entry in manifest_entries() {
        if entry["kind"] != "test corpus" {
            continue;
        }
        let id = field(&entry, "id");
        let before = documents.len();
        documents.extend(
            pinned_members(corpus, &entry)
                .into_iter()
                .filter(|(name, _)| name.ends_with(".xml"))
                .map(|(name, data)| (format!("{id}/{name}"), data)),
        );
        assert!(documents.len() > before, "{id}: no XML document");
    }
    assert!(!documents.is_empty(), "the manifest lists no test corpus");
    documents
}

/// Applies `check` to every corpus document and panics listing the ones it fails.
fn for_every_corpus_document(check: impl Fn(&[u8]) -> Result<(), String>) {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let documents = corpus_documents(&corpus);
    let failures: Vec<String> = documents
        .iter()
        .filter_map(|(key, data)| check(data).err().map(|e| format!("{key}: {e}")))
        .collect();
    let passed = documents.len() - failures.len();
    eprintln!("{passed} of {} documents passed", documents.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn corpus_documents_parse() {
    for_every_corpus_document(|data| {
        parse(data, &Options::default())
            .map(drop)
            .map_err(|e| e.to_string())
    });
}

#[test]
fn corpus_round_trip() {
    for_every_corpus_document(|data| {
        let first = parse(data, &Options::default()).map_err(|e| e.to_string())?;
        let second = parse(serialize(&first).as_bytes(), &Options::default())
            .map_err(|e| format!("reparse: {e}"))?;
        if first == second {
            Ok(())
        } else {
            Err("the reparsed tree differs".into())
        }
    });
}

fn utf16le(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn reason(attributes: &[(&str, &str)], bytes: &[u8]) -> Option<&'static str> {
    classify(&attributes.iter().copied().collect(), bytes)
}

#[test]
fn classify_a_utf16_doctype() {
    let bytes = utf16le("\u{feff}<!DOCTYPE a [<!ELEMENT a EMPTY>]><a/>");
    assert_eq!(reason(&[("TYPE", "valid")], &bytes), Some("DOCTYPE"));
}

#[test]
fn classify_doctype_text_that_declares_nothing_as_run() {
    for text in [
        "<!--<!DOCTYPE--><a/>",
        "<?p <!DOCTYPE?><a/>",
        "<a><![CDATA[<!DOCTYPE]]></a>",
    ] {
        assert_eq!(reason(&[], text.as_bytes()), None, "{text}");
        assert_eq!(reason(&[], &utf16le(text)), None, "{text}");
    }
    let after = reason(&[], b"<!-- c --><!DOCTYPE a><a/>");
    assert_eq!(after, Some("DOCTYPE"));
}

#[test]
fn classify_by_edition() {
    let earlier = reason(&[("EDITION", "1 2 3 4")], b"<a/>");
    assert_eq!(earlier, Some("earlier edition only"));
    assert_eq!(reason(&[("EDITION", "5")], b"<a/>"), None);
}

#[test]
fn classify_the_version_before_the_doctype() {
    let doctype = b"<!DOCTYPE a><a/>";
    assert_eq!(reason(&[("VERSION", "1.1")], doctype), Some("XML 1.1"));
    let recommendation = reason(&[("RECOMMENDATION", "NS1.1")], doctype);
    assert_eq!(recommendation, Some("XML 1.1"));
}

#[test]
fn classify_namespace_off_and_optional_error() {
    let off = reason(&[("NAMESPACE", "no")], b"<a:/>");
    assert_eq!(off, Some("namespace processing off"));
    let error = reason(&[("TYPE", "error")], b"<a/>");
    assert_eq!(error, Some("optional error"));
}

#[test]
fn classify_a_malformed_encoding_name_as_run() {
    let bytes = br#"<?xml version="1.0" encoding="utf:8"?><a/>"#;
    assert_eq!(reason(&[("TYPE", "not-wf")], bytes), None);
    check("not-wf", &parse(bytes, &Options::default())).unwrap();
}

#[test]
fn classify_outcome_of_a_not_wf_test_that_parses() {
    assert!(check("not-wf", &parse(b"<a/>", &Options::default())).is_err());
}

#[test]
fn classify_outcome_of_a_limit_error() {
    let mut options = Options::default();
    options.max_depth = 1;
    let result = parse(b"<a><b/></a>", &options);
    assert!(matches!(result, Err(Error::Limit { .. })));
    for kind in ["not-wf", "valid", "invalid"] {
        assert!(check(kind, &result).is_err(), "{kind}");
    }
}

#[test]
fn classify_outcome_by_type() {
    let tree = parse(b"<a/>", &Options::default());
    let refused = parse(b"<a>", &Options::default());
    for kind in ["valid", "invalid"] {
        check(kind, &tree).unwrap();
        assert!(check(kind, &refused).is_err(), "{kind}");
    }
    check("not-wf", &refused).unwrap();
}
