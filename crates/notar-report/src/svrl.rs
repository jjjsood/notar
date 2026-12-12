use notar_schematron::SchematronOutput;

use crate::Report;

impl Report {
    /// The SVRL of all steps as one `schematron-output`: the title and `schemaVersion` of the
    /// first step, then every step's prefix declarations, then every step's other elements, in
    /// step order. A report without a step gives an empty `schematron-output`.
    ///
    /// A tree of more than `max_nodes` nodes yields [`notar_xml::Error::Limit`].
    pub fn svrl_output(&self, max_nodes: u32) -> Result<String, notar_xml::Error> {
        let first = self.svrl.first();
        let merged = SchematronOutput {
            title: first.and_then(|step| step.title.clone()),
            schema_version: first.and_then(|step| step.schema_version.clone()),
            phase: first.and_then(|step| step.phase.clone()),
            ns_prefixes: self
                .svrl
                .iter()
                .flat_map(|step| step.ns_prefixes.iter().cloned())
                .collect(),
            entries: self
                .svrl
                .iter()
                .flat_map(|step| step.entries.iter().cloned())
                .collect(),
        };
        notar_schematron::write(&merged, max_nodes).map(|doc| notar_xml::serialize(&doc))
    }
}

#[cfg(test)]
mod tests {
    use notar_schematron::{
        ActivePattern, Assertion, DiagnosticReference, Entry, NsPrefix, PropertyReference, Rule,
        SchematronOutput,
    };
    use notar_xml::Limit;

    use crate::tests::step;
    use crate::{Report, Stage};

    fn read_back(report: &Report) -> SchematronOutput {
        let text = report.svrl_output(1_000).expect("below the node limit");
        let doc = notar_xml::parse(text.as_bytes(), &notar_xml::Options::default())
            .unwrap_or_else(|e| panic!("{e}: {text}"));
        notar_schematron::read(&doc).unwrap_or_else(|e| panic!("{e}: {text}"))
    }

    fn report(svrl: Vec<SchematronOutput>) -> Report {
        Report::new(Stage::Rules, None, false, Vec::new(), svrl)
    }

    /// A step whose every part is named after `name`, with a prefix all steps declare.
    fn named(name: &str) -> SchematronOutput {
        let prefix = |prefix: &str| NsPrefix {
            prefix: prefix.into(),
            uri: format!("urn:{prefix}"),
        };
        SchematronOutput {
            title: Some(format!("title {name}")),
            schema_version: Some(format!("version {name}")),
            phase: Some(format!("phase {name}")),
            ns_prefixes: vec![prefix("shared"), prefix(name)],
            entries: vec![
                Entry::ActivePattern(ActivePattern {
                    id: Some(name.into()),
                    role: Some(format!("role {name}")),
                    ..ActivePattern::default()
                }),
                Entry::FiredRule(Rule {
                    context: name.into(),
                    role: Some(format!("role {name}")),
                    ..Rule::default()
                }),
                Entry::FailedAssert(Assertion {
                    id: Some(name.into()),
                    flag: Some("fatal".into()),
                    location: "/a[@b = \"<&'\"]".into(),
                    test: "t".into(),
                    role: Some(format!("role {name}")),
                    diagnostic_references: vec![DiagnosticReference {
                        diagnostic: format!("d {name}"),
                        text: format!("diagnostic {name} <&>"),
                    }],
                    property_references: vec![PropertyReference {
                        property: format!("p {name}"),
                        role: Some(format!("role {name}")),
                        scheme: None,
                        text: format!("property {name}"),
                    }],
                    text: " <&>\r\n\t]]> ä ".into(),
                }),
            ],
        }
    }

    #[test]
    fn svrl_output_of_one_step_reads_back_as_that_step() {
        assert_eq!(read_back(&report(vec![named("a")])), named("a"));
    }

    #[test]
    fn svrl_output_concatenates_the_steps_under_the_first_title_and_version() {
        let (first, second) = (named("a"), named("b"));
        let expected = SchematronOutput {
            title: first.title.clone(),
            schema_version: first.schema_version.clone(),
            phase: first.phase.clone(),
            ns_prefixes: [first.ns_prefixes.clone(), second.ns_prefixes.clone()].concat(),
            entries: [first.entries.clone(), second.entries.clone()].concat(),
        };
        assert_eq!(read_back(&report(vec![first, second])), expected);
    }

    #[test]
    fn svrl_output_takes_no_attribute_from_a_later_step() {
        let found = read_back(&report(vec![step(Vec::new()), named("b")]));
        assert_eq!(
            (found.title, found.schema_version, found.phase),
            (None, None, None)
        );
        assert_eq!(found.entries, named("b").entries);
    }

    #[test]
    fn svrl_output_without_a_step_is_empty() {
        assert_eq!(read_back(&report(Vec::new())), step(Vec::new()));
    }

    #[test]
    fn svrl_output_runs_under_the_node_limit() {
        // Each step alone fits at the smallest limit that fits one; the merged tree does not.
        let one = report(vec![named("a")]);
        let limit = (1..)
            .find(|&limit| one.svrl_output(limit).is_ok())
            .expect("some limit fits one step");
        let error = report(vec![named("a"), named("b")])
            .svrl_output(limit)
            .unwrap_err();
        assert!(
            matches!(
                error,
                notar_xml::Error::Limit {
                    limit: Limit::Nodes,
                    maximum,
                    ..
                } if maximum == limit
            ),
            "{error}"
        );
    }
}
