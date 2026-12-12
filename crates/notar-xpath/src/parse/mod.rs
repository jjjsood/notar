//! Recursive descent over the XPath 3.1 grammar.

mod lexer;
mod unsupported;

use lexer::{Tok, Token, tokenize};

use crate::{
    Argument, ArithmeticOp, ArrowCall, ArrowFunction, Axis, Binding, ComparisonOp, EQName, Expr,
    ExprKind, ItemType, ItemTypeKind, KeySpecifier, KindTest, NameTest, NodeTest, NodeTestKind,
    Occurrence, Param, Postfix, PostfixKind, Quantifier, Relation, SequenceType, SetOp, Sign,
    SingleType, Span, StaticError, StaticErrorKind,
};

/// The deepest nesting of expressions and item types a parse accepts.
// A level takes up to 8.5 KB of stack in a debug build, and this many fit a 1 MiB stack. Functions
// on the recursion path leave building nodes to helpers to keep their frames that small.
pub const MAX_DEPTH: u32 = 96;

type Result<T> = std::result::Result<T, StaticError>;

/// Parses an expression.
///
/// # Errors
///
/// Text outside the grammar is `XPST0003`, nesting beyond [`MAX_DEPTH`] is
/// [`DepthLimit`](StaticErrorKind::DepthLimit), and a form of the grammar that is not evaluated is
/// [`Unsupported`](StaticErrorKind::Unsupported), reported only for text that parses as a whole.
pub fn parse(text: &str) -> Result<Expr> {
    parse_with_depth(text, MAX_DEPTH)
}

/// As [`parse`], with nesting limited to `max_depth` or [`MAX_DEPTH`], whichever is lower.
pub(crate) fn parse_with_depth(text: &str, max_depth: u32) -> Result<Expr> {
    let expr = Parser::new(text, max_depth.min(MAX_DEPTH)).whole(Parser::expr)?;
    unsupported::expression(&expr)?;
    Ok(expr)
}

/// Parses the expression of an attribute value template, which ends at the first `}` closing no
/// brace of its own. Returns it with the offset of that `}`, or `text.len()` without one.
///
/// # Errors
///
/// As [`parse`].
pub fn parse_to_brace(text: &str) -> Result<(Expr, usize)> {
    parse_to_brace_with_depth(text, MAX_DEPTH)
}

/// As [`parse_to_brace`], with nesting limited as in [`parse_with_depth`].
pub(crate) fn parse_to_brace_with_depth(text: &str, max_depth: u32) -> Result<(Expr, usize)> {
    let parser = Parser::over(text, tokenize(text, true), max_depth.min(MAX_DEPTH));
    let end = parser.tokens[parser.tokens.len() - 1].span.start;
    let expr = parser.whole(Parser::expr)?;
    unsupported::expression(&expr)?;
    Ok((expr, end))
}

/// Parses a sequence type, as written after `as`.
///
/// # Errors
///
/// As [`parse`].
pub fn parse_sequence_type(text: &str) -> Result<SequenceType> {
    let sequence_type = Parser::new(text, MAX_DEPTH).whole(Parser::sequence_type)?;
    unsupported::sequence_type(&sequence_type)?;
    Ok(sequence_type)
}

/// The span of the first name within `span`, which holds a variable reference or function call.
pub(crate) fn name_span(text: &str, span: Span) -> Span {
    let name = tokenize(&text[span.start..span.end], false)
        .into_iter()
        .find(|token| matches!(token.tok, Tok::Name { .. } | Tok::UriName { .. }))
        .expect("a variable reference or function call holds a name");
    Span {
        start: span.start + name.span.start,
        end: span.start + name.span.end,
    }
}

#[derive(Clone, Copy)]
enum Operator {
    Or,
    And,
    Compare(ComparisonOp),
    Concat,
    To,
    Arithmetic(ArithmeticOp),
    Union,
    Set(SetOp),
}

/// Levels of [`OPERATORS`] whose operator does not associate.
const COMPARISON: u8 = 3;
const RANGE: u8 = 5;

/// The binary operators; a higher level binds tighter.
const OPERATORS: &[(&str, u8, Operator)] = {
    use ArithmeticOp::{Add, Divide, IntegerDivide, Modulo, Multiply, Subtract};
    use ComparisonOp::{Follows, General, Is, Precedes, Value};
    use Operator::{And, Arithmetic, Compare, Concat, Or, Set, To, Union};
    use Relation::{Eq, Ge, Gt, Le, Lt, Ne};
    &[
        ("or", 1, Or),
        ("and", 2, And),
        ("=", COMPARISON, Compare(General(Eq))),
        ("!=", COMPARISON, Compare(General(Ne))),
        ("<", COMPARISON, Compare(General(Lt))),
        ("<=", COMPARISON, Compare(General(Le))),
        (">", COMPARISON, Compare(General(Gt))),
        (">=", COMPARISON, Compare(General(Ge))),
        ("eq", COMPARISON, Compare(Value(Eq))),
        ("ne", COMPARISON, Compare(Value(Ne))),
        ("lt", COMPARISON, Compare(Value(Lt))),
        ("le", COMPARISON, Compare(Value(Le))),
        ("gt", COMPARISON, Compare(Value(Gt))),
        ("ge", COMPARISON, Compare(Value(Ge))),
        ("is", COMPARISON, Compare(Is)),
        ("<<", COMPARISON, Compare(Precedes)),
        (">>", COMPARISON, Compare(Follows)),
        ("||", 4, Concat),
        ("to", RANGE, To),
        ("+", 6, Arithmetic(Add)),
        ("-", 6, Arithmetic(Subtract)),
        ("*", 7, Arithmetic(Multiply)),
        ("div", 7, Arithmetic(Divide)),
        ("idiv", 7, Arithmetic(IntegerDivide)),
        ("mod", 7, Arithmetic(Modulo)),
        ("union", 8, Union),
        ("|", 8, Union),
        ("intersect", 9, Set(SetOp::Intersect)),
        ("except", 9, Set(SetOp::Except)),
    ]
};

const AXES: &[(&str, Axis)] = &[
    ("child", Axis::Child),
    ("descendant", Axis::Descendant),
    ("attribute", Axis::Attribute),
    ("self", Axis::SelfAxis),
    ("descendant-or-self", Axis::DescendantOrSelf),
    ("following-sibling", Axis::FollowingSibling),
    ("following", Axis::Following),
    ("namespace", Axis::Namespace),
    ("parent", Axis::Parent),
    ("ancestor", Axis::Ancestor),
    ("preceding-sibling", Axis::PrecedingSibling),
    ("preceding", Axis::Preceding),
    ("ancestor-or-self", Axis::AncestorOrSelf),
];

const KIND_TESTS: &[&str] = &[
    "attribute",
    "comment",
    "document-node",
    "element",
    "namespace-node",
    "node",
    "processing-instruction",
    "schema-attribute",
    "schema-element",
    "text",
];

/// Reserved function names that are not kind tests.
const RESERVED: &[&str] = &[
    "array",
    "empty-sequence",
    "function",
    "if",
    "item",
    "map",
    "switch",
    "typeswitch",
];

fn eqname(tok: &Tok) -> Option<EQName> {
    match *tok {
        Tok::Name { prefix, local } => Some(EQName::QName {
            prefix: prefix.map(str::to_owned),
            local: local.to_owned(),
        }),
        Tok::UriName { uri, local } => Some(EQName::Uri {
            uri: normalized(uri),
            local: local.to_owned(),
        }),
        _ => None,
    }
}

fn normalized(uri: &str) -> String {
    let words: Vec<&str> = uri
        .split([' ', '\t', '\r', '\n'])
        .filter(|word| !word.is_empty())
        .collect();
    words.join(" ")
}

struct Parser<'a> {
    text: &'a str,
    tokens: Vec<Token<'a>>,
    at: usize,
    /// Expressions and item types enclosing the position.
    depth: u32,
    max_depth: u32,
}

impl<'a> Parser<'a> {
    fn new(text: &'a str, max_depth: u32) -> Self {
        Self::over(text, tokenize(text, false), max_depth)
    }

    fn over(text: &'a str, tokens: Vec<Token<'a>>, max_depth: u32) -> Self {
        Self {
            text,
            tokens,
            at: 0,
            depth: 0,
            max_depth,
        }
    }

    /// Counts one level of recursion.
    fn enter(&mut self) -> Result<()> {
        if self.depth > self.max_depth {
            return Err(StaticError {
                kind: StaticErrorKind::DepthLimit,
                span: self.tokens[self.at].span,
            });
        }
        self.depth += 1;
        Ok(())
    }

    fn whole<T>(mut self, production: fn(&mut Self) -> Result<T>) -> Result<T> {
        let parsed = production(&mut self)?;
        if !matches!(self.peek(), Tok::End) {
            return Err(self.expected("the end of the expression"));
        }
        Ok(parsed)
    }

    // Tokens. The last token is never passed, so `at` always indexes one.

    fn peek(&self) -> &Tok<'a> {
        &self.tokens[self.at].tok
    }

    /// The text of a symbol or unprefixed name.
    fn word(&self) -> Option<&'a str> {
        match *self.peek() {
            Tok::Symbol(symbol) => Some(symbol),
            Tok::Name {
                prefix: None,
                local,
            } => Some(local),
            _ => None,
        }
    }

    fn at_word(&self, word: &str) -> bool {
        self.word() == Some(word)
    }

    fn second_is(&self, symbol: &str) -> bool {
        let second = (self.at + 1).min(self.tokens.len() - 1);
        matches!(self.tokens[second].tok, Tok::Symbol(found) if found == symbol)
    }

    fn advance(&mut self) {
        self.at = (self.at + 1).min(self.tokens.len() - 1);
    }

    fn eat(&mut self, word: &str) -> bool {
        let found = self.at_word(word);
        if found {
            self.advance();
        }
        found
    }

    fn expect(&mut self, word: &str) -> Result<()> {
        if self.eat(word) {
            Ok(())
        } else {
            Err(self.expected(&format!("`{word}`")))
        }
    }

    fn expected(&self, what: &str) -> StaticError {
        let Token { tok, span } = &self.tokens[self.at];
        let message = match tok {
            Tok::Bad(message) => (*message).to_owned(),
            Tok::End => format!("expected {what}, found the end of the text"),
            _ => format!(
                "expected {what}, found `{}`",
                &self.text[span.start..span.end]
            ),
        };
        StaticError {
            kind: StaticErrorKind::Syntax(message),
            span: *span,
        }
    }

    fn start(&self) -> usize {
        self.tokens[self.at].span.start
    }

    /// From `start` to the end of the last token passed.
    fn span_from(&self, start: usize) -> Span {
        Span {
            start,
            end: self.tokens[self.at - 1].span.end,
        }
    }

    fn node(&self, start: usize, kind: ExprKind) -> Expr {
        Expr {
            kind,
            span: self.span_from(start),
        }
    }

    fn name(&mut self, what: &str) -> Result<EQName> {
        let name = eqname(self.peek()).ok_or_else(|| self.expected(what))?;
        self.advance();
        Ok(name)
    }

    // Expressions.

    fn expr(&mut self) -> Result<Expr> {
        let first = self.expr_single();
        if !self.at_word(",") {
            return first;
        }
        self.sequence(first?)
    }

    fn sequence(&mut self, first: Expr) -> Result<Expr> {
        let start = first.span.start;
        let mut items = vec![first];
        while self.eat(",") {
            items.push(self.expr_single()?);
        }
        Ok(self.node(start, ExprKind::Sequence(items)))
    }

    fn expr_single(&mut self) -> Result<Expr> {
        self.enter()?;
        let parsed = match self.word() {
            Some(word @ ("for" | "let" | "some" | "every")) if self.second_is("$") => {
                self.binding_expr(word)
            }
            Some("if") if self.second_is("(") => self.if_expr(),
            _ => self.binary(),
        };
        self.depth -= 1;
        parsed
    }

    /// `for`, `let`, `some` or `every`.
    fn binding_expr(&mut self, keyword: &str) -> Result<Expr> {
        let start = self.start();
        self.advance();
        let assignment = if keyword == "let" { ":=" } else { "in" };
        let mut bindings = Vec::new();
        loop {
            let binding_start = self.start();
            self.expect("$")?;
            let name = self.name("a variable name")?;
            self.expect(assignment)?;
            let value = self.expr_single()?;
            bindings.push(Binding {
                name,
                value,
                span: self.span_from(binding_start),
            });
            if !self.eat(",") {
                break;
            }
        }
        let quantifier = match keyword {
            "some" => Some(Quantifier::Some),
            "every" => Some(Quantifier::Every),
            _ => None,
        };
        self.expect(if quantifier.is_some() {
            "satisfies"
        } else {
            "return"
        })?;
        let body = Box::new(self.expr_single()?);
        let kind = match quantifier {
            Some(quantifier) => ExprKind::Quantified {
                quantifier,
                bindings,
                satisfies: body,
            },
            None if keyword == "let" => ExprKind::Let { bindings, body },
            None => ExprKind::For { bindings, body },
        };
        Ok(self.node(start, kind))
    }

    fn if_expr(&mut self) -> Result<Expr> {
        let start = self.start();
        self.advance();
        self.expect("(")?;
        let condition = Box::new(self.expr()?);
        self.expect(")")?;
        self.expect("then")?;
        let then = Box::new(self.expr_single()?);
        self.expect("else")?;
        let otherwise = Box::new(self.expr_single()?);
        let kind = ExprKind::If {
            condition,
            then,
            otherwise,
        };
        Ok(self.node(start, kind))
    }

    fn operator(&self) -> Option<(u8, Operator)> {
        let word = self.word()?;
        let found = OPERATORS.iter().find(|(text, ..)| *text == word)?;
        Some((found.1, found.2))
    }

    /// An operand and the binary operators after it.
    fn binary(&mut self) -> Result<Expr> {
        let first = self.operand();
        if self.operator().is_none() {
            return first;
        }
        self.operators(first?)
    }

    /// Precedence parsing over a stack of open runs, whose levels increase towards the top, so
    /// that operators cost no recursion.
    fn operators(&mut self, mut operand: Expr) -> Result<Expr> {
        let mut open: Vec<Run> = Vec::new();
        loop {
            let next = self.operator();
            let level = next.map_or(0, |(level, _)| level);
            while let Some(run) = open.pop_if(|run| run.level > level) {
                operand = run.close(operand);
            }
            let Some((level, operator)) = next else {
                return Ok(operand);
            };
            match open.last_mut().filter(|run| run.level == level) {
                Some(_) if matches!(level, COMPARISON | RANGE) => {
                    return Err(self.expected("the end of the expression"));
                }
                Some(run) => {
                    run.operators.push(operator);
                    run.operands.push(operand);
                }
                None => open.push(Run {
                    level,
                    operators: vec![operator],
                    operands: vec![operand],
                }),
            }
            self.advance();
            operand = self.operand()?;
        }
    }

    /// What binds tighter than every binary operator: signs, `!`, `=>` and the type operators.
    fn operand(&mut self) -> Result<Expr> {
        let start = self.start();
        let signs = self.signs();
        let path = self.path();
        let more = matches!(
            self.word(),
            Some("!" | "=>" | "cast" | "castable" | "treat" | "instance")
        );
        if signs.is_empty() && !more {
            return path;
        }
        self.tight_operators(start, signs, path?)
    }

    fn tight_operators(&mut self, start: usize, signs: Vec<Sign>, mut expr: Expr) -> Result<Expr> {
        if self.at_word("!") {
            expr = self.simple_map(expr)?;
        }
        if !signs.is_empty() {
            expr = self.unary(start, signs, expr);
        }
        if self.at_word("=>") {
            expr = self.arrow(start, expr)?;
        }
        self.type_operators(start, expr)
    }

    fn signs(&mut self) -> Vec<Sign> {
        let mut signs = Vec::new();
        loop {
            if self.eat("-") {
                signs.push(Sign::Minus);
            } else if self.eat("+") {
                signs.push(Sign::Plus);
            } else {
                return signs;
            }
        }
    }

    fn unary(&self, start: usize, signs: Vec<Sign>, operand: Expr) -> Expr {
        let operand = Box::new(operand);
        self.node(start, ExprKind::Unary { signs, operand })
    }

    /// `instance of`, `treat as`, `castable as` and `cast as`, each at most once.
    fn type_operators(&mut self, start: usize, mut expr: Expr) -> Result<Expr> {
        if self.eat("cast") {
            self.expect("as")?;
            let single_type = self.single_type()?;
            let operand = Box::new(expr);
            expr = self.node(
                start,
                ExprKind::CastAs {
                    operand,
                    single_type,
                },
            );
        }
        if self.eat("castable") {
            self.expect("as")?;
            let single_type = self.single_type()?;
            let operand = Box::new(expr);
            expr = self.node(
                start,
                ExprKind::CastableAs {
                    operand,
                    single_type,
                },
            );
        }
        if self.eat("treat") {
            self.expect("as")?;
            let sequence_type = Box::new(self.sequence_type()?);
            let operand = Box::new(expr);
            expr = self.node(
                start,
                ExprKind::TreatAs {
                    operand,
                    sequence_type,
                },
            );
        }
        if self.eat("instance") {
            self.expect("of")?;
            let sequence_type = Box::new(self.sequence_type()?);
            let operand = Box::new(expr);
            expr = self.node(
                start,
                ExprKind::InstanceOf {
                    operand,
                    sequence_type,
                },
            );
        }
        Ok(expr)
    }

    fn arrow(&mut self, start: usize, operand: Expr) -> Result<Expr> {
        let mut calls = Vec::new();
        while self.eat("=>") {
            let call_start = self.start();
            let function = if self.at_word("$") || self.at_word("(") {
                ArrowFunction::Expr(Box::new(self.primary()?))
            } else {
                ArrowFunction::Name(self.name("a function")?)
            };
            let arguments = self.arguments()?;
            calls.push(ArrowCall {
                function,
                arguments,
                span: self.span_from(call_start),
            });
        }
        let operand = Box::new(operand);
        Ok(self.node(start, ExprKind::Arrow { operand, calls }))
    }

    fn simple_map(&mut self, first: Expr) -> Result<Expr> {
        let start = first.span.start;
        let mut operands = vec![first];
        while self.eat("!") {
            operands.push(self.path()?);
        }
        Ok(self.node(start, ExprKind::SimpleMap(operands)))
    }

    fn path(&mut self) -> Result<Expr> {
        if self.at_word("/") || self.at_word("//") {
            return self.rooted_path();
        }
        let first = self.step();
        if !self.at_word("/") && !self.at_word("//") {
            return first;
        }
        let first = first?;
        self.further_steps(first.span.start, false, vec![first])
    }

    fn rooted_path(&mut self) -> Result<Expr> {
        let start = self.start();
        let mut steps = Vec::new();
        // A `/` followed by anything that can start a step begins a path.
        if self.eat("/") {
            if !self.starts_step() {
                let from_root = true;
                return Ok(self.node(start, ExprKind::Path { from_root, steps }));
            }
            steps.push(self.step()?);
        }
        self.further_steps(start, true, steps)
    }

    fn further_steps(
        &mut self,
        start: usize,
        from_root: bool,
        mut steps: Vec<Expr>,
    ) -> Result<Expr> {
        loop {
            if self.at_word("//") {
                steps.push(self.descendant_step());
            } else if !self.eat("/") {
                break;
            }
            steps.push(self.step()?);
        }
        Ok(self.node(start, ExprKind::Path { from_root, steps }))
    }

    /// The step a `//` abbreviates, spanning the `//`.
    fn descendant_step(&mut self) -> Expr {
        let span = self.tokens[self.at].span;
        self.advance();
        let kind = ExprKind::AxisStep {
            axis: Axis::DescendantOrSelf,
            test: any_node(span),
            predicates: Vec::new(),
        };
        Expr { kind, span }
    }

    fn starts_step(&self) -> bool {
        match self.peek() {
            Tok::Symbol(symbol) => {
                matches!(*symbol, "*" | "$" | "(" | "." | ".." | "@" | "[" | "?")
            }
            Tok::Bad(_) | Tok::End => false,
            _ => true,
        }
    }

    fn step(&mut self) -> Result<Expr> {
        match *self.peek() {
            Tok::Symbol("..") => self.parent_step(),
            Tok::Symbol("@") => self.attribute_step(),
            Tok::Name {
                prefix: None,
                local,
            } if self.second_is("::") => self.full_step(local),
            Tok::Symbol("*") | Tok::AnyInPrefix(_) | Tok::AnyInUri(_) | Tok::AnyNamespace(_) => {
                self.abbreviated_step()
            }
            Tok::Name { prefix, local } => {
                let kind_test =
                    prefix.is_none() && self.second_is("(") && KIND_TESTS.contains(&local);
                let primary = self.second_is("(")
                    || self.second_is("#")
                    || (prefix.is_none()
                        && matches!(local, "map" | "array")
                        && self.second_is("{"));
                if primary && !kind_test {
                    self.postfix()
                } else {
                    self.abbreviated_step()
                }
            }
            Tok::UriName { .. } if !self.second_is("(") && !self.second_is("#") => {
                self.abbreviated_step()
            }
            _ => self.postfix(),
        }
    }

    fn parent_step(&mut self) -> Result<Expr> {
        let span = self.tokens[self.at].span;
        self.advance();
        self.axis_step(span.start, Axis::Parent, any_node(span))
    }

    fn attribute_step(&mut self) -> Result<Expr> {
        let start = self.start();
        self.advance();
        let test = self.node_test()?;
        self.axis_step(start, Axis::Attribute, test)
    }

    /// `name::` and a node test.
    fn full_step(&mut self, name: &str) -> Result<Expr> {
        let start = self.start();
        let Some(&(_, axis)) = AXES.iter().find(|(known, _)| *known == name) else {
            return Err(self.expected("an axis name"));
        };
        self.advance();
        self.advance();
        let test = self.node_test()?;
        self.axis_step(start, axis, test)
    }

    /// A step written as a node test alone.
    fn abbreviated_step(&mut self) -> Result<Expr> {
        let start = self.start();
        let test = self.node_test()?;
        let axis = match test.kind {
            NodeTestKind::Kind(KindTest::Attribute { .. } | KindTest::SchemaAttribute(_)) => {
                Axis::Attribute
            }
            NodeTestKind::Kind(KindTest::NamespaceNode) => Axis::Namespace,
            _ => Axis::Child,
        };
        self.axis_step(start, axis, test)
    }

    fn axis_step(&mut self, start: usize, axis: Axis, test: Box<NodeTest>) -> Result<Expr> {
        let mut predicates = Vec::new();
        while self.at_word("[") {
            predicates.push(self.predicate()?);
        }
        let kind = ExprKind::AxisStep {
            axis,
            test,
            predicates,
        };
        Ok(self.node(start, kind))
    }

    /// `[ Expr ]`
    fn predicate(&mut self) -> Result<Expr> {
        self.expect("[")?;
        let predicate = self.expr()?;
        self.expect("]")?;
        Ok(predicate)
    }

    fn node_test(&mut self) -> Result<Box<NodeTest>> {
        let start = self.start();
        let kind = match *self.peek() {
            Tok::Name {
                prefix: None,
                local,
            } if self.second_is("(") && KIND_TESTS.contains(&local) => {
                NodeTestKind::Kind(self.kind_test()?)
            }
            ref tok => {
                let name = match *tok {
                    Tok::Symbol("*") => NameTest::Any,
                    Tok::AnyInPrefix(prefix) => NameTest::AnyInPrefix(prefix.to_owned()),
                    Tok::AnyInUri(uri) => NameTest::AnyInUri(normalized(uri)),
                    Tok::AnyNamespace(local) => NameTest::AnyNamespace(local.to_owned()),
                    _ => NameTest::Name(eqname(tok).ok_or_else(|| self.expected("a node test"))?),
                };
                self.advance();
                NodeTestKind::Name(name)
            }
        };
        Ok(Box::new(NodeTest {
            kind,
            span: self.span_from(start),
        }))
    }

    /// Called at one of [`KIND_TESTS`] followed by `(`.
    fn kind_test(&mut self) -> Result<KindTest> {
        let keyword = self.word().unwrap_or_default();
        self.advance();
        self.advance();
        let test = match keyword {
            "node" => KindTest::AnyNode,
            "text" => KindTest::Text,
            "comment" => KindTest::Comment,
            "namespace-node" => KindTest::NamespaceNode,
            "processing-instruction" => {
                let target = match self.peek() {
                    Tok::Name {
                        prefix: None,
                        local,
                    } => Some((*local).to_owned()),
                    Tok::String(value) => Some(value.clone()),
                    _ => None,
                };
                if target.is_some() {
                    self.advance();
                }
                KindTest::ProcessingInstruction(target)
            }
            "document-node" => {
                let element = matches!(self.word(), Some("element" | "schema-element"));
                let inner = if element && self.second_is("(") {
                    Some(Box::new(self.kind_test()?))
                } else {
                    None
                };
                KindTest::Document(inner)
            }
            "element" | "attribute" => {
                let mut name = None;
                let mut type_name = None;
                let mut nillable = false;
                if !self.at_word(")") {
                    if !self.eat("*") {
                        name = Some(self.name("a name or `*`")?);
                    }
                    if self.eat(",") {
                        type_name = Some(self.name("a type name")?);
                        nillable = keyword == "element" && self.eat("?");
                    }
                }
                if keyword == "element" {
                    KindTest::Element {
                        name,
                        type_name,
                        nillable,
                    }
                } else {
                    KindTest::Attribute { name, type_name }
                }
            }
            "schema-element" => KindTest::SchemaElement(self.name("an element name")?),
            "schema-attribute" => KindTest::SchemaAttribute(self.name("an attribute name")?),
            other => unreachable!("kind_test is only called at a kind test, not `{other}`"),
        };
        self.expect(")")?;
        Ok(test)
    }

    /// A primary expression and its predicates, argument lists and lookups.
    fn postfix(&mut self) -> Result<Expr> {
        let primary = self.primary();
        if !matches!(self.word(), Some("[" | "(" | "?")) {
            return primary;
        }
        let primary = primary?;
        self.postfixes(primary.span.start, primary)
    }

    fn postfixes(&mut self, start: usize, primary: Expr) -> Result<Expr> {
        let mut postfixes = Vec::new();
        loop {
            let postfix_start = self.start();
            let kind = if self.at_word("[") {
                PostfixKind::Predicate(self.predicate()?)
            } else if self.at_word("(") {
                PostfixKind::Arguments(self.arguments()?)
            } else if self.eat("?") {
                PostfixKind::Lookup(self.key_specifier()?)
            } else {
                break;
            };
            postfixes.push(Postfix {
                kind,
                span: self.span_from(postfix_start),
            });
        }
        let primary = Box::new(primary);
        Ok(self.node(start, ExprKind::Postfix { primary, postfixes }))
    }

    fn primary(&mut self) -> Result<Expr> {
        match self.peek() {
            Tok::Symbol("(") => self.parenthesized(),
            Tok::Name { .. } | Tok::UriName { .. } => self.named(),
            _ => self.other_primary(),
        }
    }

    fn parenthesized(&mut self) -> Result<Expr> {
        let start = self.start();
        self.advance();
        if self.eat(")") {
            return Ok(self.node(start, ExprKind::Parenthesized(None)));
        }
        let inner = self.expr();
        self.close_parenthesized(start, inner?)
    }

    fn close_parenthesized(&mut self, start: usize, inner: Expr) -> Result<Expr> {
        self.expect(")")?;
        let kind = ExprKind::Parenthesized(Some(Box::new(inner)));
        Ok(self.node(start, kind))
    }

    /// A literal, a variable, `.`, a square array or a unary lookup.
    fn other_primary(&mut self) -> Result<Expr> {
        let start = self.start();
        let Token { tok, span } = &self.tokens[self.at];
        let literal = &self.text[span.start..span.end];
        let kind = match tok {
            Tok::Integer => ExprKind::Integer(literal.to_owned()),
            Tok::Decimal => ExprKind::Decimal(literal.to_owned()),
            Tok::Double => ExprKind::Double(literal.to_owned()),
            Tok::String(value) => ExprKind::String(value.clone()),
            Tok::Symbol(".") => ExprKind::ContextItem,
            Tok::Symbol("$") => {
                self.advance();
                let name = self.name("a variable name")?;
                return Ok(self.node(start, ExprKind::Variable(name)));
            }
            Tok::Symbol("[") => {
                self.advance();
                let members = self.list("]", Self::expr_single)?;
                return Ok(self.node(start, ExprKind::SquareArray(members)));
            }
            Tok::Symbol("?") => {
                self.advance();
                let key = self.key_specifier()?;
                return Ok(self.node(start, ExprKind::UnaryLookup(key)));
            }
            _ => return Err(self.expected("an expression")),
        };
        self.advance();
        Ok(self.node(start, kind))
    }

    /// A primary expression starting with a name: a function call or reference, an inline
    /// function, a map or an array.
    fn named(&mut self) -> Result<Expr> {
        match self.word() {
            Some("function") if self.second_is("(") => self.inline_function(),
            Some("map") if self.second_is("{") => self.map_constructor(),
            Some("array") if self.second_is("{") => self.curly_array(),
            _ => self.function(),
        }
    }

    fn map_constructor(&mut self) -> Result<Expr> {
        let start = self.start();
        self.advance();
        self.advance();
        let entries = self.list("}", Self::map_entry)?;
        Ok(self.node(start, ExprKind::MapConstructor(entries)))
    }

    fn curly_array(&mut self) -> Result<Expr> {
        let start = self.start();
        self.advance();
        let body = self.enclosed()?;
        Ok(self.node(start, ExprKind::CurlyArray(body)))
    }

    /// A function call or a named function reference.
    fn function(&mut self) -> Result<Expr> {
        let start = self.start();
        let reserved = self
            .word()
            .is_some_and(|w| RESERVED.contains(&w) || KIND_TESTS.contains(&w));
        if reserved && (self.second_is("(") || self.second_is("#")) {
            return Err(self.expected("a function name that is not reserved"));
        }
        let name = self.name("a function name")?;
        let kind = if self.eat("#") {
            if !matches!(self.peek(), Tok::Integer) {
                return Err(self.expected("an arity"));
            }
            let span = self.tokens[self.at].span;
            let arity = self.text[span.start..span.end].to_owned();
            self.advance();
            ExprKind::NamedFunctionReference { name, arity }
        } else {
            let arguments = self.arguments()?;
            ExprKind::FunctionCall { name, arguments }
        };
        Ok(self.node(start, kind))
    }

    /// Items separated by commas up to `close`, which is consumed.
    fn list<T>(&mut self, close: &str, item: fn(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let mut items = Vec::new();
        if self.eat(close) {
            return Ok(items);
        }
        loop {
            items.push(item(self)?);
            if !self.eat(",") {
                break;
            }
        }
        self.expect(close)?;
        Ok(items)
    }

    fn map_entry(&mut self) -> Result<(Expr, Expr)> {
        let key = self.expr_single()?;
        self.expect(":")?;
        Ok((key, self.expr_single()?))
    }

    /// `{ Expr? }`
    fn enclosed(&mut self) -> Result<Option<Box<Expr>>> {
        self.expect("{")?;
        if self.eat("}") {
            return Ok(None);
        }
        let expr = self.expr()?;
        self.expect("}")?;
        Ok(Some(Box::new(expr)))
    }

    fn inline_function(&mut self) -> Result<Expr> {
        let start = self.start();
        self.advance();
        self.advance();
        let params = self.list(")", Self::param)?;
        let result = if self.eat("as") {
            Some(Box::new(self.sequence_type()?))
        } else {
            None
        };
        let body = self.enclosed()?;
        let kind = ExprKind::InlineFunction {
            params,
            result,
            body,
        };
        Ok(self.node(start, kind))
    }

    fn param(&mut self) -> Result<Param> {
        let start = self.start();
        self.expect("$")?;
        let name = self.name("a parameter name")?;
        let sequence_type = if self.eat("as") {
            Some(self.sequence_type()?)
        } else {
            None
        };
        Ok(Param {
            name,
            sequence_type,
            span: self.span_from(start),
        })
    }

    fn arguments(&mut self) -> Result<Vec<Argument>> {
        self.expect("(")?;
        self.list(")", Self::argument)
    }

    fn argument(&mut self) -> Result<Argument> {
        if self.at_word("?") && (self.second_is(",") || self.second_is(")")) {
            let span = self.tokens[self.at].span;
            self.advance();
            return Ok(Argument::Placeholder(span));
        }
        self.expr_single().map(Argument::Expr)
    }

    fn key_specifier(&mut self) -> Result<KeySpecifier> {
        let key = match self.peek() {
            Tok::Symbol("(") => {
                return Ok(KeySpecifier::Parenthesized(Box::new(self.primary()?)));
            }
            Tok::Symbol("*") => KeySpecifier::Wildcard,
            Tok::Name {
                prefix: None,
                local,
            } => KeySpecifier::Name((*local).to_owned()),
            Tok::Integer => {
                let span = self.tokens[self.at].span;
                KeySpecifier::Integer(self.text[span.start..span.end].to_owned())
            }
            _ => return Err(self.expected("a lookup key")),
        };
        self.advance();
        Ok(key)
    }

    // Types.

    fn single_type(&mut self) -> Result<SingleType> {
        let start = self.start();
        let name = self.name("a type name")?;
        let optional = self.eat("?");
        Ok(SingleType {
            name,
            optional,
            span: self.span_from(start),
        })
    }

    fn sequence_type(&mut self) -> Result<SequenceType> {
        let start = self.start();
        let item = if self.at_word("empty-sequence") && self.second_is("(") {
            self.advance();
            self.advance();
            self.expect(")")?;
            None
        } else {
            Some(self.item_type()?)
        };
        // A `?`, `*` or `+` here always belongs to the type.
        let occurrence = match self.word().filter(|_| item.is_some()) {
            Some("?") => Occurrence::Optional,
            Some("*") => Occurrence::ZeroOrMore,
            Some("+") => Occurrence::OneOrMore,
            _ => Occurrence::One,
        };
        if occurrence != Occurrence::One {
            self.advance();
        }
        Ok(SequenceType {
            item,
            occurrence,
            span: self.span_from(start),
        })
    }

    fn item_type(&mut self) -> Result<Box<ItemType>> {
        self.enter()?;
        let start = self.start();
        let kind = match self.word().filter(|_| self.second_is("(")) {
            _ if self.at_word("(") => self.parenthesized_type(),
            Some(keyword) if KIND_TESTS.contains(&keyword) => self.kind_item_type(),
            Some("item") => self.any_item_type(),
            Some("function") => self.function_test(),
            Some("map") => self.map_test(),
            Some("array") => self.array_test(),
            Some(keyword) if RESERVED.contains(&keyword) => Err(self.expected("a type")),
            _ => self.atomic_type(),
        };
        self.depth -= 1;
        Ok(self.finish_item_type(start, kind?))
    }

    #[expect(clippy::boxed_local, reason = "keeps the recursive frames small")]
    fn finish_item_type(&self, start: usize, kind: Box<ItemTypeKind>) -> Box<ItemType> {
        Box::new(ItemType {
            kind: *kind,
            span: self.span_from(start),
        })
    }

    fn parenthesized_type(&mut self) -> Result<Box<ItemTypeKind>> {
        self.advance();
        let inner = self.item_type()?;
        self.expect(")")?;
        Ok(Box::new(ItemTypeKind::Parenthesized(inner)))
    }

    fn kind_item_type(&mut self) -> Result<Box<ItemTypeKind>> {
        Ok(Box::new(ItemTypeKind::Kind(self.kind_test()?)))
    }

    fn atomic_type(&mut self) -> Result<Box<ItemTypeKind>> {
        let name = self.name("a type")?;
        Ok(Box::new(ItemTypeKind::AtomicOrUnion(name)))
    }

    fn any_item_type(&mut self) -> Result<Box<ItemTypeKind>> {
        self.advance();
        self.advance();
        self.expect(")")?;
        Ok(Box::new(ItemTypeKind::AnyItem))
    }

    /// Passes a composite test's keyword and `(`, and its `*)` if that is all it holds.
    fn any_of_kind(&mut self) -> Result<bool> {
        self.advance();
        self.advance();
        let any = self.eat("*");
        if any {
            self.expect(")")?;
        }
        Ok(any)
    }

    fn function_test(&mut self) -> Result<Box<ItemTypeKind>> {
        if self.any_of_kind()? {
            return Ok(Box::new(ItemTypeKind::AnyFunction));
        }
        let params = self.list(")", Self::sequence_type)?;
        self.expect("as")?;
        let result = Box::new(self.sequence_type()?);
        Ok(Box::new(ItemTypeKind::Function { params, result }))
    }

    fn map_test(&mut self) -> Result<Box<ItemTypeKind>> {
        if self.any_of_kind()? {
            return Ok(Box::new(ItemTypeKind::AnyMap));
        }
        let key = self.name("an atomic type or `*`")?;
        self.expect(",")?;
        let value = Box::new(self.sequence_type()?);
        self.expect(")")?;
        Ok(Box::new(ItemTypeKind::Map { key, value }))
    }

    fn array_test(&mut self) -> Result<Box<ItemTypeKind>> {
        if self.any_of_kind()? {
            return Ok(Box::new(ItemTypeKind::AnyArray));
        }
        let member = Box::new(self.sequence_type()?);
        self.expect(")")?;
        Ok(Box::new(ItemTypeKind::Array(member)))
    }
}

/// Binary operators of one level still collecting operands.
struct Run {
    level: u8,
    operators: Vec<Operator>,
    operands: Vec<Expr>,
}

impl Run {
    /// The node of the run, `last` being its final operand.
    fn close(mut self, last: Expr) -> Expr {
        let span = Span {
            start: self.operands[0].span.start,
            end: last.span.end,
        };
        self.operands.push(last);
        let kind = combine(&self.operators, self.operands);
        Expr { kind, span }
    }
}

fn any_node(span: Span) -> Box<NodeTest> {
    Box::new(NodeTest {
        kind: NodeTestKind::Kind(KindTest::AnyNode),
        span,
    })
}

/// The node of a run of same-level operators and their operands, one more than the operators.
fn combine(operators: &[Operator], operands: Vec<Expr>) -> ExprKind {
    let mut rest = operands.into_iter();
    let mut next = || Box::new(rest.next().expect("an operator has two operands"));
    match operators[0] {
        Operator::Compare(op) => ExprKind::Comparison {
            op,
            left: next(),
            right: next(),
        },
        Operator::To => ExprKind::Range {
            from: next(),
            to: next(),
        },
        Operator::Or => ExprKind::Or(rest.collect()),
        Operator::And => ExprKind::And(rest.collect()),
        Operator::Concat => ExprKind::Concat(rest.collect()),
        Operator::Union => ExprKind::Union(rest.collect()),
        Operator::Arithmetic(_) => ExprKind::Arithmetic {
            first: next(),
            rest: operators
                .iter()
                .filter_map(|operator| match operator {
                    Operator::Arithmetic(op) => Some(*op),
                    _ => None,
                })
                .zip(rest)
                .collect(),
        },
        Operator::Set(_) => ExprKind::IntersectExcept {
            first: next(),
            rest: operators
                .iter()
                .filter_map(|operator| match operator {
                    Operator::Set(op) => Some(*op),
                    _ => None,
                })
                .zip(rest)
                .collect(),
        },
    }
}
