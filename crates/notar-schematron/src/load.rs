//! Reading a Schematron source: the includes are assembled into one tree of the supported
//! elements, which is then resolved and compiled.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use notar_xml::{Document, NodeId, NodeKind, Position};
use notar_xpath::{EQName, ExprKind, Expression, StaticContext, StaticError};
use notar_xslt::{Name, PatternError, Resolver, Stylesheet};

use crate::NsPrefix;
use crate::schema::{Assertion, Diagnostic, Let, Part, Pattern, Phase, Property, Rule, Schema};

const SCHEMATRON: &str = "http://purl.oclc.org/dsdl/schematron";
const XSLT: &str = "http://www.w3.org/1999/XSL/Transform";

/// The longest chain of includes followed.
const MAX_INCLUDE_DEPTH: usize = 16;
/// The includes one load follows in total, which bounds documents that include others many times.
const MAX_INCLUDES: usize = 1000;

/// A Schematron element of the supported set.
struct Shape {
    name: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
    children: &'static [&'static str],
    /// Whether it holds text.
    text: bool,
}

const fn shape(
    name: &'static str,
    required: &'static [&'static str],
    optional: &'static [&'static str],
    children: &'static [&'static str],
    text: bool,
) -> Shape {
    Shape {
        name,
        required,
        optional,
        children,
        text,
    }
}

/// `sch:include` stands wherever the element it brings in does, so no element lists it.
const INCLUDE: Shape = shape("include", &["href"], &[], &[], false);

const ASSERTION: &[&str] = &["id", "flag", "diagnostics", "properties", "role", "subject"];
const MESSAGE: &[&str] = &["value-of", "name"];

const SHAPES: &[Shape] = &[
    shape(
        "schema",
        &["queryBinding"],
        &["schemaVersion", "defaultPhase"],
        &[
            "title",
            "ns",
            "let",
            "phase",
            "pattern",
            "diagnostics",
            "properties",
        ],
        false,
    ),
    shape("title", &[], &[], &[], true),
    shape("ns", &["prefix", "uri"], &[], &[], false),
    shape("let", &["name", "value"], &[], &[], false),
    shape("phase", &["id"], &[], &["active"], false),
    shape("active", &["pattern"], &[], &[], false),
    shape(
        "pattern",
        &[],
        &["id", "abstract", "is-a", "role"],
        &["title", "let", "rule", "param"],
        false,
    ),
    shape("param", &["name", "value"], &[], &[], false),
    shape(
        "rule",
        &[],
        &["context", "flag", "abstract", "id", "role", "subject"],
        &["let", "assert", "report", "extends"],
        false,
    ),
    shape("assert", &["test"], ASSERTION, MESSAGE, true),
    shape("report", &["test"], ASSERTION, MESSAGE, true),
    shape("value-of", &["select"], &[], &[], false),
    shape("name", &[], &["path"], &[], false),
    shape("extends", &["rule"], &[], &[], false),
    shape("diagnostics", &[], &[], &["diagnostic"], false),
    shape("diagnostic", &["id"], &[], MESSAGE, true),
    shape("properties", &[], &[], &["property"], false),
    shape("property", &["id"], &["role", "scheme"], MESSAGE, true),
];

/// Why a schema was refused, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadError {
    pub kind: LoadErrorKind,
    /// `None` for a tree without source positions.
    pub position: Option<Position>,
    /// The base URI of the document the fault is in.
    pub base_uri: Option<String>,
}

/// The reason of a [`LoadError`]. Elements and attributes are named as written, except that an
/// element of the XSLT namespace is named `xsl:`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoadErrorKind {
    /// A document without a document element.
    NoElement,
    /// An element outside the supported set, or one of it where it is not allowed.
    Element(String),
    /// Text where none is allowed.
    Text { element: String },
    /// An attribute its element does not take.
    Attribute { element: String, attribute: String },
    /// An element without an attribute it needs.
    MissingAttribute {
        element: String,
        attribute: &'static str,
    },
    /// An attribute value outside the supported set.
    Value {
        element: String,
        attribute: String,
        value: String,
    },
    /// An href the resolver supplies no document for.
    UnresolvedInclude(String),
    /// The href that includes a document which is being included.
    IncludeCycle(String),
    /// The href that makes a chain of includes too long.
    IncludeDepth(String),
    /// The first href beyond the number of includes a schema may have.
    IncludeCount(String),
    /// An id nothing of the kind `element/@attribute` refers to has.
    UnknownReference {
        element: String,
        attribute: String,
        id: String,
    },
    /// An abstract rule a rule extends twice, directly or through other abstract rules.
    ExtendsRepeated(String),
    /// A name or id declared twice in one scope.
    Duplicate(String),
    /// A rule context that is no match pattern of the supported subset.
    Pattern {
        element: String,
        attribute: String,
        pattern: String,
    },
    /// A static error of an XPath expression. The span of `error` is within `expression`, except
    /// in a rule context, where it is within the predicate or variable at fault.
    Expression {
        element: String,
        attribute: String,
        expression: String,
        error: StaticError,
    },
    /// An `xsl:function` outside the XSLT subset or with a static error, worded as the XSLT
    /// compiler words it.
    Xslt(notar_xslt::ErrorKind),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(base) = &self.base_uri {
            write!(f, "{base}:")?;
        }
        if let Some(Position { line, column }) = self.position {
            write!(f, "{line}:{column}:")?;
        }
        if self.base_uri.is_some() || self.position.is_some() {
            f.write_str(" ")?;
        }
        match &self.kind {
            LoadErrorKind::NoElement => f.write_str("the document has no element"),
            LoadErrorKind::Element(element) => write!(f, "{element} is not allowed here"),
            LoadErrorKind::Text { element } => write!(f, "text is not allowed in {element}"),
            LoadErrorKind::Attribute { element, attribute } => {
                write!(f, "{element} takes no attribute {attribute} here")
            }
            LoadErrorKind::MissingAttribute { element, attribute } => {
                write!(f, "{element} needs the attribute {attribute}")
            }
            LoadErrorKind::Value {
                element,
                attribute,
                value,
            } => write!(f, "{element}/@{attribute} cannot be `{value}`"),
            LoadErrorKind::UnresolvedInclude(href) => write!(f, "cannot include `{href}`"),
            LoadErrorKind::IncludeCycle(href) => {
                write!(f, "including `{href}` closes an include cycle")
            }
            LoadErrorKind::IncludeDepth(href) => write!(
                f,
                "including `{href}` nests deeper than {MAX_INCLUDE_DEPTH} includes"
            ),
            LoadErrorKind::IncludeCount(href) => write!(
                f,
                "including `{href}` exceeds {MAX_INCLUDES} includes in one schema"
            ),
            LoadErrorKind::UnknownReference {
                element,
                attribute,
                id,
            } => write!(f, "{element}/@{attribute}: nothing is named {id}"),
            LoadErrorKind::ExtendsRepeated(id) => {
                write!(f, "the abstract rule {id} is extended twice")
            }
            LoadErrorKind::Duplicate(name) => write!(f, "{name} is declared twice"),
            LoadErrorKind::Pattern {
                element,
                attribute,
                pattern,
            } => write!(f, "{element}/@{attribute}: unsupported pattern `{pattern}`"),
            LoadErrorKind::Expression {
                element,
                attribute,
                expression,
                error,
            } => write!(f, "{element}/@{attribute}: {error} in `{expression}`"),
            LoadErrorKind::Xslt(kind) => {
                let error = notar_xslt::CompileError {
                    kind: kind.clone(),
                    position: None,
                };
                error.fmt(f)
            }
        }
    }
}

impl std::error::Error for LoadError {}

/// Where an element stands: `order` counts the nodes in document order across includes.
#[derive(Clone)]
struct At {
    order: u32,
    position: Option<Position>,
    base: Option<Rc<str>>,
}

/// A supported element with the includes below it resolved.
struct Element {
    name: &'static str,
    written: String,
    at: At,
    attributes: BTreeMap<&'static str, String>,
    content: Vec<Content>,
}

enum Content {
    Element(Element),
    Text(String),
}

impl Element {
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes.get(name).map(String::as_str)
    }

    fn elements(&self) -> impl Iterator<Item = &Element> {
        self.content.iter().filter_map(|content| match content {
            Content::Element(element) => Some(element),
            Content::Text(_) => None,
        })
    }

    fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> {
        self.elements().filter(move |element| element.name == name)
    }

    fn text(&self) -> String {
        let texts = self.content.iter().filter_map(|content| match content {
            Content::Text(text) => Some(text.as_str()),
            Content::Element(_) => None,
        });
        texts.collect()
    }
}

/// What a rule or assertion may refer to by id.
#[derive(Default)]
struct Globals<'e> {
    abstract_patterns: BTreeMap<&'e str, &'e Element>,
    abstract_rules: BTreeMap<&'e str, &'e Element>,
    diagnostics: BTreeMap<&'e str, &'e Element>,
    properties: BTreeMap<&'e str, &'e Element>,
}

/// The parameters of the abstract pattern being instantiated.
type Params<'e> = BTreeMap<&'e str, &'e str>;

/// `text` with each `$name` of a parameter replaced by its value.
fn substitute(text: &str, params: &Params) -> String {
    let mut parts = text.split('$');
    let mut result = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part
            .find(|c| c == ':' || !notar_xml::is_name_char(c))
            .unwrap_or(part.len());
        let (name, rest) = part.split_at(end);
        match params.get(name) {
            Some(value) => result.push_str(value),
            None => {
                result.push('$');
                result.push_str(name);
            }
        }
        result.push_str(rest);
    }
    result
}

/// The expanded name a `let` declares; `None` for no variable name or an unbound prefix.
fn variable_name(written: &str, prefixes: &BTreeMap<String, String>) -> Option<Name> {
    let reference = notar_xpath::parse(&format!("${}", written.trim())).ok()?;
    let ExprKind::Variable(name) = reference.kind else {
        return None;
    };
    let (namespace, local) = match name {
        EQName::QName { prefix, local } => match prefix {
            Some(prefix) => (Some(prefixes.get(&prefix)?.clone()), local),
            None => (None, local),
        },
        EQName::Uri { uri, local } => (Some(uri).filter(|uri| !uri.is_empty()), local),
    };
    Some(Name { namespace, local })
}

/// The value of `text` if it is one string literal.
fn string_literal(text: &str) -> Option<String> {
    match notar_xpath::parse(text).ok()?.kind {
        ExprKind::String(value) => Some(value),
        _ => None,
    }
}

fn document_element(document: &Document) -> Option<NodeId> {
    let mut children = document.children(document.root());
    children.find(|&child| document.kind(child) == NodeKind::Element)
}

struct Loader<'r> {
    resolver: &'r Resolver,
    errors: Vec<(u32, LoadError)>,
    order: u32,
    includes: usize,
    /// The documents being read, the outermost first, with their base URIs.
    chain: Vec<(*const Document, Option<String>)>,
    /// Where the first `xsl:function` of the main document stands, which orders the errors of
    /// the functions.
    first_function: Option<u32>,
    /// The bindings of `sch:ns` and the predeclared prefixes.
    prefixes: BTreeMap<String, String>,
}

impl Loader<'_> {
    fn report(&mut self, at: &At, kind: LoadErrorKind) {
        let error = LoadError {
            kind,
            position: at.position,
            base_uri: at.base.as_deref().map(str::to_owned),
        };
        self.errors.push((at.order, error));
    }

    fn at(&mut self, document: &Document, node: NodeId) -> At {
        self.order += 1;
        At {
            order: self.order,
            position: document.position(node),
            base: document.base_uri().map(Rc::from),
        }
    }

    /// The element at `node`, `None` where it is refused. `parent` is `None` for the document
    /// element of the schema.
    fn element(
        &mut self,
        document: &Document,
        node: NodeId,
        parent: Option<&Shape>,
    ) -> Option<Element> {
        let at = self.at(document, node);
        let namespace = document.namespace_uri(node);
        let local = document.local_name(node).unwrap_or_default();
        let schematron = namespace == Some(SCHEMATRON);
        if let Some(parent) = parent
            && schematron
            && local == INCLUDE.name
            && parent.name != INCLUDE.name
        {
            return self.include(document, node, at, parent);
        }
        let shape = SHAPES.iter().find(|shape| {
            schematron
                && shape.name == local
                && parent.map_or(local == "schema", |parent| parent.children.contains(&local))
        });
        if let Some(shape) = shape {
            return Some(self.read(document, node, at, shape));
        }
        let written = if namespace == Some(XSLT) {
            // The functions of the main document are compiled by `schema`.
            let own = parent.is_some_and(|parent| parent.name == "schema") && self.chain.len() == 1;
            if local == "function" && own {
                self.first_function.get_or_insert(at.order);
                return None;
            }
            format!("xsl:{local}")
        } else {
            document.name(node).unwrap_or_default().to_owned()
        };
        self.report(&at, LoadErrorKind::Element(written));
        None
    }

    fn read(&mut self, document: &Document, node: NodeId, at: At, shape: &Shape) -> Element {
        let written = document.name(node).unwrap_or_default().to_owned();
        let mut attributes = BTreeMap::new();
        for attribute in document.attributes(node) {
            let local = document.local_name(attribute).unwrap_or_default();
            // It governs the literal result elements of an XSLT output, which a run writes none of.
            if shape.name == "schema"
                && local == "exclude-result-prefixes"
                && document.namespace_uri(attribute) == Some(XSLT)
            {
                continue;
            }
            let mut known = shape.required.iter().chain(shape.optional);
            match known.find(|&&name| name == local) {
                Some(&name) if document.namespace_uri(attribute).is_none() => {
                    let value = document.value(attribute).unwrap_or_default();
                    attributes.insert(name, value.to_owned());
                }
                _ => {
                    let kind = LoadErrorKind::Attribute {
                        element: written.clone(),
                        attribute: document.name(attribute).unwrap_or_default().to_owned(),
                    };
                    self.report(&at, kind);
                }
            }
        }
        for &attribute in shape.required {
            if !attributes.contains_key(attribute) {
                let element = written.clone();
                self.report(&at, LoadErrorKind::MissingAttribute { element, attribute });
            }
        }
        let mut content = Vec::new();
        for child in document.children(node) {
            match document.kind(child) {
                NodeKind::Element => {
                    let element = self.element(document, child, Some(shape));
                    content.extend(element.map(Content::Element));
                }
                NodeKind::Text => {
                    let value = document.value(child).unwrap_or_default();
                    if shape.text {
                        // A comment splits a text in two.
                        match content.last_mut() {
                            Some(Content::Text(text)) => text.push_str(value),
                            _ => content.push(Content::Text(value.to_owned())),
                        }
                    } else if !value.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
                        let mut place = self.at(document, child);
                        place.position = place.position.or(at.position);
                        let element = written.clone();
                        self.report(&place, LoadErrorKind::Text { element });
                    }
                }
                _ => {}
            }
        }
        Element {
            name: shape.name,
            written,
            at,
            attributes,
            content,
        }
    }

    /// The element the include at `node` stands for.
    fn include(
        &mut self,
        document: &Document,
        node: NodeId,
        at: At,
        parent: &Shape,
    ) -> Option<Element> {
        let include = self.read(document, node, at, &INCLUDE);
        let href = include.attribute("href")?;
        let refuse = |kind: fn(String) -> LoadErrorKind| kind(href.to_owned());
        if self.chain.len() > MAX_INCLUDE_DEPTH {
            self.report(&include.at, refuse(LoadErrorKind::IncludeDepth));
            return None;
        }
        self.includes += 1;
        if self.includes > MAX_INCLUDES {
            if self.includes == MAX_INCLUDES + 1 {
                self.report(&include.at, refuse(LoadErrorKind::IncludeCount));
            }
            return None;
        }
        let target = (self.resolver)(href, document.base_uri());
        let found = target
            .as_deref()
            .and_then(|target| Some((target, document_element(target)?)));
        let Some((target, root)) = found else {
            self.report(&include.at, refuse(LoadErrorKind::UnresolvedInclude));
            return None;
        };
        let cycle = self.chain.iter().any(|(open, base)| {
            std::ptr::eq(*open, target) || (base.is_some() && base.as_deref() == target.base_uri())
        });
        if cycle {
            self.report(&include.at, refuse(LoadErrorKind::IncludeCycle));
            return None;
        }
        self.open(target);
        let element = self.element(target, root, Some(parent));
        self.chain.pop();
        element
    }

    fn open(&mut self, document: &Document) {
        let base = document.base_uri().map(str::to_owned);
        self.chain.push((std::ptr::from_ref(document), base));
    }

    /// `None` where the embedded functions did not compile; the rest is still checked.
    fn schema(&mut self, document: &Document, node: NodeId, root: &Element) -> Option<Schema> {
        if let Some(binding) = root.attribute("queryBinding")
            && binding != "xslt2"
        {
            self.value(root, "queryBinding", binding);
        }
        let mut context = notar_xslt::language();
        let ns_prefixes = self.namespaces(root, &mut context);
        let (mut context, functions) = Stylesheet::compile_functions(document, node, &context);
        let functions = functions
            .map(|mut functions| {
                functions.base_uri = document.base_uri().map(str::to_owned);
                functions
            })
            .map_err(|errors| {
                let order = self.first_function.unwrap_or_default();
                for error in errors {
                    let kind = LoadErrorKind::Xslt(error.kind);
                    let at = At {
                        order,
                        position: error.position,
                        base: document.base_uri().map(Rc::from),
                    };
                    self.report(&at, kind);
                }
            })
            .ok();
        let mut titles = root.children("title");
        let title = titles.next().map(Element::text);
        for second in titles {
            let kind = LoadErrorKind::Element(second.written.clone());
            self.report(&second.at, kind);
        }
        let globals = self.globals(root);
        let lets = self.lets(root.children("let"), &mut context, &Params::new());
        let mut patterns = Vec::new();
        for pattern in root.children("pattern") {
            if pattern.attribute("abstract") != Some("true") {
                patterns.push(self.pattern(pattern, &context, &globals));
            }
        }
        let phases = self.phases(root, &patterns);
        let default_phase = root.attribute("defaultPhase");
        if let Some(name) = default_phase
            && name != "#ALL"
            && !phases.iter().any(|phase| phase.id == name)
        {
            self.unknown(root, "defaultPhase", name);
        }
        Some(Schema {
            title,
            schema_version: root.attribute("schemaVersion").map(str::to_owned),
            ns_prefixes,
            lets,
            phases,
            default_phase: default_phase.map(str::to_owned),
            patterns,
            functions: functions?,
        })
    }

    /// Binds the `sch:ns` prefixes in `context`.
    fn namespaces(&mut self, root: &Element, context: &mut StaticContext) -> Vec<NsPrefix> {
        let mut declared: Vec<NsPrefix> = Vec::new();
        for ns in root.children("ns") {
            let (Some(prefix), Some(uri)) = (ns.attribute("prefix"), ns.attribute("uri")) else {
                continue;
            };
            if declared.iter().any(|other| other.prefix == prefix) {
                self.duplicate(ns, prefix);
            }
            context.declare_namespace(prefix, uri);
            self.prefixes.insert(prefix.to_owned(), uri.to_owned());
            declared.push(NsPrefix {
                prefix: prefix.to_owned(),
                uri: uri.to_owned(),
            });
        }
        declared
    }

    /// Whether `element` is abstract, refusing a value that says neither.
    fn is_abstract(&mut self, element: &Element) -> bool {
        match element.attribute("abstract") {
            Some("true") => true,
            None | Some("false") => false,
            Some(value) => {
                self.value(element, "abstract", value);
                false
            }
        }
    }

    /// Collects what ids refer to, and checks the form of each pattern and rule once.
    fn globals<'e>(&mut self, root: &'e Element) -> Globals<'e> {
        let mut globals = Globals::default();
        let mut ids = BTreeSet::new();
        for pattern in root.children("pattern") {
            let abstract_pattern = self.is_abstract(pattern);
            let id = pattern.attribute("id");
            if let Some(id) = id
                && !ids.insert(id)
            {
                self.duplicate(pattern, id);
            }
            let instance = pattern.attribute("is-a").is_some();
            if abstract_pattern {
                match id {
                    Some(id) => {
                        globals.abstract_patterns.insert(id, pattern);
                    }
                    None => self.missing(pattern, "id"),
                }
                if instance {
                    self.misplaced(pattern, "is-a");
                }
            }
            for child in pattern.elements() {
                if (child.name == "param") != (instance && !abstract_pattern) {
                    let kind = LoadErrorKind::Element(child.written.clone());
                    self.report(&child.at, kind);
                }
            }
            for rule in pattern.children("rule") {
                let id = rule.attribute("id");
                if !self.is_abstract(rule) {
                    if id.is_some() {
                        self.misplaced(rule, "id");
                    }
                    if rule.attribute("context").is_none() {
                        self.missing(rule, "context");
                    }
                    continue;
                }
                for attribute in ["context", "flag", "role"] {
                    if rule.attribute(attribute).is_some() {
                        self.misplaced(rule, attribute);
                    }
                }
                match id {
                    Some(id) => {
                        if globals.abstract_rules.insert(id, rule).is_some() {
                            self.duplicate(rule, id);
                        }
                    }
                    None => self.missing(rule, "id"),
                }
            }
        }
        for diagnostics in root.children("diagnostics") {
            for diagnostic in diagnostics.children("diagnostic") {
                if let Some(id) = diagnostic.attribute("id")
                    && globals.diagnostics.insert(id, diagnostic).is_some()
                {
                    self.duplicate(diagnostic, id);
                }
            }
        }
        for properties in root.children("properties") {
            for property in properties.children("property") {
                if let Some(id) = property.attribute("id")
                    && globals.properties.insert(id, property).is_some()
                {
                    self.duplicate(property, id);
                }
            }
        }
        globals
    }

    fn pattern<'e>(
        &mut self,
        pattern: &'e Element,
        context: &StaticContext,
        globals: &Globals<'e>,
    ) -> Pattern {
        let mut params = Params::new();
        let mut body = Some(pattern);
        if let Some(template) = pattern.attribute("is-a") {
            body = globals.abstract_patterns.get(template).copied();
            if body.is_none() {
                self.unknown(pattern, "is-a", template);
            }
            // A name given twice takes the later value: the CEN CII sources do that, and their
            // preprocessed form holds the later one.
            params.extend(pattern.children("param").filter_map(|param| {
                let name = param.attribute("name")?.trim();
                Some((name, param.attribute("value")?))
            }));
        }
        let mut scope = context.clone();
        let mut lets = Vec::new();
        let mut rules = Vec::new();
        if let Some(body) = body {
            lets = self.lets(body.children("let"), &mut scope, &params);
            for rule in body.children("rule") {
                if rule.attribute("abstract") != Some("true") {
                    rules.extend(self.rule(rule, &scope, &params, globals));
                }
            }
        }
        let first = pattern
            .elements()
            .next()
            .filter(|first| first.name == "title");
        for misplaced in pattern.children("title").skip(usize::from(first.is_some())) {
            let kind = LoadErrorKind::Element(misplaced.written.clone());
            self.report(&misplaced.at, kind);
        }
        Pattern {
            id: pattern.attribute("id").map(str::to_owned),
            title: first.map(Element::text),
            role: pattern.attribute("role").map(str::to_owned),
            lets,
            rules,
        }
    }

    fn rule<'e>(
        &mut self,
        rule: &'e Element,
        scope: &StaticContext,
        params: &Params,
        globals: &Globals<'e>,
    ) -> Option<Rule> {
        let context = self.context(rule, scope, params);
        let body = self.expand(rule, globals);
        let mut scope = scope.clone();
        let lets = body.iter().copied().filter(|child| child.name == "let");
        let lets = self.lets(lets, &mut scope, params);
        let mut assertions = Vec::new();
        for child in body {
            if child.name != "let" {
                assertions.extend(self.assertion(child, &scope, params, globals));
            }
        }
        let (context, context_text) = context?;
        Some(Rule {
            context,
            context_text,
            flag: rule.attribute("flag").map(str::to_owned),
            role: rule.attribute("role").map(str::to_owned),
            lets,
            assertions,
        })
    }

    /// The lets and assertions of `rule`, those of the rules it extends in their places.
    fn expand<'e>(&mut self, rule: &'e Element, globals: &Globals<'e>) -> Vec<&'e Element> {
        let mut body = Vec::new();
        let mut extended = BTreeSet::new();
        // A stack of its own: a chain of abstract rules is as long as the source makes it.
        let mut open = vec![rule.content.iter()];
        while let Some(rest) = open.last_mut() {
            let child = match rest.next() {
                Some(Content::Element(child)) => child,
                Some(Content::Text(_)) => continue,
                None => {
                    open.pop();
                    continue;
                }
            };
            if child.name != "extends" {
                body.push(child);
                continue;
            }
            let Some(id) = child.attribute("rule") else {
                continue;
            };
            match globals.abstract_rules.get(id) {
                None => self.unknown(child, "rule", id),
                Some(target) if extended.insert(id) => open.push(target.content.iter()),
                Some(_) => self.report(&child.at, LoadErrorKind::ExtendsRepeated(id.to_owned())),
            }
        }
        body
    }

    fn context(
        &mut self,
        rule: &Element,
        scope: &StaticContext,
        params: &Params,
    ) -> Option<(notar_xslt::Pattern, String)> {
        let text = substitute(rule.attribute("context")?, params);
        let prefixes = &self.prefixes;
        let namespace = |prefix: &str| prefixes.get(prefix).map(String::as_str);
        let kind = match notar_xslt::Pattern::compile(&text, scope, &namespace) {
            Ok(pattern) => return Some((pattern, text)),
            Err(PatternError::Form) => LoadErrorKind::Pattern {
                element: rule.written.clone(),
                attribute: "context".to_owned(),
                pattern: text,
            },
            Err(PatternError::Expression(error)) => LoadErrorKind::Expression {
                element: rule.written.clone(),
                attribute: "context".to_owned(),
                expression: text,
                error,
            },
        };
        self.report(&rule.at, kind);
        None
    }

    fn assertion(
        &mut self,
        assertion: &Element,
        scope: &StaticContext,
        params: &Params,
        globals: &Globals,
    ) -> Option<Assertion> {
        let test = self.expression(assertion, "test", scope, params);
        let message = self.message(assertion, scope, params);
        let mut diagnostics = Vec::new();
        let ids = assertion.attribute("diagnostics").unwrap_or_default();
        for id in ids.split_whitespace() {
            match globals.diagnostics.get(id) {
                Some(diagnostic) => diagnostics.push(Diagnostic {
                    id: id.to_owned(),
                    message: self.message(diagnostic, scope, &Params::new()),
                }),
                None => self.unknown(assertion, "diagnostics", id),
            }
        }
        let mut properties = Vec::new();
        let ids = assertion.attribute("properties").unwrap_or_default();
        for id in ids.split_whitespace() {
            match globals.properties.get(id) {
                Some(property) => properties.push(Property {
                    id: id.to_owned(),
                    role: property.attribute("role").map(str::to_owned),
                    scheme: property.attribute("scheme").map(str::to_owned),
                    message: self.message(property, scope, &Params::new()),
                }),
                None => self.unknown(assertion, "properties", id),
            }
        }
        let (test, test_text) = test?;
        Some(Assertion {
            report: assertion.name == "report",
            id: assertion.attribute("id").map(str::to_owned),
            flag: assertion.attribute("flag").map(str::to_owned),
            role: assertion.attribute("role").map(str::to_owned),
            test,
            test_text,
            message,
            diagnostics,
            properties,
        })
    }

    fn message(&mut self, element: &Element, scope: &StaticContext, params: &Params) -> Vec<Part> {
        let mut parts = Vec::new();
        for content in &element.content {
            match content {
                Content::Text(text) => parts.push(Part::Text(text.clone())),
                Content::Element(child) if child.name == "value-of" => {
                    let select = self.expression(child, "select", scope, params);
                    parts.extend(select.map(|(select, _)| Part::ValueOf(select)));
                }
                Content::Element(child) => {
                    let path = self.expression(child, "path", scope, params);
                    parts.push(Part::Name(path.map(|(path, _)| path)));
                }
            }
        }
        parts
    }

    /// The compiled `attribute` of `element` and its text, parameters substituted. `None` where
    /// the attribute is absent or has an error, which is reported.
    fn expression(
        &mut self,
        element: &Element,
        attribute: &str,
        scope: &StaticContext,
        params: &Params,
    ) -> Option<(Arc<Expression>, String)> {
        let text = substitute(element.attribute(attribute)?, params);
        match scope.compile(&text) {
            Ok(expression) => Some((Arc::new(expression), text)),
            Err(error) => {
                let kind = LoadErrorKind::Expression {
                    element: element.written.clone(),
                    attribute: attribute.to_owned(),
                    expression: text,
                    error,
                };
                self.report(&element.at, kind);
                None
            }
        }
    }

    /// Compiles the lets of one scope, each seeing those before it, and declares them.
    fn lets<'e>(
        &mut self,
        elements: impl Iterator<Item = &'e Element>,
        scope: &mut StaticContext,
        params: &Params,
    ) -> Vec<Let> {
        let mut names = BTreeSet::new();
        let mut lets = Vec::new();
        for element in elements {
            let value = self.expression(element, "value", scope, params);
            let Some(written) = element.attribute("name") else {
                continue;
            };
            let Some(name) = variable_name(written, &self.prefixes) else {
                self.value(element, "name", written);
                continue;
            };
            if !names.insert(name.clone()) {
                self.duplicate(element, written);
            }
            let namespace = name.namespace.as_deref();
            match value.as_ref().and_then(|(_, text)| string_literal(text)) {
                Some(literal) => scope.declare_literal(namespace, &name.local, &literal),
                None => scope.declare_variable(namespace, &name.local),
            }
            lets.extend(value.map(|(value, _)| Let { name, value }));
        }
        lets
    }

    fn phases(&mut self, root: &Element, patterns: &[Pattern]) -> Vec<Phase> {
        let ids: BTreeSet<&str> = patterns.iter().filter_map(|p| p.id.as_deref()).collect();
        let mut phases: Vec<Phase> = Vec::new();
        for phase in root.children("phase") {
            let mut active = Vec::new();
            for child in phase.children("active") {
                match child.attribute("pattern") {
                    Some(id) if ids.contains(id) => active.push(id.to_owned()),
                    Some(id) => self.unknown(child, "pattern", id),
                    None => {}
                }
            }
            let Some(id) = phase.attribute("id") else {
                continue;
            };
            if phases.iter().any(|other| other.id == id) {
                self.duplicate(phase, id);
            }
            phases.push(Phase {
                id: id.to_owned(),
                active,
            });
        }
        phases
    }

    fn value(&mut self, element: &Element, attribute: &str, value: &str) {
        let kind = LoadErrorKind::Value {
            element: element.written.clone(),
            attribute: attribute.to_owned(),
            value: value.to_owned(),
        };
        self.report(&element.at, kind);
    }

    fn missing(&mut self, element: &Element, attribute: &'static str) {
        let kind = LoadErrorKind::MissingAttribute {
            element: element.written.clone(),
            attribute,
        };
        self.report(&element.at, kind);
    }

    fn misplaced(&mut self, element: &Element, attribute: &str) {
        let kind = LoadErrorKind::Attribute {
            element: element.written.clone(),
            attribute: attribute.to_owned(),
        };
        self.report(&element.at, kind);
    }

    fn unknown(&mut self, element: &Element, attribute: &str, id: &str) {
        let kind = LoadErrorKind::UnknownReference {
            element: element.written.clone(),
            attribute: attribute.to_owned(),
            id: id.to_owned(),
        };
        self.report(&element.at, kind);
    }

    fn duplicate(&mut self, element: &Element, name: &str) {
        self.report(&element.at, LoadErrorKind::Duplicate(name.to_owned()));
    }
}

impl Schema {
    /// Compiles the ISO Schematron schema `document` holds, with the query binding `xslt2`.
    /// `resolver` is asked once per `sch:include`, with the base URI of the including document.
    /// The base URI of `document` is the one a run's `document()` resolver receives.
    ///
    /// # Errors
    ///
    /// Everything outside the supported constructs or with a static error, in document order.
    pub fn load(document: &Document, resolver: &Resolver) -> Result<Self, Vec<LoadError>> {
        let predeclared = [
            ("xml", "http://www.w3.org/XML/1998/namespace"),
            ("xs", "http://www.w3.org/2001/XMLSchema"),
            ("fn", "http://www.w3.org/2005/xpath-functions"),
        ];
        let mut loader = Loader {
            resolver,
            errors: Vec::new(),
            order: 0,
            includes: 0,
            chain: Vec::new(),
            first_function: None,
            prefixes: predeclared
                .map(|(prefix, uri)| (prefix.to_owned(), uri.to_owned()))
                .into(),
        };
        loader.open(document);
        let Some(root) = document_element(document) else {
            return Err(vec![LoadError {
                kind: LoadErrorKind::NoElement,
                position: None,
                base_uri: document.base_uri().map(str::to_owned),
            }]);
        };
        let element = loader.element(document, root, None);
        let schema = element.and_then(|element| loader.schema(document, root, &element));
        let mut errors = loader.errors;
        match schema {
            Some(schema) if errors.is_empty() => Ok(schema),
            _ => {
                errors.sort_by_key(|&(order, _)| order);
                Err(errors.into_iter().map(|(_, error)| error).collect())
            }
        }
    }
}
