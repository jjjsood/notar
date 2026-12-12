//! Walks a stylesheet tree once and builds the compiled form.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use notar_xml::{Document, NodeId, NodeKind, Position};
use notar_xpath::{
    Decimal, EQName, ExprKind, Expression, RegisterError, SequenceMatcher, StaticContext,
    StaticError,
};

use crate::execute::{CURRENT, DOCUMENT, Forward, SYSTEM_PROPERTY};
use crate::pattern::{PatternError, Reader};
use crate::{
    Content, Function, Instruction, Level, LiteralAttribute, LiteralElement, Mode, ModeRef, Name,
    Output, Part, Pattern, Rule, Stylesheet, Template, ValueTemplate, Variable,
};

pub(crate) const XSL: &str = "http://www.w3.org/1999/XSL/Transform";
const XML: &str = "http://www.w3.org/XML/1998/namespace";

/// The namespaces a stylesheet cannot declare a function in.
const RESERVED: [&str; 8] = [
    XSL,
    "http://www.w3.org/2001/XMLSchema",
    "http://www.w3.org/2001/XMLSchema-instance",
    "http://www.w3.org/2005/xpath-functions",
    "http://www.w3.org/2005/xpath-functions/math",
    "http://www.w3.org/2005/xpath-functions/map",
    "http://www.w3.org/2005/xpath-functions/array",
    XML,
];

/// The deepest nesting of sequence constructors compiled, which bounds the recursion.
// A level takes about 4 KB of stack in a debug build; this many use half of a 1 MiB stack.
const MAX_NESTING: u32 = 128;

/// The attributes each element of the subset takes.
const ATTRIBUTES: &[(&str, &[&str])] = &[
    ("apply-templates", &["mode", "select"]),
    ("attribute", &["name", "select"]),
    ("call-template", &["name"]),
    ("choose", &[]),
    ("comment", &[]),
    ("for-each", &["select"]),
    ("function", &["as", "name"]),
    ("if", &["test"]),
    ("next-match", &[]),
    ("number", &["count", "level"]),
    ("otherwise", &[]),
    (
        "output",
        &["indent", "method", "omit-xml-declaration", "standalone"],
    ),
    ("param", &["as", "name", "select"]),
    ("sequence", &["select"]),
    ("stylesheet", &["version"]),
    ("template", &["match", "mode", "name", "priority"]),
    ("text", &[]),
    ("transform", &["version"]),
    ("value-of", &["select", "separator"]),
    ("variable", &["as", "name", "select"]),
    ("when", &["test"]),
    ("with-param", &["as", "name", "select"]),
];

/// Why a stylesheet was refused, and where in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileError {
    pub kind: ErrorKind,
    /// `None` for a tree without source positions.
    pub position: Option<Position>,
}

/// The reason of a [`CompileError`]. Elements and attributes are named as `xsl:` names for
/// instructions and as written otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// An element outside the subset, or one of the subset where it is not allowed.
    Element(String),
    /// An element without a child it needs.
    MissingElement {
        element: String,
        child: &'static str,
    },
    /// Text where none is allowed.
    Text { element: String },
    /// An attribute its element does not take.
    Attribute { element: String, attribute: String },
    /// An element without an attribute it needs.
    MissingAttribute {
        element: String,
        attribute: &'static str,
    },
    /// An attribute value outside the subset.
    Value {
        element: String,
        attribute: String,
        value: String,
    },
    /// An element with both a `select` attribute and content.
    SelectAndContent(String),
    /// A parameter of a function with a default value.
    FunctionDefault(String),
    /// The name of a function in a reserved namespace.
    ReservedNamespace(String),
    /// A pattern outside the subset.
    Pattern {
        element: String,
        attribute: String,
        pattern: String,
    },
    /// A brace of an attribute value template without its partner.
    ValueTemplate {
        element: String,
        attribute: String,
        template: String,
        brace: char,
    },
    /// `xsl:call-template` naming no template.
    UnknownTemplate(String),
    /// `xsl:call-template` passing a parameter the template does not declare.
    UnknownParameter(String),
    /// A name declared twice; `code` tells what kind of declaration.
    Duplicate { name: String, code: &'static str },
    /// A static error of an XPath expression or sequence type.
    Expression {
        element: String,
        attribute: String,
        error: StaticError,
    },
    /// Sequence constructors nested beyond the limit; it has no spec code.
    Nesting,
}

impl CompileError {
    /// The local name of the spec's error code, `None` where the spec names none.
    pub fn code(&self) -> Option<&'static str> {
        Some(match &self.kind {
            ErrorKind::Element(_)
            | ErrorKind::MissingElement { .. }
            | ErrorKind::MissingAttribute { .. } => "XTSE0010",
            ErrorKind::Text { element } => match element.as_str() {
                "xsl:stylesheet" | "xsl:transform" => "XTSE0120",
                _ => "XTSE0010",
            },
            ErrorKind::Attribute { .. } => "XTSE0090",
            ErrorKind::Value { .. } => "XTSE0020",
            ErrorKind::SelectAndContent(element) => match element.as_str() {
                "xsl:attribute" => "XTSE0840",
                "xsl:value-of" => "XTSE0870",
                "xsl:sequence" => "XTSE3185",
                _ => "XTSE0620",
            },
            ErrorKind::FunctionDefault(_) => "XTSE0760",
            ErrorKind::ReservedNamespace(_) => "XTSE0080",
            ErrorKind::Pattern { .. } => "XTSE0340",
            ErrorKind::ValueTemplate { brace: '{', .. } => "XTSE0350",
            ErrorKind::ValueTemplate { .. } => "XTSE0370",
            ErrorKind::UnknownTemplate(_) => "XTSE0650",
            ErrorKind::UnknownParameter(_) => "XTSE0680",
            ErrorKind::Duplicate { code, .. } => code,
            ErrorKind::Expression { error, .. } => return error.code(),
            ErrorKind::Nesting => return None,
        })
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(Position { line, column }) = self.position {
            write!(f, "{line}:{column}: ")?;
        }
        match &self.kind {
            ErrorKind::Element(element) => write!(f, "{element} is not allowed here"),
            ErrorKind::MissingElement { element, child } => {
                write!(f, "{element} needs an {child}")
            }
            ErrorKind::Text { element } => write!(f, "text is not allowed in {element}"),
            ErrorKind::Attribute { element, attribute } => {
                write!(f, "{element} takes no attribute {attribute} here")
            }
            ErrorKind::MissingAttribute { element, attribute } => {
                write!(f, "{element} needs the attribute {attribute}")
            }
            ErrorKind::Value {
                element,
                attribute,
                value,
            } => write!(f, "{element}/@{attribute} cannot be `{value}`"),
            ErrorKind::SelectAndContent(element) => {
                write!(f, "{element} has both a select attribute and content")
            }
            ErrorKind::FunctionDefault(element) => {
                write!(f, "{element} of a function cannot have a default value")
            }
            ErrorKind::ReservedNamespace(name) => {
                write!(f, "{name} is in a reserved namespace")
            }
            ErrorKind::Pattern {
                element,
                attribute,
                pattern,
            } => write!(f, "{element}/@{attribute}: unsupported pattern `{pattern}`"),
            ErrorKind::ValueTemplate {
                element,
                attribute,
                template,
                brace,
            } => write!(
                f,
                "{element}/@{attribute}: unmatched `{brace}` in `{template}`"
            ),
            ErrorKind::UnknownTemplate(name) => write!(f, "no template is named {name}"),
            ErrorKind::UnknownParameter(name) => {
                write!(f, "the called template has no parameter {name}")
            }
            ErrorKind::Duplicate { name, .. } => write!(f, "{name} is declared twice"),
            ErrorKind::Expression {
                element,
                attribute,
                error,
            } => write!(f, "{element}/@{attribute}: {error}"),
            ErrorKind::Nesting => write!(f, "elements nest deeper than {MAX_NESTING} levels"),
        }
    }
}

impl std::error::Error for CompileError {}

/// Whether `text` is XML whitespace only.
fn blank(text: &str) -> bool {
    text.trim_start_matches([' ', '\t', '\r', '\n']).is_empty()
}

/// Puts a variable in scope, as the string `literal` where its value is known to be that.
fn declare(context: &mut StaticContext, name: &Name, literal: Option<&str>) {
    let namespace = name.namespace.as_deref();
    match literal {
        Some(value) => context.declare_literal(namespace, &name.local, value),
        None => context.declare_variable(namespace, &name.local),
    }
}

/// Whether a stylesheet can declare a function of this name: in a namespace that is not reserved.
fn declarable(name: &Name) -> bool {
    let namespace = name.namespace.as_deref();
    namespace.is_some_and(|namespace| !RESERVED.contains(&namespace))
}

/// What the expressions of every stylesheet compile under: the functions of the stylesheet
/// language (`current`, `document`, `system-property`) beside the library. Only a run of a
/// [`Stylesheet`] answers them.
pub fn language() -> StaticContext {
    let mut context = StaticContext::default();
    for (local, params, result, number) in [
        ("current", &[][..], "item()", CURRENT),
        ("document", &["item()*"][..], "node()*", DOCUMENT),
        (
            "system-property",
            &["xs:string"][..],
            "xs:string",
            SYSTEM_PROPERTY,
        ),
    ] {
        context
            .register_language_function(local, params, result, Forward(number))
            .expect("the function library holds no function of the stylesheet language");
    }
    context
}

/// Which modes a template rule belongs to.
enum Modes {
    All,
    Listed(Vec<Option<Name>>),
}

struct Compiler<'d> {
    document: &'d Document,
    errors: Vec<CompileError>,
    expressions: Vec<Arc<Expression>>,
    /// The index of each named template.
    named: BTreeMap<Name, usize>,
    /// The names of the parameters of each template.
    template_params: Vec<BTreeSet<Name>>,
    /// The named modes the stylesheet mentions.
    modes: BTreeSet<Name>,
    rules: Vec<(Arc<Rule>, Arc<Modes>)>,
    /// The sequence constructors enclosing the position.
    depth: u32,
}

impl Stylesheet {
    fn empty() -> Self {
        Self {
            templates: Vec::new(),
            modes: BTreeMap::new(),
            functions: Vec::new(),
            variables: Vec::new(),
            parameters: Vec::new(),
            output: Output::default(),
            base_uri: None,
            expressions: Vec::new(),
            namespaces: Vec::new(),
        }
    }
}

/// The `xsl:function` children of `parent`, which may be an element of another language, as a
/// [`Stylesheet`] with functions only. The returned context is `context` with every function
/// registered, also when compiling them fails: a call is no further error.
pub(crate) fn functions(
    document: &Document,
    parent: NodeId,
    context: &StaticContext,
) -> (StaticContext, Result<Stylesheet, Vec<CompileError>>) {
    let mut compiler = Compiler::new(document);
    let mut stylesheet = Stylesheet::empty();
    stylesheet.namespaces = document
        .in_scope_namespaces(parent)
        .map(|(prefix, uri)| (prefix.to_owned(), uri.to_owned()))
        .collect();
    let registered = compiler.declarations(parent, context.clone());
    // The prefixes `parent` declares are the functions' own, not those of the caller's expressions.
    let scope = compiler.context(parent, &registered).into_owned();
    for child in document.children(parent) {
        if compiler.xsl(child) == Some("function") {
            let scope = &*compiler.context(child, &scope);
            compiler.function(child, scope, &mut stylesheet.functions);
        }
    }
    stylesheet.expressions = compiler.expressions;
    let result = if compiler.errors.is_empty() {
        Ok(stylesheet)
    } else {
        Err(compiler.errors)
    };
    (registered, result)
}

pub(crate) fn stylesheet(document: &Document) -> Result<Stylesheet, Vec<CompileError>> {
    let mut compiler = Compiler::new(document);
    let mut stylesheet = Stylesheet::empty();
    compiler.root(&mut stylesheet);
    if !compiler.errors.is_empty() {
        return Err(compiler.errors);
    }
    let names = compiler.modes.into_iter().map(Some);
    stylesheet.modes = std::iter::once(None)
        .chain(names)
        .map(|name| (name, Mode::default()))
        .collect();
    for (rule, modes) in &compiler.rules {
        match &**modes {
            Modes::All => stylesheet.modes.values_mut().for_each(|m| m.add(rule)),
            Modes::Listed(names) => {
                for name in names {
                    let mode = stylesheet.modes.get_mut(name);
                    mode.expect("every listed mode was recorded").add(rule);
                }
            }
        }
    }
    stylesheet.modes.values_mut().for_each(Mode::sort);
    stylesheet.expressions = compiler.expressions;
    Ok(stylesheet)
}

impl<'d> Compiler<'d> {
    fn new(document: &'d Document) -> Self {
        Self {
            document,
            errors: Vec::new(),
            expressions: Vec::new(),
            named: BTreeMap::new(),
            template_params: Vec::new(),
            modes: BTreeSet::new(),
            rules: Vec::new(),
            depth: 0,
        }
    }

    /// The local name of an XSLT element.
    fn xsl(&self, node: NodeId) -> Option<&'d str> {
        let document = self.document;
        (document.kind(node) == NodeKind::Element && document.namespace_uri(node) == Some(XSL))
            .then(|| document.local_name(node))
            .flatten()
    }

    /// The name of an element or attribute as errors give it.
    fn written(&self, node: NodeId) -> String {
        match self.xsl(node) {
            Some(local) => format!("xsl:{local}"),
            None => self.document.name(node).unwrap_or_default().to_owned(),
        }
    }

    fn value(&self, node: NodeId) -> &'d str {
        self.document.value(node).unwrap_or_default()
    }

    fn report(&mut self, node: NodeId, kind: ErrorKind) {
        let position = self.document.position(node);
        self.errors.push(CompileError { kind, position });
    }

    /// The element an attribute belongs to, and the attribute, as errors give them.
    fn place(&self, attribute: NodeId) -> (String, String) {
        let element = self.document.parent(attribute);
        let element = element.map(|element| self.written(element));
        (element.unwrap_or_default(), self.written(attribute))
    }

    fn invalid(&mut self, attribute: NodeId) {
        let value = self.value(attribute).to_owned();
        let (element, name) = self.place(attribute);
        let kind = ErrorKind::Value {
            element,
            attribute: name,
            value,
        };
        self.report(attribute, kind);
    }

    fn forbid_attribute(&mut self, attribute: NodeId) {
        let (element, name) = self.place(attribute);
        let kind = ErrorKind::Attribute {
            element,
            attribute: name,
        };
        self.report(attribute, kind);
    }

    /// The attribute of `element` in no namespace named `name`.
    fn attribute(&self, element: NodeId, name: &str) -> Option<NodeId> {
        let document = self.document;
        document
            .attributes(element)
            .find(|&a| document.namespace_uri(a).is_none() && document.local_name(a) == Some(name))
    }

    fn required(&mut self, element: NodeId, name: &'static str) -> Option<NodeId> {
        let found = self.attribute(element, name);
        if found.is_none() {
            let element_name = self.written(element);
            let kind = ErrorKind::MissingAttribute {
                element: element_name,
                attribute: name,
            };
            self.report(element, kind);
        }
        found
    }

    /// Refuses what the XSLT element `element` does not take. Attributes in a namespace other
    /// than XSLT's are ignored.
    fn check_attributes(&mut self, element: NodeId) {
        let local = self.xsl(element);
        let (_, allowed) = ATTRIBUTES
            .iter()
            .find(|(name, _)| Some(*name) == local)
            .expect("only elements of the subset are checked");
        let document = self.document;
        for attribute in document.attributes(element) {
            let refused = match document.namespace_uri(attribute) {
                None => !allowed.contains(&document.local_name(attribute).unwrap_or_default()),
                Some(namespace) => namespace == XSL,
            };
            if refused {
                self.forbid_attribute(attribute);
            }
        }
    }

    /// The namespace `prefix` is bound to at `element`.
    fn namespace(document: &'d Document, element: NodeId, prefix: &str) -> Option<&'d str> {
        let mut bindings = document.in_scope_namespaces(element);
        bindings
            .find(|&(bound, _)| bound == prefix)
            .map(|(_, uri)| uri)
    }

    /// The expanded name `value` writes at `element`; a name without a prefix has no namespace.
    fn expanded(&self, element: NodeId, value: &str) -> Option<Name> {
        // A variable reference reads exactly the names XSLT does.
        let reference = notar_xpath::parse(&format!("${}", value.trim())).ok()?;
        let ExprKind::Variable(name) = reference.kind else {
            return None;
        };
        let (namespace, local) = match name {
            EQName::QName {
                prefix: None,
                local,
            } => (None, local),
            EQName::QName {
                prefix: Some(prefix),
                local,
            } => {
                let uri = Self::namespace(self.document, element, &prefix)?;
                (Some(uri.to_owned()), local)
            }
            EQName::Uri { uri, local } => (Some(uri).filter(|uri| !uri.is_empty()), local),
        };
        Some(Name { namespace, local })
    }

    /// The name the attribute `attribute` holds.
    fn name(&mut self, attribute: NodeId) -> Option<Name> {
        let element = self.document.parent(attribute)?;
        let name = self.expanded(element, self.value(attribute));
        if name.is_none() {
            self.invalid(attribute);
        }
        name
    }

    /// `outer` with the namespaces `element` declares. The default namespace of the stylesheet is
    /// not that of the names in its expressions.
    fn context<'c>(&self, element: NodeId, outer: &'c StaticContext) -> Cow<'c, StaticContext> {
        let mut context = Cow::Borrowed(outer);
        for declaration in self.document.namespace_declarations(element) {
            match self.document.name(declaration) {
                Some(prefix) if !prefix.is_empty() => context
                    .to_mut()
                    .declare_namespace(prefix, self.value(declaration)),
                _ => {}
            }
        }
        context
    }

    fn keep(&mut self, expression: Expression) -> Arc<Expression> {
        let expression = Arc::new(expression);
        self.expressions.push(Arc::clone(&expression));
        expression
    }

    fn static_error(&mut self, attribute: NodeId, error: StaticError) {
        let (element, name) = self.place(attribute);
        let kind = ErrorKind::Expression {
            element,
            attribute: name,
            error,
        };
        self.report(attribute, kind);
    }

    fn expression(
        &mut self,
        attribute: NodeId,
        context: &StaticContext,
    ) -> Option<Arc<Expression>> {
        match context.compile(self.value(attribute)) {
            Ok(expression) => Some(self.keep(expression)),
            Err(error) => {
                self.static_error(attribute, error);
                None
            }
        }
    }

    fn required_expression(
        &mut self,
        element: NodeId,
        name: &'static str,
        context: &StaticContext,
    ) -> Option<Arc<Expression>> {
        let attribute = self.required(element, name)?;
        self.expression(attribute, context)
    }

    /// The type the `as` attribute of `element` declares.
    fn sequence_type(
        &mut self,
        element: NodeId,
        context: &StaticContext,
    ) -> Option<SequenceMatcher> {
        let attribute = self.attribute(element, "as")?;
        context
            .compile_sequence_type(self.value(attribute))
            .map_err(|error| self.static_error(attribute, error))
            .ok()
    }

    fn value_template(&mut self, attribute: NodeId, context: &StaticContext) -> ValueTemplate {
        let template = self.value(attribute);
        let mut parts = Vec::new();
        let mut text = String::new();
        let mut rest = template;
        while let Some(at) = rest.find(['{', '}']) {
            let brace = char::from(rest.as_bytes()[at]);
            text.push_str(&rest[..at]);
            rest = &rest[at + 1..];
            if let Some(after) = rest.strip_prefix(brace) {
                text.push(brace);
                rest = after;
                continue;
            }
            let end = if brace == '{' && !rest.is_empty() {
                match context.compile_to_brace(rest) {
                    Ok((expression, end)) if end < rest.len() => {
                        if !text.is_empty() {
                            parts.push(Part::Text(std::mem::take(&mut text)));
                        }
                        parts.push(Part::Expression(self.keep(expression)));
                        Some(end)
                    }
                    Ok(_) => None,
                    Err(error) => {
                        self.static_error(attribute, error);
                        return ValueTemplate(parts);
                    }
                }
            } else {
                None
            };
            let Some(end) = end else {
                let (element, name) = self.place(attribute);
                let kind = ErrorKind::ValueTemplate {
                    element,
                    attribute: name,
                    template: template.to_owned(),
                    brace,
                };
                self.report(attribute, kind);
                return ValueTemplate(parts);
            };
            rest = &rest[end + 1..];
        }
        text.push_str(rest);
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        ValueTemplate(parts)
    }

    fn pattern(&mut self, attribute: NodeId, context: &StaticContext) -> Option<Pattern> {
        let document = self.document;
        let element = document.parent(attribute)?;
        let text = self.value(attribute);
        let namespace = move |prefix: &str| Self::namespace(document, element, prefix);
        let reader = Reader {
            text,
            context,
            namespace: &namespace,
            expressions: &mut self.expressions,
        };
        match reader.alternatives() {
            Ok(alternatives) => Some(Pattern { alternatives }),
            Err(PatternError::Expression(error)) => {
                self.static_error(attribute, error);
                None
            }
            Err(PatternError::Form) => {
                let (element, name) = self.place(attribute);
                let kind = ErrorKind::Pattern {
                    element,
                    attribute: name,
                    pattern: text.to_owned(),
                };
                self.report(attribute, kind);
                None
            }
        }
    }

    /// Whether text of white space only is kept in `element`: the nearest `xml:space` on it or
    /// on an ancestor says `preserve`.
    fn preserves_space(&self, element: NodeId) -> bool {
        let document = self.document;
        std::iter::successors(Some(element), |&node| document.parent(node))
            .find_map(|node| {
                document.attributes(node).find(|&attribute| {
                    document.namespace_uri(attribute) == Some(XML)
                        && document.local_name(attribute) == Some("space")
                })
            })
            .is_some_and(|attribute| self.value(attribute) == "preserve")
    }

    /// Whether `element` has child elements, text other than whitespace, or whitespace that
    /// `xml:space` keeps.
    fn has_content(&self, element: NodeId) -> bool {
        let document = self.document;
        document
            .children(element)
            .any(|child| match document.kind(child) {
                NodeKind::Element => true,
                NodeKind::Text => !blank(self.value(child)) || self.preserves_space(element),
                _ => false,
            })
    }

    /// Refuses the child of `element` unless it is a comment, processing instruction or
    /// whitespace.
    fn forbid_child(&mut self, element: NodeId, child: NodeId) {
        let kind = match self.document.kind(child) {
            NodeKind::Element => ErrorKind::Element(self.written(child)),
            NodeKind::Text if !blank(self.value(child)) => ErrorKind::Text {
                element: self.written(element),
            },
            _ => return,
        };
        self.report(child, kind);
    }

    fn empty(&mut self, element: NodeId) {
        for child in self.document.children(element) {
            self.forbid_child(element, child);
        }
    }

    /// The value of an instruction or variable: its `select`, else its content.
    fn content(&mut self, element: NodeId, context: &StaticContext) -> Content {
        let Some(select) = self.attribute(element, "select") else {
            return Content::Body(self.sequence(element, context, None));
        };
        let fallback = self.document.children(element).find(|&child| {
            self.xsl(element) == Some("sequence") && self.xsl(child) == Some("fallback")
        });
        if let Some(fallback) = fallback {
            self.forbid_child(element, fallback);
        } else if self.has_content(element) {
            let kind = ErrorKind::SelectAndContent(self.written(element));
            self.report(element, kind);
        }
        match self.expression(select, context) {
            Some(expression) => Content::Select(expression),
            None => Content::Body(Vec::new()),
        }
    }

    /// An `xsl:variable`, `xsl:param` or `xsl:with-param`.
    fn variable(&mut self, element: NodeId, context: &StaticContext) -> Option<Variable> {
        self.check_attributes(element);
        let name = self.required(element, "name").and_then(|a| self.name(a));
        let as_type = self.sequence_type(element, context);
        let content = self.content(element, context);
        Some(Variable {
            name: name?,
            as_type,
            content,
        })
    }

    /// The value of an `xsl:variable` that is certain to be one string: that of a `select`
    /// holding a string literal, with no type or `xs:string` declared.
    fn literal_string(&self, element: NodeId) -> Option<String> {
        let as_type = self.attribute(element, "as");
        if as_type.is_some_and(|a| self.value(a).trim() != "xs:string") {
            return None;
        }
        let select = self.attribute(element, "select")?;
        match notar_xpath::parse(self.value(select)).ok()?.kind {
            ExprKind::String(value) => Some(value),
            _ => None,
        }
    }

    /// Appends `variable`, refusing a name already in `list`.
    fn unique(
        &mut self,
        element: NodeId,
        list: &mut Vec<Variable>,
        variable: Variable,
        code: &'static str,
    ) {
        if list.iter().any(|other| other.name == variable.name) {
            self.duplicate(element, code);
        }
        list.push(variable);
    }

    /// Reports the name of `element` as declared before.
    fn duplicate(&mut self, element: NodeId, code: &'static str) {
        if let Some(attribute) = self.attribute(element, "name") {
            let name = self.value(attribute).to_owned();
            self.report(attribute, ErrorKind::Duplicate { name, code });
        }
    }

    /// The sequence constructor in `parent`. With `params`, leading `xsl:param` elements are
    /// collected there.
    fn sequence(
        &mut self,
        parent: NodeId,
        context: &StaticContext,
        mut params: Option<&mut Vec<Variable>>,
    ) -> Vec<Instruction> {
        let mut body = Vec::new();
        if self.depth == MAX_NESTING {
            self.report(parent, ErrorKind::Nesting);
            return body;
        }
        self.depth += 1;
        let mut context = Cow::Borrowed(context);
        // Text split by comments and processing instructions is one text node.
        let mut text = String::new();
        let preserve = self.preserves_space(parent);
        let flush = |text: &mut String, body: &mut Vec<Instruction>, keep: bool| {
            if !text.is_empty() && (keep || !blank(text)) {
                body.push(Instruction::Text(std::mem::take(text)));
            }
            text.clear();
        };
        for child in self.document.children(parent) {
            match self.document.kind(child) {
                NodeKind::Text => text.push_str(self.value(child)),
                NodeKind::Element => {
                    // White space before a parameter is never kept.
                    flush(
                        &mut text,
                        &mut body,
                        preserve && self.xsl(child) != Some("param"),
                    );
                    let params = params.as_deref_mut();
                    if let Some((name, literal)) = self.member(child, &context, &mut body, params) {
                        declare(context.to_mut(), &name, literal.as_deref());
                    }
                }
                _ => {}
            }
        }
        flush(&mut text, &mut body, preserve);
        self.depth -= 1;
        body
    }

    /// One element of a sequence constructor; returns the variable it puts in scope for the
    /// elements after it.
    fn member(
        &mut self,
        element: NodeId,
        context: &StaticContext,
        body: &mut Vec<Instruction>,
        params: Option<&mut Vec<Variable>>,
    ) -> Option<(Name, Option<String>)> {
        let context = &*self.context(element, context);
        match (self.xsl(element), params) {
            (Some("param"), Some(params)) if body.is_empty() => {
                let param = self.variable(element, context)?;
                let name = param.name.clone();
                self.unique(element, params, param, "XTSE0580");
                Some((name, None))
            }
            (Some("variable"), _) => {
                let variable = self.variable(element, context)?;
                let binding = (variable.name.clone(), self.literal_string(element));
                body.push(Instruction::Variable(Box::new(variable)));
                Some(binding)
            }
            (Some(local), _) => {
                body.extend(self.instruction(local, element, context));
                None
            }
            (None, _) => {
                body.push(self.literal_element(element, context));
                None
            }
        }
    }

    fn instruction(
        &mut self,
        local: &str,
        element: NodeId,
        context: &StaticContext,
    ) -> Option<Instruction> {
        if !matches!(
            local,
            "apply-templates"
                | "attribute"
                | "call-template"
                | "choose"
                | "comment"
                | "for-each"
                | "if"
                | "next-match"
                | "number"
                | "sequence"
                | "text"
                | "value-of"
        ) {
            let kind = ErrorKind::Element(self.written(element));
            self.report(element, kind);
            return None;
        }
        self.check_attributes(element);
        Some(match local {
            "apply-templates" => self.apply_templates(element, context),
            "attribute" => {
                let name = self.required(element, "name");
                let name = name.map(|name| self.value_template(name, context));
                let content = self.content(element, context);
                Instruction::Attribute {
                    name: name?,
                    namespaces: self.namespaces(element),
                    content,
                }
            }
            "call-template" => self.call_template(element, context)?,
            "choose" => self.choose(element, context),
            "comment" => Instruction::Comment(self.sequence(element, context, None)),
            "for-each" => {
                let select = self.required_expression(element, "select", context);
                let body = self.sequence(element, context, None);
                Instruction::ForEach {
                    select: select?,
                    body,
                }
            }
            "if" => {
                let test = self.required_expression(element, "test", context);
                let body = self.sequence(element, context, None);
                Instruction::If { test: test?, body }
            }
            "next-match" => Instruction::NextMatch {
                params: self.with_params(element, context),
            },
            "number" => self.number(element, context),
            "sequence" => Instruction::Sequence(self.content(element, context)),
            "text" => self.text(element),
            "value-of" => {
                let separator = self.attribute(element, "separator");
                let separator = separator.map(|a| self.value_template(a, context));
                Instruction::ValueOf {
                    content: self.content(element, context),
                    separator,
                }
            }
            _ => unreachable!("the instructions are listed above"),
        })
    }

    fn apply_templates(&mut self, element: NodeId, context: &StaticContext) -> Instruction {
        let select = self.attribute(element, "select");
        let select = select.and_then(|a| self.expression(a, context));
        let mut mode = ModeRef::Named(None);
        if let Some(attribute) = self.attribute(element, "mode") {
            match self.value(attribute).trim() {
                "#current" => mode = ModeRef::Current,
                "#default" => {}
                _ => {
                    if let Some(name) = self.name(attribute) {
                        self.modes.insert(name.clone());
                        mode = ModeRef::Named(Some(name));
                    }
                }
            }
        }
        Instruction::ApplyTemplates {
            select,
            mode,
            params: self.with_params(element, context),
        }
    }

    fn call_template(&mut self, element: NodeId, context: &StaticContext) -> Option<Instruction> {
        let mut template = None;
        if let Some(attribute) = self.required(element, "name")
            && let Some(name) = self.name(attribute)
        {
            template = self.named.get(&name).copied();
            if template.is_none() {
                let kind = ErrorKind::UnknownTemplate(self.value(attribute).to_owned());
                self.report(attribute, kind);
            }
        }
        let params = self.with_params(element, context);
        if let Some(index) = template {
            for child in self.document.children(element) {
                if self.xsl(child) == Some("with-param")
                    && let Some(attribute) = self.attribute(child, "name")
                    && let Some(name) = self.expanded(child, self.value(attribute))
                    && !self.template_params[index].contains(&name)
                {
                    let kind = ErrorKind::UnknownParameter(self.value(attribute).to_owned());
                    self.report(attribute, kind);
                }
            }
        }
        Some(Instruction::CallTemplate {
            template: template?,
            params,
        })
    }

    /// The `xsl:with-param` children of `element`, which has no others.
    fn with_params(&mut self, element: NodeId, context: &StaticContext) -> Vec<Variable> {
        let mut params = Vec::new();
        for child in self.document.children(element) {
            if self.xsl(child) != Some("with-param") {
                self.forbid_child(element, child);
                continue;
            }
            let context = self.context(child, context);
            if let Some(param) = self.variable(child, &context) {
                self.unique(child, &mut params, param, "XTSE0670");
            }
        }
        params
    }

    fn choose(&mut self, element: NodeId, context: &StaticContext) -> Instruction {
        let mut branches = Vec::new();
        let mut when = false;
        let mut otherwise = None;
        for child in self.document.children(element) {
            match self.xsl(child) {
                Some("when") if otherwise.is_none() => {
                    when = true;
                    self.check_attributes(child);
                    let context = self.context(child, context);
                    let test = self.required_expression(child, "test", &context);
                    let body = self.sequence(child, &context, None);
                    branches.extend(test.map(|test| (test, body)));
                }
                Some("otherwise") if otherwise.is_none() => {
                    self.check_attributes(child);
                    let context = self.context(child, context);
                    otherwise = Some(self.sequence(child, &context, None));
                }
                _ => self.forbid_child(element, child),
            }
        }
        if !when {
            let kind = ErrorKind::MissingElement {
                element: self.written(element),
                child: "xsl:when",
            };
            self.report(element, kind);
        }
        Instruction::Choose {
            branches,
            otherwise: otherwise.unwrap_or_default(),
        }
    }

    fn number(&mut self, element: NodeId, context: &StaticContext) -> Instruction {
        self.empty(element);
        let mut level = Level::Single;
        if let Some(attribute) = self.attribute(element, "level") {
            match self.value(attribute).trim() {
                "single" => {}
                "multiple" => level = Level::Multiple,
                _ => self.invalid(attribute),
            }
        }
        let count = self.attribute(element, "count");
        let count = count.and_then(|a| self.pattern(a, context));
        Instruction::Number { count, level }
    }

    /// `xsl:text`, whose content is kept as written.
    fn text(&mut self, element: NodeId) -> Instruction {
        let mut text = String::new();
        for child in self.document.children(element) {
            match self.document.kind(child) {
                NodeKind::Text => text.push_str(self.value(child)),
                _ => self.forbid_child(element, child),
            }
        }
        Instruction::Text(text)
    }

    fn literal_element(&mut self, element: NodeId, context: &StaticContext) -> Instruction {
        let document = self.document;
        let (name, prefix) = self.literal_name(element);
        let namespaces = self.namespaces(element);
        let mut attributes = Vec::new();
        for attribute in document.attributes(element) {
            if document.namespace_uri(attribute) == Some(XSL) {
                self.forbid_attribute(attribute);
                continue;
            }
            let (name, prefix) = self.literal_name(attribute);
            attributes.push(LiteralAttribute {
                name,
                prefix,
                value: self.value_template(attribute, context),
            });
        }
        Instruction::Literal(Box::new(LiteralElement {
            name,
            prefix,
            namespaces,
            attributes,
            body: self.sequence(element, context, None),
        }))
    }

    /// The namespaces in scope at `element`, without that of XSLT.
    fn namespaces(&self, element: NodeId) -> Vec<(String, String)> {
        self.document
            .in_scope_namespaces(element)
            .filter(|&(_, uri)| uri != XSL)
            .map(|(prefix, uri)| (prefix.to_owned(), uri.to_owned()))
            .collect()
    }

    /// The expanded name and prefix of an element or attribute of the stylesheet.
    fn literal_name(&self, node: NodeId) -> (Name, Option<String>) {
        let name = Name {
            namespace: self.document.namespace_uri(node).map(str::to_owned),
            local: self
                .document
                .local_name(node)
                .unwrap_or_default()
                .to_owned(),
        };
        (name, self.document.prefix(node).map(str::to_owned))
    }

    /// The document element and the declarations in it.
    fn root(&mut self, stylesheet: &mut Stylesheet) {
        let document = self.document;
        let mut children = document.children(document.root());
        let Some(root) = children.find(|&n| document.kind(n) == NodeKind::Element) else {
            self.report(document.root(), ErrorKind::Element(String::new()));
            return;
        };
        if !matches!(self.xsl(root), Some("stylesheet" | "transform")) {
            let kind = ErrorKind::Element(self.written(root));
            self.report(root, kind);
            return;
        }
        self.check_attributes(root);
        if let Some(version) = self.required(root, "version")
            && !matches!(self.value(version).trim(), "2.0" | "3.0")
        {
            self.invalid(version);
        }
        stylesheet.namespaces = document
            .in_scope_namespaces(root)
            .map(|(prefix, uri)| (prefix.to_owned(), uri.to_owned()))
            .collect();
        let globals = self.context(root, &language()).into_owned();
        let globals = self.declarations(root, globals);
        for child in document.children(root) {
            match (document.kind(child), document.namespace_uri(child)) {
                // Elements of other namespaces are data of other tools.
                (NodeKind::Element, Some(namespace)) if namespace != XSL => {}
                (NodeKind::Element, _) => self.declaration(child, &globals, stylesheet),
                _ => self.forbid_child(root, child),
            }
        }
    }

    /// `context` with every global variable, parameter and function of `root`, and the named
    /// templates recorded: a declaration is in scope before and after its place.
    fn declarations(&mut self, root: NodeId, mut context: StaticContext) -> StaticContext {
        let mut variables = BTreeSet::new();
        let mut templates = 0;
        let mut functions = 0;
        for child in self.document.children(root) {
            let local = self.xsl(child);
            // A name that cannot be read is reported when its declaration is compiled.
            let name = self.attribute(child, "name");
            let name = name.and_then(|a| self.expanded(child, self.value(a)));
            match (local, name) {
                (Some("variable" | "param"), Some(name)) => {
                    let literal = (local == Some("variable"))
                        .then(|| self.literal_string(child))
                        .flatten();
                    declare(&mut context, &name, literal.as_deref());
                    if !variables.insert(name) {
                        self.duplicate(child, "XTSE0630");
                    }
                }
                (Some("template"), name) => {
                    if let Some(name) = name
                        && self.named.insert(name, templates).is_some()
                    {
                        self.duplicate(child, "XTSE0660");
                    }
                    let params = self
                        .document
                        .children(child)
                        .filter(|&param| self.xsl(param) == Some("param"))
                        .filter_map(|param| {
                            let name = self.attribute(param, "name")?;
                            self.expanded(param, self.value(name))
                        })
                        .collect();
                    self.template_params.push(params);
                    templates += 1;
                }
                // Numbered as `function` pushes them; the types are checked when a call runs.
                (Some("function"), Some(name)) if declarable(&name) => {
                    let params = self
                        .document
                        .children(child)
                        .filter(|&param| self.xsl(param) == Some("param"))
                        .count();
                    let namespace = name.namespace.as_deref().unwrap_or_default();
                    let registered = context.register_function(
                        namespace,
                        &name.local,
                        &vec!["item()*"; params],
                        "item()*",
                        Forward(functions),
                    );
                    // A second declaration of a name and arity is reported when it is compiled.
                    debug_assert!(matches!(registered, Ok(()) | Err(RegisterError::Duplicate)));
                    functions += 1;
                }
                _ => {}
            }
        }
        context
    }

    fn declaration(
        &mut self,
        element: NodeId,
        globals: &StaticContext,
        stylesheet: &mut Stylesheet,
    ) {
        let context = &*self.context(element, globals);
        match self.xsl(element) {
            Some("output") => self.output(element, &mut stylesheet.output),
            Some("variable") => stylesheet.variables.extend(self.variable(element, context)),
            Some("param") => stylesheet
                .parameters
                .extend(self.variable(element, context)),
            Some("template") => {
                let template = self.template(element, context, stylesheet.templates.len());
                stylesheet.templates.push(template);
            }
            Some("function") => self.function(element, context, &mut stylesheet.functions),
            _ => {
                let kind = ErrorKind::Element(self.written(element));
                self.report(element, kind);
            }
        }
    }

    fn output(&mut self, element: NodeId, output: &mut Output) {
        self.check_attributes(element);
        self.empty(element);
        if let Some(method) = self.attribute(element, "method")
            && self.value(method).trim() != "xml"
        {
            self.invalid(method);
        }
        for (name, property) in [
            ("indent", &mut output.indent),
            ("omit-xml-declaration", &mut output.omit_xml_declaration),
            ("standalone", &mut output.standalone),
        ] {
            let Some(attribute) = self.attribute(element, name) else {
                continue;
            };
            match self.value(attribute).trim() {
                "yes" => *property = Some(true),
                "no" => *property = Some(false),
                "omit" if name == "standalone" => *property = None,
                _ => self.invalid(attribute),
            }
        }
    }

    fn template(&mut self, element: NodeId, context: &StaticContext, index: usize) -> Template {
        self.check_attributes(element);
        let name = self.attribute(element, "name");
        let name = name.and_then(|a| self.name(a));
        let match_attribute = self.attribute(element, "match");
        let pattern = match_attribute.and_then(|a| self.pattern(a, context));
        if match_attribute.is_none() {
            if self.attribute(element, "name").is_none() {
                self.required(element, "match");
            }
            for rule_only in ["mode", "priority"] {
                if let Some(attribute) = self.attribute(element, rule_only) {
                    self.forbid_attribute(attribute);
                }
            }
        }
        let modes = Arc::new(self.template_modes(element));
        let priority = self.attribute(element, "priority").and_then(|attribute| {
            let priority = Decimal::parse_decimal(self.value(attribute).trim());
            priority.map_err(|_| self.invalid(attribute)).ok()
        });
        for pattern in pattern.into_iter().flat_map(|p| p.alternatives) {
            let rule = Rule {
                priority: priority
                    .clone()
                    .unwrap_or_else(|| pattern.default_priority()),
                pattern,
                template: index,
            };
            self.rules.push((Arc::new(rule), Arc::clone(&modes)));
        }
        let mut params = Vec::new();
        let body = self.sequence(element, context, Some(&mut params));
        Template { name, params, body }
    }

    fn template_modes(&mut self, element: NodeId) -> Modes {
        let Some(attribute) = self.attribute(element, "mode") else {
            return Modes::Listed(vec![None]);
        };
        let tokens: Vec<&str> = self.value(attribute).split_whitespace().collect();
        if tokens == ["#all"] {
            return Modes::All;
        }
        let mut modes = Vec::with_capacity(tokens.len());
        for token in &tokens {
            let mode = match *token {
                "#default" => None,
                _ => match self.expanded(element, token) {
                    Some(name) => Some(name),
                    None => break,
                },
            };
            if modes.contains(&mode) {
                break;
            }
            self.modes.extend(mode.clone());
            modes.push(mode);
        }
        if tokens.is_empty() || modes.len() < tokens.len() {
            self.invalid(attribute);
        }
        Modes::Listed(modes)
    }

    fn function(
        &mut self,
        element: NodeId,
        context: &StaticContext,
        functions: &mut Vec<Function>,
    ) {
        self.check_attributes(element);
        let attribute = self.required(element, "name");
        let mut name = attribute.and_then(|a| self.name(a));
        if let (Some(attribute), Some(found)) = (attribute, &name)
            && !declarable(found)
        {
            if found.namespace.is_none() {
                self.invalid(attribute);
            } else {
                let written = self.value(attribute).to_owned();
                self.report(attribute, ErrorKind::ReservedNamespace(written));
            }
            name = None;
        }
        let as_type = self.sequence_type(element, context);
        for child in self.document.children(element) {
            if self.xsl(child) == Some("param")
                && (self.attribute(child, "select").is_some() || self.has_content(child))
            {
                let kind = ErrorKind::FunctionDefault(self.written(child));
                self.report(child, kind);
            }
        }
        let mut params = Vec::new();
        let body = self.sequence(element, context, Some(&mut params));
        let Some(name) = name else {
            return;
        };
        let arity = params.len();
        if functions
            .iter()
            .any(|f| f.name == name && f.params.len() == arity)
        {
            self.duplicate(element, "XTSE0770");
        }
        functions.push(Function {
            name,
            params,
            as_type,
            body,
        });
    }
}

#[cfg(test)]
mod tests {
    use notar_xml::Options;

    use crate::tests::{compile, compiled, sheet};
    use crate::{Instruction, Part, Stylesheet};

    /// The line and column where `marker` first occurs in `text`.
    fn place(text: &str, marker: &str) -> (u32, u32) {
        let before = &text[..text.find(marker).expect(marker)];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().expect("a line").len() + 1;
        (line as u32, column as u32)
    }

    /// Asserts that `text` has one error, naming `named`, with `code`, at `marker`.
    fn refused(text: &str, marker: &str, named: &str, code: &str) {
        let errors = compile(text).expect_err(text);
        let [error] = &errors[..] else {
            panic!("{text}\n{errors:#?}");
        };
        let message = error.to_string();
        assert!(message.contains(named), "{text}\n{message}");
        assert_eq!(error.code(), Some(code), "{text}\n{message}");
        let position = error.position.expect("a position");
        assert_eq!(
            (position.line, position.column),
            place(text, marker),
            "{text}\n{message}"
        );
    }

    #[test]
    fn subset_errors_name_the_element() {
        for (line, (body, named)) in [
            (r#"<xsl:key name="k" match="a" use="."/>"#, "xsl:key"),
            (r#"<xsl:import href="a.xsl"/>"#, "xsl:import"),
            (r#"<xsl:include href="a.xsl"/>"#, "xsl:include"),
            (r#"<xsl:when test="1"/>"#, "xsl:when"),
            (r#"<data/>"#, "data"),
        ]
        .into_iter()
        .enumerate()
        {
            let text = sheet(&format!("{}{body}", "\n".repeat(line + 1)));
            refused(&text, body, named, "XTSE0010");
        }
        for (line, (body, named)) in [
            (r#"<xsl:copy-of select="."/>"#, "xsl:copy-of"),
            (r#"<xsl:element name="a"/>"#, "xsl:element"),
            (r#"<xsl:for-each-group select="."/>"#, "xsl:for-each-group"),
            (r#"<xsl:when test="1"/>"#, "xsl:when"),
            (r#"<xsl:otherwise/>"#, "xsl:otherwise"),
            (r#"<xsl:template match="a"/>"#, "xsl:template"),
            (r#"<xsl:with-param name="a"/>"#, "xsl:with-param"),
        ]
        .into_iter()
        .enumerate()
        {
            let text = sheet(&format!(
                "<xsl:template match=\"/\">{}{body}</xsl:template>",
                "\n".repeat(line + 1)
            ));
            refused(&text, body, named, "XTSE0010");
        }
        for (body, marker, named) in [
            (
                "<xsl:call-template name=\"t\">\n<a/></xsl:call-template>",
                "<a/>",
                "a",
            ),
            (
                "<xsl:for-each select=\".\">\n<xsl:sort/></xsl:for-each>",
                "<xsl:sort",
                "xsl:sort",
            ),
            ("<xsl:number>\n<a/></xsl:number>", "<a/>", "a"),
            ("<xsl:text>\n<a/></xsl:text>", "<a/>", "a"),
            (
                "<a/>\n<xsl:param name=\"late\"/>",
                "<xsl:param",
                "xsl:param",
            ),
            (
                "<xsl:choose><xsl:otherwise/>\n<xsl:when test=\"1\"/></xsl:choose>",
                "<xsl:when",
                "xsl:when",
            ),
            ("\n<xsl:choose/>", "<xsl:choose", "xsl:when"),
        ] {
            let text = sheet(&format!(
                "<xsl:template match=\"/\" name=\"t\">{body}</xsl:template>"
            ));
            let errors = compile(&text).expect_err(&text);
            let error = errors.first().expect("an error");
            assert!(error.to_string().contains(named), "{text}\n{error}");
            assert_eq!(error.code(), Some("XTSE0010"), "{text}\n{error}");
            let position = error.position.expect("a position");
            assert_eq!(
                (position.line, position.column),
                place(&text, marker),
                "{text}"
            );
        }
        let root = "\n\n<html/>";
        refused(root, "<html", "html", "XTSE0010");
        let simplified =
            r#"<a xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xsl:version="2.0"/>"#;
        refused(simplified, "<a", "a", "XTSE0010");
        let text = sheet("\n\nstray");
        let errors = compile(&text).expect_err("text between declarations");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code(), Some("XTSE0120"));
    }

    #[test]
    fn subset_errors_name_the_attribute_and_value() {
        for (body, marker, named, code) in [
            (
                "<xsl:template match=\"a\">\n<xsl:attribute name=\"n\" namespace=\"u\"/></xsl:template>",
                "namespace=",
                "namespace",
                "XTSE0090",
            ),
            (
                "\n\n<xsl:template match=\"a\" as=\"item()\"/>",
                "as=",
                "as",
                "XTSE0090",
            ),
            (
                "<xsl:template match=\"a\"\nxsl:version=\"2.0\"/>",
                "xsl:version=\"2.0\"/>",
                "version",
                "XTSE0090",
            ),
            (
                "<xsl:template match=\"a\">\n\n\n<a xsl:use-attribute-sets=\"s\"/></xsl:template>",
                "xsl:use-attribute-sets",
                "use-attribute-sets",
                "XTSE0090",
            ),
            (
                "<xsl:template\nmode=\"m\" name=\"n\"/>",
                "mode=",
                "mode",
                "XTSE0090",
            ),
            (
                "<xsl:output\n\nmethod=\"text\"/>",
                "method=",
                "text",
                "XTSE0020",
            ),
            (
                "<xsl:output\nindent=\"true\"/>",
                "indent=",
                "true",
                "XTSE0020",
            ),
            (
                "<xsl:template match=\"a\">\n<xsl:number\nlevel=\"any\"/></xsl:template>",
                "level=",
                "any",
                "XTSE0020",
            ),
            (
                "<xsl:template match=\"a\"\npriority=\"high\"/>",
                "priority=",
                "high",
                "XTSE0020",
            ),
            (
                "<xsl:template match=\"a\"\nmode=\"#all m\"/>",
                "mode=",
                "#all m",
                "XTSE0020",
            ),
            (
                "<xsl:template match=\"a\"\nmode=\"#current\"/>",
                "mode=",
                "#current",
                "XTSE0020",
            ),
            (
                "<xsl:template\nname=\"q:n\"/>",
                "name=\"q:n",
                "q:n",
                "XTSE0020",
            ),
            ("<xsl:function\nname=\"g\"/>", "name=", "g", "XTSE0020"),
            ("\n<xsl:template/>", "<xsl:template", "match", "XTSE0010"),
            (
                "<xsl:template match=\"a\">\n<xsl:if/></xsl:template>",
                "<xsl:if",
                "test",
                "XTSE0010",
            ),
            (
                "<xsl:template match=\"a\">\n<xsl:call-template name=\"none\"/></xsl:template>",
                "name=\"none",
                "none",
                "XTSE0650",
            ),
            (
                "<xsl:template name=\"n\"/>\n<xsl:template name=\"n\"/>",
                "name=\"n\"/></",
                "n",
                "XTSE0660",
            ),
            (
                "<xsl:variable name=\"v\"/>\n<xsl:param name=\"v\"/>",
                "name=\"v\"/></",
                "v",
                "XTSE0630",
            ),
            (
                "<xsl:function name=\"f:g\"/>\n<xsl:function name=\"f:g\"/>",
                "name=\"f:g\"/></",
                "g",
                "XTSE0770",
            ),
            (
                "<xsl:template name=\"n\"><xsl:param name=\"a\"/>\n<xsl:param name=\"a\"/></xsl:template>",
                "name=\"a\"/></xsl:t",
                "a",
                "XTSE0580",
            ),
            (
                "<xsl:template name=\"n\"><xsl:next-match><xsl:with-param name=\"a\"/>\n<xsl:with-param name=\"a\"/></xsl:next-match></xsl:template>",
                "name=\"a\"/></xsl:next",
                "a",
                "XTSE0670",
            ),
            (
                "<xsl:variable name=\"v\"\nselect=\"1\">2</xsl:variable>",
                "<xsl:variable",
                "xsl:variable",
                "XTSE0620",
            ),
            (
                "<xsl:function name=\"f:g\">\n<xsl:param name=\"a\" select=\"1\"/></xsl:function>",
                "<xsl:param",
                "xsl:param",
                "XTSE0760",
            ),
            (
                "<xsl:template match=\"a\">\n<xsl:value-of select=\"1 +\"/></xsl:template>",
                "select=",
                "xsl:value-of/@select",
                "XPST0003",
            ),
            (
                "<xsl:template match=\"a\">\n<xsl:variable name=\"v\" as=\"xs:nope\"/></xsl:template>",
                "as=",
                "xsl:variable/@as",
                "XPST0051",
            ),
            (
                "<xsl:template\nmatch=\"a[nonesuch()]\"/>",
                "match=",
                "nonesuch",
                "XPST0017",
            ),
        ] {
            refused(&sheet(body), marker, named, code);
        }
        let excluding = "<xsl:stylesheet version=\"2.0\"\nexclude-result-prefixes=\"x\"\n\
            xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\"/>";
        refused(
            excluding,
            "exclude-result-prefixes",
            "exclude-result-prefixes",
            "XTSE0090",
        );
        let old =
            "<xsl:transform\nversion=\"1.0\" xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\"/>";
        refused(old, "version", "1.0", "XTSE0020");
        let none = "<xsl:transform xmlns:xsl=\"http://www.w3.org/1999/XSL/Transform\"/>";
        refused(none, "<xsl", "version", "XTSE0010");
    }

    #[test]
    fn subset_errors_name_the_pattern() {
        for (line, pattern) in [
            "key('k', 'v')",
            "id('x')",
            "ancestor::a",
            "a/..",
            "a[",
            "q:a",
        ]
        .into_iter()
        .enumerate()
        {
            let text = sheet(&format!(
                "{}<xsl:template match=\"{pattern}\"/>",
                "\n".repeat(line + 1)
            ));
            refused(&text, "match=", pattern, "XTSE0340");
        }
        let counted =
            sheet("<xsl:template match=\"a\">\n<xsl:number count=\"ancestor::a\"/></xsl:template>");
        refused(&counted, "count=", "ancestor::a", "XTSE0340");
    }

    #[test]
    fn subset_errors_are_all_returned() {
        let text = sheet(
            r#"<xsl:key name="k"/>
              <xsl:template match="a/..">
                <xsl:value-of select="$none"/>
                <xsl:variable name="v" select="nope()"/>
                <xsl:value-of select="$v"/>
              </xsl:template>"#,
        );
        let errors = compile(&text).expect_err("four violations");
        let codes: Vec<_> = errors.iter().map(|error| error.code()).collect();
        assert_eq!(
            codes,
            [
                Some("XTSE0010"),
                Some("XTSE0340"),
                Some("XPST0008"),
                Some("XPST0017")
            ],
            "{errors:#?}"
        );
    }

    #[test]
    fn subset_errors_bound_the_nesting() {
        // A caller may raise the parser's depth limit; the compiler keeps its own.
        let nested = |depth: usize| {
            let body = format!(
                "<xsl:template match=\"/\">{}{}</xsl:template>",
                "<xsl:if test=\"1\"><a b=\"{1}\">".repeat(depth / 2),
                "</a></xsl:if>".repeat(depth / 2)
            );
            let mut options = Options::default();
            options.max_depth = 100_000;
            let document = notar_xml::parse(sheet(&body).as_bytes(), &options).expect("XML");
            std::thread::Builder::new()
                .stack_size(1 << 20)
                .spawn(move || Stylesheet::compile(&document).map(drop))
                .expect("a thread")
                .join()
                .expect("no panic")
        };
        assert_eq!(nested(126), Ok(()));
        nested(130).expect_err("past the limit");
        let errors = nested(20_000).expect_err("too deep");
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors[0].to_string().contains("nest"), "{}", errors[0]);
    }

    fn parts(value: &str) -> String {
        let stylesheet = compiled(&sheet(&format!(
            "<xsl:template match=\"/\"><a b=\"{value}\"/></xsl:template>"
        )));
        let Instruction::Literal(element) = &stylesheet.templates[0].body[0] else {
            panic!("a literal element");
        };
        let parts = element.attributes[0].value.0.iter().map(|part| match part {
            Part::Text(text) => format!("[{text}]"),
            Part::Expression(_) => "E".to_owned(),
        });
        parts.collect()
    }

    #[test]
    fn avt_splits_into_text_and_expressions() {
        for (value, expected) in [
            ("a{{b}}{1+1}c", "[a{b}]E[c]"),
            ("{'}'}", "E"),
            ("{Q{u}x}", "E"),
            ("{ (: } :) 1}", "E"),
            ("{1}{2}}}", "EE[}]"),
            ("plain", "[plain]"),
            ("", ""),
        ] {
            assert_eq!(parts(value), expected, "{value}");
        }
        let stylesheet = compiled(&sheet(
            "<xsl:template match=\"/\"><xsl:attribute name=\"n{1}\"/></xsl:template>",
        ));
        let Instruction::Attribute { name, .. } = &stylesheet.templates[0].body[0] else {
            panic!("an attribute instruction");
        };
        assert_eq!(name.0.len(), 2);
    }

    #[test]
    fn avt_errors_are_named() {
        for (value, named, code) in [
            ("a{1", "a{1", "XTSE0350"),
            ("a{", "a{", "XTSE0350"),
            ("a}b", "a}b", "XTSE0370"),
            ("{}", "a/@b", "XPST0003"),
            ("{1 +}", "a/@b", "XPST0003"),
            ("{'x}", "a/@b", "XPST0003"),
        ] {
            let text = sheet(&format!(
                "<xsl:template match=\"/\">\n<a b=\"{value}\"/></xsl:template>"
            ));
            refused(&text, "b=\"", named, code);
        }
    }

    fn folds(body: &str) -> (usize, usize) {
        let stylesheet = compiled(&sheet(body));
        stylesheet
            .expressions()
            .map(|expression| expression.regex_calls())
            .fold((0, 0), |sum, one| (sum.0 + one.0, sum.1 + one.1))
    }

    #[test]
    fn global_literal_fold_reaches_every_use() {
        let uses = r#"<xsl:template match="a[matches(., $re)]">
                <xsl:if test="matches(., $re)"><b c="{tokenize(., $re)}"/></xsl:if>
              </xsl:template>
              <xsl:function name="f:g">
                <xsl:param name="s"/>
                <xsl:sequence select="replace($s, $re, '')"/>
              </xsl:function>
              <xsl:variable name="other" select="tokenize('a', $re)"/>"#;
        for declaration in [
            r#"<xsl:variable name="re" select="'[0-9]'"/>"#,
            r#"<xsl:variable name="re" as="xs:string" select="'[0-9]'"/>"#,
        ] {
            assert_eq!(folds(&format!("{declaration}{uses}")), (5, 5));
            assert_eq!(folds(&format!("{uses}{declaration}")), (5, 5));
        }
        for declaration in [
            r#"<xsl:param name="re" select="'[0-9]'"/>"#,
            r#"<xsl:variable name="re" select="concat('[0-9]', '+')"/>"#,
            r#"<xsl:variable name="re" as="xs:untypedAtomic" select="'a'"/>"#,
            r#"<xsl:variable name="re">a</xsl:variable>"#,
        ] {
            assert_eq!(folds(&format!("{declaration}{uses}")), (5, 0));
        }
    }

    #[test]
    fn global_literal_fold_stops_at_a_local_of_the_name() {
        let global = r#"<xsl:variable name="re" select="'[0-9]'"/>"#;
        let call = r#"<xsl:if test="matches(., $re)"/>"#;
        for (body, folded) in [
            (
                format!(
                    r#"<xsl:template match="a"><xsl:variable name="re" select="."/>{call}</xsl:template>"#
                ),
                (1, 0),
            ),
            (
                format!(
                    r#"<xsl:template match="a"><xsl:param name="re"/>{call}</xsl:template>"#
                ),
                (1, 0),
            ),
            (
                format!(
                    r#"<xsl:function name="f:g"><xsl:param name="re"/>{call}</xsl:function>"#
                ),
                (1, 0),
            ),
            (
                format!(
                    r#"<xsl:template match="a"><xsl:for-each select="."><xsl:variable name="re" select="."/>{call}</xsl:for-each>{call}</xsl:template>"#
                ),
                (2, 1),
            ),
            // The local comes into scope after its own `select`.
            (
                r#"<xsl:template match="a"><xsl:variable name="re" select="matches(., $re)"/></xsl:template>"#
                    .to_owned(),
                (1, 1),
            ),
            // A local string literal folds like a global one.
            (
                format!(
                    r#"<xsl:template match="a"><xsl:variable name="re" select="'b'"/>{call}</xsl:template>"#
                ),
                (1, 1),
            ),
        ] {
            assert_eq!(folds(&format!("{global}{body}")), folded, "{body}");
        }
    }
}
