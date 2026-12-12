use notar_xml::{Document, NodeId, NodeKind};

use crate::{
    ActivePattern, Assertion, DiagnosticReference, Entry, NsPrefix, PropertyReference, ReadError,
    Rule, SVRL, SchematronOutput,
};

/// Reads the SVRL a tree holds.
///
/// SVRL elements are recognised by namespace name, whatever their prefix. Comments, namespace
/// declarations, whitespace between elements and `svrl:metadata` are not part of the model;
/// anything else outside it is an error.
pub fn read(doc: &Document) -> Result<SchematronOutput, ReadError> {
    let top = elements(doc, doc.root())?;
    let root = top.first().copied();
    let Some(root) = root.filter(|&root| svrl_name(doc, root) == Some("schematron-output")) else {
        return Err(ReadError::Root {
            element: root.map(|root| name(doc, root)).unwrap_or_default(),
        });
    };
    if let Some(&second) = top.get(1) {
        return Err(unexpected(doc, second));
    }

    let [title, schema_version, phase] =
        attributes(doc, root, ["title", "schemaVersion", "phase"])?;
    let mut output = SchematronOutput {
        title,
        schema_version,
        phase,
        ns_prefixes: Vec::new(),
        entries: Vec::new(),
    };
    for element in elements(doc, root)? {
        let entry = match svrl_name(doc, element) {
            Some("metadata") => continue,
            Some("ns-prefix-in-attribute-values") if output.entries.is_empty() => {
                let [prefix, uri] = attributes(doc, element, ["prefix", "uri"])?;
                empty(doc, element)?;
                output.ns_prefixes.push(NsPrefix {
                    prefix: required(doc, element, "prefix", prefix)?,
                    uri: required(doc, element, "uri", uri)?,
                });
                continue;
            }
            Some("active-pattern") => {
                let [id, name, document, documents, role] = attributes(
                    doc,
                    element,
                    ["id", "name", "document", "documents", "role"],
                )?;
                empty(doc, element)?;
                Entry::ActivePattern(ActivePattern {
                    id,
                    name,
                    document,
                    documents,
                    role,
                })
            }
            Some("fired-rule") => Entry::FiredRule(rule(doc, element)?),
            Some("suppressed-rule") => Entry::SuppressedRule(rule(doc, element)?),
            Some("failed-assert") => Entry::FailedAssert(assertion(doc, element)?),
            Some("successful-report") => Entry::SuccessfulReport(assertion(doc, element)?),
            _ => return Err(unexpected(doc, element)),
        };
        output.entries.push(entry);
    }
    Ok(output)
}

fn rule(doc: &Document, element: NodeId) -> Result<Rule, ReadError> {
    let [context, flag, role] = attributes(doc, element, ["context", "flag", "role"])?;
    empty(doc, element)?;
    Ok(Rule {
        context: required(doc, element, "context", context)?,
        flag,
        role,
    })
}

fn assertion(doc: &Document, element: NodeId) -> Result<Assertion, ReadError> {
    let [id, flag, location, test, role] =
        attributes(doc, element, ["id", "flag", "location", "test", "role"])?;
    let mut diagnostic_references = Vec::new();
    let mut property_references = Vec::new();
    let mut text = None;
    for child in elements(doc, element)? {
        match svrl_name(doc, child) {
            Some("diagnostic-reference") if property_references.is_empty() && text.is_none() => {
                let [diagnostic] = attributes(doc, child, ["diagnostic"])?;
                let reference = reference_text(doc, child)?;
                diagnostic_references.push(DiagnosticReference {
                    diagnostic: required(doc, child, "diagnostic", diagnostic)?,
                    text: reference,
                });
            }
            Some("property-reference") if text.is_none() => {
                let [property, role, scheme] =
                    attributes(doc, child, ["property", "role", "scheme"])?;
                let reference = reference_text(doc, child)?;
                property_references.push(PropertyReference {
                    property: required(doc, child, "property", property)?,
                    role,
                    scheme,
                    text: reference,
                });
            }
            Some("text") if text.is_none() => text = Some(text_content(doc, child)?),
            _ => return Err(unexpected(doc, child)),
        }
    }
    Ok(Assertion {
        id,
        flag,
        location: required(doc, element, "location", location)?,
        test: required(doc, element, "test", test)?,
        role,
        diagnostic_references,
        property_references,
        text: required(doc, element, "svrl:text", text)?,
    })
}

/// The content of the one `svrl:text` a reference holds.
fn reference_text(doc: &Document, reference: NodeId) -> Result<String, ReadError> {
    let mut text = None;
    for child in elements(doc, reference)? {
        if svrl_name(doc, child) != Some("text") || text.is_some() {
            return Err(unexpected(doc, child));
        }
        text = Some(text_content(doc, child)?);
    }
    required(doc, reference, "svrl:text", text)
}

/// The content of an `svrl:text`, which holds text and comments only.
fn text_content(doc: &Document, text: NodeId) -> Result<String, ReadError> {
    let [] = attributes(doc, text, [])?;
    for node in doc.children(text) {
        match doc.kind(node) {
            NodeKind::Element => return Err(unexpected(doc, node)),
            NodeKind::ProcessingInstruction => {
                return Err(ReadError::UnexpectedText {
                    element: name(doc, text),
                });
            }
            _ => {}
        }
    }
    Ok(doc.string_value(text).into_owned())
}

/// The element children of `parent`, which may hold comments and XML whitespace besides.
fn elements(doc: &Document, parent: NodeId) -> Result<Vec<NodeId>, ReadError> {
    let mut elements = Vec::new();
    for child in doc.children(parent) {
        match doc.kind(child) {
            NodeKind::Element => elements.push(child),
            NodeKind::Comment => {}
            NodeKind::Text
                if doc
                    .string_value(child)
                    .bytes()
                    .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')) => {}
            _ => {
                return Err(ReadError::UnexpectedText {
                    element: name(doc, parent),
                });
            }
        }
    }
    Ok(elements)
}

/// Refuses an element child of, and text in, an element the model gives no content.
fn empty(doc: &Document, element: NodeId) -> Result<(), ReadError> {
    match elements(doc, element)?.first() {
        Some(&child) => Err(unexpected(doc, child)),
        None => Ok(()),
    }
}

/// The values of the element's attributes in the order of `names`; any other attribute, a
/// namespaced one included, is refused.
fn attributes<const N: usize>(
    doc: &Document,
    element: NodeId,
    names: [&str; N],
) -> Result<[Option<String>; N], ReadError> {
    let mut values = [const { None }; N];
    for attribute in doc.attributes(element) {
        let slot = names
            .iter()
            .position(|&n| doc.name(attribute) == Some(n))
            .filter(|_| doc.namespace_uri(attribute).is_none());
        let Some(slot) = slot else {
            return Err(ReadError::UnexpectedAttribute {
                element: name(doc, element),
                attribute: name(doc, attribute),
            });
        };
        values[slot] = Some(doc.string_value(attribute).into_owned());
    }
    Ok(values)
}

fn required(
    doc: &Document,
    element: NodeId,
    what: &'static str,
    value: Option<String>,
) -> Result<String, ReadError> {
    value.ok_or_else(|| ReadError::Missing {
        element: name(doc, element),
        name: what,
    })
}

/// The local name of an element in the SVRL namespace.
fn svrl_name(doc: &Document, element: NodeId) -> Option<&str> {
    doc.local_name(element)
        .filter(|_| doc.namespace_uri(element) == Some(SVRL))
}

/// The name as written, empty for the document node.
fn name(doc: &Document, node: NodeId) -> String {
    doc.name(node).unwrap_or_default().to_owned()
}

fn unexpected(doc: &Document, element: NodeId) -> ReadError {
    ReadError::UnexpectedElement {
        element: name(doc, element),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(input: &str) -> Result<SchematronOutput, ReadError> {
        let doc = notar_xml::parse(input.as_bytes(), &notar_xml::Options::default())
            .expect("well-formed input");
        read(&doc)
    }

    /// `content` inside a `svrl:schematron-output`.
    fn output(content: &str) -> Result<SchematronOutput, ReadError> {
        parsed(&format!(
            "<svrl:schematron-output xmlns:svrl='{SVRL}'>{content}</svrl:schematron-output>"
        ))
    }

    fn some(value: &str) -> Option<String> {
        Some(value.into())
    }

    /// A document with every element and attribute, `p` the prefix and its colon.
    fn full(p: &str, declaration: &str) -> String {
        format!(
            "<{p}schematron-output {declaration}='{SVRL}' title='T' schemaVersion='1' phase='ph'>\
             <{p}ns-prefix-in-attribute-values prefix='a' uri='urn:a'/>\
             <{p}ns-prefix-in-attribute-values prefix='b' uri='urn:b'/>\
             <{p}active-pattern id='p1' name='n' document='d' documents='ds' role='ap'/>\
             <{p}fired-rule context='/a' flag='fatal' role='fr'/>\
             <{p}failed-assert id='R-1' flag='warning' location='/a[1]' test='b &lt; 2' role='fa'>\
             <{p}diagnostic-reference diagnostic='d2'><{p}text>two</{p}text></{p}diagnostic-reference>\
             <{p}diagnostic-reference diagnostic='d1'><{p}text>one</{p}text></{p}diagnostic-reference>\
             <{p}property-reference property='q1' role='pr' scheme='sc'>\
             <{p}text>v1</{p}text></{p}property-reference>\
             <{p}property-reference property='q2'><{p}text>v2</{p}text></{p}property-reference>\
             <{p}text>bad</{p}text></{p}failed-assert>\
             <{p}suppressed-rule context='/b' flag='f' role='sr'/>\
             <{p}successful-report id='R-2' flag='info' location='/a' test='c' role='sc'>\
             <{p}text>seen</{p}text></{p}successful-report>\
             </{p}schematron-output>"
        )
    }

    #[test]
    fn reader_keeps_every_element_and_attribute_in_document_order() {
        let prefix = |prefix: &str, uri: &str| NsPrefix {
            prefix: prefix.into(),
            uri: uri.into(),
        };
        let expected = SchematronOutput {
            title: some("T"),
            schema_version: some("1"),
            phase: some("ph"),
            ns_prefixes: vec![prefix("a", "urn:a"), prefix("b", "urn:b")],
            entries: vec![
                Entry::ActivePattern(ActivePattern {
                    id: some("p1"),
                    name: some("n"),
                    document: some("d"),
                    documents: some("ds"),
                    role: some("ap"),
                }),
                Entry::FiredRule(Rule {
                    context: "/a".into(),
                    flag: some("fatal"),
                    role: some("fr"),
                }),
                Entry::FailedAssert(Assertion {
                    id: some("R-1"),
                    flag: some("warning"),
                    location: "/a[1]".into(),
                    test: "b < 2".into(),
                    role: some("fa"),
                    diagnostic_references: vec![
                        DiagnosticReference {
                            diagnostic: "d2".into(),
                            text: "two".into(),
                        },
                        DiagnosticReference {
                            diagnostic: "d1".into(),
                            text: "one".into(),
                        },
                    ],
                    property_references: vec![
                        PropertyReference {
                            property: "q1".into(),
                            role: some("pr"),
                            scheme: some("sc"),
                            text: "v1".into(),
                        },
                        PropertyReference {
                            property: "q2".into(),
                            role: None,
                            scheme: None,
                            text: "v2".into(),
                        },
                    ],
                    text: "bad".into(),
                }),
                Entry::SuppressedRule(Rule {
                    context: "/b".into(),
                    flag: some("f"),
                    role: some("sr"),
                }),
                Entry::SuccessfulReport(Assertion {
                    id: some("R-2"),
                    flag: some("info"),
                    location: "/a".into(),
                    test: "c".into(),
                    role: some("sc"),
                    text: "seen".into(),
                    ..Assertion::default()
                }),
            ],
        };
        assert_eq!(parsed(&full("svrl:", "xmlns:svrl")), Ok(expected));
    }

    #[test]
    fn reader_tells_absent_from_empty_and_keeps_the_whitespace_of_text() {
        let found = parsed(&format!(
            "<!--before--><svrl:schematron-output xmlns:svrl='{SVRL}' schemaVersion='' phase=''>\n \
             <!--c-->\t<svrl:successful-report location='' test='' role=''>\r\n \
             <!--c--><svrl:text>  one\r\n<!--c-->two&#13; </svrl:text>\n\
             </svrl:successful-report>\n\
             <svrl:fired-rule context='' role=''> <!--c--> </svrl:fired-rule>\n\
             <svrl:active-pattern documents='' role=''/>\n\
             <svrl:failed-assert location='l' test='t'>\
             <svrl:diagnostic-reference diagnostic=''><svrl:text/></svrl:diagnostic-reference>\
             <svrl:property-reference property='' role='' scheme=''>\
             <svrl:text> <!--c-->\r\n</svrl:text></svrl:property-reference>\
             <svrl:text/></svrl:failed-assert>\n\
             </svrl:schematron-output>"
        ));
        let assertion = |location: &str, test: &str, text: &str| Assertion {
            location: location.into(),
            test: test.into(),
            text: text.into(),
            ..Assertion::default()
        };
        let expected = SchematronOutput {
            schema_version: some(""),
            phase: some(""),
            entries: vec![
                Entry::SuccessfulReport(Assertion {
                    role: some(""),
                    ..assertion("", "", "  one\ntwo\r ")
                }),
                Entry::FiredRule(Rule {
                    role: some(""),
                    ..Rule::default()
                }),
                Entry::ActivePattern(ActivePattern {
                    documents: some(""),
                    role: some(""),
                    ..ActivePattern::default()
                }),
                Entry::FailedAssert(Assertion {
                    diagnostic_references: vec![DiagnosticReference {
                        diagnostic: String::new(),
                        text: String::new(),
                    }],
                    property_references: vec![PropertyReference {
                        property: String::new(),
                        role: some(""),
                        scheme: some(""),
                        text: " \n".into(),
                    }],
                    ..assertion("l", "t", "")
                }),
            ],
            ..SchematronOutput::default()
        };
        assert_eq!(found, Ok(expected));
    }

    #[test]
    fn reader_ignores_prefix() {
        let expected = parsed(&full("svrl:", "xmlns:svrl"));
        assert!(expected.is_ok());
        assert_eq!(parsed(&full("s:", "xmlns:s")), expected);
        assert_eq!(parsed(&full("", "xmlns")), expected);
    }

    #[test]
    fn reader_refuses_a_root_that_is_not_the_svrl_output() {
        for (input, element) in [
            ("<schematron-output/>".to_owned(), "schematron-output"),
            (
                "<s:schematron-output xmlns:s='urn:other'/>".to_owned(),
                "s:schematron-output",
            ),
            (format!("<s:text xmlns:s='{SVRL}'/>"), "s:text"),
        ] {
            let element = element.to_owned();
            assert_eq!(parsed(&input), Err(ReadError::Root { element }), "{input}");
        }
    }

    #[test]
    fn reader_refuses_what_the_model_does_not_hold() {
        let element = |element: &str| ReadError::UnexpectedElement {
            element: element.into(),
        };
        let attribute = |element: &str, attribute: &str| ReadError::UnexpectedAttribute {
            element: element.into(),
            attribute: attribute.into(),
        };
        let text = |element: &str| ReadError::UnexpectedText {
            element: element.into(),
        };
        let missing = |element: &str, name: &'static str| ReadError::Missing {
            element: element.into(),
            name,
        };
        let assert = |content: &str| {
            format!("<svrl:failed-assert location='l' test='t'>{content}</svrl:failed-assert>")
        };
        const DIAGNOSTIC: &str =
            "<svrl:diagnostic-reference diagnostic='d'><svrl:text/></svrl:diagnostic-reference>";
        const PROPERTY: &str =
            "<svrl:property-reference property='p'><svrl:text/></svrl:property-reference>";
        let cases = [
            (DIAGNOSTIC.to_owned(), element("svrl:diagnostic-reference")),
            (PROPERTY.to_owned(), element("svrl:property-reference")),
            ("<svrl:text/>".to_owned(), element("svrl:text")),
            (
                "<x:fired-rule xmlns:x='urn:x' context='a'/>".to_owned(),
                element("x:fired-rule"),
            ),
            (
                assert(&format!("<svrl:text/>{DIAGNOSTIC}")),
                element("svrl:diagnostic-reference"),
            ),
            (
                assert(&format!("<svrl:text/>{PROPERTY}")),
                element("svrl:property-reference"),
            ),
            (
                assert(&format!("{PROPERTY}{DIAGNOSTIC}<svrl:text/>")),
                element("svrl:diagnostic-reference"),
            ),
            (assert("<svrl:text/><svrl:text/>"), element("svrl:text")),
            (
                assert(&format!("{DIAGNOSTIC}<svrl:text/>{DIAGNOSTIC}")),
                element("svrl:diagnostic-reference"),
            ),
            (
                assert("<svrl:diagnostic-reference diagnostic='d'><svrl:text/><svrl:text/></svrl:diagnostic-reference><svrl:text/>"),
                element("svrl:text"),
            ),
            (
                assert("<svrl:property-reference property='p'><svrl:x/></svrl:property-reference><svrl:text/>"),
                element("svrl:x"),
            ),
            (
                assert("<svrl:diagnostic-reference><svrl:text/></svrl:diagnostic-reference><svrl:text/>"),
                missing("svrl:diagnostic-reference", "diagnostic"),
            ),
            (
                assert("<svrl:property-reference><svrl:text/></svrl:property-reference><svrl:text/>"),
                missing("svrl:property-reference", "property"),
            ),
            (
                assert("<svrl:diagnostic-reference diagnostic='d'/><svrl:text/>"),
                missing("svrl:diagnostic-reference", "svrl:text"),
            ),
            (
                assert("<svrl:property-reference property='p'/><svrl:text/>"),
                missing("svrl:property-reference", "svrl:text"),
            ),
            (
                assert("<svrl:property-reference property='p' subject='s'><svrl:text/></svrl:property-reference><svrl:text/>"),
                attribute("svrl:property-reference", "subject"),
            ),
            (
                "<svrl:failed-assert location='l' test='t' subject='s'><svrl:text/></svrl:failed-assert>".to_owned(),
                attribute("svrl:failed-assert", "subject"),
            ),
            (assert("<svrl:text>a<b/></svrl:text>"), element("b")),
            (
                "<svrl:fired-rule context='a'><svrl:text/></svrl:fired-rule>".to_owned(),
                element("svrl:text"),
            ),
            (
                "<svrl:active-pattern/>\
                 <svrl:ns-prefix-in-attribute-values prefix='a' uri='b'/>"
                    .to_owned(),
                element("svrl:ns-prefix-in-attribute-values"),
            ),
            (
                "<svrl:fired-rule context='a' subject='r'/>".to_owned(),
                attribute("svrl:fired-rule", "subject"),
            ),
            (
                "<svrl:fired-rule context='a' svrl:flag='f'/>".to_owned(),
                attribute("svrl:fired-rule", "svrl:flag"),
            ),
            (
                assert("<svrl:text xml:lang='de'/>"),
                attribute("svrl:text", "xml:lang"),
            ),
            ("x".to_owned(), text("svrl:schematron-output")),
            ("\u{a0}".to_owned(), text("svrl:schematron-output")),
            (assert("x<svrl:text/>"), text("svrl:failed-assert")),
            (
                "<svrl:active-pattern>x</svrl:active-pattern>".to_owned(),
                text("svrl:active-pattern"),
            ),
            ("<?p?>".to_owned(), text("svrl:schematron-output")),
            (assert("<svrl:text><?p?></svrl:text>"), text("svrl:text")),
            (assert(""), missing("svrl:failed-assert", "svrl:text")),
            (
                "<svrl:failed-assert test='t'><svrl:text/></svrl:failed-assert>".to_owned(),
                missing("svrl:failed-assert", "location"),
            ),
            (
                "<svrl:successful-report location='l'><svrl:text/></svrl:successful-report>"
                    .to_owned(),
                missing("svrl:successful-report", "test"),
            ),
            (
                "<svrl:suppressed-rule/>".to_owned(),
                missing("svrl:suppressed-rule", "context"),
            ),
            (
                "<svrl:ns-prefix-in-attribute-values uri='b'/>".to_owned(),
                missing("svrl:ns-prefix-in-attribute-values", "prefix"),
            ),
            (
                "<svrl:ns-prefix-in-attribute-values prefix='a'/>".to_owned(),
                missing("svrl:ns-prefix-in-attribute-values", "uri"),
            ),
        ];
        for (content, error) in cases {
            assert_eq!(output(&content), Err(error), "{content}");
        }
        assert_eq!(
            parsed(&format!("<s:schematron-output xmlns:s='{SVRL}' id='p'/>")),
            Err(attribute("s:schematron-output", "id"))
        );
    }

    #[test]
    fn reader_refuses_with_a_message_naming_element_and_attribute() {
        let error = output("<svrl:fired-rule context='a' subject='r'/>").unwrap_err();
        let message = error.to_string();
        assert_eq!(
            message,
            "unexpected attribute `subject` on `svrl:fired-rule`"
        );
        let _: &dyn std::error::Error = &error;
    }

    #[test]
    fn reader_skips_metadata() {
        let rule = "<svrl:fired-rule context='a'/>";
        let metadata = "<svrl:metadata xmlns:dct='http://purl.org/dc/terms/' \
             xmlns:skos='http://www.w3.org/2004/02/skos/core#'>\
             <dct:creator><dct:Agent><skos:prefLabel>P</skos:prefLabel></dct:Agent></dct:creator>\
             <dct:created>2026-01-01T00:00:00Z</dct:created></svrl:metadata>";
        let found = output(&format!("{metadata}{rule}"));
        assert!(found.is_ok(), "{found:?}");
        assert_eq!(found, output(rule));
    }
}
