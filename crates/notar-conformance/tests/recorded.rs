//! Reads and compares the recorded expectations below `$NOTAR_CORPUS/expectations`.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use common::{children, corpus_root, element_child, files_below, manifest_sha256};
use notar_conformance::{
    Exception, ExpressionResult, Item, Outcome, Reference, SaxonResult, Verdict, canonical_svrl,
    compare, read_expressions, read_reference,
};
use notar_xpath::{AtomicType, DynamicContext, StaticContext, StaticErrorKind};

fn expectation_root() -> Option<PathBuf> {
    corpus_root().map(|corpus| corpus.join("expectations"))
}

/// Reads the recorded tree of `reference` below `expectations/<below>`.
fn reads_recorded_tree(below: &str, reference: Reference) {
    let Some(root) = expectation_root().map(|root| root.join(below)) else {
        return;
    };
    let name = reference.as_str();
    if !root.join(name).is_dir() {
        eprintln!("skipped: no recorded {name} tree below {}", root.display());
        return;
    }
    let mut files = Vec::new();
    files_below(&root.join(name), &mut files);
    assert!(!files.is_empty(), "the recorded tree holds no files");

    let read = read_reference(&root, reference, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded tree refused: {e}"));
    assert_eq!(read.len(), files.len(), "every recorded file is read");
    eprintln!("read {} recorded {name} documents", read.len());
}

#[test]
fn reads_recorded_saxon_tree() {
    reads_recorded_tree("", Reference::Saxon);
}

#[test]
fn reads_recorded_kosit_tree() {
    reads_recorded_tree("", Reference::Kosit);
}

/// Each directory below `expectations/releases` holds the KoSIT or Mustang recordings of one
/// earlier release.
#[test]
fn reads_recorded_release_trees() {
    let Some(releases) = expectation_root().map(|root| root.join("releases")) else {
        return;
    };
    let mut names: Vec<String> = fs::read_dir(&releases)
        .into_iter()
        .flatten()
        .map(|entry| entry.expect("directory entry"))
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    if names.is_empty() {
        eprintln!("skipped: no release trees below {}", releases.display());
    }
    for name in names {
        eprintln!("release {name}");
        let held: Vec<Reference> = [Reference::Kosit, Reference::Mustang]
            .into_iter()
            .filter(|reference| releases.join(&name).join(reference.as_str()).is_dir())
            .collect();
        assert!(
            !held.is_empty(),
            "{}: holds neither a kosit nor a mustang tree",
            releases.join(&name).display()
        );
        for reference in held {
            reads_recorded_tree(&format!("releases/{name}"), reference);
        }
    }
}

/// Every KoSIT recording, in the corpus, document, release and release-document trees, holds its
/// normalized report.
#[test]
fn kosit_recordings_carry_normalized_reports() {
    let Some(root) = expectation_root() else {
        return;
    };
    let mut trees = vec![root.clone(), root.join("documents")];
    let releases = root.join("releases");
    for entry in fs::read_dir(&releases).into_iter().flatten() {
        let release = entry.expect("directory entry").path();
        trees.push(release.join("documents"));
        trees.push(release);
    }
    let mut checked = 0;
    for tree in trees.iter().filter(|tree| tree.join("kosit").is_dir()) {
        let read = read_reference(tree, Reference::Kosit, &manifest_sha256())
            .unwrap_or_else(|e| panic!("recorded tree refused: {e}"));
        for expectation in read {
            let Outcome::Kosit { report, .. } = &expectation.outcome else {
                panic!("{}: not a KoSIT recording", expectation.document);
            };
            let report = report
                .as_deref()
                .unwrap_or_else(|| panic!("{}: no report", expectation.document));
            assert!(
                report.contains("<rep:timestamp>1970-01-01T00:00:00Z<"),
                "{}: the timestamp is not normalized",
                expectation.document
            );
            checked += 1;
        }
    }
    if checked == 0 {
        eprintln!("skipped: no recorded kosit tree below {}", root.display());
    }
}

#[test]
fn reads_recorded_mustang_tree() {
    reads_recorded_tree("", Reference::Mustang);
}

#[test]
fn reads_recorded_mustang_documents() {
    reads_recorded_tree("documents", Reference::Mustang);
}

#[test]
fn reads_recorded_phive_tree() {
    reads_recorded_tree("", Reference::Phive);
}

#[test]
fn reads_recorded_phive_documents() {
    reads_recorded_tree("documents", Reference::Phive);
}

/// Calls `check` with the name, parsed tree and text of every recorded SVRL and returns their
/// number; `None` when there is no recorded saxon tree.
fn each_recorded_svrl(check: impl Fn(&str, &notar_xml::Document, &str)) -> Option<usize> {
    let root = expectation_root()?;
    if !root.join("saxon").is_dir() {
        eprintln!("skipped: no recorded saxon tree below {}", root.display());
        return None;
    }
    let read = read_reference(&root, Reference::Saxon, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded tree refused: {e}"));
    let mut checked = 0;
    for expectation in read {
        let Outcome::Saxon {
            stylesheet,
            result: SaxonResult::Svrl(recorded),
        } = expectation.outcome
        else {
            continue;
        };
        let name = format!("{stylesheet}/{}", expectation.document);
        let doc = notar_xml::parse(recorded.as_bytes(), &notar_xml::Options::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        check(&name, &doc, &recorded);
        checked += 1;
    }
    assert!(checked > 0, "the recorded tree holds no SVRL");
    Some(checked)
}

/// Every recorded SVRL is the canonical SVRL of the tree it parses to.
#[test]
fn recorded_svrl_is_canonical() {
    let checked = each_recorded_svrl(|name, doc, recorded| {
        let canonical = canonical_svrl(doc).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(canonical, recorded, "{name}");
    });
    if let Some(checked) = checked {
        eprintln!("{checked} recorded SVRL documents are canonical");
    }
}

/// The SVRL model holds every recorded SVRL without loss.
#[test]
fn recorded_svrl_round_trips() {
    let max_nodes = notar_xml::Options::default().max_nodes;
    let checked = each_recorded_svrl(|name, doc, recorded| {
        let model = notar_schematron::read(doc).unwrap_or_else(|e| panic!("{name}: {e}"));
        let written =
            notar_schematron::write(&model, max_nodes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(
            notar_schematron::read(&written).as_ref(),
            Ok(&model),
            "{name}"
        );
        let canonical = canonical_svrl(&written).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(canonical, recorded, "{name}");
    });
    if let Some(checked) = checked {
        eprintln!("{checked} recorded SVRL documents round-trip through the model");
    }
}

/// The recorded expression table; prints a `skipped:` line when there is none.
fn expression_table_path(name: &str) -> Option<PathBuf> {
    let path = expectation_root()?.join(name);
    if !path.is_file() {
        eprintln!(
            "skipped: no recorded expression table at {}",
            path.display()
        );
        return None;
    }
    Some(path)
}

#[test]
fn reads_recorded_expression_table() {
    let Some(path) = expression_table_path("saxon-expressions.json") else {
        return;
    };
    let recorded: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).expect("table")).expect("table is JSON");

    let table = read_expressions(&path, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded table refused: {e}"));
    assert_eq!(table.rows.len(), recorded["rows"].as_array().unwrap().len());
    assert!(matches!(
        table.rows["div-35"].result,
        ExpressionResult::Error { .. }
    ));
}

/// The local name of the primitive type a value of `atomic_type` is recorded under.
fn primitive(atomic_type: AtomicType) -> &'static str {
    match atomic_type {
        AtomicType::String
        | AtomicType::NormalizedString
        | AtomicType::Token
        | AtomicType::Language
        | AtomicType::Name
        | AtomicType::NcName
        | AtomicType::Id => "string",
        AtomicType::Base64Binary => "base64Binary",
        AtomicType::Boolean => "boolean",
        AtomicType::Decimal => "decimal",
        AtomicType::Integer => "integer",
        AtomicType::Double => "double",
        AtomicType::QName => "QName",
        AtomicType::AnyUri => "anyURI",
        AtomicType::UntypedAtomic => "untypedAtomic",
        AtomicType::Date => "date",
        AtomicType::DateTime => "dateTime",
        AtomicType::Time => "time",
        AtomicType::Duration | AtomicType::DayTimeDuration | AtomicType::YearMonthDuration => {
            "duration"
        }
    }
}

/// `expression` with each numeric character reference replaced by its character. The recording
/// evaluated every row as XQuery, which resolves them in a string literal; XPath does not.
fn resolve_char_refs(expression: &str) -> String {
    let mut resolved = String::new();
    let mut rest = expression;
    while let Some(start) = rest.find("&#") {
        resolved.push_str(&rest[..start]);
        rest = &rest[start + 2..];
        let character = rest.split_once(';').and_then(|(digits, after)| {
            let code = match digits.strip_prefix('x') {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => digits.parse(),
            };
            Some((char::from_u32(code.ok()?)?, after))
        });
        match character {
            Some((character, after)) => {
                resolved.push(character);
                rest = after;
            }
            None => resolved.push_str("&#"),
        }
    }
    resolved + rest
}

#[test]
fn recorded_expressions_resolve_character_references() {
    assert_eq!(
        resolve_char_refs("a&#10;b&#x1F600;&#X;&#;&#x110000;&#9"),
        "a\nb\u{1F600}&#X;&#;&#x110000;&#9"
    );
}

/// What `expression` gives, values or an error code; `None` when it holds a form or a function
/// that is not evaluated.
fn evaluated(expression: &str) -> Option<Result<Vec<Item>, String>> {
    let code = |code: Option<&str>| code.unwrap_or("no code").to_owned();
    let compiled = match StaticContext::default().compile(&resolve_char_refs(expression)) {
        Ok(compiled) => compiled,
        Err(error) => {
            return match error.kind() {
                StaticErrorKind::Unsupported(_) | StaticErrorKind::UnknownFunction(_) => None,
                _ => Some(Err(code(error.code()))),
            };
        }
    };
    let result = compiled.evaluate(&DynamicContext::default());
    Some(result.map_err(|error| code(error.code())).map(|items| {
        items
            .iter()
            .map(|item| {
                let value = item.atomize();
                Item {
                    value: value.to_string(),
                    primitive: primitive(value.atomic_type()).to_owned(),
                }
            })
            .collect()
    }))
}

/// Rows where Saxon-HE 12.9 overflows a 32-bit count and returns a wrong or malformed value,
/// with the error raised here instead. Sorted by id.
/// <https://github.com/Saxonica/Saxon-HE/issues/19>
const SAXON_OVERFLOWS: [(&str, &str); 9] = [
    ("temporal-edge-09", "FODT0001"),
    ("temporal-edge-10", "FODT0001"),
    ("temporal-edge-11", "FODT0002"),
    ("temporal-edge-31", "FODT0002"),
    ("temporal-edge-32", "FODT0002"),
    ("temporal-edge-33", "FODT0002"),
    ("temporal-edge-34", "FODT0002"),
    ("temporal-edge-35", "FODT0002"),
    ("temporal-edge-36", "FODT0002"),
];

/// Rows where Saxon-HE 12.9 accepts the Java-only flag `j` after a `;` and gives a value, while
/// this engine raises the error the spec names for a flag it does not define. Sorted by id.
const SAXON_JAVA_FLAGS: [(&str, &str); 2] = [("flag-40", "FORX0001"), ("flag-41", "FORX0001")];

#[test]
fn saxon_operator_rows() {
    let Some(path) = expression_table_path("saxon-expressions.json") else {
        return;
    };
    let table = read_expressions(&path, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded table refused: {e}"));
    let mut compared = 0;
    let mut differences = Vec::new();
    let mut overflows = Vec::new();
    let mut java_flags = Vec::new();
    let mut skipped_regex = Vec::new();
    let mut skipped_rounding = Vec::new();
    let mut skipped_aggregates = Vec::new();
    let mut skipped_constructors = Vec::new();
    for (id, row) in &table.rows {
        let Some(actual) = evaluated(&row.expression) else {
            if ["div-43", "div-44"].contains(&id.as_str()) || id.starts_with("agg-") {
                skipped_aggregates.push(id.as_str());
            }
            if ["round-", "floor-", "tie-"]
                .iter()
                .any(|family| id.starts_with(family))
            {
                skipped_rounding.push(id.as_str());
            }
            // A call `xs:name(`, as opposed to a cast to `xs:name`.
            let calls_constructor = row.expression.split("xs:").skip(1).any(|rest| {
                rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric())
                    .starts_with('(')
            });
            if calls_constructor {
                skipped_constructors.push(id.as_str());
            }
            if ["matches(", "replace(", "tokenize("]
                .iter()
                .any(|function| row.expression.contains(function))
            {
                skipped_regex.push(id.as_str());
            }
            continue;
        };
        compared += 1;
        let recorded = match &row.result {
            ExpressionResult::Items(items) => Ok(items.clone()),
            ExpressionResult::Error { code, .. } => Err(code.clone()),
        };
        if actual == recorded {
            continue;
        }
        let overflow = SAXON_OVERFLOWS.iter().find(|(listed, _)| listed == id);
        let java_flag = SAXON_JAVA_FLAGS.iter().find(|(listed, _)| listed == id);
        match (overflow, java_flag) {
            (Some(&(listed, code)), _) if actual == Err(code.to_owned()) => {
                overflows.push((listed, code));
            }
            (_, Some(&(listed, code))) if actual == Err(code.to_owned()) => {
                java_flags.push((listed, code));
            }
            _ => differences.push(format!(
                "{id} `{}`: Saxon {recorded:?}, here {actual:?}",
                row.expression
            )),
        }
    }
    eprintln!("compared {compared} of {} recorded rows", table.rows.len());
    assert!(
        differences.is_empty(),
        "{} differences:\n{}",
        differences.len(),
        differences.join("\n")
    );
    assert_eq!(
        overflows, SAXON_OVERFLOWS,
        "a listed row no longer differs from Saxon as listed"
    );
    assert_eq!(
        java_flags, SAXON_JAVA_FLAGS,
        "a listed row no longer differs from Saxon as listed"
    );
    assert!(
        skipped_regex.is_empty(),
        "every row that calls a regular expression function compiles: {skipped_regex:?}"
    );
    assert!(
        skipped_rounding.is_empty(),
        "the rounding and division rows all compile: {skipped_rounding:?}"
    );
    // The two rows that build an `xs:float`, a type that is not supported.
    assert_eq!(
        skipped_constructors,
        ["cast-10", "cast-47"],
        "every constructor row but the `xs:float` ones compiles"
    );
    assert!(
        skipped_aggregates.is_empty(),
        "the aggregate rows all compile: {skipped_aggregates:?}"
    );
    // The rows whose forms, types and functions are all supported, constructors and the regular
    // expression functions included.
    assert!(compared >= 635, "only {compared} rows compile");
}

/// Whether two results differ: their items, one erring and the other not, or the error codes.
/// The messages are each engine's own text and are not compared.
fn differs(left: &ExpressionResult, right: &ExpressionResult) -> bool {
    match (left, right) {
        (ExpressionResult::Items(a), ExpressionResult::Items(b)) => a != b,
        (ExpressionResult::Error { code: a, .. }, ExpressionResult::Error { code: b, .. }) => {
            a != b
        }
        _ => true,
    }
}

/// The rows of the Saxon-HE 13.1 table from phive's classpath and of the phoxtrot table that
/// differ from the Saxon-HE 12.9 table.
#[test]
fn phive_expressions_beside_saxon() {
    let Some(saxon_path) = expression_table_path("saxon-expressions.json") else {
        return;
    };
    let saxon = read_expressions(&saxon_path, &manifest_sha256())
        .unwrap_or_else(|e| panic!("recorded table refused: {e}"));
    for name in ["phive-expressions.json", "phoxtrot-expressions.json"] {
        let Some(path) = expression_table_path(name) else {
            continue;
        };
        let table = read_expressions(&path, &manifest_sha256())
            .unwrap_or_else(|e| panic!("recorded table refused: {e}"));
        assert_eq!(
            table.rows.keys().collect::<Vec<_>>(),
            saxon.rows.keys().collect::<Vec<_>>(),
            "{name} and saxon-expressions.json hold different row ids"
        );
        let differing: Vec<&str> = saxon
            .rows
            .iter()
            .filter(|(id, row)| differs(&row.result, &table.rows[*id].result))
            .map(|(id, _)| id.as_str())
            .collect();
        eprintln!(
            "{name}: {} of {} rows differ from Saxon-HE 12.9: {}",
            differing.len(),
            table.rows.len(),
            differing.join(", ")
        );
    }
}

/// The checked-in documents that match a scenario but fail schema validation.
fn schema_invalid_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/schema-invalid")
}

/// File name to the codes its row of the `README.md` table lists.
fn schema_invalid_table() -> BTreeMap<String, Vec<String>> {
    let path = schema_invalid_dir().join("README.md");
    let readme = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let plain = |cell: &str| cell.trim().trim_matches('`').to_owned();
    let mut table = BTreeMap::new();
    for line in readme.lines() {
        let cells: Vec<&str> = line.split('|').collect();
        let [_, file, _, codes, _] = cells[..] else {
            continue;
        };
        let file = plain(file);
        if !file.ends_with(".xml") {
            continue;
        }
        let codes = codes.split(',').map(plain).collect();
        assert!(table.insert(file.clone(), codes).is_none(), "{file}: twice");
    }
    table
}

#[test]
fn schema_invalid_inputs_match_a_scenario() {
    const UBL: &str = "urn:oasis:names:specification:ubl:schema:xsd:";
    const CBC: &str = "urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2";
    const RSM: &str = "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100";
    const RAM: &str =
        "urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100";
    const XRECHNUNG: &str = "urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0";

    let mut files = Vec::new();
    files_below(&schema_invalid_dir(), &mut files);
    files.retain(|path| path.extension().is_some_and(|e| e == "xml"));
    let mut names = Vec::new();
    let mut roots = BTreeSet::new();
    for path in files {
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        let document = notar_xml::parse(&bytes, &notar_xml::Options::default())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let root = element_child(&document, document.root());
        let local = document.local_name(root).unwrap().to_owned();
        let namespace = document.namespace_uri(root).unwrap_or_default();
        let identifier = match local.as_str() {
            "Invoice" | "CreditNote" => {
                assert_eq!(namespace, format!("{UBL}{local}-2"), "{name}");
                &[(CBC, "CustomizationID")][..]
            }
            "CrossIndustryInvoice" => {
                assert_eq!(namespace, RSM, "{name}");
                &[
                    (RSM, "ExchangedDocumentContext"),
                    (RAM, "GuidelineSpecifiedDocumentContextParameter"),
                    (RAM, "ID"),
                ]
            }
            other => panic!("{name}: no scenario reads a {other}"),
        };
        let element = identifier.iter().fold(root, |parent, &(namespace, local)| {
            children(&document, parent, namespace, local)
                .next()
                .unwrap_or_else(|| panic!("{name}: no {local}"))
        });
        assert_eq!(document.string_value(element), XRECHNUNG, "{name}");
        roots.insert(local);
        names.push(name);
    }
    names.sort();
    let rows: Vec<String> = schema_invalid_table().into_keys().collect();
    assert_eq!(names, rows, "every document has a README row and back");
    assert_eq!(
        roots,
        ["CreditNote", "CrossIndustryInvoice", "Invoice"]
            .map(String::from)
            .into()
    );
}

/// Whether `location` is the `<line>:<column>` of a schema message.
fn is_line_column(location: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    location
        .split_once(':')
        .is_some_and(|(line, column)| digits(line) && digits(column))
}

/// KoSIT rejects every schema-invalid document in its scenario, with the schema findings the
/// table names and without a Schematron finding.
#[test]
fn schema_invalid_set_is_recorded() {
    let Some(root) = expectation_root().map(|root| root.join("documents")) else {
        return;
    };
    if !root.join("kosit/schema-invalid").is_dir() {
        eprintln!(
            "skipped: no recorded schema-invalid set below {}",
            root.display()
        );
        return;
    }
    let mut recorded: BTreeMap<String, _> =
        read_reference(&root, Reference::Kosit, &manifest_sha256())
            .unwrap_or_else(|e| panic!("recorded tree refused: {e}"))
            .into_iter()
            .filter_map(|e| Some((e.document.strip_prefix("schema-invalid/")?.to_owned(), e)))
            .collect();
    let table = schema_invalid_table();
    for (name, codes) in &table {
        let expectation = recorded
            .remove(name)
            .unwrap_or_else(|| panic!("{name}: not recorded"));
        assert!(
            matches!(
                expectation.outcome,
                Outcome::Kosit {
                    verdict: Verdict::Reject,
                    scenario: Some(_),
                    ..
                }
            ),
            "{name}: {:?}",
            expectation.outcome
        );
        let findings = &expectation.findings;
        assert!(
            findings.iter().any(|f| {
                (f.rule.starts_with("cvc-") || f.rule == "generic-error")
                    && is_line_column(&f.location)
            }),
            "{name}: no schema finding: {findings:?}"
        );
        assert!(
            !findings.iter().any(|f| f.location.starts_with('/')),
            "{name}: a Schematron finding: {findings:?}"
        );
        for code in codes {
            assert!(
                findings.iter().any(|f| &f.rule == code),
                "{name}: no {code}: {findings:?}"
            );
        }
    }
    assert!(
        recorded.is_empty(),
        "recorded without a document: {:?}",
        recorded.keys()
    );
    eprintln!("{} schema-invalid documents are recorded", table.len());
}

#[test]
fn planted_difference() {
    let Some(root) = expectation_root() else {
        return;
    };
    let references = [Reference::Kosit, Reference::Saxon];
    if !references.iter().all(|r| root.join(r.as_str()).is_dir()) {
        eprintln!("skipped: no recorded trees below {}", root.display());
        return;
    }
    let hash = manifest_sha256();
    let mut recorded = Vec::new();
    let mut files = Vec::new();
    for reference in references {
        files_below(&root.join(reference.as_str()), &mut files);
        recorded.extend(
            read_reference(&root, reference, &hash)
                .unwrap_or_else(|e| panic!("recorded tree refused: {e}")),
        );
    }
    assert_eq!(recorded.len(), files.len(), "every recorded file is read");
    let levels = BTreeMap::new();
    let run = |actual: &[_], exceptions: &[Exception]| {
        compare(&recorded, actual, &levels, exceptions).unwrap_or_else(|e| panic!("{e}"))
    };
    assert_eq!(run(&recorded, &[]), []);

    let mut planted = recorded.clone();
    let target = planted
        .iter_mut()
        .filter(|e| e.reference() == Reference::Kosit && !e.findings.is_empty())
        .min_by_key(|e| e.key())
        .expect("a KoSIT recording with findings");
    let key = target.key();
    let rule = target.findings[0].rule.clone();
    target.findings[0].severity = "fatal".into();

    let differences = run(&planted, &[]);
    assert_eq!(differences.len(), 1, "{differences:?}");
    assert_eq!(differences[0].document, key);
    assert_eq!(differences[0].rule, rule);
    eprintln!(
        "compared {} recordings; planted {}",
        files.len(),
        differences[0]
    );

    let exception = Exception {
        document: key,
        rule,
        reason: "planted by this test".into(),
        ticket: "none".into(),
        release: None,
    };
    assert_eq!(run(&planted, &[exception]), []);
}
