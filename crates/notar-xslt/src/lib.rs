//! A compiler and executor for the XSLT subset that compiled Schematron rule sets are written
//! in. Every element, attribute and pattern form outside the subset is a [`CompileError`].

mod compile;
mod execute;
mod pattern;

use std::collections::BTreeMap;
use std::sync::Arc;

use notar_xml::{Document, NodeId};
use notar_xpath::{Expression, SequenceMatcher, StaticContext};

pub use compile::{CompileError, ErrorKind, language};
pub use execute::{Resolver, RunError, RunOptions};
pub use pattern::{Mode, PathPattern, Pattern, PatternError, Rule, Start, Step, Test};

/// An expanded name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name {
    /// `None` for no namespace.
    pub namespace: Option<String>,
    pub local: String,
}

/// A compiled stylesheet. It borrows nothing from the tree it was compiled from.
#[derive(Debug)]
#[non_exhaustive]
pub struct Stylesheet {
    /// The template rules and named templates, in declaration order.
    pub templates: Vec<Template>,
    /// The rule index per mode, `None` being the unnamed mode. Every mode a template or an
    /// `xsl:apply-templates` names has an entry.
    pub modes: BTreeMap<Option<Name>, Mode>,
    pub functions: Vec<Function>,
    /// The global `xsl:variable` declarations.
    pub variables: Vec<Variable>,
    /// The global `xsl:param` declarations, whose values a caller may set.
    pub parameters: Vec<Variable>,
    pub output: Output,
    /// The base URI of the stylesheet, which the [`Resolver`] of a run receives with every href.
    /// A tree carries none, so the caller sets it.
    pub base_uri: Option<String>,
    expressions: Vec<Arc<Expression>>,
    /// The (prefix, namespace name) pairs the stylesheet element binds.
    namespaces: Vec<(String, String)>,
}

const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<Stylesheet>();
};

impl Stylesheet {
    /// Compiles the stylesheet `document` holds.
    ///
    /// # Errors
    ///
    /// Everything in the stylesheet that is outside the subset or has a static error.
    pub fn compile(document: &Document) -> Result<Self, Vec<CompileError>> {
        compile::stylesheet(document)
    }

    /// Compiles the `xsl:function` children of `parent`, an element of any language, as a
    /// stylesheet with functions only, to run with [`with_functions`](Self::with_functions).
    /// Names resolve through the namespaces in scope where a function is declared, expressions
    /// under `context`. The returned context is `context` with every function registered, also
    /// when a function has errors. Other children of `parent` are the caller's.
    pub fn compile_functions(
        document: &Document,
        parent: NodeId,
        context: &StaticContext,
    ) -> (StaticContext, Result<Self, Vec<CompileError>>) {
        compile::functions(document, parent, context)
    }

    /// Every XPath expression of the stylesheet, those of patterns and attribute value templates
    /// included.
    pub fn expressions(&self) -> impl Iterator<Item = &Expression> {
        self.expressions.iter().map(|expression| &**expression)
    }

    /// Whether an expression of the stylesheet, in a function body or elsewhere, reads the
    /// current date and time or the implicit timezone, which a run then has to be given.
    pub fn reads_clock(&self) -> bool {
        self.expressions().any(Expression::reads_clock)
    }
}

/// The `xsl:output` properties; `None` where the stylesheet does not say.
#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Output {
    pub indent: Option<bool>,
    pub omit_xml_declaration: Option<bool>,
    pub standalone: Option<bool>,
}

/// An `xsl:template`.
#[derive(Debug)]
#[non_exhaustive]
pub struct Template {
    pub name: Option<Name>,
    pub params: Vec<Variable>,
    pub body: Vec<Instruction>,
}

/// An `xsl:function`.
#[derive(Debug)]
#[non_exhaustive]
pub struct Function {
    pub name: Name,
    pub params: Vec<Variable>,
    /// The declared result type.
    pub as_type: Option<SequenceMatcher>,
    pub body: Vec<Instruction>,
}

/// A variable, parameter or argument of a template.
#[derive(Debug)]
#[non_exhaustive]
pub struct Variable {
    pub name: Name,
    /// The declared type.
    pub as_type: Option<SequenceMatcher>,
    pub content: Content,
}

/// Where an instruction takes its value from.
#[derive(Debug)]
pub enum Content {
    /// The `select` expression.
    Select(Arc<Expression>),
    /// The instructions inside the element, possibly none.
    Body(Vec<Instruction>),
}

/// An attribute value template.
#[derive(Debug)]
pub struct ValueTemplate(pub Vec<Part>);

/// A piece of an attribute value template.
#[derive(Debug)]
pub enum Part {
    /// Text with `{{` and `}}` already read as single braces.
    Text(String),
    Expression(Arc<Expression>),
}

/// An element of the stylesheet that is not an instruction and is copied to the result.
#[derive(Debug)]
#[non_exhaustive]
pub struct LiteralElement {
    pub name: Name,
    pub prefix: Option<String>,
    /// The (prefix, namespace name) pairs in scope, without the XSLT namespace.
    pub namespaces: Vec<(String, String)>,
    pub attributes: Vec<LiteralAttribute>,
    pub body: Vec<Instruction>,
}

/// An attribute of a literal result element.
#[derive(Debug)]
#[non_exhaustive]
pub struct LiteralAttribute {
    pub name: Name,
    pub prefix: Option<String>,
    pub value: ValueTemplate,
}

/// The mode `xsl:apply-templates` selects rules from.
#[derive(Debug, PartialEq, Eq)]
pub enum ModeRef {
    /// `#current`
    Current,
    /// `None` for the unnamed mode.
    Named(Option<Name>),
}

/// The levels `xsl:number` counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Single,
    Multiple,
}

/// One step of a sequence constructor.
#[derive(Debug)]
#[non_exhaustive]
pub enum Instruction {
    Literal(Box<LiteralElement>),
    /// A text node of the stylesheet or the content of `xsl:text`.
    Text(String),
    ValueOf {
        content: Content,
        separator: Option<ValueTemplate>,
    },
    Attribute {
        name: ValueTemplate,
        /// The (prefix, namespace name) pairs in scope, without the XSLT namespace.
        namespaces: Vec<(String, String)>,
        content: Content,
    },
    Comment(Vec<Instruction>),
    Sequence(Content),
    Number {
        count: Option<Pattern>,
        level: Level,
    },
    If {
        test: Arc<Expression>,
        body: Vec<Instruction>,
    },
    Choose {
        /// The test and body of each `xsl:when`.
        branches: Vec<(Arc<Expression>, Vec<Instruction>)>,
        otherwise: Vec<Instruction>,
    },
    ForEach {
        select: Arc<Expression>,
        body: Vec<Instruction>,
    },
    ApplyTemplates {
        /// `None` for the children of the context node.
        select: Option<Arc<Expression>>,
        mode: ModeRef,
        params: Vec<Variable>,
    },
    CallTemplate {
        /// An index into [`Stylesheet::templates`].
        template: usize,
        params: Vec<Variable>,
    },
    NextMatch {
        params: Vec<Variable>,
    },
    Variable(Box<Variable>),
}

#[cfg(test)]
pub(crate) mod tests {
    use notar_xml::{NodeKind, Options};

    use super::*;

    pub(crate) fn compile(text: &str) -> Result<Stylesheet, Vec<CompileError>> {
        let document = notar_xml::parse(text.as_bytes(), &Options::default()).expect(text);
        Stylesheet::compile(&document)
    }

    pub(crate) fn compiled(text: &str) -> Stylesheet {
        compile(text).unwrap_or_else(|errors| panic!("{text}\n{errors:?}"))
    }

    /// A stylesheet holding `body`, with the prefixes `xsl`, `xs`, `f` and `p`.
    pub(crate) fn sheet(body: &str) -> String {
        format!(
            r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:f="urn:f" xmlns:p="urn:p">{body}</xsl:stylesheet>"#
        )
    }

    pub(crate) fn name(namespace: Option<&str>, local: &str) -> Name {
        Name {
            namespace: namespace.map(str::to_owned),
            local: local.to_owned(),
        }
    }

    #[test]
    fn compile_subset_takes_every_element_and_attribute() {
        let stylesheet = compiled(
            r##"<xsl:transform version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:f="urn:f" xmlns:x="urn:x" x:a="1">
              <x:data>ignored <xsl:key/></x:data>
              <xsl:output method="xml" indent="yes" omit-xml-declaration="no" standalone="omit"/>
              <xsl:param name="p" as="xs:string" select="'a'" x:a="1"/>
              <xsl:variable name="v" as="xs:string" select="'b'"/>
              <xsl:function name="f:g" as="xs:string">
                <xsl:param name="a" as="xs:string"/>
                <xsl:sequence select="$a"/>
              </xsl:function>
              <xsl:template match="/" mode="m #default" priority="1.5" name="main">
                <xsl:param name="q" as="xs:integer" select="1"/>
                <xsl:apply-templates select="*" mode="m">
                  <xsl:with-param name="q" as="xs:integer" select="2"/>
                </xsl:apply-templates>
                <xsl:apply-templates mode="#current"/>
                <xsl:attribute name="a{$v}" select="1"/>
                <xsl:call-template name="main">
                  <xsl:with-param name="q">3</xsl:with-param>
                </xsl:call-template>
                <xsl:choose>
                  <xsl:when test="$q">t</xsl:when>
                  <xsl:otherwise><xsl:comment>c</xsl:comment></xsl:otherwise>
                </xsl:choose>
                <xsl:for-each select="*">
                  <xsl:variable name="here" select="."/>
                  <xsl:if test="$here"><xsl:next-match/></xsl:if>
                </xsl:for-each>
                <xsl:number level="multiple" count="*"/>
                <xsl:number level="single"/>
                <xsl:text> </xsl:text>
                <xsl:value-of select="$p" separator=", "/>
                <xsl:variable name="local" as="node()*"><x:a/></xsl:variable>
                <xsl:sequence select="$local"/>
              </xsl:template>
            </xsl:transform>"##,
        );
        // The document is dropped; the compiled form stands alone.
        assert_eq!(
            stylesheet.output,
            Output {
                indent: Some(true),
                omit_xml_declaration: Some(false),
                standalone: None,
            }
        );
        assert_eq!(stylesheet.parameters[0].name, name(None, "p"));
        assert_eq!(stylesheet.variables[0].name, name(None, "v"));
        assert_eq!(stylesheet.functions[0].name, name(Some("urn:f"), "g"));
        assert_eq!(stylesheet.functions[0].params.len(), 1);
        assert!(stylesheet.functions[0].as_type.is_some());
        let template = &stylesheet.templates[0];
        assert_eq!(template.name, Some(name(None, "main")));
        assert_eq!(template.params.len(), 1);
        assert_eq!(template.body.len(), 12, "{:#?}", template.body);
        assert!(matches!(
            &template.body[0],
            Instruction::ApplyTemplates { mode: ModeRef::Named(Some(_)), params, .. }
                if params.len() == 1
        ));
        assert!(matches!(
            &template.body[1],
            Instruction::ApplyTemplates {
                mode: ModeRef::Current,
                select: None,
                ..
            }
        ));
        assert!(matches!(
            &template.body[3],
            Instruction::CallTemplate { template: 0, .. }
        ));
        for mode in [None, Some(name(None, "m"))] {
            let rules = stylesheet.modes[&mode].candidates(NodeKind::Document, None);
            assert_eq!(rules.count(), 1, "{mode:?}");
        }
        assert_eq!(stylesheet.expressions().count(), 14);
    }

    #[test]
    fn compile_subset_takes_declarations_in_any_order() {
        let stylesheet = compiled(
            r#"<xsl:stylesheet version="3.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:f="urn:f">
              <xsl:template match="a">
                <xsl:call-template name="later"/>
                <xsl:value-of select="$v + $p"/>
              </xsl:template>
              <xsl:template name="later"><xsl:param name="x"/></xsl:template>
              <xsl:function name="f:g"><xsl:sequence select="$v"/></xsl:function>
              <xsl:variable name="v" select="$p"/>
              <xsl:param name="p"/>
              <xsl:output indent="no"/>
            </xsl:stylesheet>"#,
        );
        assert!(matches!(
            stylesheet.templates[0].body[0],
            Instruction::CallTemplate { template: 1, .. }
        ));
        assert_eq!(stylesheet.output.indent, Some(false));
    }

    #[test]
    fn literal_result_elements_keep_names_namespaces_and_text() {
        let stylesheet = compiled(&sheet(
            r#"<xsl:template match="/">
                <out xmlns="urn:d" a="x{1}" p:b="y">
                  <p:in/>
                  <!-- ignored -->
                  <xsl:text>  </xsl:text>
                  <xsl:text> a<!-- c -->b </xsl:text>
                </out>
                <e> kept </e>
              </xsl:template>"#,
        ));
        let [Instruction::Literal(out), Instruction::Literal(e)] =
            &stylesheet.templates[0].body[..]
        else {
            panic!("{:#?}", stylesheet.templates[0].body);
        };
        assert_eq!(out.name, name(Some("urn:d"), "out"));
        assert_eq!(out.prefix, None);
        let mut namespaces = out.namespaces.clone();
        namespaces.sort();
        let prefixes: Vec<&str> = namespaces.iter().map(|(prefix, _)| &**prefix).collect();
        assert_eq!(prefixes, ["", "f", "p", "xml", "xs"]);
        assert_eq!(namespaces[0].1, "urn:d");
        assert_eq!(out.attributes[0].name, name(None, "a"));
        assert_eq!(out.attributes[0].value.0.len(), 2);
        assert_eq!(out.attributes[1].name, name(Some("urn:p"), "b"));
        assert_eq!(out.attributes[1].prefix.as_deref(), Some("p"));
        let [
            Instruction::Literal(inner),
            Instruction::Text(blank),
            Instruction::Text(words),
        ] = &out.body[..]
        else {
            panic!("{:#?}", out.body);
        };
        assert_eq!(inner.name, name(Some("urn:p"), "in"));
        assert_eq!(inner.prefix.as_deref(), Some("p"));
        assert_eq!((blank.as_str(), words.as_str()), ("  ", " ab "));
        assert!(matches!(&e.body[..], [Instruction::Text(text)] if text == " kept "));
    }
}
