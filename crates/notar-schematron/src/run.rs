//! Running a compiled [`Schema`] against a document, as the ISO Schematron skeleton does: per
//! active pattern, the document node and then every element and attribute in document order are
//! offered to its rules, and the first rule whose context matches a node fires on it.

use std::fmt::{self, Write as _};

use notar_xml::{Document, NodeId, NodeKind};
use notar_xpath::{
    DateTime, Duration, DynamicContext, Error, Item, Node, Sequence, effective_boolean_value,
};
use notar_xslt::Name;

use crate::schema::{self, Let, Part};
use crate::{
    ActivePattern, Assertion, DiagnosticReference, Entry, PropertyReference, Rule, Schema,
    SchematronOutput,
};

/// What a run reads besides the schema and the document.
#[derive(Clone, Default)]
pub struct RunOptions {
    /// The phase to run: a `sch:phase` id or `#ALL`. Without one the schema's `defaultPhase`
    /// applies, and without that every pattern.
    pub phase: Option<String>,
    pub current_date_time: Option<DateTime>,
    /// The timezone of values written without one, as an `xs:dayTimeDuration`.
    pub implicit_timezone: Option<Duration>,
    /// The function calls that may be active at once; `None` keeps the default of
    /// [`notar_xslt::RunOptions::max_call_depth`].
    pub max_call_depth: Option<u32>,
    /// Nodes of each temporary tree a function builds; `None` keeps the default of
    /// [`notar_xslt::RunOptions::max_nodes`].
    pub max_nodes: Option<u32>,
    /// The only source of trees for `document()`, asked with the href as evaluated and the base
    /// URI of the schema document. Without one every call fails with `FODC0002`; the answer
    /// decides which names are readable.
    pub resolver: Option<notar_xslt::Resolver>,
}

impl fmt::Debug for RunOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunOptions")
            .field("phase", &self.phase)
            .field("current_date_time", &self.current_date_time)
            .field("implicit_timezone", &self.implicit_timezone)
            .field("max_call_depth", &self.max_call_depth)
            .field("max_nodes", &self.max_nodes)
            .finish_non_exhaustive()
    }
}

/// Why a run returned no output.
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub enum RunError {
    /// The phase asked for, or the schema's default, is not one of its phases.
    UnknownPhase(String),
    /// An expression raised a dynamic or type error, ran past the step budget, or needed a date
    /// or timezone that was not supplied.
    XPath(Error),
    /// The XSLT layer under the expressions failed with anything but an XPath error or the step
    /// budget: calls nested beyond the call depth limit, a tree over a limit, or an XSLT dynamic
    /// or type error such as `XPTY0004` for a declared parameter type, `XTDE1360` from
    /// `current()` or `FODC0002` from `document()`.
    Function(notar_xslt::RunError),
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPhase(name) => write!(f, "the schema has no phase `{name}`"),
            Self::XPath(error) => error.fmt(f),
            Self::Function(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RunError {}

impl From<Error> for RunError {
    fn from(error: Error) -> Self {
        Self::XPath(error)
    }
}

impl From<notar_xslt::RunError> for RunError {
    fn from(error: notar_xslt::RunError) -> Self {
        match error {
            notar_xslt::RunError::StepBudget { .. } => Self::XPath(Error::StepBudget),
            notar_xslt::RunError::XPath(error) => Self::XPath(error),
            error => Self::Function(error),
        }
    }
}

impl Schema {
    /// Runs the patterns of the phase of `options`, else of the `defaultPhase`, else all of
    /// them. Nodes and expressions take `steps`; the unspent ones stay after a failed run too.
    ///
    /// # Errors
    ///
    /// [`RunError`] for an unknown phase, a dynamic error, a run past `steps` or a missing clock.
    pub fn run_within(
        &self,
        document: &Document,
        options: &RunOptions,
        steps: &mut u64,
    ) -> Result<SchematronOutput, RunError> {
        let phase = options
            .phase
            .as_deref()
            .or(self.default_phase.as_deref())
            .unwrap_or("#ALL");
        let patterns = self.active_patterns(phase)?;
        let mut clock = notar_xslt::RunOptions::default();
        clock.current_date_time = options.current_date_time;
        clock.implicit_timezone = options.implicit_timezone;
        if let Some(depth) = options.max_call_depth {
            clock.max_call_depth = depth;
        }
        if let Some(nodes) = options.max_nodes {
            clock.max_nodes = nodes;
        }
        clock.resolver.clone_from(&options.resolver);
        let entries =
            self.functions
                .with_functions(document, &clock, steps, |context, root, steps| {
                    let mut run = Run {
                        context,
                        steps,
                        entries: Vec::new(),
                    };
                    run.bind(&self.lets, root)?;
                    let uri = document.document_uri().unwrap_or_default();
                    for pattern in patterns {
                        run.entries.push(Entry::ActivePattern(ActivePattern {
                            id: pattern.id.clone(),
                            name: pattern.title.clone().or_else(|| pattern.id.clone()),
                            document: None,
                            documents: Some(uri.to_owned()),
                            role: pattern.role.clone(),
                        }));
                        let saved = run.bind(&pattern.lets, root)?;
                        run.visit(pattern, root)?;
                        run.restore(saved);
                    }
                    Ok(run.entries)
                })?;
        Ok(SchematronOutput {
            title: Some(self.title.clone().unwrap_or_default()),
            schema_version: Some(self.schema_version.clone().unwrap_or_default()),
            phase: (phase != "#ALL").then(|| phase.to_owned()),
            ns_prefixes: self.ns_prefixes.clone(),
            entries,
        })
    }

    fn active_patterns(&self, name: &str) -> Result<Vec<&schema::Pattern>, RunError> {
        if name == "#ALL" {
            return Ok(self.patterns.iter().collect());
        }
        let phase = self
            .phases
            .iter()
            .find(|phase| phase.id == name)
            .ok_or_else(|| RunError::UnknownPhase(name.to_owned()))?;
        let is_active = |id: &str| phase.active.iter().any(|active| active == id);
        Ok(self
            .patterns
            .iter()
            .filter(|pattern| pattern.id.as_deref().is_some_and(is_active))
            .collect())
    }
}

/// A variable's name with the value it had before a `let` bound it.
type Saved<'s, 'd> = Vec<(&'s Name, Option<Sequence<'d>>)>;

struct Run<'a, 'd> {
    context: &'a mut DynamicContext<'d>,
    steps: &'a mut u64,
    entries: Vec<Entry>,
}

impl<'d> Run<'_, 'd> {
    /// Binds `lets` in order, each seeing the ones before it, evaluated with `node` as the
    /// context item.
    fn bind<'s>(&mut self, lets: &'s [Let], node: Node<'d>) -> Result<Saved<'s, 'd>, Error> {
        let item = Item::Node(node);
        let mut saved = Vec::with_capacity(lets.len());
        for binding in lets {
            let focus = Some((&item, 1, 1));
            let value = binding
                .value
                .evaluate_with(self.context, focus, self.steps)?;
            let name = &binding.name;
            let before = self
                .context
                .bind(name.namespace.as_deref(), &name.local, value);
            saved.push((name, before));
        }
        Ok(saved)
    }

    /// Gives the variables of `saved` the values they had.
    fn restore(&mut self, saved: Saved<'_, 'd>) {
        for (name, before) in saved.into_iter().rev() {
            let namespace = name.namespace.as_deref();
            match before {
                Some(value) => self.context.bind(namespace, &name.local, value),
                None => self.context.unbind(namespace, &name.local),
            };
        }
    }

    /// Offers `pattern`'s rules the document node, then each node's attributes and child
    /// elements, depth first.
    fn visit(&mut self, pattern: &schema::Pattern, root: Node<'d>) -> Result<(), Error> {
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            charge(self.steps, 1)?;
            self.fire(pattern, node)?;
            let document = node.document();
            let id = node.id();
            let children: Vec<_> = document
                .children(id)
                .filter(|&child| document.kind(child) == NodeKind::Element)
                .collect();
            let attributes: Vec<_> = if document.kind(id) == NodeKind::Element {
                document.attributes(id).collect()
            } else {
                Vec::new()
            };
            // The stack pops attributes first, then children, each in document order.
            let later = children.iter().rev().chain(attributes.iter().rev());
            pending.extend(later.filter_map(|&next| node.at(next)));
        }
        Ok(())
    }

    /// Fires the first rule of `pattern` whose context `node` matches.
    fn fire(&mut self, pattern: &schema::Pattern, node: Node<'d>) -> Result<(), Error> {
        for rule in &pattern.rules {
            if !rule.context.matches(node, self.context, self.steps)? {
                continue;
            }
            self.entries.push(Entry::FiredRule(Rule {
                context: rule.context_text.trim_matches(XML_SPACE).to_owned(),
                flag: None,
                role: rule.role.clone(),
            }));
            let saved = self.bind(&rule.lets, node)?;
            for assertion in &rule.assertions {
                self.check(assertion, node)?;
            }
            self.restore(saved);
            return Ok(());
        }
        Ok(())
    }

    /// Writes the finding of an assertion that fails, or of a report that holds.
    fn check(&mut self, assertion: &schema::Assertion, node: Node<'d>) -> Result<(), Error> {
        let item = Item::Node(node);
        let focus = Some((&item, 1, 1));
        let value = assertion
            .test
            .evaluate_with(self.context, focus, self.steps)?;
        if effective_boolean_value(&value)? != assertion.report {
            return Ok(());
        }
        let mut diagnostic_references = Vec::new();
        for diagnostic in &assertion.diagnostics {
            diagnostic_references.push(DiagnosticReference {
                diagnostic: diagnostic.id.clone(),
                text: expand(&diagnostic.message, node, self.context, self.steps)?,
            });
        }
        let mut property_references = Vec::new();
        for property in &assertion.properties {
            property_references.push(PropertyReference {
                property: property.id.clone(),
                role: property.role.clone(),
                scheme: property.scheme.clone(),
                text: expand(&property.message, node, self.context, self.steps)?,
            });
        }
        let finding = Assertion {
            id: assertion.id.clone(),
            flag: assertion.flag.clone(),
            location: location(node, self.steps)?,
            test: collapse(&assertion.test_text),
            role: assertion.role.clone(),
            diagnostic_references,
            property_references,
            text: expand(&assertion.message, node, self.context, self.steps)?,
        };
        self.entries.push(if assertion.report {
            Entry::SuccessfulReport(finding)
        } else {
            Entry::FailedAssert(finding)
        });
        Ok(())
    }
}

/// The white space characters of XML.
const XML_SPACE: [char; 4] = [' ', '\t', '\n', '\r'];

/// `text` as `normalize-space` gives it: its words joined by single spaces. The skeleton writes
/// a test so, and a context with its outer white space removed only.
fn collapse(text: &str) -> String {
    let words: Vec<&str> = text
        .split(XML_SPACE)
        .filter(|word| !word.is_empty())
        .collect();
    words.join(" ")
}

fn charge(steps: &mut u64, count: u64) -> Result<(), Error> {
    *steps = steps.checked_sub(count).ok_or(Error::StepBudget)?;
    Ok(())
}

/// The text of `parts` for the rule context `node`: `value-of` as `xsl:value-of` writes it, a
/// sequence atomized and joined by spaces, and `name` as `name()` of the context node or of the
/// one node its `path` selects (empty for none).
fn expand<'d>(
    parts: &[Part],
    node: Node<'d>,
    context: &DynamicContext<'d>,
    steps: &mut u64,
) -> Result<String, Error> {
    let item = Item::Node(node);
    let focus = Some((&item, 1, 1));
    let name = |node: Node| {
        node.document()
            .name(node.id())
            .unwrap_or_default()
            .to_owned()
    };
    let mut text = String::new();
    for part in parts {
        match part {
            Part::Text(literal) => text.push_str(literal),
            Part::ValueOf(select) => {
                let values = select.evaluate_with(context, focus, steps)?;
                let values: Vec<_> = values.iter().map(|v| v.atomize().to_string()).collect();
                text.push_str(&values.join(" "));
            }
            Part::Name(None) => text.push_str(&name(node)),
            Part::Name(Some(path)) => match &path.evaluate_with(context, focus, steps)?[..] {
                [] => {}
                [Item::Node(named)] => text.push_str(&name(*named)),
                _ => return Err(Error::ArgumentType),
            },
        }
    }
    Ok(text)
}

/// Where `node` is, as the skeleton writes it: the path of an element, of the document element
/// for the document node, and the string value of anything else.
fn location(node: Node, steps: &mut u64) -> Result<String, Error> {
    let document = node.document();
    let element = match document.kind(node.id()) {
        NodeKind::Element => node.id(),
        NodeKind::Document => {
            let mut children = document.children(node.id());
            match children.find(|&child| document.kind(child) == NodeKind::Element) {
                Some(element) => element,
                None => return Ok(String::new()),
            }
        }
        _ => return Ok(document.string_value(node.id()).into_owned()),
    };
    let mut chain = vec![element];
    while let Some(parent) = document.parent(chain[chain.len() - 1]) {
        if document.kind(parent) != NodeKind::Element {
            break;
        }
        chain.push(parent);
    }
    let mut path = String::new();
    for &id in chain.iter().rev() {
        let local = document.local_name(id).unwrap_or_default();
        path.push('/');
        match document.namespace_uri(id) {
            None => path.push_str(document.name(id).unwrap_or_default()),
            Some(uri) => write!(path, "*:{local}[namespace-uri()='{uri}']").expect("a string"),
        }
        let before = same_name_before(document, id, steps)?;
        write!(path, "[{}]", before + 1).expect("a string");
    }
    Ok(path)
}

/// How many siblings before `element` have its local name and namespace.
fn same_name_before(document: &Document, element: NodeId, steps: &mut u64) -> Result<usize, Error> {
    let Some(parent) = document.parent(element) else {
        return Ok(0);
    };
    let same = |other: NodeId| {
        document.kind(other) == NodeKind::Element
            && document.local_name(other) == document.local_name(element)
            && document.namespace_uri(other) == document.namespace_uri(element)
    };
    let mut count = 0;
    for sibling in document
        .children(parent)
        .take_while(|&other| other != element)
    {
        charge(steps, 1)?;
        count += usize::from(same(sibling));
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use notar_xml::Options;

    use super::*;
    use crate::Resolver;

    fn parse(text: &str) -> Document {
        notar_xml::parse(text.as_bytes(), &Options::default()).expect("well-formed")
    }

    #[test]
    fn run_diagnostic_text() {
        let text = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" queryBinding="xslt2">
            <pattern id="p"><rule context="item">
              <assert test="false()" diagnostics="d">m</assert>
            </rule></pattern>
            <diagnostics><diagnostic id="d">got <value-of select="@*"/> in <name/> of <name path=".."/></diagnostic></diagnostics>
          </schema>"#;
        let none: Resolver = Arc::new(|_: &str, _: Option<&str>| None);
        let schema = Schema::load(&parse(text), &none).expect("loads");
        let diagnostic = &schema.patterns[0].rules[0].assertions[0].diagnostics[0];

        let document = parse(r#"<r><item a="1"/><other/><item a="2" b="3"/></r>"#);
        let context = DynamicContext::default();
        let root = context.add_document(&document);
        let element = document.children(document.root()).next().expect("r");
        let mut texts = Vec::new();
        for child in document.children(element) {
            let node = root.at(child).expect("a node");
            if document.local_name(child) == Some("item") {
                let mut steps = 1000;
                texts.push(expand(&diagnostic.message, node, &context, &mut steps).expect("text"));
            }
        }
        assert_eq!(texts, ["got 1 in item of r", "got 2 3 in item of r"]);
    }
}
