use notar_xml::{Document, Error, TreeBuilder};

use crate::{Assertion, Entry, Rule, SVRL, SchematronOutput};

/// Writes the model as a tree whose elements all have the prefix `svrl`, declared on the
/// document element.
///
/// A tree of more than `max_nodes` nodes yields [`Error::Limit`].
pub fn write(output: &SchematronOutput, max_nodes: u32) -> Result<Document, Error> {
    let mut tree = TreeBuilder::new(max_nodes);
    start(
        &mut tree,
        "svrl:schematron-output",
        &[("svrl", SVRL)],
        &[
            ("title", output.title.as_deref()),
            ("schemaVersion", output.schema_version.as_deref()),
            ("phase", output.phase.as_deref()),
        ],
    )?;
    for ns in &output.ns_prefixes {
        start(
            &mut tree,
            "svrl:ns-prefix-in-attribute-values",
            &[],
            &[("prefix", Some(&ns.prefix)), ("uri", Some(&ns.uri))],
        )?;
        tree.end_element();
    }
    for entry in &output.entries {
        match entry {
            Entry::ActivePattern(pattern) => start(
                &mut tree,
                "svrl:active-pattern",
                &[],
                &[
                    ("id", pattern.id.as_deref()),
                    ("name", pattern.name.as_deref()),
                    ("document", pattern.document.as_deref()),
                    ("documents", pattern.documents.as_deref()),
                    ("role", pattern.role.as_deref()),
                ],
            )?,
            Entry::FiredRule(fired) => rule(&mut tree, "svrl:fired-rule", fired)?,
            Entry::SuppressedRule(suppressed) => {
                rule(&mut tree, "svrl:suppressed-rule", suppressed)?;
            }
            Entry::FailedAssert(failed) => assertion(&mut tree, "svrl:failed-assert", failed)?,
            Entry::SuccessfulReport(report) => {
                assertion(&mut tree, "svrl:successful-report", report)?;
            }
        }
        tree.end_element();
    }
    tree.end_element();
    Ok(tree.finish())
}

/// Opens a rule element.
fn rule(tree: &mut TreeBuilder, name: &str, rule: &Rule) -> Result<(), Error> {
    let attributes = [
        ("context", Some(rule.context.as_str())),
        ("flag", rule.flag.as_deref()),
        ("role", rule.role.as_deref()),
    ];
    start(tree, name, &[], &attributes)
}

/// Opens an assertion element and writes its references and `svrl:text`.
fn assertion(tree: &mut TreeBuilder, name: &str, assertion: &Assertion) -> Result<(), Error> {
    let attributes = [
        ("id", assertion.id.as_deref()),
        ("flag", assertion.flag.as_deref()),
        ("location", Some(assertion.location.as_str())),
        ("test", Some(assertion.test.as_str())),
        ("role", assertion.role.as_deref()),
    ];
    start(tree, name, &[], &attributes)?;
    for reference in &assertion.diagnostic_references {
        let attributes = [("diagnostic", Some(reference.diagnostic.as_str()))];
        start(tree, "svrl:diagnostic-reference", &[], &attributes)?;
        text(tree, &reference.text)?;
        tree.end_element();
    }
    for reference in &assertion.property_references {
        let attributes = [
            ("property", Some(reference.property.as_str())),
            ("role", reference.role.as_deref()),
            ("scheme", reference.scheme.as_deref()),
        ];
        start(tree, "svrl:property-reference", &[], &attributes)?;
        text(tree, &reference.text)?;
        tree.end_element();
    }
    text(tree, &assertion.text)
}

/// Writes an `svrl:text` holding `content`.
fn text(tree: &mut TreeBuilder, content: &str) -> Result<(), Error> {
    start(tree, "svrl:text", &[], &[])?;
    tree.text(content)?;
    tree.end_element();
    Ok(())
}

/// Opens an SVRL element with those of `attributes` that have a value.
fn start(
    tree: &mut TreeBuilder,
    name: &str,
    declarations: &[(&str, &str)],
    attributes: &[(&str, Option<&str>)],
) -> Result<(), Error> {
    tree.start_element(name, Some(SVRL), declarations)?;
    for &(name, value) in attributes {
        if let Some(value) = value {
            tree.attribute(name, None, value)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ActivePattern, DiagnosticReference, NsPrefix, PropertyReference, read};
    use notar_xml::{Limit, Options, parse};

    fn assertion(id: Option<&str>, flag: Option<&str>, text: &str) -> Assertion {
        Assertion {
            id: id.map(Into::into),
            flag: flag.map(Into::into),
            location: "/a".into(),
            test: "b".into(),
            text: text.into(),
            ..Assertion::default()
        }
    }

    /// Every `Option` as `value`, and entries in an order other than pattern, rule, assertion.
    fn model(value: Option<&str>) -> SchematronOutput {
        let owned = || value.map(String::from);
        let rule = Rule {
            context: String::new(),
            flag: owned(),
            role: owned(),
        };
        let referencing = Assertion {
            role: owned(),
            diagnostic_references: vec![
                DiagnosticReference {
                    diagnostic: "d2".into(),
                    text: "<&]]>".into(),
                },
                DiagnosticReference {
                    diagnostic: String::new(),
                    text: String::new(),
                },
            ],
            property_references: vec![PropertyReference {
                property: "q".into(),
                role: owned(),
                scheme: owned(),
                text: " \r\n\"'".into(),
            }],
            ..assertion(value, value, "t")
        };
        SchematronOutput {
            title: owned(),
            schema_version: owned(),
            phase: owned(),
            ns_prefixes: vec![NsPrefix {
                prefix: "p".into(),
                uri: "urn:p".into(),
            }],
            entries: vec![
                Entry::FailedAssert(assertion(value, value, "")),
                Entry::SuppressedRule(rule.clone()),
                Entry::SuccessfulReport(assertion(value, value, " <&\r\n]]> ")),
                Entry::ActivePattern(ActivePattern {
                    id: owned(),
                    name: owned(),
                    document: owned(),
                    documents: owned(),
                    role: owned(),
                }),
                Entry::FiredRule(rule),
                Entry::FailedAssert(referencing.clone()),
                Entry::SuccessfulReport(referencing),
            ],
        }
    }

    #[test]
    fn writer_output_reads_back_equal() {
        for output in [
            model(None),
            model(Some("")),
            model(Some("\t\"'<")),
            SchematronOutput::default(),
        ] {
            let doc = write(&output, 1_000).unwrap();
            assert_eq!(read(&doc), Ok(output));
        }
    }

    #[test]
    fn writer_declares_svrl_once_and_prefixes_every_element() {
        let written = write(&model(None), 1_000).unwrap();
        let expected = "<svrl:schematron-output xmlns:svrl='http://purl.oclc.org/dsdl/svrl'>\
            <svrl:ns-prefix-in-attribute-values prefix='p' uri='urn:p'/>\
            <svrl:failed-assert location='/a' test='b'><svrl:text/></svrl:failed-assert>\
            <svrl:suppressed-rule context=''/>\
            <svrl:successful-report location='/a' test='b'>\
            <svrl:text> &lt;&amp;&#13;&#10;]]&gt; </svrl:text></svrl:successful-report>\
            <svrl:active-pattern/>\
            <svrl:fired-rule context=''/>\
            <svrl:failed-assert location='/a' test='b'>\
            <svrl:diagnostic-reference diagnostic='d2'><svrl:text>&lt;&amp;]]&gt;</svrl:text>\
            </svrl:diagnostic-reference>\
            <svrl:diagnostic-reference diagnostic=''><svrl:text/></svrl:diagnostic-reference>\
            <svrl:property-reference property='q'><svrl:text> &#13;&#10;\"'</svrl:text>\
            </svrl:property-reference>\
            <svrl:text>t</svrl:text></svrl:failed-assert>\
            <svrl:successful-report location='/a' test='b'>\
            <svrl:diagnostic-reference diagnostic='d2'><svrl:text>&lt;&amp;]]&gt;</svrl:text>\
            </svrl:diagnostic-reference>\
            <svrl:diagnostic-reference diagnostic=''><svrl:text/></svrl:diagnostic-reference>\
            <svrl:property-reference property='q'><svrl:text> &#13;&#10;\"'</svrl:text>\
            </svrl:property-reference>\
            <svrl:text>t</svrl:text></svrl:successful-report>\
            </svrl:schematron-output>";
        let expected = parse(expected.as_bytes(), &Options::default()).unwrap();
        assert_eq!(written, expected);
    }

    #[test]
    fn writer_writes_phase_and_role() {
        let output = SchematronOutput {
            phase: Some("ph".into()),
            entries: vec![
                Entry::ActivePattern(ActivePattern {
                    role: Some("r".into()),
                    ..ActivePattern::default()
                }),
                Entry::FailedAssert(Assertion {
                    role: Some("r".into()),
                    property_references: vec![PropertyReference {
                        property: "q".into(),
                        role: Some("pr".into()),
                        scheme: Some("sc".into()),
                        text: String::new(),
                    }],
                    ..Assertion::default()
                }),
            ],
            ..SchematronOutput::default()
        };
        let expected = "<svrl:schematron-output xmlns:svrl='http://purl.oclc.org/dsdl/svrl' \
            phase='ph'><svrl:active-pattern role='r'/>\
            <svrl:failed-assert location='' test='' role='r'>\
            <svrl:property-reference property='q' role='pr' scheme='sc'><svrl:text/>\
            </svrl:property-reference><svrl:text/></svrl:failed-assert>\
            </svrl:schematron-output>";
        let expected = parse(expected.as_bytes(), &Options::default()).unwrap();
        assert_eq!(write(&output, 1_000).unwrap(), expected);
    }

    #[test]
    fn writer_runs_under_the_node_limit() {
        let error = write(&model(None), 3).unwrap_err();
        assert!(
            matches!(
                error,
                notar_xml::Error::Limit {
                    limit: Limit::Nodes,
                    maximum: 3,
                    position: None
                }
            ),
            "{error}"
        );
    }
}
