//! The validation report of the KoSIT validator (`rep:report`, VARL 1.0.0), and the part of it a
//! scenario's `acceptMatch` addresses.

use base64ct::{Base64, Encoding};
use notar_schematron::{Entry, SchematronOutput};
use notar_xml::{Document, NodeId, NodeKind, TreeBuilder};
use sha2::{Digest, Sha256};

use crate::{Finding, Severity};

mod explanation;

const NAMESPACE: &str = "http://www.xoev.de/de/validator/varl/1";
const SCENARIOS: &str = "http://www.xoev.de/de/validator/framework/1/scenarios";

/// The level a `customLevel` sets for the rule `code`, from (rule ID, level) pairs of which a later
/// one wins. The level of `PROCESSING_ERROR` is fixed.
fn custom_level<'a>(levels: &'a [(String, String)], code: &str) -> Option<&'a str> {
    if code == "PROCESSING_ERROR" {
        return None;
    }
    let found = levels.iter().rev().find(|(listed, _)| listed == code);
    found.map(|(_, level)| level.as_str())
}

/// Gives each finding the level a `customLevel` sets for its rule, from (rule ID, level) pairs of
/// which a later one wins. A finding without a rule has the code `UNSPECIFIC`; the level of
/// `PROCESSING_ERROR` is fixed.
pub fn apply_custom_levels(findings: &mut [Finding], levels: &[(String, String)]) {
    for finding in findings {
        let code = finding.rule.as_deref().unwrap_or("UNSPECIFIC");
        if let Some(level) = custom_level(levels, code) {
            let custom = Severity::from_flag(Some(level));
            if custom != finding.severity {
                finding.rule_severity = Some(finding.severity);
                finding.severity = custom;
            }
        }
    }
}

/// Whether the name of a scenario marks it as a fallback, which never accepts.
fn is_fallback(scenario: &str) -> bool {
    scenario.to_lowercase().contains("fallback")
}

/// Whether the report recommends to accept the document: no finding is an error and the name of
/// the scenario does not contain "fallback" in any case.
pub fn accepts(scenario: &str, findings: &[Finding]) -> bool {
    !is_fallback(scenario)
        && !findings
            .iter()
            .any(|f| matches!(f.severity, Severity::Fatal | Severity::Error))
}

/// The tree `rep:report/rep:assessment` holding `rep:accept` or `rep:reject`, as [`accepts`]
/// decides.
///
/// # Errors
///
/// [`notar_xml::Error::Limit`] when the tree holds more than `max_nodes` nodes.
pub fn assessment(
    scenario: &str,
    findings: &[Finding],
    max_nodes: u32,
) -> Result<Document, notar_xml::Error> {
    let recommendation = if accepts(scenario, findings) {
        "rep:accept"
    } else {
        "rep:reject"
    };
    let mut tree = TreeBuilder::new(max_nodes);
    for name in ["rep:report", "rep:assessment", recommendation] {
        tree.start_element(name, Some(NAMESPACE), &[])?;
    }
    for _ in 0..3 {
        tree.end_element();
    }
    Ok(tree.finish())
}

/// A named file of a rule pack, as a scenario names it.
#[derive(Clone, Copy, Debug)]
pub struct Resource<'a> {
    pub name: &'a str,
    pub location: &'a str,
}

/// The XML schema step of a matched scenario.
#[derive(Debug)]
pub struct SchemaStep<'a> {
    pub resource: Resource<'a>,
    /// The schema findings, each a message of the step.
    pub findings: &'a [Finding],
}

/// A Schematron step of a matched scenario.
#[derive(Debug)]
pub struct SchematronStep<'a> {
    pub resource: Resource<'a>,
    /// The step's SVRL, `None` for a step that produced none.
    pub output: Option<&'a SchematronOutput>,
}

/// A document a scenario matched.
#[derive(Debug)]
pub struct Matched<'a> {
    /// The parsed scenario file.
    pub scenario: &'a Document,
    /// The `scenario` element in [`Matched::scenario`].
    pub element: NodeId,
    /// The name of the scenario.
    pub name: &'a str,
    /// (rule ID, level) pairs of the scenario's `customLevel` elements, in file order.
    pub custom_levels: &'a [(String, String)],
    /// The schema step, `None` where no schema was checked.
    pub schema: Option<SchemaStep<'a>>,
    /// The Schematron steps that were due, in scenario order.
    pub steps: Vec<SchematronStep<'a>>,
    /// Whether the report names the seller, number and date of the parsed document.
    pub document_data: bool,
}

/// What a report says about the document.
#[derive(Debug)]
pub enum Scope<'a> {
    /// The input is not read as XML.
    Unreadable {
        message: &'a str,
        line: Option<u32>,
        column: Option<u32>,
    },
    /// A readable document that matched no scenario.
    Unmatched,
    Matched(Matched<'a>),
}

/// What [`report`] builds a report from.
#[derive(Debug)]
pub struct Input<'a> {
    /// The name of the validator that ran.
    pub engine: &'a str,
    /// The instant of the validation, as an `xs:dateTime`.
    pub timestamp: &'a str,
    /// The bytes of the validated input, which the report hashes.
    pub document: &'a [u8],
    /// What the report calls the input.
    pub reference: &'a str,
    /// The parsed input, `None` for [`Scope::Unreadable`].
    pub parsed: Option<&'a Document>,
    pub scope: Scope<'a>,
}

/// One `rep:message`.
struct Message<'a> {
    id: String,
    level: &'static str,
    line: Option<u32>,
    column: Option<u32>,
    location: Option<&'a str>,
    code: &'a str,
    text: &'a str,
}

/// One `rep:validationStepResult`.
struct StepResult<'a> {
    id: String,
    resource: Option<Resource<'a>>,
    messages: Vec<Message<'a>>,
}

impl StepResult<'_> {
    /// A step is invalid on any message of the level `warning` or `error`.
    fn valid(&self) -> bool {
        !self
            .messages
            .iter()
            .any(|m| matches!(m.level, "warning" | "error"))
    }
}

/// The level of an SVRL entry by its `flag` and `role`: `error` when either is `fatal` or `error`,
/// else `warning` for `warning` or `warn`, `information` for `information` or `info`, else `error`.
fn svrl_level(flag: Option<&str>, role: Option<&str>) -> &'static str {
    let named = |names: [&str; 2]| {
        [flag, role]
            .into_iter()
            .flatten()
            .any(|value| names.contains(&value))
    };
    if named(["fatal", "error"]) {
        "error"
    } else if named(["warning", "warn"]) {
        "warning"
    } else if named(["information", "info"]) {
        "information"
    } else {
        "error"
    }
}

fn schema_step<'a>(step: &SchemaStep<'a>) -> StepResult<'a> {
    let messages = step
        .findings
        .iter()
        .enumerate()
        .map(|(k, finding)| Message {
            id: format!("val-xsd.{}", k + 1),
            level: "error",
            line: finding.line,
            column: finding.column,
            location: None,
            code: finding.rule.as_deref().unwrap_or("generic-error"),
            text: &finding.text,
        });
    StepResult {
        id: "val-xsd".to_owned(),
        resource: Some(step.resource),
        messages: messages.collect(),
    }
}

fn schematron_step<'a>(number: usize, step: &SchematronStep<'a>) -> StepResult<'a> {
    let id = format!("val-sch.{number}");
    let messages = match step.output {
        None => vec![Message {
            id: format!("{id}.processing-error"),
            level: "error",
            line: None,
            column: None,
            location: Some("/"),
            code: "PROCESSING_ERROR",
            text: "The Schematron validation did not produce an SVRL result. \
                   The validation step was not completed.",
        }],
        Some(output) => output
            .entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::FailedAssert(assertion) | Entry::SuccessfulReport(assertion) => {
                    Some(assertion)
                }
                _ => None,
            })
            .enumerate()
            .map(|(k, assertion)| Message {
                id: format!("{id}.{}", k + 1),
                level: svrl_level(assertion.flag.as_deref(), assertion.role.as_deref()),
                line: None,
                column: None,
                location: Some(&assertion.location),
                code: assertion.id.as_deref().unwrap_or("UNSPECIFIC"),
                text: &assertion.text,
            })
            .collect(),
    };
    StepResult {
        id,
        resource: Some(step.resource),
        messages,
    }
}

fn xml_step(messages: Vec<Message<'_>>) -> StepResult<'_> {
    StepResult {
        id: "val-xml".to_owned(),
        resource: None,
        messages,
    }
}

fn step_results<'a>(scope: &Scope<'a>) -> Vec<StepResult<'a>> {
    match scope {
        Scope::Unreadable {
            message,
            line,
            column,
        } => vec![xml_step(vec![Message {
            id: "val-xml.1".to_owned(),
            level: "error",
            line: *line,
            column: *column,
            location: None,
            code: "generic-error",
            text: message,
        }])],
        Scope::Unmatched => vec![xml_step(Vec::new())],
        Scope::Matched(matched) => {
            let mut steps: Vec<_> = matched.schema.iter().map(schema_step).collect();
            let due = matched.steps.iter().enumerate();
            steps.extend(due.map(|(k, step)| schematron_step(k + 1, step)));
            steps.push(xml_step(Vec::new()));
            steps
        }
    }
}

/// The whole KoSIT report as `rep:report`, its `rep:explanation` included.
///
/// # Errors
///
/// [`notar_xml::Error::Limit`] when the tree holds more than `max_nodes` nodes.
pub fn report(input: &Input<'_>, max_nodes: u32) -> Result<Document, notar_xml::Error> {
    let steps = step_results(&input.scope);
    let matched = match &input.scope {
        Scope::Matched(matched) => Some(matched),
        _ => None,
    };
    let fallback = matched.is_some_and(|m| is_fallback(m.name));
    let valid = matched.is_some() && !fallback && steps.iter().all(StepResult::valid);
    let custom = matched.map_or(&[][..], |m| m.custom_levels);
    let rejected = |message: &Message<'_>| {
        custom_level(custom, message.code).unwrap_or(message.level) == "error"
    };
    let accept =
        matched.is_some() && !fallback && !steps.iter().flat_map(|s| &s.messages).any(rejected);

    let data = matched
        .filter(|m| m.document_data)
        .and(input.parsed)
        .map(document_data);

    let mut tree = TreeBuilder::new(max_nodes);
    let declared = [("rep", NAMESPACE), ("s", SCENARIOS)];
    tree.start_element("rep:report", Some(NAMESPACE), &declared)?;
    tree.attribute("varlVersion", None, "1.0.0")?;
    tree.attribute("valid", None, if valid { "true" } else { "false" })?;
    tree.start_element("rep:engine", Some(NAMESPACE), &[])?;
    leaf(&mut tree, "rep:name", input.engine)?;
    tree.end_element();
    leaf(&mut tree, "rep:timestamp", input.timestamp)?;
    tree.start_element("rep:documentIdentification", Some(NAMESPACE), &[])?;
    tree.start_element("rep:documentHash", Some(NAMESPACE), &[])?;
    leaf(&mut tree, "rep:hashAlgorithm", "SHA-256")?;
    let digest = Sha256::digest(input.document);
    leaf(
        &mut tree,
        "rep:hashValue",
        &Base64::encode_string(&digest[..]),
    )?;
    tree.end_element();
    leaf(&mut tree, "rep:documentReference", input.reference)?;
    tree.end_element();

    match matched {
        Some(matched) => {
            tree.start_element("rep:scenarioMatched", Some(NAMESPACE), &[])?;
            copy_scenario(&mut tree, matched.scenario, matched.element)?;
            if let Some(data) = &data {
                write_document_data(&mut tree, data)?;
            }
        }
        None => tree.start_element("rep:noScenarioMatched", Some(NAMESPACE), &[])?,
    }
    for step in &steps {
        write_step(&mut tree, step)?;
    }
    tree.end_element();

    tree.start_element("rep:assessment", Some(NAMESPACE), &[])?;
    let recommendation = if accept { "rep:accept" } else { "rep:reject" };
    tree.start_element(recommendation, Some(NAMESPACE), &[])?;
    tree.start_element("rep:explanation", Some(NAMESPACE), &[])?;
    explanation::write(&mut tree, input, &steps, data.as_deref())?;
    for _ in 0..4 {
        tree.end_element();
    }
    Ok(tree.finish())
}

/// An element in the report namespace holding `text` alone.
fn leaf(tree: &mut TreeBuilder, name: &str, text: &str) -> Result<(), notar_xml::Error> {
    tree.start_element(name, Some(NAMESPACE), &[])?;
    tree.text(text)?;
    tree.end_element();
    Ok(())
}

fn write_step(tree: &mut TreeBuilder, step: &StepResult<'_>) -> Result<(), notar_xml::Error> {
    tree.start_element("rep:validationStepResult", Some(NAMESPACE), &[])?;
    tree.attribute("id", None, &step.id)?;
    tree.attribute("valid", None, if step.valid() { "true" } else { "false" })?;
    if let Some(resource) = step.resource {
        tree.start_element("s:resource", Some(SCENARIOS), &[])?;
        for (name, text) in [("s:name", resource.name), ("s:location", resource.location)] {
            tree.start_element(name, Some(SCENARIOS), &[])?;
            tree.text(text)?;
            tree.end_element();
        }
        tree.end_element();
    }
    for message in &step.messages {
        tree.start_element("rep:message", Some(NAMESPACE), &[])?;
        tree.attribute("id", None, &message.id)?;
        tree.attribute("level", None, message.level)?;
        for (name, number) in [
            ("lineNumber", message.line),
            ("columnNumber", message.column),
        ] {
            if let Some(number) = number {
                tree.attribute(name, None, &number.to_string())?;
            }
        }
        if let Some(location) = message.location {
            tree.attribute("xpathLocation", None, location)?;
        }
        tree.attribute("code", None, message.code)?;
        tree.text(message.text)?;
        tree.end_element();
    }
    tree.end_element();
    Ok(())
}

const BLANKS: [char; 4] = [' ', '\t', '\r', '\n'];

/// `text` with its whitespace collapsed: trimmed, each run of blanks one space.
fn collapse(text: &str) -> String {
    let words = text.split(BLANKS).filter(|word| !word.is_empty());
    words.collect::<Vec<_>>().join(" ")
}

/// A copy of the scenario element `node`, every element in the scenarios namespace as `s:<name>`,
/// without comments and whitespace-only text. The text of `name`, `location`, `namespace` and
/// `customLevel` is collapsed, that of `p` and `li` has each tab and line end made a space, any
/// other is trimmed.
fn copy_scenario(
    tree: &mut TreeBuilder,
    doc: &Document,
    node: NodeId,
) -> Result<(), notar_xml::Error> {
    let local = doc.local_name(node).expect("an element has a name");
    tree.start_element(&format!("s:{local}"), Some(SCENARIOS), &[])?;
    for attribute in doc.attributes(node) {
        let name = doc.name(attribute).expect("an attribute has a name");
        let value = doc.value(attribute).expect("an attribute has a value");
        tree.attribute(name, doc.namespace_uri(attribute), value)?;
    }
    for child in doc.children(node) {
        match doc.kind(child) {
            NodeKind::Element => copy_scenario(tree, doc, child)?,
            NodeKind::Text => {
                let text = doc.value(child).expect("a text node has a value");
                if text.trim_matches(BLANKS).is_empty() {
                    continue;
                }
                match local {
                    "name" | "location" | "namespace" | "customLevel" => {
                        tree.text(&collapse(text))?;
                    }
                    "p" | "li" => tree.text(&text.replace(['\t', '\r', '\n'], " "))?,
                    _ => tree.text(text.trim_matches(BLANKS))?,
                }
            }
            _ => {}
        }
    }
    tree.end_element();
    Ok(())
}

const CAC: &str = "urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2";
const CBC: &str = "urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2";
const RSM: &str = "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100";
const RAM: &str =
    "urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100";
const UDT: &str = "urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100";

type Path<'a> = &'a [(&'a str, &'a str)];

/// The elements reached from `from` by the child steps `path`, each (namespace, local name).
fn follow(doc: &Document, from: NodeId, path: Path<'_>) -> Vec<NodeId> {
    let mut nodes = vec![from];
    for &(namespace, local) in path {
        nodes = nodes
            .iter()
            .flat_map(|&node| doc.children(node))
            .filter(|&child| {
                doc.kind(child) == NodeKind::Element
                    && doc.namespace_uri(child) == Some(namespace)
                    && doc.local_name(child) == Some(local)
            })
            .collect();
    }
    nodes
}

/// The seller, number and issue date of a UBL or CII invoice as (field, text) pairs, in that field
/// order, UBL paths before CII ones.
fn document_data(doc: &Document) -> Vec<(&'static str, String)> {
    let top = doc
        .children(doc.root())
        .find(|&node| doc.kind(node) == NodeKind::Element);
    // (element, UBL path below the root element, CII path below the document)
    let fields: [(&str, Path<'_>, Path<'_>); 3] = [
        (
            "seller",
            &[
                (CAC, "AccountingSupplierParty"),
                (CAC, "Party"),
                (CAC, "PartyLegalEntity"),
                (CBC, "RegistrationName"),
            ],
            &[
                (RSM, "CrossIndustryInvoice"),
                (RSM, "SupplyChainTradeTransaction"),
                (RAM, "ApplicableHeaderTradeAgreement"),
                (RAM, "SellerTradeParty"),
                (RAM, "Name"),
            ],
        ),
        (
            "id",
            &[(CBC, "ID")],
            &[
                (RSM, "CrossIndustryInvoice"),
                (RSM, "ExchangedDocument"),
                (RAM, "ID"),
            ],
        ),
        (
            "issueDate",
            &[(CBC, "IssueDate")],
            &[
                (RSM, "CrossIndustryInvoice"),
                (RSM, "ExchangedDocument"),
                (RAM, "IssueDateTime"),
                (UDT, "DateTimeString"),
            ],
        ),
    ];
    let mut data = Vec::new();
    for (name, ubl, cii) in fields {
        let mut nodes = top.map_or_else(Vec::new, |top| follow(doc, top, ubl));
        nodes.extend(follow(doc, doc.root(), cii));
        data.extend(
            nodes
                .into_iter()
                .map(|node| (name, doc.string_value(node).into_owned())),
        );
    }
    data
}

/// `rep:documentData`, one element without a namespace per (field, text) pair.
fn write_document_data(
    tree: &mut TreeBuilder,
    data: &[(&str, String)],
) -> Result<(), notar_xml::Error> {
    tree.start_element("rep:documentData", Some(NAMESPACE), &[])?;
    for (name, text) in data {
        tree.start_element(name, None, &[])?;
        tree.text(text)?;
        tree.end_element();
    }
    tree.end_element();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Severity::{Error, Information, Warning};
    use crate::tests::{finding, step};
    use notar_schematron::Assertion;
    use notar_xml::canonicalize;

    #[test]
    fn custom_levels_apply_by_code_and_the_later_pair_wins() {
        let mut findings = [
            finding(Some("A"), Error, "", ""),
            finding(Some("B"), Warning, "", ""),
            finding(Some("C"), Warning, "", ""),
            finding(None, Error, "", ""),
            finding(Some("PROCESSING_ERROR"), Error, "", ""),
        ];
        let levels = [
            ("X", "information"),
            ("A", "warning"),
            ("B", "information"),
            ("B", "error"),
            ("UNSPECIFIC", "information"),
            ("PROCESSING_ERROR", "warning"),
        ]
        .map(|(code, level)| (code.to_owned(), level.to_owned()));
        apply_custom_levels(&mut findings, &levels);
        assert_eq!(
            findings.map(|f| f.severity),
            [Warning, Error, Warning, Information, Error]
        );
    }

    #[test]
    fn custom_levels_keep_the_rule_level() {
        let mut findings = [
            finding(Some("A"), Error, "", ""),
            finding(Some("B"), Warning, "", ""),
            finding(Some("SAME"), Warning, "", ""),
            finding(Some("UNLISTED"), Warning, "", ""),
            finding(None, Information, "", ""),
            finding(Some("PROCESSING_ERROR"), Error, "", ""),
            finding(Some("LATER"), Error, "", ""),
        ];
        let levels = [
            ("A", "warning"),
            ("B", "error"),
            ("SAME", "warning"),
            ("UNSPECIFIC", "error"),
            ("PROCESSING_ERROR", "warning"),
            ("LATER", "information"),
            ("LATER", "fatal"),
        ]
        .map(|(code, level)| (code.to_owned(), level.to_owned()));
        apply_custom_levels(&mut findings, &levels);
        assert_eq!(
            findings.map(|f| (f.severity, f.rule_severity)),
            [
                (Warning, Some(Error)),
                (Error, Some(Warning)),
                (Warning, None),
                (Warning, None),
                (Error, Some(Information)),
                (Error, None),
                // `fatal` is not a level, so it is read as an error: the level is unchanged.
                (Error, None),
            ]
        );
    }

    #[test]
    fn assessment_rejects_on_an_error_or_a_fallback_scenario() {
        let warning = finding(Some("A"), Warning, "", "");
        let information = finding(Some("B"), Information, "", "");
        let error = finding(Some("C"), Error, "", "");
        for (scenario, findings, element) in [
            ("s", vec![], "accept"),
            ("s", vec![warning.clone(), information], "accept"),
            ("s", vec![warning, error], "reject"),
            ("a FallBack scenario", vec![], "reject"),
        ] {
            let tree = assessment(scenario, &findings, 100).expect("within the limit");
            let expected = format!(
                "<rep:report xmlns:rep=\"http://www.xoev.de/de/validator/varl/1\">\
                 <rep:assessment><rep:{element}></rep:{element}></rep:assessment></rep:report>"
            );
            assert_eq!(canonicalize(&tree, |_, _| true), expected, "{scenario}");
            assert_eq!(accepts(scenario, &findings), element == "accept");
        }
        assert!(matches!(
            assessment("s", &[], 1),
            Err(notar_xml::Error::Limit { .. })
        ));
    }

    const SCENARIOS: &str = "http://www.xoev.de/de/validator/framework/1/scenarios";

    pub(super) fn parse(xml: &str) -> Document {
        notar_xml::parse(xml.as_bytes(), &notar_xml::Options::default()).expect("well-formed")
    }

    /// A scenario file holding one `scenario` element.
    pub(super) struct Scenario {
        document: Document,
        element: NodeId,
    }

    pub(super) fn scenario(inner: &str) -> Scenario {
        let text =
            format!(r#"<scenarios xmlns="{SCENARIOS}"><scenario>{inner}</scenario></scenarios>"#);
        let document = parse(&text);
        let root = document.children(document.root()).next().expect("a root");
        let element = document.children(root).next().expect("a scenario");
        Scenario { document, element }
    }

    impl Scenario {
        pub(super) fn matched<'a>(&'a self, name: &'a str) -> Matched<'a> {
            Matched {
                scenario: &self.document,
                element: self.element,
                name,
                custom_levels: &[],
                schema: None,
                steps: Vec::new(),
                document_data: false,
            }
        }
    }

    fn input(scope: Scope<'_>) -> Input<'_> {
        Input {
            engine: "Notar 1",
            timestamp: "2026-12-11T10:00:00Z",
            document: b"abc",
            reference: "docs/a.xml",
            parsed: None,
            scope,
        }
    }

    fn build(scope: Scope<'_>) -> Document {
        build_of(scope, None)
    }

    fn build_of<'a>(scope: Scope<'a>, parsed: Option<&'a Document>) -> Document {
        let input = Input {
            parsed,
            ..input(scope)
        };
        report(&input, 10_000).expect("within the limit")
    }

    fn outline_of(doc: &Document, node: NodeId, out: &mut String) {
        match doc.kind(node) {
            NodeKind::Element => {
                out.push('<');
                out.push_str(doc.name(node).expect("a name"));
                for attribute in doc.attributes(node) {
                    let (name, value) = (doc.name(attribute), doc.value(attribute));
                    out.push_str(&format!(
                        " {}=\"{}\"",
                        name.expect("a name"),
                        value.expect("a value")
                    ));
                }
                out.push('>');
                for child in doc.children(node) {
                    outline_of(doc, child, out);
                }
                out.push_str(&format!("</{}>", doc.name(node).expect("a name")));
            }
            NodeKind::Text => out.push_str(doc.value(node).expect("text")),
            _ => {}
        }
    }

    /// The elements and text below `node`, written without namespace declarations.
    pub(super) fn outline(doc: &Document, node: NodeId) -> String {
        let mut out = String::new();
        outline_of(doc, node, &mut out);
        out
    }

    /// The first element reached from the root through the qualified names of `path`.
    pub(super) fn at(doc: &Document, path: &[&str]) -> NodeId {
        let mut node = doc.root();
        for name in path {
            node = doc
                .children(node)
                .find(|&child| doc.name(child) == Some(name))
                .unwrap_or_else(|| panic!("no {name} in {path:?}"));
        }
        node
    }

    fn attribute<'a>(doc: &'a Document, node: NodeId, name: &str) -> Option<&'a str> {
        let mut attributes = doc.attributes(node);
        attributes
            .find(|&a| doc.name(a) == Some(name))
            .and_then(|a| doc.value(a))
    }

    fn valid(doc: &Document) -> &str {
        attribute(doc, at(doc, &["rep:report"]), "valid").expect("a valid attribute")
    }

    pub(super) fn resource<'a>(name: &'a str, location: &'a str) -> Resource<'a> {
        Resource { name, location }
    }

    pub(super) fn asserted(
        id: Option<&str>,
        flag: Option<&str>,
        role: Option<&str>,
        location: &str,
        text: &str,
    ) -> Entry {
        Entry::FailedAssert(Assertion {
            id: id.map(Into::into),
            flag: flag.map(Into::into),
            role: role.map(Into::into),
            location: location.into(),
            text: text.into(),
            ..Assertion::default()
        })
    }

    fn reported(id: &str, location: &str, text: &str) -> Entry {
        Entry::SuccessfulReport(Assertion {
            id: Some(id.into()),
            flag: Some("warning".into()),
            location: location.into(),
            text: text.into(),
            ..Assertion::default()
        })
    }

    pub(super) fn sch<'a>(
        location: &'a str,
        output: Option<&'a SchematronOutput>,
    ) -> SchematronStep<'a> {
        SchematronStep {
            resource: resource("Rules", location),
            output,
        }
    }

    /// The messages of the Schematron step result `id`, outlined.
    fn messages(doc: &Document, id: &str) -> Vec<String> {
        let scenario = at(doc, &["rep:report", "rep:scenarioMatched"]);
        let step = doc
            .children(scenario)
            .find(|&n| attribute(doc, n, "id") == Some(id))
            .unwrap_or_else(|| panic!("no step {id}"));
        let is_message = |&n: &NodeId| doc.name(n) == Some("rep:message");
        doc.children(step)
            .filter(is_message)
            .map(|n| outline(doc, n))
            .collect()
    }

    #[test]
    fn report_holds_its_parts_in_order() {
        let sc = scenario("<name>S</name>");
        let output = step(vec![asserted(
            Some("R-1"),
            Some("warning"),
            None,
            "/a",
            "t",
        )]);
        let empty = step(vec![]);
        let matched = Matched {
            schema: Some(SchemaStep {
                resource: resource("Schema", "a.xsd"),
                findings: &[],
            }),
            steps: vec![sch("a.xsl", Some(&output)), sch("b.xsl", Some(&empty))],
            ..sc.matched("S")
        };
        let doc = build(Scope::Matched(matched));
        let root = at(&doc, &["rep:report"]);
        assert_eq!(doc.namespace_uri(root), Some(NAMESPACE));
        let (head, tail) = outline(&doc, root)
            .split_once("<rep:scenarioMatched>")
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
            .expect("a matched report");
        assert_eq!(
            head,
            "<rep:report varlVersion=\"1.0.0\" valid=\"false\"><rep:engine><rep:name>Notar 1</rep:name></rep:engine>\
             <rep:timestamp>2026-12-11T10:00:00Z</rep:timestamp><rep:documentIdentification><rep:documentHash>\
             <rep:hashAlgorithm>SHA-256</rep:hashAlgorithm>\
             <rep:hashValue>ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0=</rep:hashValue></rep:documentHash>\
             <rep:documentReference>docs/a.xml</rep:documentReference></rep:documentIdentification>"
        );
        let resource = |name, location| {
            format!(
                "<s:resource><s:name>{name}</s:name><s:location>{location}</s:location></s:resource>"
            )
        };
        let expected = format!(
            "<s:scenario><s:name>S</s:name></s:scenario>\
             <rep:validationStepResult id=\"val-xsd\" valid=\"true\">{}</rep:validationStepResult>\
             <rep:validationStepResult id=\"val-sch.1\" valid=\"false\">{}\
             <rep:message id=\"val-sch.1.1\" level=\"warning\" xpathLocation=\"/a\" code=\"R-1\">t</rep:message>\
             </rep:validationStepResult>\
             <rep:validationStepResult id=\"val-sch.2\" valid=\"true\">{}</rep:validationStepResult>\
             <rep:validationStepResult id=\"val-xml\" valid=\"true\"></rep:validationStepResult>\
             </rep:scenarioMatched><rep:assessment><rep:accept><rep:explanation>",
            resource("Schema", "a.xsd"),
            resource("Rules", "a.xsl"),
            resource("Rules", "b.xsl"),
        );
        assert_eq!(
            tail.split_once("<html").expect("an explanation").0,
            expected
        );
    }

    #[test]
    fn report_is_valid_when_a_scenario_matched_with_no_invalid_step() {
        let sc = scenario("<name>S</name>");
        let warning = step(vec![asserted(
            Some("R"),
            Some("information"),
            None,
            "/",
            "t",
        )]);
        let error = step(vec![asserted(Some("R"), None, None, "/", "t")]);
        let fallback_sc = scenario("<name> A  FallBack scenario </name>");
        let cases = [
            (&sc, "S", vec![], "true"),
            (&sc, "S", vec![sch("a", Some(&warning))], "true"),
            (
                &sc,
                "S",
                vec![sch("a", Some(&warning)), sch("b", Some(&error))],
                "false",
            ),
            (&sc, "S", vec![sch("a", None)], "false"),
            (&fallback_sc, " A  FallBack scenario ", vec![], "false"),
        ];
        for (fixture, name, steps, expected) in cases {
            let matched = Matched {
                steps,
                ..fixture.matched(name)
            };
            assert_eq!(valid(&build(Scope::Matched(matched))), expected, "{name}");
        }
    }

    #[test]
    fn report_hashes_the_bytes_of_the_document() {
        for (bytes, hash) in [
            (&b"abc"[..], "ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0="),
            (b"", "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU="),
        ] {
            let input = Input {
                document: bytes,
                ..input(Scope::Unmatched)
            };
            let doc = report(&input, 1000).expect("within the limit");
            let path = [
                "rep:report",
                "rep:documentIdentification",
                "rep:documentHash",
                "rep:hashValue",
            ];
            assert_eq!(
                outline(&doc, at(&doc, &path)),
                format!("<rep:hashValue>{hash}</rep:hashValue>")
            );
        }
    }

    #[test]
    fn report_copies_the_scenario_as_the_report_stylesheet_does() {
        let sc = scenario(
            "<name>One</name>\n  <!-- a comment -->\n  <description><p>two\n\t lines\r\n of text</p><ul><li>item\n x</li></ul></description>\
             <namespace prefix=\"a\"> urn:a </namespace><match> /a:doc\n and 1 </match>\
             <validateWithXmlSchema><resource><name>A   multi\n space  name</name><location>  s.xsd </location></resource></validateWithXmlSchema>\
             <createReport><resource><name>r</name><location>r.xsl</location></resource>\
             <customLevel level=\"warning\"> R-1\n  R-2 </customLevel><customLevel level=\"error\">R-3</customLevel></createReport>\
             <acceptMatch>/rep:report</acceptMatch>",
        );
        let doc = build(Scope::Matched(sc.matched("One")));
        let node = at(&doc, &["rep:report", "rep:scenarioMatched", "s:scenario"]);
        assert_eq!(doc.namespace_uri(node), Some(SCENARIOS));
        assert_eq!(
            outline(&doc, node),
            "<s:scenario><s:name>One</s:name>\
             <s:description><s:p>two   lines  of text</s:p><s:ul><s:li>item  x</s:li></s:ul></s:description>\
             <s:namespace prefix=\"a\">urn:a</s:namespace><s:match>/a:doc\n and 1</s:match>\
             <s:validateWithXmlSchema><s:resource><s:name>A multi space name</s:name><s:location>s.xsd</s:location></s:resource></s:validateWithXmlSchema>\
             <s:createReport><s:resource><s:name>r</s:name><s:location>r.xsl</s:location></s:resource>\
             <s:customLevel level=\"warning\">R-1 R-2</s:customLevel><s:customLevel level=\"error\">R-3</s:customLevel></s:createReport>\
             <s:acceptMatch>/rep:report</s:acceptMatch></s:scenario>"
        );
    }

    #[test]
    fn report_names_the_seller_number_and_date_of_an_invoice() {
        const UBL: &str = "urn:oasis:names:specification:ubl:schema:xsd:Invoice-2";
        let ubl = parse(&format!(
            "<Invoice xmlns=\"{UBL}\" xmlns:cac=\"urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2\" \
             xmlns:cbc=\"urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2\">\
             <cbc:ID>INV-1</cbc:ID><cbc:IssueDate>2026-01-02</cbc:IssueDate>\
             <cac:AccountingSupplierParty><cac:Party><cac:PartyLegalEntity><cbc:RegistrationName>Seller</cbc:RegistrationName>\
             </cac:PartyLegalEntity></cac:Party></cac:AccountingSupplierParty></Invoice>"
        ));
        let cii = parse(
            "<rsm:CrossIndustryInvoice xmlns:rsm=\"urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100\" \
             xmlns:ram=\"urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100\" \
             xmlns:udt=\"urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100\">\
             <rsm:ExchangedDocument><ram:ID>C-7</ram:ID><ram:IssueDateTime><udt:DateTimeString format=\"102\">20260102</udt:DateTimeString></ram:IssueDateTime></rsm:ExchangedDocument>\
             <rsm:SupplyChainTradeTransaction><ram:ApplicableHeaderTradeAgreement><ram:SellerTradeParty><ram:Name>Seller &amp; Co</ram:Name></ram:SellerTradeParty>\
             </ram:ApplicableHeaderTradeAgreement></rsm:SupplyChainTradeTransaction></rsm:CrossIndustryInvoice>",
        );
        let none = parse("<other><x/></other>");
        let sc = scenario("<name>S</name>");
        for (document, expected) in [
            (
                Some(&ubl),
                "<rep:documentData><seller>Seller</seller><id>INV-1</id><issueDate>2026-01-02</issueDate></rep:documentData>",
            ),
            (
                Some(&cii),
                "<rep:documentData><seller>Seller & Co</seller><id>C-7</id><issueDate>20260102</issueDate></rep:documentData>",
            ),
            (Some(&none), "<rep:documentData></rep:documentData>"),
        ] {
            let matched = Matched {
                document_data: true,
                ..sc.matched("S")
            };
            let doc = build_of(Scope::Matched(matched), document);
            let node = at(
                &doc,
                &["rep:report", "rep:scenarioMatched", "rep:documentData"],
            );
            assert_eq!(outline(&doc, node), expected);
        }
        let without = build(Scope::Matched(sc.matched("S")));
        let parent = at(&without, &["rep:report", "rep:scenarioMatched"]);
        assert!(
            without
                .children(parent)
                .all(|n| without.name(n) != Some("rep:documentData"))
        );
    }

    #[test]
    fn message_level_follows_flag_and_role() {
        let cases = [
            (Some("fatal"), None, "error"),
            (Some("error"), None, "error"),
            (Some("warning"), None, "warning"),
            (None, Some("warn"), "warning"),
            (Some("warning"), Some("error"), "error"),
            (Some("information"), None, "information"),
            (None, Some("info"), "information"),
            (None, None, "error"),
            (Some("other"), None, "error"),
        ];
        let entries = cases
            .iter()
            .map(|&(flag, role, _)| asserted(Some("R"), flag, role, "/", "t"))
            .collect();
        let output = step(entries);
        let sc = scenario("<name>S</name>");
        let matched = Matched {
            steps: vec![sch("a", Some(&output))],
            ..sc.matched("S")
        };
        let doc = build(Scope::Matched(matched));
        let levels: Vec<String> = messages(&doc, "val-sch.1")
            .iter()
            .map(|m| {
                m.split("level=\"")
                    .nth(1)
                    .and_then(|r| r.split('"').next())
                    .expect("a level")
                    .to_owned()
            })
            .collect();
        assert_eq!(levels, cases.map(|c| c.2));
    }

    #[test]
    fn message_ids_count_asserts_and_reports_and_code_defaults() {
        let output = step(vec![
            asserted(Some("A"), None, None, "/a", "first"),
            reported("B", "/b", "second"),
            asserted(None, None, None, "/c", "third"),
            asserted(Some(""), None, None, "/d", "<&>"),
        ]);
        let sc = scenario("<name>S</name>");
        let matched = Matched {
            steps: vec![sch("a", Some(&output))],
            ..sc.matched("S")
        };
        let doc = build(Scope::Matched(matched));
        assert_eq!(
            messages(&doc, "val-sch.1"),
            [
                "<rep:message id=\"val-sch.1.1\" level=\"error\" xpathLocation=\"/a\" code=\"A\">first</rep:message>",
                "<rep:message id=\"val-sch.1.2\" level=\"warning\" xpathLocation=\"/b\" code=\"B\">second</rep:message>",
                "<rep:message id=\"val-sch.1.3\" level=\"error\" xpathLocation=\"/c\" code=\"UNSPECIFIC\">third</rep:message>",
                "<rep:message id=\"val-sch.1.4\" level=\"error\" xpathLocation=\"/d\" code=\"\"><&></rep:message>",
            ]
        );
    }

    #[test]
    fn message_custom_levels_decide_the_assessment() {
        let output = step(vec![
            asserted(Some("W"), Some("warning"), None, "/", "t"),
            asserted(Some("E"), None, None, "/", "t"),
        ]);
        let sc = scenario("<name>S</name>");
        let levels = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(code, level)| (code.to_string(), level.to_string()))
                .collect::<Vec<_>>()
        };
        let cases = [
            (levels(&[]), "reject"),
            (levels(&[("W", "error")]), "reject"),
            (levels(&[("E", "warning")]), "accept"),
            (
                levels(&[("E", "information"), ("W", "information")]),
                "accept",
            ),
            (levels(&[("E", "warning"), ("W", "error")]), "reject"),
        ];
        for (custom, expected) in cases {
            let matched = Matched {
                custom_levels: &custom,
                steps: vec![sch("a", Some(&output))],
                ..sc.matched("S")
            };
            let doc = build(Scope::Matched(matched));
            let assessment = at(&doc, &["rep:report", "rep:assessment"]);
            let named = doc.children(assessment).next().and_then(|n| doc.name(n));
            assert_eq!(
                named,
                Some(format!("rep:{expected}").as_str()),
                "{custom:?}"
            );
        }
        let fallback = scenario("<name>Fallback</name>");
        let empty = step(vec![]);
        let accepted = Matched {
            steps: vec![sch("a", Some(&empty))],
            ..fallback.matched("Fallback")
        };
        let doc = build(Scope::Matched(accepted));
        let assessment = at(&doc, &["rep:report", "rep:assessment"]);
        assert_eq!(
            doc.children(assessment).next().and_then(|n| doc.name(n)),
            Some("rep:reject")
        );
    }

    #[test]
    fn message_custom_level_keeps_the_level_of_a_processing_error() {
        let sc = scenario("<name>S</name>");
        let custom = [("PROCESSING_ERROR".to_owned(), "information".to_owned())];
        let matched = Matched {
            custom_levels: &custom,
            steps: vec![sch("a", None)],
            ..sc.matched("S")
        };
        let doc = build(Scope::Matched(matched));
        let assessment = at(&doc, &["rep:report", "rep:assessment"]);
        assert_eq!(
            doc.children(assessment).next().and_then(|n| doc.name(n)),
            Some("rep:reject")
        );
    }

    #[test]
    fn message_of_a_schema_finding_has_its_position_when_known() {
        let at_place = |line, column| Finding {
            line,
            column,
            ..finding(Some("cvc-x.1"), Severity::Fatal, "/a", "bad <value>")
        };
        let findings = [
            at_place(Some(3), Some(14)),
            at_place(None, None),
            Finding {
                rule: None,
                ..at_place(Some(5), None)
            },
        ];
        let sc = scenario("<name>S</name>");
        let matched = Matched {
            schema: Some(SchemaStep {
                resource: resource("Schema", "a.xsd"),
                findings: &findings,
            }),
            ..sc.matched("S")
        };
        let doc = build(Scope::Matched(matched));
        assert_eq!(
            messages(&doc, "val-xsd"),
            [
                "<rep:message id=\"val-xsd.1\" level=\"error\" lineNumber=\"3\" columnNumber=\"14\" code=\"cvc-x.1\">bad <value></rep:message>",
                "<rep:message id=\"val-xsd.2\" level=\"error\" code=\"cvc-x.1\">bad <value></rep:message>",
                "<rep:message id=\"val-xsd.3\" level=\"error\" lineNumber=\"5\" code=\"generic-error\">bad <value></rep:message>",
            ]
        );
        let step = at(&doc, &["rep:report", "rep:scenarioMatched"]);
        let xsd = doc
            .children(step)
            .find(|&n| attribute(&doc, n, "id") == Some("val-xsd"))
            .expect("val-xsd");
        assert_eq!(attribute(&doc, xsd, "valid"), Some("false"));
        assert_eq!(valid(&doc), "false");
    }

    #[test]
    fn unmatched_report_of_a_readable_document_holds_val_xml_only() {
        let doc = build(Scope::Unmatched);
        let root = at(&doc, &["rep:report"]);
        let tail = outline(&doc, root);
        let after_hash = tail
            .split_once("</rep:documentIdentification>")
            .expect("identification")
            .1;
        assert_eq!(
            after_hash.split_once("<html").expect("an explanation").0,
            "<rep:noScenarioMatched><rep:validationStepResult id=\"val-xml\" valid=\"true\"></rep:validationStepResult>\
             </rep:noScenarioMatched><rep:assessment><rep:reject><rep:explanation>"
        );
        assert_eq!(valid(&doc), "false");
    }

    #[test]
    fn unmatched_report_of_unreadable_input_holds_one_generic_error() {
        for (line, column, attributes) in [
            (Some(2), Some(7), " lineNumber=\"2\" columnNumber=\"7\""),
            (None, None, ""),
        ] {
            let doc = build(Scope::Unreadable {
                message: "mismatched <tag>",
                line,
                column,
            });
            let node = at(
                &doc,
                &[
                    "rep:report",
                    "rep:noScenarioMatched",
                    "rep:validationStepResult",
                ],
            );
            assert_eq!(
                outline(&doc, node),
                format!(
                    "<rep:validationStepResult id=\"val-xml\" valid=\"false\">\
                     <rep:message id=\"val-xml.1\" level=\"error\"{attributes} code=\"generic-error\">mismatched <tag></rep:message>\
                     </rep:validationStepResult>"
                )
            );
            assert_eq!(valid(&doc), "false");
            let assessment = at(&doc, &["rep:report", "rep:assessment"]);
            assert_eq!(
                doc.children(assessment).next().and_then(|n| doc.name(n)),
                Some("rep:reject")
            );
        }
    }

    #[test]
    fn unmatched_step_without_output_is_a_processing_error_beside_steps_with_messages() {
        let output = step(vec![asserted(Some("R"), None, None, "/", "t")]);
        let sc = scenario("<name>S</name>");
        let matched = Matched {
            steps: vec![sch("a", Some(&output)), sch("b", None)],
            ..sc.matched("S")
        };
        let doc = build(Scope::Matched(matched));
        assert_eq!(messages(&doc, "val-sch.1").len(), 1);
        assert_eq!(
            messages(&doc, "val-sch.2"),
            [
                "<rep:message id=\"val-sch.2.processing-error\" level=\"error\" xpathLocation=\"/\" code=\"PROCESSING_ERROR\">\
              The Schematron validation did not produce an SVRL result. The validation step was not completed.</rep:message>"
            ]
        );
        let scenario_matched = at(&doc, &["rep:report", "rep:scenarioMatched"]);
        let second = doc
            .children(scenario_matched)
            .find(|&n| attribute(&doc, n, "id") == Some("val-sch.2"))
            .expect("a step");
        assert_eq!(attribute(&doc, second, "valid"), Some("false"));
    }

    /// Whether an element holds a whitespace-only text node beside element children.
    fn has_layout(doc: &Document, node: NodeId) -> bool {
        let children: Vec<NodeId> = doc.children(node).collect();
        let elements = children.iter().any(|&c| doc.kind(c) == NodeKind::Element);
        let blank = |&c: &NodeId| {
            doc.kind(c) == NodeKind::Text && doc.value(c).is_some_and(|v| v.trim().is_empty())
        };
        (elements && children.iter().any(blank)) || children.iter().any(|&c| has_layout(doc, c))
    }

    #[test]
    fn serialized_report_starts_with_a_declaration_and_reads_back_without_layout() {
        let sc = scenario("<name>S</name>");
        let output = step(vec![asserted(
            Some("R"),
            None,
            None,
            "/a",
            "x < y & z ]]> \"q\" 'p' Straße €😀",
        )]);
        let findings = [finding(
            Some("cvc-a"),
            Severity::Fatal,
            "/",
            "Straße €😀 \"<&>\"",
        )];
        let matched = Matched {
            schema: Some(SchemaStep {
                resource: resource("Schema", "a.xsd"),
                findings: &findings,
            }),
            steps: vec![sch("a", Some(&output))],
            ..sc.matched("S")
        };
        let ubl = parse(
            "<Invoice xmlns=\"urn:oasis:names:specification:ubl:schema:xsd:Invoice-2\" \
             xmlns:cac=\"urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2\" \
             xmlns:cbc=\"urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2\">\
             <cac:AccountingSupplierParty><cac:Party><cac:PartyLegalEntity>\
             <cbc:RegistrationName>A&lt;B &amp; C ]]&gt; \"q\" 'p' Straße €😀</cbc:RegistrationName>\
             </cac:PartyLegalEntity></cac:Party></cac:AccountingSupplierParty></Invoice>",
        );
        let matched = Matched {
            document_data: true,
            ..matched
        };
        for (scope, parsed) in [
            (Scope::Matched(matched), Some(&ubl)),
            (Scope::Unmatched, Some(&ubl)),
            (
                Scope::Unreadable {
                    message: "a<b",
                    line: Some(1),
                    column: None,
                },
                None,
            ),
        ] {
            let doc = build_of(scope, parsed);
            let text = notar_xml::serialize(&doc);
            assert!(
                text.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"),
                "{text}"
            );
            let back = notar_xml::parse(text.as_bytes(), &notar_xml::Options::default())
                .expect("well-formed");
            assert_eq!(back, doc);
            assert!(!has_layout(&back, back.root()), "{text}");
        }
        let matched = Matched {
            document_data: true,
            ..sc.matched("S")
        };
        let doc = build_of(Scope::Matched(matched), Some(&ubl));
        let node = at(
            &doc,
            &[
                "rep:report",
                "rep:scenarioMatched",
                "rep:documentData",
                "seller",
            ],
        );
        assert_eq!(doc.string_value(node), "A<B & C ]]> \"q\" 'p' Straße €😀");
    }

    #[test]
    fn report_beyond_the_node_limit_is_a_limit_error() {
        let result = report(&input(Scope::Unmatched), 5);
        assert!(matches!(result, Err(notar_xml::Error::Limit { .. })));
    }
}
