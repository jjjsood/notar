//! Parses every XPath text of the pinned artefacts, and the QT3 tests, below `$NOTAR_CORPUS`.

mod common;

use common::{
    QT3, admits_xpath_31, attribute, children, corpus_root, element_child, entry, glob,
    manifest_entries, pinned_members, read_xml, selection, text_of,
};
use notar_xml::{Document, NodeId, NodeKind, Options};
use notar_xpath::{StaticError, StaticErrorKind, parse, parse_sequence_type};

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
const SCHEMATRON: &str = "http://purl.oclc.org/dsdl/schematron";
const XSD: &str = "http://www.w3.org/2001/XMLSchema";
const SCENARIOS: &str = "http://www.xoev.de/de/validator/framework/1/scenarios";

/// Attributes of XSLT elements holding an expression.
const XSL_EXPR: &[&str] = &[
    "select",
    "test",
    "use",
    "group-by",
    "group-adjacent",
    "use-when",
    "xpath",
    "context-item",
    "namespace-context",
    "with-params",
];
const XSL_EXPR_BY_ELEM: &[(&str, &str)] = &[
    ("number", "value"),
    ("accumulator", "initial-value"),
    ("map-entry", "key"),
];
const XSL_PATTERN: &[&str] = &[
    "match",
    "count",
    "from",
    "group-starting-with",
    "group-ending-with",
];
/// Attributes of XSLT elements holding an attribute value template.
const XSL_AVT: &[(&str, &[&str])] = &[
    ("element", &["name", "namespace"]),
    ("attribute", &["name", "namespace", "separator"]),
    ("namespace", &["name"]),
    ("processing-instruction", &["name"]),
    (
        "number",
        &[
            "format",
            "lang",
            "letter-value",
            "ordinal",
            "grouping-separator",
            "grouping-size",
        ],
    ),
    (
        "sort",
        &[
            "lang",
            "order",
            "collation",
            "stable",
            "case-order",
            "data-type",
        ],
    ),
    ("message", &["terminate"]),
    ("analyze-string", &["regex", "flags"]),
    ("value-of", &["separator"]),
    (
        "result-document",
        &["format", "href", "method", "indent", "encoding"],
    ),
    ("for-each-group", &["collation"]),
    ("key", &["collation"]),
];
/// Schematron attributes holding an expression or a rule context.
const SCH_EXPR: &[(&str, &str)] = &[
    ("let", "value"),
    ("value-of", "select"),
    ("assert", "test"),
    ("report", "test"),
    ("assert", "subject"),
    ("report", "subject"),
    ("rule", "subject"),
    ("name", "path"),
    ("key", "path"),
    ("pattern", "documents"),
    ("rule", "context"),
    ("key", "match"),
];
const XSD_EXPR: &[(&str, &str)] = &[
    ("selector", "xpath"),
    ("field", "xpath"),
    ("assert", "test"),
    ("assertion", "test"),
    ("alternative", "test"),
];

#[derive(Clone, Copy)]
enum Kind {
    /// An expression or a pattern, which is written as one.
    Expression,
    SequenceType,
    /// An attribute value template.
    Template,
}

/// The expressions between single braces of an attribute value template.
fn template_expressions(template: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut chars = template.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if (c == '{' || c == '}') && chars.next_if(|&(_, next)| next == c).is_some() {
            continue;
        }
        assert!(c != '}', "unpaired `}}` in {template:?}");
        if c != '{' {
            continue;
        }
        let (mut open, mut quote) = (1_u32, None);
        let end = chars.by_ref().find_map(|(end, c)| {
            match (quote, c) {
                (Some(q), _) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, '{') => open += 1,
                (None, '}') => open -= 1,
                (None, _) => {}
            }
            (open == 0).then_some(end)
        });
        let end = end.unwrap_or_else(|| panic!("unclosed `{{` in {template:?}"));
        let expression = &template[at + 1..end];
        if !expression.trim().is_empty() {
            found.push(expression);
        }
    }
    found
}

#[test]
fn templates_split_at_single_braces() {
    assert_eq!(template_expressions("a{{b}}{ c }{'}'}{}"), [" c ", "'}'"]);
}

/// The XPath texts one element carries, as (label, kind, text). `in_stylesheet` marks an element
/// below an XSLT element.
fn element_texts(
    document: &Document,
    element: NodeId,
    in_stylesheet: bool,
) -> Vec<(String, Kind, String)> {
    let namespace = document.namespace_uri(element);
    let local = document.local_name(element).expect("an element name");
    let mut texts = Vec::new();
    for attribute in document.attributes(element) {
        let of = document.namespace_uri(attribute);
        let name = document.local_name(attribute).expect("an attribute name");
        let pair = (local, name);
        let kind = match namespace {
            Some(XSL) if of.is_none() => {
                if XSL_EXPR.contains(&name)
                    || XSL_EXPR_BY_ELEM.contains(&pair)
                    || XSL_PATTERN.contains(&name)
                {
                    Some(Kind::Expression)
                } else if name == "as" {
                    Some(Kind::SequenceType)
                } else {
                    XSL_AVT
                        .iter()
                        .any(|(e, names)| *e == local && names.contains(&name))
                        .then_some(Kind::Template)
                }
            }
            Some(SCHEMATRON) => SCH_EXPR.contains(&pair).then_some(Kind::Expression),
            Some(XSD) => XSD_EXPR.contains(&pair).then_some(Kind::Expression),
            Some(XSL | SCENARIOS) => None,
            _ if !in_stylesheet => None,
            _ if of == Some(XSL) => XSL_EXPR.contains(&name).then_some(Kind::Expression),
            _ => Some(Kind::Template),
        };
        if let Some(kind) = kind {
            let value = document.value(attribute).expect("an attribute value");
            let label = format!("{local}/@{name}");
            texts.push((label, kind, value.to_owned()));
        }
    }
    if namespace == Some(SCENARIOS) && matches!(local, "match" | "acceptMatch") {
        let value = document.string_value(element).into_owned();
        texts.push((local.to_owned(), Kind::Expression, value));
    }
    texts
}

/// Parses every XPath text of one XML member; returns how many it held.
fn parse_member(name: &str, bytes: &[u8], failures: &mut Vec<String>) -> usize {
    let document = notar_xml::parse_resource(bytes, &Options::default())
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut count = 0;
    let mut pending = vec![(document.root(), false)];
    while let Some((node, in_stylesheet)) = pending.pop() {
        let mut inside = in_stylesheet;
        if document.kind(node) == NodeKind::Element {
            for (label, kind, text) in element_texts(&document, node, in_stylesheet) {
                let mut check = |result: Result<(), StaticError>, text: &str| {
                    count += 1;
                    if let Err(error) = result {
                        failures.push(format!("{name}: {label}: {text:?}: {error}"));
                    }
                };
                match kind {
                    Kind::Expression => check(parse(&text).map(drop), &text),
                    Kind::SequenceType => check(parse_sequence_type(&text).map(drop), &text),
                    Kind::Template => {
                        for part in template_expressions(&text) {
                            check(parse(part).map(drop), part);
                        }
                    }
                }
            }
            inside |= document.namespace_uri(node) == Some(XSL);
        }
        pending.extend(document.children(node).map(|child| (child, inside)));
    }
    count
}

#[test]
fn a_broken_expression_in_a_stylesheet_is_reported() {
    let stylesheet = br#"<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <t a="x{1 +}"><xsl:value-of select="("/><xsl:variable name="v" as="item("/></t>
    </xsl:stylesheet>"#;
    let mut failures = Vec::new();
    assert_eq!(parse_member("s", stylesheet, &mut failures), 3);
    assert_eq!(failures.len(), 3, "{failures:?}");
}

#[test]
fn globs_match_by_segment() {
    assert!(glob(b"a/**/*.x", b"a/b.x"));
    assert!(glob(b"a/**/*.x", b"a/c/d/b.x"));
    assert!(glob(b"a/*/?.x", b"a/c/b.x"));
    assert!(!glob(b"a/*.x", b"a/c/b.x"));
    assert!(!glob(b"*.x", b"b.xsl"));
}

#[test]
fn artefact_expressions_parse() {
    let Some(corpus) = corpus_root() else { return };
    let entries = manifest_entries();
    let mut failures = Vec::new();
    for (id, globs) in &selection() {
        // A schema set holds no expression.
        if globs.iter().all(|g| g.ends_with(".xsd")) {
            continue;
        }
        let members = pinned_members(&corpus, entry(&entries, id));
        for pattern in globs {
            assert!(
                members
                    .keys()
                    .any(|m| glob(pattern.as_bytes(), m.as_bytes())),
                "{id}: {pattern} matches nothing"
            );
        }
        let mut total = 0;
        for (member, bytes) in &members {
            if globs.iter().any(|g| glob(g.as_bytes(), member.as_bytes())) {
                let name = format!("{id}/{member}");
                let count = parse_member(&name, bytes, &mut failures);
                println!("{name}: {count} expressions");
                total += count;
            }
        }
        println!("{id}: {total} expressions in total");
        assert!(total > 0, "{id}: no expression found");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

fn is_syntax_error(document: &Document, node: NodeId) -> bool {
    document.local_name(node) == Some("error")
        && attribute(document, node, "code") == Some("XPST0003")
}

/// Whether `XPST0003` is one of the alternatives of an `any-of` at or below `node`.
fn among_alternatives(document: &Document, node: NodeId) -> bool {
    let alternatives = document.local_name(node) == Some("any-of");
    document.children(node).any(|child| {
        (alternatives && is_syntax_error(document, child)) || among_alternatives(document, child)
    })
}

#[test]
fn qt3_parse_outcomes() {
    let Some(corpus) = corpus_root() else { return };
    let members = pinned_members(&corpus, entry(&manifest_entries(), "w3c-qt3"));
    let catalog = read_xml(&members, "catalog.xml");
    let root = element_child(&catalog, catalog.root());
    let (mut sets, mut applicable, mut expected, mut optional) = (0, 0, 0, 0);
    let mut too_deep = 0;
    let mut failures = Vec::new();
    for set in children(&catalog, root, QT3, "test-set") {
        sets += 1;
        let file = attribute(&catalog, set, "file").expect("a test set file");
        let document = read_xml(&members, file);
        let root = element_child(&document, document.root());
        if !admits_xpath_31(&document, root) {
            continue;
        }
        for case in children(&document, root, QT3, "test-case") {
            if !admits_xpath_31(&document, case) {
                continue;
            }
            applicable += 1;
            let name = attribute(&document, case, "name").expect("a test case name");
            let test = children(&document, case, QT3, "test")
                .next()
                .expect("a test expression");
            let text = text_of(&members, file, &document, test);
            let result = children(&document, case, QT3, "result")
                .next()
                .expect("an expected result");
            let result = element_child(&document, result);
            let parsed = parse(&text);
            let refusal = parsed.as_ref().err().map(StaticError::kind);
            let syntax = matches!(refusal, Some(StaticErrorKind::Syntax(_)));
            too_deep += usize::from(refusal == Some(&StaticErrorKind::DepthLimit));
            let wrong = if is_syntax_error(&document, result) {
                expected += 1;
                !syntax
            } else if among_alternatives(&document, result) {
                expected += 1;
                optional += 1;
                !syntax && parsed.is_err()
            } else {
                syntax
            };
            if wrong {
                let outcome = parsed.map_or_else(|e| e.to_string(), |_| "parsed".to_owned());
                failures.push(format!("{file} {name}: {text:?}: {outcome}"));
            }
        }
    }
    println!(
        "{sets} test sets, {applicable} applicable test cases, {expected} expecting XPST0003, \
         {optional} of them among alternatives, {too_deep} over the depth limit"
    );
    assert!(
        failures.is_empty(),
        "{} wrong outcomes:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(
        (sets, applicable, expected, optional),
        (428, 22_480, 268, 16)
    );
}
