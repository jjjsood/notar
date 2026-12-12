//! Match patterns and the rule index.

use std::collections::BTreeMap;
use std::fmt;
use std::slice;
use std::sync::Arc;

use notar_xml::NodeKind;
use notar_xpath::{
    Atomic, Axis, Decimal, DynamicContext, EQName, Error, Expr, ExprKind, Expression, Item,
    KindTest, NameTest, Node, NodeTest, NodeTestKind, Postfix, PostfixKind, Span, StaticContext,
    StaticError, effective_boolean_value,
};

use crate::Name;

const FN: &str = "http://www.w3.org/2005/xpath-functions";

/// A pattern, which a node matches when it matches one of the alternatives.
#[derive(Debug)]
#[non_exhaustive]
pub struct Pattern {
    pub alternatives: Vec<PathPattern>,
}

/// A pattern without `|`: where it starts and the steps from there to the matched node.
#[derive(Debug)]
#[non_exhaustive]
pub struct PathPattern {
    pub start: Start,
    pub steps: Vec<Step>,
}

/// What a pattern holds before its steps.
#[derive(Debug)]
pub enum Start {
    /// A relative pattern, which may match anywhere in a tree.
    Relative,
    /// `/`
    Root,
    /// `root()`
    RootFunction,
    /// `$name`; the expression is the variable reference.
    Variable(Arc<Expression>),
    /// A parenthesized union with predicates or steps after it, as in `(a | b)[1]/c`: a node the
    /// steps lead back to has to match one of the alternatives and pass the predicates.
    Group {
        alternatives: Vec<PathPattern>,
        predicates: Vec<Arc<Expression>>,
    },
}

/// One step of a pattern.
#[derive(Debug)]
#[non_exhaustive]
pub struct Step {
    /// Joined to what precedes it by `//` rather than `/`.
    pub descendant: bool,
    /// On the attribute axis rather than the child axis.
    pub attribute: bool,
    pub test: Test,
    pub predicates: Vec<Arc<Expression>>,
}

/// The node test of a step.
#[derive(Debug)]
pub enum Test {
    Name(Name),
    /// `*`
    AnyName,
    /// `prefix:*` or `Q{uri}*`; `None` for no namespace.
    InNamespace(Option<String>),
    /// `*:local`
    AnyNamespace(String),
    /// `node()`
    AnyNode,
    /// `text()`
    Text,
    /// `comment()`
    Comment,
    /// `processing-instruction()`
    ProcessingInstruction,
}

/// One alternative of the pattern of a template rule.
#[derive(Debug)]
#[non_exhaustive]
pub struct Rule {
    pub pattern: PathPattern,
    pub priority: Decimal,
    /// An index into [`Stylesheet::templates`](crate::Stylesheet::templates).
    pub template: usize,
}

/// The template rules of one mode, by the node kind and name their last step can match.
#[derive(Debug, Default)]
pub struct Mode {
    elements: BTreeMap<Name, Vec<Arc<Rule>>>,
    attributes: BTreeMap<Name, Vec<Arc<Rule>>>,
    /// The rules that name no node, per [`slot`].
    any: [Vec<Arc<Rule>>; 6],
}

const KINDS: &[NodeKind] = &[
    NodeKind::Document,
    NodeKind::Element,
    NodeKind::Attribute,
    NodeKind::Text,
    NodeKind::Comment,
    NodeKind::ProcessingInstruction,
];

/// The place of `kind` in [`KINDS`]; no pattern matches a namespace declaration.
fn slot(kind: NodeKind) -> Option<usize> {
    KINDS.iter().position(|&known| known == kind)
}

/// Rules are tried by descending priority, the later declared first.
fn rank(rule: &Rule) -> (&Decimal, usize) {
    (&rule.priority, rule.template)
}

impl Mode {
    /// The rules whose last step can match a node of this kind and name, in the order they are
    /// tried. The rest of each pattern still has to be matched.
    pub fn candidates(&self, kind: NodeKind, name: Option<&Name>) -> impl Iterator<Item = &Rule> {
        let named = match (kind, name) {
            (NodeKind::Element, Some(name)) => self.elements.get(name),
            (NodeKind::Attribute, Some(name)) => self.attributes.get(name),
            _ => None,
        };
        let mut named = named.into_iter().flatten().peekable();
        let any = slot(kind).map(|slot| &self.any[slot]);
        let mut any = any.into_iter().flatten().peekable();
        std::iter::from_fn(move || {
            let first = match (named.peek(), any.peek()) {
                (Some(one), Some(other)) => rank(one) > rank(other),
                (one, _) => one.is_some(),
            };
            let rule = if first { named.next() } else { any.next() };
            rule.map(|rule| &**rule)
        })
    }

    pub(crate) fn add(&mut self, rule: &Arc<Rule>) {
        let mut targets = Vec::new();
        rule.pattern.targets(&mut targets);
        for (at, &(kind, name)) in targets.iter().enumerate() {
            // A node finds the rule once: not twice under one target, nor under its name as well
            // as under its kind.
            if targets[..at].contains(&(kind, name))
                || (name.is_some() && targets.contains(&(kind, None)))
            {
                continue;
            }
            let bucket = match (kind, name) {
                (NodeKind::Element, Some(name)) => self.elements.entry(name.clone()).or_default(),
                (NodeKind::Attribute, Some(name)) => {
                    self.attributes.entry(name.clone()).or_default()
                }
                _ => &mut self.any[slot(kind).expect("a pattern matches only the listed kinds")],
            };
            bucket.push(Arc::clone(rule));
        }
    }

    /// Brings every bucket into the order [`candidates`](Self::candidates) reads it in.
    pub(crate) fn sort(&mut self) {
        let named = self
            .elements
            .values_mut()
            .chain(self.attributes.values_mut());
        for bucket in named.chain(&mut self.any) {
            bucket.sort_by(|one, other| rank(other).cmp(&rank(one)));
        }
    }
}

impl Pattern {
    /// Compiles `text` as a match pattern, its expressions under `context` and the prefixes of
    /// its name tests through `namespace`.
    ///
    /// # Errors
    ///
    /// [`PatternError`] for text outside the pattern subset or with a static error.
    pub fn compile<'n>(
        text: &str,
        context: &StaticContext,
        namespace: &dyn Fn(&str) -> Option<&'n str>,
    ) -> Result<Self, PatternError> {
        let namespace = |prefix: &str| namespace(prefix);
        let reader = Reader {
            text,
            context,
            namespace: &namespace,
            expressions: &mut Vec::new(),
        };
        reader
            .alternatives()
            .map(|alternatives| Self { alternatives })
    }

    /// Whether `node` matches one of the alternatives; every node looked at takes a step.
    ///
    /// # Errors
    ///
    /// Running out of `steps`, a variable without a value, a missing date or timezone and a
    /// failed host function. Any other dynamic error of a predicate is a non-match.
    pub fn matches<'d>(
        &self,
        node: Node<'d>,
        context: &DynamicContext<'d>,
        steps: &mut u64,
    ) -> Result<bool, Error> {
        any(&self.alternatives, node, context, steps)
    }

    /// The expressions of step predicates, variable starts and groups.
    pub fn expressions(&self) -> impl Iterator<Item = &Expression> {
        let mut found = Vec::new();
        for alternative in &self.alternatives {
            alternative.collect(&mut found);
        }
        found.into_iter()
    }

    /// Whether an expression of a step predicate, a variable start or a group reads the current
    /// date and time or the implicit timezone.
    pub fn reads_clock(&self) -> bool {
        self.expressions().any(Expression::reads_clock)
    }
}

fn any<'d>(
    alternatives: &[PathPattern],
    node: Node<'d>,
    context: &DynamicContext<'d>,
    steps: &mut u64,
) -> Result<bool, Error> {
    for alternative in alternatives {
        if alternative.matches(node, context, steps)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn charge(steps: &mut u64, count: usize) -> Result<(), Error> {
    *steps = steps.checked_sub(count as u64).ok_or(Error::StepBudget)?;
    Ok(())
}

/// Whether `value`, of a predicate evaluated at `position`, keeps the node. A predicate that
/// raises a dynamic error does not match; running out of steps, a variable without a value, a
/// missing clock and a failed function of the run stay errors.
fn holds<'d>(
    predicate: &Expression,
    node: Node<'d>,
    position: usize,
    size: usize,
    context: &DynamicContext<'d>,
    steps: &mut u64,
) -> Result<bool, Error> {
    let item = Item::Node(node);
    let value = predicate.evaluate_with(context, Some((&item, position, size)), steps);
    let kept = value.and_then(|value| match &value[..] {
        [Item::Atomic(Atomic::Double(number))] => Ok(*number == position as f64),
        [Item::Atomic(number @ (Atomic::Integer(_) | Atomic::Decimal(_)))] => {
            Ok(number.to_string() == position.to_string())
        }
        value => effective_boolean_value(value),
    });
    match kept {
        Err(
            error @ (Error::StepBudget
            | Error::NoContextItem
            | Error::ClockNotSupplied(_)
            | Error::Host(_)),
        ) => Err(error),
        kept => Ok(kept.unwrap_or(false)),
    }
}

/// Whether `node` passes `predicates` among `candidates`, each predicate numbering what the ones
/// before it kept.
fn passes<'d>(
    predicates: &[Arc<Expression>],
    node: Node<'d>,
    mut candidates: Vec<Node<'d>>,
    context: &DynamicContext<'d>,
    steps: &mut u64,
) -> Result<bool, Error> {
    let Some((last, earlier)) = predicates.split_last() else {
        return Ok(true);
    };
    for predicate in earlier {
        let size = candidates.len();
        let mut kept = Vec::new();
        for (at, &candidate) in candidates.iter().enumerate() {
            if holds(predicate, candidate, at + 1, size, context, steps)? {
                kept.push(candidate);
            }
        }
        candidates = kept;
    }
    match candidates.iter().position(|&candidate| candidate == node) {
        Some(at) => holds(last, node, at + 1, candidates.len(), context, steps),
        None => Ok(false),
    }
}

/// The parent of `node`.
pub(crate) fn parent(node: Node) -> Option<Node> {
    node.at(node.document().parent(node.id())?)
}

/// The nodes `node` stands among: the children, or for an attribute the attributes, of its
/// parent.
fn siblings<'d>(node: Node<'d>, steps: &mut u64) -> Result<Vec<Node<'d>>, Error> {
    let Some(parent) = parent(node) else {
        charge(steps, 1)?;
        return Ok(vec![node]);
    };
    let document = node.document();
    let ids: Vec<_> = if document.kind(node.id()) == NodeKind::Attribute {
        document.attributes(parent.id()).collect()
    } else {
        document.children(parent.id()).collect()
    };
    charge(steps, ids.len())?;
    Ok(ids.into_iter().filter_map(|id| node.at(id)).collect())
}

impl Step {
    /// Whether `node` is on the axis of the step and passes its node test.
    fn takes(&self, node: Node) -> bool {
        let (document, id) = (node.document(), node.id());
        let kind = document.kind(id);
        if self.attribute != (kind == NodeKind::Attribute) || kind == NodeKind::Document {
            return false;
        }
        // A name test selects the principal node kind of the axis.
        let named = self.attribute || kind == NodeKind::Element;
        let namespace = || document.namespace_uri(id);
        let local = || document.local_name(id);
        match &self.test {
            Test::Name(name) => {
                named && local() == Some(&name.local) && namespace() == name.namespace.as_deref()
            }
            Test::AnyName => named,
            Test::InNamespace(wanted) => named && namespace() == wanted.as_deref(),
            Test::AnyNamespace(wanted) => named && local() == Some(wanted),
            Test::AnyNode => true,
            Test::Text => kind == NodeKind::Text,
            Test::Comment => kind == NodeKind::Comment,
            Test::ProcessingInstruction => kind == NodeKind::ProcessingInstruction,
        }
    }
}

impl PathPattern {
    fn collect<'a>(&'a self, found: &mut Vec<&'a Expression>) {
        match &self.start {
            Start::Relative | Start::Root | Start::RootFunction => {}
            Start::Variable(variable) => found.push(variable),
            Start::Group {
                alternatives,
                predicates,
            } => {
                for alternative in alternatives {
                    alternative.collect(found);
                }
                found.extend(predicates.iter().map(|p| &**p));
            }
        }
        for step in &self.steps {
            found.extend(step.predicates.iter().map(|p| &**p));
        }
    }

    /// Whether `node` matches. Predicates read the variables of `context`; every node looked at
    /// takes one of the `steps` left.
    pub(crate) fn matches<'d>(
        &self,
        node: Node<'d>,
        context: &DynamicContext<'d>,
        steps: &mut u64,
    ) -> Result<bool, Error> {
        self.leads_to(self.steps.len(), node, context, steps)
    }

    /// Whether the start and the first `count` steps lead to `node`.
    fn leads_to<'d>(
        &self,
        count: usize,
        node: Node<'d>,
        context: &DynamicContext<'d>,
        steps: &mut u64,
    ) -> Result<bool, Error> {
        charge(steps, 1)?;
        let Some(step) = count.checked_sub(1).map(|last| &self.steps[last]) else {
            return self.starts_at(node, context, steps);
        };
        if !step.takes(node) {
            return Ok(false);
        }
        if !step.predicates.is_empty() {
            let mut candidates = siblings(node, steps)?;
            candidates.retain(|&candidate| step.takes(candidate));
            if !passes(&step.predicates, node, candidates, context, steps)? {
                return Ok(false);
            }
        }
        // A relative pattern asks nothing of what holds the node its first step takes.
        if count == 1 && matches!(self.start, Start::Relative) {
            return Ok(true);
        }
        let mut above = parent(node);
        while let Some(at) = above {
            if self.leads_to(count - 1, at, context, steps)? {
                return Ok(true);
            }
            above = parent(at).filter(|_| step.descendant);
        }
        Ok(false)
    }

    /// Whether what precedes the steps takes `node`.
    fn starts_at<'d>(
        &self,
        node: Node<'d>,
        context: &DynamicContext<'d>,
        steps: &mut u64,
    ) -> Result<bool, Error> {
        match &self.start {
            Start::Relative => Ok(true),
            Start::Root => Ok(node.document().kind(node.id()) == NodeKind::Document),
            Start::RootFunction => Ok(parent(node).is_none()),
            Start::Variable(variable) => {
                let value = variable.evaluate_with(context, None, steps)?;
                Ok(value.contains(&Item::Node(node)))
            }
            Start::Group {
                alternatives,
                predicates,
            } => {
                if !any(alternatives, node, context, steps)? {
                    return Ok(false);
                }
                if predicates.is_empty() {
                    return Ok(true);
                }
                let mut candidates = Vec::new();
                for sibling in siblings(node, steps)? {
                    if any(alternatives, sibling, context, steps)? {
                        candidates.push(sibling);
                    }
                }
                passes(predicates, node, candidates, context, steps)
            }
        }
    }

    pub(crate) fn default_priority(&self) -> Decimal {
        let priority = match (&self.start, &self.steps[..]) {
            (Start::Root, []) => "-0.5",
            (Start::Relative, [step]) if step.predicates.is_empty() => match step.test {
                Test::Name(_) => "0",
                Test::InNamespace(_) | Test::AnyNamespace(_) => "-0.25",
                Test::AnyName
                | Test::AnyNode
                | Test::Text
                | Test::Comment
                | Test::ProcessingInstruction => "-0.5",
            },
            _ => "0.5",
        };
        Decimal::parse_decimal(priority).expect("a default priority is a decimal")
    }

    /// Appends the node kinds the pattern can match, each with the name it requires of them.
    fn targets<'a>(&'a self, found: &mut Vec<(NodeKind, Option<&'a Name>)>) {
        use NodeKind::{Attribute, Comment, Document, Element, ProcessingInstruction, Text};
        let Some(step) = self.steps.last() else {
            match &self.start {
                Start::Root => found.push((Document, None)),
                Start::Group { alternatives, .. } => {
                    alternatives.iter().for_each(|one| one.targets(found));
                }
                _ => found.extend(KINDS.iter().map(|&kind| (kind, None))),
            }
            return;
        };
        let name = match &step.test {
            Test::Name(name) => Some(name),
            _ => None,
        };
        let kinds: &[NodeKind] = match (&step.test, step.attribute) {
            (Test::Text | Test::Comment | Test::ProcessingInstruction, true) => &[],
            (_, true) => &[Attribute],
            (Test::AnyNode, false) => &[Element, Text, Comment, ProcessingInstruction],
            (Test::Text, false) => &[Text],
            (Test::Comment, false) => &[Comment],
            (Test::ProcessingInstruction, false) => &[ProcessingInstruction],
            (_, false) => &[Element],
        };
        found.extend(kinds.iter().map(|&kind| (kind, name)));
    }
}

/// Why a text is no match pattern.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatternError {
    /// Text that is no pattern of the subset.
    Form,
    /// A static error in a predicate or in the variable a pattern starts with.
    Expression(StaticError),
}

impl fmt::Display for PatternError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Form => f.write_str("unsupported pattern"),
            Self::Expression(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for PatternError {}

/// What compiling the pattern `text` reads.
pub(crate) struct Reader<'a> {
    pub text: &'a str,
    pub context: &'a StaticContext,
    /// The namespace a prefix is bound to where the pattern is written.
    pub namespace: &'a dyn Fn(&str) -> Option<&'a str>,
    /// Receives every expression the pattern compiles.
    pub expressions: &'a mut Vec<Arc<Expression>>,
}

impl Reader<'_> {
    /// The alternatives of the pattern.
    pub(crate) fn alternatives(mut self) -> Result<Vec<PathPattern>, PatternError> {
        let expr = notar_xpath::parse(self.text).map_err(|_| PatternError::Form)?;
        self.union(&expr)
    }

    fn union(&mut self, expr: &Expr) -> Result<Vec<PathPattern>, PatternError> {
        let alternatives = match &expr.kind {
            ExprKind::Union(alternatives) => &alternatives[..],
            _ => slice::from_ref(expr),
        };
        alternatives.iter().map(|expr| self.path(expr)).collect()
    }

    /// The start a parenthesized `union` with `postfixes` after it stands for.
    fn group(&mut self, union: &Expr, postfixes: &[Postfix]) -> Result<Start, PatternError> {
        let alternatives = self.union(union)?;
        let predicates = postfixes
            .iter()
            .map(|postfix| match &postfix.kind {
                PostfixKind::Predicate(predicate) => self.expression(predicate.span),
                _ => Err(PatternError::Form),
            })
            .collect::<Result<_, _>>()?;
        Ok(Start::Group {
            alternatives,
            predicates,
        })
    }

    fn path(&mut self, expr: &Expr) -> Result<PathPattern, PatternError> {
        let (mut start, mut rest) = match &expr.kind {
            ExprKind::Path { from_root, steps } => {
                let start = if *from_root {
                    Start::Root
                } else {
                    Start::Relative
                };
                (start, &steps[..])
            }
            _ => (Start::Relative, slice::from_ref(expr)),
        };
        if let (Start::Relative, Some((first, tail))) = (&start, rest.split_first()) {
            match &first.kind {
                ExprKind::Variable(_) => {
                    start = Start::Variable(self.expression(first.span)?);
                    rest = tail;
                }
                ExprKind::FunctionCall { name, arguments }
                    if arguments.is_empty() && self.is_root(name) =>
                {
                    start = Start::RootFunction;
                    rest = tail;
                }
                ExprKind::Parenthesized(Some(union)) if !tail.is_empty() => {
                    start = self.group(union, &[])?;
                    rest = tail;
                }
                ExprKind::Postfix { primary, postfixes } => {
                    if let ExprKind::Parenthesized(Some(union)) = &primary.kind {
                        start = self.group(union, postfixes)?;
                        rest = tail;
                    }
                }
                _ => {}
            }
        }
        let mut steps = Vec::with_capacity(rest.len());
        let mut descendant = false;
        for step in rest {
            let ExprKind::AxisStep {
                axis,
                test,
                predicates,
            } = &step.kind
            else {
                return Err(PatternError::Form);
            };
            // What `//` stands for.
            if *axis == Axis::DescendantOrSelf
                && test.kind == NodeTestKind::Kind(KindTest::AnyNode)
                && predicates.is_empty()
            {
                descendant = true;
                continue;
            }
            let attribute = match axis {
                Axis::Child => false,
                Axis::Attribute => true,
                _ => return Err(PatternError::Form),
            };
            let test = self.test(test)?;
            let predicates = predicates
                .iter()
                .map(|predicate| self.expression(predicate.span))
                .collect::<Result<_, _>>()?;
            steps.push(Step {
                descendant: std::mem::take(&mut descendant),
                attribute,
                test,
                predicates,
            });
        }
        if descendant {
            return Err(PatternError::Form);
        }
        Ok(PathPattern { start, steps })
    }

    fn expression(&mut self, span: Span) -> Result<Arc<Expression>, PatternError> {
        let compiled = self.context.compile(&self.text[span.start..span.end]);
        let expression = Arc::new(compiled.map_err(PatternError::Expression)?);
        self.expressions.push(Arc::clone(&expression));
        Ok(expression)
    }

    fn is_root(&self, name: &EQName) -> bool {
        match name {
            EQName::QName {
                prefix: None,
                local,
            } => local == "root",
            EQName::QName {
                prefix: Some(prefix),
                local,
            } => {
                // `fn` is bound in every expression unless the stylesheet rebinds it.
                local == "root" && (self.namespace)(prefix).map_or(prefix == "fn", |uri| uri == FN)
            }
            EQName::Uri { uri, local } => local == "root" && uri == FN,
        }
    }

    fn test(&self, test: &NodeTest) -> Result<Test, PatternError> {
        let bound = |prefix: &str| (self.namespace)(prefix).ok_or(PatternError::Form);
        Ok(match &test.kind {
            NodeTestKind::Name(NameTest::Name(EQName::QName { prefix, local })) => {
                let namespace = prefix.as_deref().map(bound).transpose()?;
                Test::Name(Name {
                    namespace: namespace.map(str::to_owned),
                    local: local.clone(),
                })
            }
            NodeTestKind::Name(NameTest::Name(EQName::Uri { uri, local })) => Test::Name(Name {
                namespace: Some(uri.clone()).filter(|uri| !uri.is_empty()),
                local: local.clone(),
            }),
            NodeTestKind::Name(NameTest::Any) => Test::AnyName,
            NodeTestKind::Name(NameTest::AnyInPrefix(prefix)) => {
                Test::InNamespace(Some(bound(prefix)?.to_owned()))
            }
            NodeTestKind::Name(NameTest::AnyInUri(uri)) => {
                Test::InNamespace(Some(uri.clone()).filter(|uri| !uri.is_empty()))
            }
            NodeTestKind::Name(NameTest::AnyNamespace(local)) => Test::AnyNamespace(local.clone()),
            NodeTestKind::Kind(KindTest::AnyNode) => Test::AnyNode,
            NodeTestKind::Kind(KindTest::Text) => Test::Text,
            NodeTestKind::Kind(KindTest::Comment) => Test::Comment,
            NodeTestKind::Kind(KindTest::ProcessingInstruction(None)) => {
                Test::ProcessingInstruction
            }
            NodeTestKind::Kind(_) => return Err(PatternError::Form),
        })
    }
}

#[cfg(test)]
mod tests {
    use notar_xml::NodeKind;

    use crate::Pattern;
    use crate::tests::{compiled, name, sheet};

    /// The (template, priority) of each candidate for a node in a mode of `stylesheet`.
    fn candidates(
        body: &str,
        mode: Option<&str>,
        kind: NodeKind,
        local: Option<&str>,
    ) -> Vec<(usize, String)> {
        let stylesheet = compiled(&sheet(body));
        let mode = &stylesheet.modes[&mode.map(|local| name(None, local))];
        let local = local.map(|local| name(None, local));
        mode.candidates(kind, local.as_ref())
            .map(|rule| (rule.template, rule.priority.to_string()))
            .collect()
    }

    fn rules(expected: &[(usize, &str)]) -> Vec<(usize, String)> {
        expected
            .iter()
            .map(|&(template, priority)| (template, priority.to_owned()))
            .collect()
    }

    #[test]
    fn pattern_priority_follows_the_form() {
        use NodeKind::{Attribute, Comment, Document, Element, ProcessingInstruction, Text};
        let p = |local| Some(name(Some("urn:p"), local));
        let a = |local| Some(name(None, local));
        for (pattern, kind, node, priority) in [
            ("/", Document, None, "-0.5"),
            ("a", Element, a("a"), "0"),
            ("child::a", Element, a("a"), "0"),
            ("p:a", Element, p("a"), "0"),
            ("Q{urn:p}a", Element, p("a"), "0"),
            ("@a", Attribute, a("a"), "0"),
            ("attribute::p:a", Attribute, p("a"), "0"),
            ("p:*", Element, p("a"), "-0.25"),
            ("@p:*", Attribute, p("a"), "-0.25"),
            ("Q{urn:p}*", Element, p("a"), "-0.25"),
            ("*:a", Element, p("a"), "-0.25"),
            ("*", Element, a("a"), "-0.5"),
            ("@*", Attribute, a("a"), "-0.5"),
            ("node()", Element, a("a"), "-0.5"),
            ("node()", Text, None, "-0.5"),
            ("node()", Comment, None, "-0.5"),
            ("node()", ProcessingInstruction, None, "-0.5"),
            ("@node()", Attribute, a("a"), "-0.5"),
            ("text()", Text, None, "-0.5"),
            ("comment()", Comment, None, "-0.5"),
            ("/a", Element, a("a"), "0.5"),
            ("b/a", Element, a("a"), "0.5"),
            ("b/@a", Attribute, a("a"), "0.5"),
            ("b//a", Element, a("a"), "0.5"),
            ("//a", Element, a("a"), "0.5"),
            ("a[1]", Element, a("a"), "0.5"),
            ("*[@x][2]", Element, a("a"), "0.5"),
            ("root()", Document, None, "0.5"),
            ("root()", Element, a("a"), "0.5"),
            ("fn:root()//a", Element, a("a"), "0.5"),
            ("$v", Element, a("a"), "0.5"),
            ("$v/a", Element, a("a"), "0.5"),
            (
                "processing-instruction()",
                ProcessingInstruction,
                None,
                "-0.5",
            ),
            ("(/a | /b)[$v]", Element, a("b"), "0.5"),
            ("(a[$v]/b | c)/d", Element, a("d"), "0.5"),
            ("(a | b)/@x", Attribute, a("x"), "0.5"),
            // One rule, listed once however many of the alternatives name the node.
            ("(a | * | a)[1]", Element, a("a"), "0.5"),
            ("(a | c/a)[1]", Element, a("a"), "0.5"),
        ] {
            let stylesheet = compiled(&sheet(&format!(
                "<xsl:variable name=\"v\" select=\"1\"/><xsl:template match=\"{pattern}\"/>"
            )));
            let found: Vec<String> = stylesheet.modes[&None]
                .candidates(kind, node.as_ref())
                .map(|rule| rule.priority.to_string())
                .collect();
            assert_eq!(found, [priority], "{pattern} {kind:?}");
        }
    }

    #[test]
    fn pattern_reads_clock_in_predicates_and_groups() {
        let mut context = crate::language();
        context.declare_variable(None, "v");
        for (text, reads) in [
            ("a", false),
            ("$v/a[1]", false),
            ("a[string(current-date())]", true),
            ("b/a[string(current-dateTime())]/c", true),
            ("b | a[string(current-date())]", true),
            ("(a | b)[string(current-date())]/c", true),
            ("(a[string(current-date())] | b)/c", true),
            ("(a | b)[1]/c", false),
        ] {
            let pattern = Pattern::compile(text, &context, &|_| None).expect(text);
            assert_eq!(pattern.reads_clock(), reads, "{text}");
        }
    }

    #[test]
    fn pattern_priority_splits_a_union() {
        let union = r#"<xsl:template match="a | * | b/a"/>"#;
        assert_eq!(
            candidates(union, None, NodeKind::Element, Some("a")),
            rules(&[(0, "0.5"), (0, "0"), (0, "-0.5")])
        );
        let explicit = r#"<xsl:template match="a | b/a" priority=" -1.25 "/>"#;
        assert_eq!(
            candidates(explicit, None, NodeKind::Element, Some("a")),
            rules(&[(0, "-1.25"), (0, "-1.25")])
        );
    }

    #[test]
    fn pattern_priority_refuses_other_forms() {
        for pattern in [
            "self::a",
            "descendant::a",
            "(a | b)",
            "a/(b)",
            "a/.",
            ".",
            "1",
            "a intersect b",
            "element()",
            "processing-instruction('t')",
            "(a | ancestor::b)/c",
            "root()[1]",
            "root(.)",
            "a/root()",
            "$v[1]",
            "a/descendant-or-self::node()",
            "doc('x')//a",
            "a, b",
        ] {
            let errors = crate::tests::compile(&sheet(&format!(
                "<xsl:variable name=\"v\" select=\"1\"/><xsl:template match=\"{pattern}\"/>"
            )))
            .expect_err(pattern);
            assert_eq!(errors.len(), 1, "{pattern} {errors:?}");
            assert_eq!(errors[0].code(), Some("XTSE0340"), "{pattern}");
        }
    }

    #[test]
    fn rule_index_orders_by_priority_then_declaration() {
        use NodeKind::{Attribute, Document, Element, Text};
        let body = r##"
            <xsl:template match="a"/>
            <xsl:template match="*"/>
            <xsl:template match="a"/>
            <xsl:template match="a" priority="-1"/>
            <xsl:template match="node()"/>
            <xsl:template match="b/a"/>
            <xsl:template match="c | *" priority="2"/>
            <xsl:template match="@a"/>
            <xsl:template match="x" mode="#all"/>
            <xsl:template match="a" mode="m n"/>
            <xsl:template match="root()"/>
            <xsl:template match="/"><xsl:apply-templates mode="applied"/></xsl:template>"##;
        assert_eq!(
            candidates(body, None, Element, Some("a")),
            rules(&[
                (6, "2"),
                (10, "0.5"),
                (5, "0.5"),
                (2, "0"),
                (0, "0"),
                (4, "-0.5"),
                (1, "-0.5"),
                (3, "-1"),
            ])
        );
        assert_eq!(
            candidates(body, None, Element, Some("x")),
            rules(&[(6, "2"), (10, "0.5"), (8, "0"), (4, "-0.5"), (1, "-0.5")])
        );
        assert_eq!(
            candidates(body, None, Document, None),
            rules(&[(10, "0.5"), (11, "-0.5")])
        );
        assert_eq!(
            candidates(body, None, Attribute, Some("a")),
            rules(&[(10, "0.5"), (7, "0")])
        );
        assert_eq!(
            candidates(body, None, Text, None),
            rules(&[(10, "0.5"), (4, "-0.5")])
        );
        assert_eq!(
            candidates(body, Some("m"), Element, Some("a")),
            rules(&[(9, "0")])
        );
        for mode in ["m", "n", "applied"] {
            assert_eq!(
                candidates(body, Some(mode), Element, Some("x")),
                rules(&[(8, "0")]),
                "{mode}"
            );
        }
    }
}
