//! The walk over a scenario file in the order of the schema's content models. Whatever the
//! walk does not take is refused.

use std::collections::{BTreeSet, VecDeque};

use notar_xml::{Document, NodeId, NodeKind, Options, Position};
use notar_xpath::{StaticContext, StaticError, StaticErrorKind, UnknownFunction};

use crate::{Error, Report, Resource, Scenario, ScenarioSet, XPath};

const NAMESPACE: &str = "http://www.xoev.de/de/validator/framework/1/scenarios";

/// The white space of XML.
const SPACE: [char; 4] = [' ', '\t', '\r', '\n'];

impl ScenarioSet {
    /// Reads a scenario file and compiles every `match` and `acceptMatch` under the
    /// namespaces of its scenario.
    ///
    /// # Errors
    ///
    /// [`Error::Defective`] for input that is not well-formed, declares a document type or
    /// exceeds a parse limit, for anything outside the content model of the format, for a
    /// framework version other than 1, for `psvi="true"`, for two scenarios of one name and for
    /// an expression that does not compile.
    pub fn read(bytes: &[u8]) -> Result<Self, Error> {
        let document = notar_xml::parse(bytes, &Options::default()).map_err(unparsed)?;
        scenario_set(document)
    }
}

pub(crate) fn root_element(document: &Document) -> NodeId {
    document
        .children(document.root())
        .find(|&n| document.kind(n) == NodeKind::Element)
        .expect("a parsed document has a root element")
}

/// The namespaces of the function library: a call of a function they lack is an engine gap.
const FUNCTION_NAMESPACES: [&str; 4] = [
    "http://www.w3.org/2005/xpath-functions",
    "http://www.w3.org/2005/xpath-functions/math",
    "http://www.w3.org/2005/xpath-functions/map",
    "http://www.w3.org/2005/xpath-functions/array",
];

/// The construct `error` refuses because the engine lacks it, `None` for any other error: a form
/// of the grammar that is not evaluated, or a library function that is not provided.
pub(crate) fn engine_gap(error: &StaticError) -> Option<String> {
    match error.kind() {
        StaticErrorKind::Unsupported(construct) => Some(construct.to_string()),
        StaticErrorKind::UnknownFunction(function) => {
            let namespace = function.namespace.as_deref()?;
            FUNCTION_NAMESPACES.contains(&namespace).then(|| {
                let UnknownFunction { local, arity, .. } = &**function;
                format!("Q{{{namespace}}}{local}#{arity}")
            })
        }
        _ => None,
    }
}

pub(crate) fn unparsed(error: notar_xml::Error) -> Error {
    let position = match error {
        notar_xml::Error::WellFormedness { position, .. }
        | notar_xml::Error::Doctype { position } => Some(position),
        notar_xml::Error::Limit { position, .. } => position,
        _ => None,
    };
    let mut message = error.to_string();
    // The parser's text starts with the position, which `Error` writes itself.
    if let Some(Position { line, column }) = position
        && let Some(rest) = message.strip_prefix(&format!("{line}:{column}: "))
    {
        message = rest.to_owned();
    }
    Error::Defective { position, message }
}

pub(crate) fn defective(document: &Document, node: NodeId, message: String) -> Error {
    Error::Defective {
        position: document.position(node),
        message,
    }
}

pub(crate) fn local(document: &Document, node: NodeId) -> &str {
    document
        .local_name(node)
        .expect("elements and attributes have a local name")
}

pub(crate) fn find_attribute(document: &Document, element: NodeId, name: &str) -> Option<NodeId> {
    document
        .attributes(element)
        .find(|&a| document.namespace_uri(a).is_none() && local(document, a) == name)
}

/// The required attribute `name` and its value.
pub(crate) fn attribute<'d>(
    document: &'d Document,
    element: NodeId,
    name: &str,
) -> Result<(NodeId, &'d str), Error> {
    let Some(node) = find_attribute(document, element, name) else {
        let element_name = local(document, element);
        let message = format!("element {element_name} lacks the attribute {name}");
        return Err(defective(document, element, message));
    };
    let value = document.value(node).expect("an attribute has a value");
    Ok((node, value))
}

fn check_attributes(document: &Document, element: NodeId, allowed: &[&str]) -> Result<(), Error> {
    for node in document.attributes(element) {
        let name = local(document, node);
        if document.namespace_uri(node).is_some() || !allowed.contains(&name) {
            let element = local(document, element);
            let message = format!("unknown attribute {name} on element {element}");
            return Err(defective(document, node, message));
        }
    }
    Ok(())
}

/// The text of an element of text-only content.
pub(crate) fn text(
    document: &Document,
    element: NodeId,
    attributes: &[&str],
) -> Result<String, Error> {
    check_attributes(document, element, attributes)?;
    if let Some(child) = document
        .children(element)
        .find(|&n| document.kind(n) == NodeKind::Element)
    {
        let (child_name, name) = (local(document, child), local(document, element));
        let message = format!("element {child_name} in element {name}, which holds text only");
        return Err(defective(document, child, message));
    }
    Ok(document.string_value(element).into_owned())
}

/// The white space collapse of `xs:token` and `xs:anyURI`.
pub(crate) fn collapse(text: &str) -> String {
    let words: Vec<&str> = text.split(SPACE).filter(|word| !word.is_empty()).collect();
    words.join(" ")
}

fn token(document: &Document, element: NodeId) -> Result<String, Error> {
    Ok(collapse(&text(document, element, &[])?))
}

/// The child elements of an element of element-only content, taken from the front.
pub(crate) struct Content<'d> {
    document: &'d Document,
    parent: NodeId,
    rest: VecDeque<NodeId>,
}

impl<'d> Content<'d> {
    /// [`Content::of`] for the elements of the scenario format.
    fn new(
        document: &'d Document,
        parent: NodeId,
        attributes: &[&str],
        names: &[&str],
    ) -> Result<Self, Error> {
        Self::of(document, parent, Some(NAMESPACE), attributes, names)
    }

    /// Refuses text, an attribute not in `attributes` and a child element not in `names` of
    /// `namespace`.
    pub(crate) fn of(
        document: &'d Document,
        parent: NodeId,
        namespace: Option<&str>,
        attributes: &[&str],
        names: &[&str],
    ) -> Result<Self, Error> {
        check_attributes(document, parent, attributes)?;
        let parent_name = local(document, parent);
        let mut rest = VecDeque::new();
        for child in document.children(parent) {
            match document.kind(child) {
                NodeKind::Element => {
                    let name = local(document, child);
                    if document.namespace_uri(child) != namespace || !names.contains(&name) {
                        let message = format!("unknown element {name} in element {parent_name}");
                        return Err(defective(document, child, message));
                    }
                    rest.push_back(child);
                }
                NodeKind::Text if !document.string_value(child).trim_matches(SPACE).is_empty() => {
                    let message = format!("text in element {parent_name}");
                    return Err(defective(document, child, message));
                }
                _ => {}
            }
        }
        Ok(Self {
            document,
            parent,
            rest,
        })
    }

    pub(crate) fn optional(&mut self, name: &str) -> Option<NodeId> {
        let next = *self.rest.front()?;
        if local(self.document, next) != name {
            return None;
        }
        self.rest.pop_front()
    }

    pub(crate) fn required(&mut self, name: &str) -> Result<NodeId, Error> {
        if let Some(element) = self.optional(name) {
            return Ok(element);
        }
        let document = self.document;
        match self.rest.front() {
            Some(&next) if self.rest.iter().any(|&e| local(document, e) == name) => {
                let found = local(document, next);
                let message = format!("element {found} is out of order: {name} comes first");
                Err(defective(document, next, message))
            }
            _ => {
                let parent = local(document, self.parent);
                let message = format!("element {parent} lacks the element {name}");
                Err(defective(document, self.parent, message))
            }
        }
    }

    pub(crate) fn many(&mut self, name: &str) -> Vec<NodeId> {
        std::iter::from_fn(|| self.optional(name)).collect()
    }

    pub(crate) fn one_or_more(&mut self, name: &str) -> Result<Vec<NodeId>, Error> {
        let mut elements = vec![self.required(name)?];
        elements.extend(self.many(name));
        Ok(elements)
    }

    pub(crate) fn finish(self) -> Result<(), Error> {
        let Some(&next) = self.rest.front() else {
            return Ok(());
        };
        let name = local(self.document, next);
        let message = format!("element {name} is out of order or repeated");
        Err(defective(self.document, next, message))
    }
}

fn scenario_set(file: Document) -> Result<ScenarioSet, Error> {
    let document = &file;
    let root = root_element(document);
    let name = local(document, root);
    if document.namespace_uri(root) != Some(NAMESPACE) || name != "scenarios" {
        let message = format!("root element {name} is not scenarios in {NAMESPACE}");
        return Err(defective(document, root, message));
    }
    let names = [
        "name",
        "author",
        "date",
        "description",
        "scenario",
        "noScenarioReport",
    ];
    let mut content = Content::new(document, root, &["frameworkVersion"], &names)?;
    let (node, version) = attribute(document, root, "frameworkVersion")?;
    if version.split('.').next() != Some("1") {
        let message = format!("frameworkVersion {version}: only major version 1 is read");
        return Err(defective(document, node, message));
    }
    let name = token(document, content.required("name")?)?;
    let author = content
        .optional("author")
        .map(|e| token(document, e))
        .transpose()?;
    let date = token(document, content.required("date")?)?;
    let description = paragraphs(document, content.required("description")?)?;
    let mut seen = BTreeSet::new();
    let scenarios = content
        .one_or_more("scenario")?
        .into_iter()
        .map(|element| scenario(document, element, &mut seen))
        .collect::<Result<_, _>>()?;
    let report = content.required("noScenarioReport")?;
    let no_scenario_report = only_resource(document, report, &[])?;
    content.finish()?;
    Ok(ScenarioSet {
        name,
        author,
        date,
        description,
        scenarios,
        no_scenario_report,
        document: file,
    })
}

/// The `p` texts of a `description`; its lists are checked and left out.
fn paragraphs(document: &Document, element: NodeId) -> Result<Vec<String>, Error> {
    let content = Content::new(document, element, &[], &["p", "ol", "ul"])?;
    if content.rest.is_empty() {
        let message = "element description lacks p, ol or ul".to_owned();
        return Err(defective(document, element, message));
    }
    let mut paragraphs = Vec::new();
    for child in content.rest {
        if local(document, child) == "p" {
            paragraphs.push(text(document, child, &[])?);
        } else {
            let mut list = Content::new(document, child, &[], &["li"])?;
            for item in list.one_or_more("li")? {
                text(document, item, &[])?;
            }
            list.finish()?;
        }
    }
    Ok(paragraphs)
}

fn resource(document: &Document, element: NodeId) -> Result<Resource, Error> {
    let mut content = Content::new(document, element, &[], &["name", "location"])?;
    let name = token(document, content.required("name")?)?;
    let location = token(document, content.required("location")?)?;
    content.finish()?;
    Ok(Resource { name, location })
}

/// The resource of an element that holds exactly one.
fn only_resource(
    document: &Document,
    element: NodeId,
    attributes: &[&str],
) -> Result<Resource, Error> {
    let mut content = Content::new(document, element, attributes, &["resource"])?;
    let found = resource(document, content.required("resource")?)?;
    content.finish()?;
    Ok(found)
}

fn schematron(document: &Document, element: NodeId) -> Result<Resource, Error> {
    let found = only_resource(document, element, &["psvi"])?;
    if let Some(node) = find_attribute(document, element, "psvi") {
        let value = collapse(&document.string_value(node));
        let problem = match value.as_str() {
            "false" | "0" => return Ok(found),
            "true" | "1" => "is not supported",
            _ => "is no boolean",
        };
        return Err(defective(
            document,
            node,
            format!("psvi={value:?} {problem}"),
        ));
    }
    Ok(found)
}

fn report(document: &Document, element: NodeId) -> Result<Report, Error> {
    let names = ["resource", "customLevel"];
    let mut content = Content::new(document, element, &[], &names)?;
    let resource = resource(document, content.required("resource")?)?;
    let mut custom_levels = Vec::new();
    for custom in content.many("customLevel") {
        let rules = text(document, custom, &["level"])?;
        let (node, level) = attribute(document, custom, "level")?;
        let level = collapse(level);
        if !matches!(level.as_str(), "error" | "warning" | "information") {
            let message = format!("level {level:?} is not error, warning or information");
            return Err(defective(document, node, message));
        }
        custom_levels.extend(
            rules
                .split(SPACE)
                .filter(|rule| !rule.is_empty())
                .map(|rule| (rule.to_owned(), level.clone())),
        );
    }
    content.finish()?;
    Ok(Report {
        resource,
        custom_levels,
    })
}

fn scenario(
    document: &Document,
    element: NodeId,
    seen: &mut BTreeSet<String>,
) -> Result<Scenario, Error> {
    let names = [
        "name",
        "description",
        "namespace",
        "match",
        "validateWithXmlSchema",
        "validateWithSchematron",
        "createReport",
        "acceptMatch",
    ];
    let mut content = Content::new(document, element, &[], &names)?;
    let name_element = content.required("name")?;
    let name = token(document, name_element)?;
    if !seen.insert(name.clone()) {
        let message = format!("element name: a second scenario named {name:?}");
        return Err(defective(document, name_element, message));
    }
    let description = content
        .optional("description")
        .map(|e| paragraphs(document, e))
        .transpose()?
        .unwrap_or_default();
    let mut namespaces = Vec::new();
    for namespace in content.many("namespace") {
        let uri = collapse(&text(document, namespace, &["prefix"])?);
        let (_, prefix) = attribute(document, namespace, "prefix")?;
        namespaces.push((prefix.to_owned(), uri));
    }
    let match_element = content.required("match")?;
    let schema = content.required("validateWithXmlSchema")?;
    let mut resources = Content::new(document, schema, &[], &["resource"])?;
    let schemas = resources
        .one_or_more("resource")?
        .into_iter()
        .map(|e| resource(document, e))
        .collect::<Result<_, _>>()?;
    resources.finish()?;
    let schematrons = content
        .many("validateWithSchematron")
        .into_iter()
        .map(|e| schematron(document, e))
        .collect::<Result<_, _>>()?;
    let report = content
        .optional("createReport")
        .map(|e| report(document, e))
        .transpose()?;
    let accept_element = content.optional("acceptMatch");
    content.finish()?;

    let mut context = StaticContext::default();
    for (prefix, uri) in &namespaces {
        context.declare_namespace(prefix, uri);
    }
    let compile = |element: NodeId| {
        let written = text(document, element, &[])?;
        let written = written.trim_matches(SPACE);
        match context.compile(written) {
            Ok(expression) => Ok(XPath {
                text: written.to_owned(),
                expression,
            }),
            Err(error) => {
                if let Some(construct) = engine_gap(&error) {
                    let position = document.position(element);
                    return Err(Error::Unsupported {
                        position,
                        construct,
                    });
                }
                let kind = local(document, element);
                let code = error.code().map(|c| format!("{c} ")).unwrap_or_default();
                let message = format!("scenario {name:?}: {kind}: {code}{error}");
                Err(defective(document, element, message))
            }
        }
    };
    let matcher = compile(match_element)?;
    let accept = accept_element.map(compile).transpose()?;
    Ok(Scenario {
        element,
        name,
        description,
        namespaces,
        matcher,
        schemas,
        schematrons,
        report,
        accept,
    })
}
