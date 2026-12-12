//! Lowering a syntax tree into a compiled expression, and evaluating it.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use notar_xml::NodeKind;

use crate::atomic::SPACE;
use crate::context::{BYTES_PER_STEP, ExpandedName, expanded};
use crate::function::{CallContext, Function, builtin};
use crate::lexical::is_ncname;
use crate::operators::{arithmetic, general_compare, negate, number, value_compare};
use crate::parse::{name_span, parse_to_brace_with_depth, parse_with_depth};
use crate::path::{Test, charge, is_reverse, select};
use crate::regex::{self, Program};
use crate::regex_functions::ProgramCache;
use crate::sequence_type::NamedType;
use crate::{
    Argument, ArithmeticOp, Atomic, AtomicType, Axis, Binding, ComparisonOp, Decimal, Duration,
    DynamicContext, EQName, Error, Expr, ExprKind, Item, KindTest, NameTest, Node, NodeTest,
    NodeTestKind, Postfix, PostfixKind, Quantifier, Relation, Sequence, SequenceMatcher, SetOp,
    Sign, SingleType, Span, StaticContext, StaticError, StaticErrorKind, UnknownFunction,
    effective_boolean_value,
};

pub(crate) const XS: &str = "http://www.w3.org/2001/XMLSchema";
pub(crate) const FN: &str = "http://www.w3.org/2005/xpath-functions";

/// The local names of the built-in types, which are all the types in scope.
pub(crate) const TYPES: &str = "anyType anySimpleType anyAtomicType untyped untypedAtomic string boolean \
    decimal float double duration dateTime time date gYearMonth gYear gMonthDay gDay gMonth \
    hexBinary base64Binary anyURI QName NOTATION normalizedString token language NMTOKEN NMTOKENS \
    Name NCName ID IDREF IDREFS ENTITY ENTITIES integer nonPositiveInteger negativeInteger long \
    int short byte nonNegativeInteger unsignedLong unsignedInt unsignedShort unsignedByte \
    positiveInteger yearMonthDuration dayTimeDuration dateTimeStamp numeric error";

/// A compiled expression: names resolved and literals read. It holds no document and no state of
/// an evaluation, so one value serves any number of threads.
#[derive(Debug)]
pub struct Expression(Op);

const _: fn() = || {
    fn shared<T: Send + Sync>() {}
    shared::<Expression>();
};

#[derive(Debug)]
enum Op {
    Literal(Atomic),
    Variable(ExpandedName),
    ContextItem,
    /// The results of the operands, one after the other.
    Sequence(Vec<Op>),
    /// The root of the tree holding the context node.
    Root,
    /// [`Root`](Self::Root) as the first step of a path that reads nothing but the tree of the
    /// context node: a run walks such a path once per tree. A unit variant of its own, as a field
    /// in [`Path`](Self::Path) or a second path variant widens the stack frame of `Debug`.
    RootOnce,
    /// Two or more steps, each after the first evaluated once per node of what is before it. The
    /// shared steps tell the cached value of a path walked once from any other.
    Path(Arc<[Op]>),
    Step {
        axis: Axis,
        test: Box<Test>,
        predicates: Vec<Op>,
    },
    Filter {
        primary: Box<Op>,
        predicates: Vec<Op>,
    },
    /// A logical, comparison, range, arithmetic, set, sign or type operator.
    Operator {
        operator: Operator,
        operands: Vec<Op>,
    },
    /// `for`, `let`, `some` or `every`; each clause sees the ones before it.
    Bind {
        binder: Binder,
        clauses: Vec<Clause>,
        body: Box<Op>,
    },
    /// The condition and the two branches of `if`.
    If(Box<[Op; 3]>),
    /// A call of a function resolved at compile time. Boxed to keep `Op` small: its size is the
    /// stack frame of every lowering and evaluation step.
    Call(Box<CallOp>),
}

#[derive(Debug)]
struct CallOp {
    callee: Callee,
    /// One per argument.
    params: Vec<SequenceMatcher>,
    result: SequenceMatcher,
    args: Vec<Op>,
    /// A call of `matches`, `replace` or `tokenize`.
    regex: bool,
    /// A call that reads the current date and time or the implicit timezone.
    clock: bool,
    /// The program of a `matches`, `replace` or `tokenize` call whose pattern and flags are
    /// string literals, or variables bound to one; a pattern that does not compile is kept as
    /// its error and raised when the call runs.
    folded: Option<Result<Program, Error>>,
}

enum Callee {
    Builtin(&'static dyn Function),
    Host(Arc<dyn Function>),
}

impl fmt::Debug for Callee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Builtin(_) => "Builtin",
            Self::Host(_) => "Host",
        })
    }
}

/// A range variable and the expression it is bound over.
type Clause = (ExpandedName, Op);

#[derive(Clone, Copy, Debug)]
enum Binder {
    For,
    Let,
    Quantified(Quantifier),
}

#[derive(Debug)]
enum Operator {
    Or,
    And,
    Compare(ComparisonOp),
    /// `to`
    Range,
    /// A left-associative run of arithmetic operators, one fewer than the operands.
    Arithmetic(Vec<ArithmeticOp>),
    Union,
    /// A left-associative run of `intersect` and `except`, one fewer than the operands.
    IntersectExcept(Vec<SetOp>),
    /// The signs before an operand, which together negate it or do not.
    Signed {
        negative: bool,
    },
    InstanceOf(Box<SequenceMatcher>),
    TreatAs(Box<SequenceMatcher>),
    CastAs(Box<Cast>),
    CastableAs(Box<Cast>),
}

/// The target of `cast as` or `castable as`.
#[derive(Debug)]
struct Cast {
    target: NamedType,
    /// Written with `?`: an empty operand is accepted.
    optional: bool,
    /// The namespaces in scope, `""` for the default one; held for `xs:QName` only.
    namespaces: BTreeMap<String, Arc<str>>,
}

impl StaticContext {
    /// Compiles `text` against this context.
    ///
    /// # Errors
    ///
    /// Those of [`parse`](crate::parse()); `XPST0081` for an unbound prefix, `XPST0008` for an
    /// undeclared variable, schema declaration or type name, `XPST0010` for the namespace axis
    /// and `XPST0017` for a call whose name and number of arguments no function has;
    /// [`Literal`](StaticErrorKind::Literal) for a number beyond the digit limit;
    /// `XPST0051` and `XPST0080` for a type name its operator does not accept;
    /// [`Unsupported`](StaticErrorKind::Unsupported) for a form or atomic type that is not
    /// evaluated.
    pub fn compile(&self, text: &str) -> Result<Expression, StaticError> {
        let expr = parse_with_depth(text, self.max_depth)?;
        self.lower(text, &expr).map(Expression)
    }

    /// Compiles the expression `text` starts with, as [`parse_to_brace`](crate::parse_to_brace())
    /// reads it, and returns it with the byte offset where it ends.
    ///
    /// # Errors
    ///
    /// Those of [`compile`](Self::compile).
    pub fn compile_to_brace(&self, text: &str) -> Result<(Expression, usize), StaticError> {
        let (expr, end) = parse_to_brace_with_depth(text, self.max_depth)?;
        Ok((Expression(self.lower(text, &expr)?), end))
    }

    /// Recursive, as is evaluation: each form with operands has a function of its own, which keeps
    /// the frames small enough for the deepest nesting on a 1 MiB stack.
    fn lower(&self, text: &str, expr: &Expr) -> Result<Op, StaticError> {
        match &expr.kind {
            ExprKind::Parenthesized(Some(inner)) => self.lower(text, inner),
            ExprKind::Sequence(items) => self.lower_all(text, items).map(Op::Sequence),
            ExprKind::Path { from_root, steps } => self.lower_path(text, *from_root, steps),
            ExprKind::AxisStep {
                axis,
                test,
                predicates,
            } => self.lower_step(text, *axis, test, predicates),
            ExprKind::Postfix { primary, postfixes } => self.lower_filter(text, primary, postfixes),
            ExprKind::For { bindings, body } => {
                self.lower_binding(text, Binder::For, bindings, body)
            }
            ExprKind::Let { bindings, body } => {
                self.lower_binding(text, Binder::Let, bindings, body)
            }
            ExprKind::Quantified {
                quantifier,
                bindings,
                satisfies,
            } => self.lower_binding(text, Binder::Quantified(*quantifier), bindings, satisfies),
            ExprKind::If {
                condition,
                then,
                otherwise,
            } => self.lower_if(text, [condition, then, otherwise]),
            ExprKind::Or(_)
            | ExprKind::And(_)
            | ExprKind::Comparison { .. }
            | ExprKind::Range { .. }
            | ExprKind::Arithmetic { .. }
            | ExprKind::Union(_)
            | ExprKind::IntersectExcept { .. }
            | ExprKind::Unary { .. }
            | ExprKind::InstanceOf { .. }
            | ExprKind::TreatAs { .. }
            | ExprKind::CastableAs { .. }
            | ExprKind::CastAs { .. } => self.lower_operators(text, expr),
            _ => self.lower_leaf(text, expr),
        }
    }

    /// A form without operands to lower.
    fn lower_leaf(&self, text: &str, expr: &Expr) -> Result<Op, StaticError> {
        let on_name = |kind| StaticError {
            kind,
            span: name_span(text, expr.span),
        };
        Ok(match &expr.kind {
            ExprKind::Integer(written) => literal(written, AtomicType::Integer, expr.span)?,
            ExprKind::Decimal(written) => literal(written, AtomicType::Decimal, expr.span)?,
            ExprKind::Double(written) => literal(written, AtomicType::Double, expr.span)?,
            ExprKind::String(value) => Op::Literal(Atomic::String(value.as_str().into())),
            ExprKind::ContextItem => Op::ContextItem,
            ExprKind::Variable(name) => {
                let name = self
                    .resolve(name)
                    .ok_or_else(|| on_name(StaticErrorKind::UnboundPrefix))?;
                if !self.declares(&name) {
                    return Err(on_name(StaticErrorKind::UndeclaredVariable));
                }
                Op::Variable(name)
            }
            ExprKind::FunctionCall { name, arguments } => {
                return self.lower_call(text, expr, name, arguments);
            }
            ExprKind::Parenthesized(None) => Op::Sequence(Vec::new()),
            _ => unreachable!("the parser refuses every other form the compiler does not lower"),
        })
    }

    /// The name and arity are resolved before the arguments are lowered.
    fn lower_call(
        &self,
        text: &str,
        call: &Expr,
        name: &EQName,
        arguments: &[Argument],
    ) -> Result<Op, StaticError> {
        let on_name = |kind| StaticError {
            kind,
            span: name_span(text, call.span),
        };
        let (namespace, local) = self
            .resolve_in(name, Some(FN))
            .ok_or_else(|| on_name(StaticErrorKind::UnboundPrefix))?;
        let arity = arguments.len();
        // `xs:T(arg)` is `arg cast as xs:T?`; a name that is no cast target is looked up as any
        // other function.
        if namespace.as_deref() == Some(XS) && arity == 1 {
            let single_type = SingleType {
                name: name.clone(),
                optional: true,
                span: name_span(text, call.span),
            };
            match self.cast(&single_type) {
                Ok(cast) => {
                    let Argument::Expr(argument) = &arguments[0] else {
                        unreachable!("the parser refuses an argument placeholder");
                    };
                    return Ok(Op::Operator {
                        operator: Operator::CastAs(cast),
                        operands: vec![self.lower(text, argument)?],
                    });
                }
                Err(StaticError {
                    kind: StaticErrorKind::UnknownType | StaticErrorKind::AbstractCastTarget,
                    ..
                }) => {}
                Err(error) => return Err(error),
            }
        }
        let Some((callee, params, result)) =
            self.function(namespace.as_deref().unwrap_or_default(), &local, arity)
        else {
            return Err(on_name(StaticErrorKind::UnknownFunction(Box::new(
                UnknownFunction {
                    namespace,
                    local,
                    arity,
                },
            ))));
        };
        // Signatures are sequence types of the built-in names only.
        let types = StaticContext::default();
        let matcher = |text: &str| {
            types
                .compile_sequence_type(text)
                .expect("a registered signature is a sequence type")
        };
        let mut args = Vec::with_capacity(arity);
        for argument in arguments {
            let Argument::Expr(argument) = argument else {
                unreachable!("the parser refuses an argument placeholder");
            };
            args.push(self.lower(text, argument)?);
        }
        let regex = namespace.as_deref() == Some(FN)
            && matches!(local.as_str(), "matches" | "replace" | "tokenize");
        let folded = regex.then(|| self.fold_regex(&local, &args)).flatten();
        let clock = namespace.as_deref() == Some(FN)
            && matches!(
                (local.as_str(), arity),
                (
                    "current-dateTime" | "current-date" | "current-time" | "implicit-timezone",
                    0
                ) | (
                    "adjust-date-to-timezone"
                        | "adjust-dateTime-to-timezone"
                        | "adjust-time-to-timezone",
                    1
                )
            );
        Ok(Op::Call(Box::new(CallOp {
            callee,
            params: params.into_iter().map(matcher).collect(),
            result: matcher(result),
            args,
            regex,
            clock,
            folded,
        })))
    }

    /// The program of a call of `matches`, `replace` or `tokenize` whose pattern and flags
    /// arguments are known now.
    fn fold_regex(&self, local: &str, args: &[Op]) -> Option<Result<Program, Error>> {
        let (pattern_at, flags_at) = match (local, args.len()) {
            ("matches" | "tokenize", 2 | 3) => (1, 2),
            ("replace", 3 | 4) => (1, 3),
            _ => return None,
        };
        let known = |op: &'_ Op| match op {
            Op::Literal(Atomic::String(text)) => Some(text.to_string()),
            Op::Variable(name) => self.literal(name).map(str::to_owned),
            _ => None,
        };
        let pattern = known(&args[pattern_at])?;
        let flags = match args.get(flags_at) {
            Some(op) => known(op)?,
            None => String::new(),
        };
        Some(regex::compile(&pattern, &flags))
    }

    /// The function `Q{namespace}local` takes `arity` arguments: its callee, the parameter type
    /// of each argument and its result type. A variadic function repeats its last parameter.
    fn function(
        &self,
        namespace: &str,
        local: &str,
        arity: usize,
    ) -> Option<(Callee, Vec<&str>, &str)> {
        if let Some(entry) = builtin(namespace, local, arity) {
            let params = (0..arity)
                .map(|i| entry.params.get(i).or(entry.params.last()))
                .map(|param| *param.expect("a variadic function has a parameter"))
                .collect();
            return Some((Callee::Builtin(entry.body), params, entry.result));
        }
        let host = self.host_function(namespace, local, arity)?;
        let params = host.params.iter().map(String::as_str).collect();
        Some((Callee::Host(host.body.clone()), params, &host.result))
    }

    fn lower_all(&self, text: &str, exprs: &[Expr]) -> Result<Vec<Op>, StaticError> {
        let mut ops = Vec::with_capacity(exprs.len());
        for expr in exprs {
            ops.push(self.lower(text, expr)?);
        }
        Ok(ops)
    }

    fn lower_path(&self, text: &str, from_root: bool, steps: &[Expr]) -> Result<Op, StaticError> {
        let mut path = self.lower_all(text, steps)?;
        if from_root {
            path.insert(0, Op::Root);
        }
        // A lone `/` is the one path of a single step.
        if path.len() == 1 {
            return Ok(path.remove(0));
        }
        if from_root && path.iter().all(reads_only_its_focus) {
            path[0] = Op::RootOnce;
        }
        Ok(Op::Path(path.into()))
    }

    fn lower_step(
        &self,
        text: &str,
        axis: Axis,
        test: &NodeTest,
        predicates: &[Expr],
    ) -> Result<Op, StaticError> {
        let test = Box::new(self.node_test(axis, test)?);
        let predicates = self.lower_all(text, predicates)?;
        Ok(Op::Step {
            axis,
            test,
            predicates,
        })
    }

    fn lower_filter(
        &self,
        text: &str,
        primary: &Expr,
        postfixes: &[Postfix],
    ) -> Result<Op, StaticError> {
        let primary = Box::new(self.lower(text, primary)?);
        let mut predicates = Vec::with_capacity(postfixes.len());
        for postfix in postfixes {
            let PostfixKind::Predicate(predicate) = &postfix.kind else {
                unreachable!("the parser refuses every postfix but a predicate");
            };
            predicates.push(self.lower(text, predicate)?);
        }
        Ok(Op::Filter {
            primary,
            predicates,
        })
    }

    fn lower_binding(
        &self,
        text: &str,
        binder: Binder,
        bindings: &[Binding],
        body: &Expr,
    ) -> Result<Op, StaticError> {
        let mut inner = self.clone();
        let mut clauses = Vec::with_capacity(bindings.len());
        for binding in bindings {
            let value = inner.lower(text, &binding.value)?;
            let name = self.resolve(&binding.name).ok_or_else(|| StaticError {
                kind: StaticErrorKind::UnboundPrefix,
                span: name_span(text, binding.span),
            })?;
            match &value {
                Op::Literal(Atomic::String(text)) => {
                    inner.declare_literal(name.0.as_deref(), &name.1, text);
                }
                _ => inner.declare_variable(name.0.as_deref(), &name.1),
            }
            clauses.push((name, value));
        }
        let body = Box::new(inner.lower(text, body)?);
        Ok(Op::Bind {
            binder,
            clauses,
            body,
        })
    }

    fn lower_if(&self, text: &str, parts: [&Expr; 3]) -> Result<Op, StaticError> {
        let [condition, then, otherwise] = parts;
        Ok(Op::If(Box::new([
            self.lower(text, condition)?,
            self.lower(text, then)?,
            self.lower(text, otherwise)?,
        ])))
    }

    /// An operator and those directly among its operands, which are walked with a stack of their
    /// own: however many forms of them nest, they take one frame.
    fn lower_operators(&self, text: &str, expr: &Expr) -> Result<Op, StaticError> {
        let outermost = self.lowering(expr)?.expect("an operator expression");
        let mut open = vec![outermost];
        loop {
            let top = open.last_mut().expect("the outermost operator is open");
            if let Some(&next) = top.exprs.get(top.operands.len()) {
                match self.lowering(next)? {
                    Some(inner) => open.push(inner),
                    None => top.operands.push(self.lower(text, next)?),
                }
                continue;
            }
            let done = open.pop().expect("the top was just read");
            let op = Op::Operator {
                operator: done.operator,
                operands: done.operands,
            };
            match open.last_mut() {
                Some(outer) => outer.operands.push(op),
                None => return Ok(op),
            }
        }
    }

    /// `None` for an expression that is no operator. Parentheses around one add nothing.
    fn lowering<'a>(&self, expr: &'a Expr) -> Result<Option<Lowering<'a>>, StaticError> {
        let (operator, exprs): (_, Vec<&Expr>) = match &expr.kind {
            ExprKind::Or(operands) => (Operator::Or, operands.iter().collect()),
            ExprKind::And(operands) => (Operator::And, operands.iter().collect()),
            ExprKind::Comparison { op, left, right } => (Operator::Compare(*op), vec![left, right]),
            ExprKind::Range { from, to } => (Operator::Range, vec![from, to]),
            ExprKind::Arithmetic { first, rest } => (
                Operator::Arithmetic(rest.iter().map(|(op, _)| *op).collect()),
                run_operands(first, rest),
            ),
            ExprKind::Union(operands) => (Operator::Union, operands.iter().collect()),
            ExprKind::IntersectExcept { first, rest } => (
                Operator::IntersectExcept(rest.iter().map(|(op, _)| *op).collect()),
                run_operands(first, rest),
            ),
            ExprKind::Unary { signs, operand } => {
                let minus = signs.iter().filter(|sign| **sign == Sign::Minus).count();
                let negative = minus % 2 == 1;
                (Operator::Signed { negative }, vec![operand])
            }
            ExprKind::InstanceOf {
                operand,
                sequence_type,
            } => {
                let matcher = Box::new(self.sequence_matcher(sequence_type)?);
                (Operator::InstanceOf(matcher), vec![operand])
            }
            ExprKind::TreatAs {
                operand,
                sequence_type,
            } => {
                let matcher = Box::new(self.sequence_matcher(sequence_type)?);
                (Operator::TreatAs(matcher), vec![operand])
            }
            ExprKind::CastAs {
                operand,
                single_type,
            } => (Operator::CastAs(self.cast(single_type)?), vec![operand]),
            ExprKind::CastableAs {
                operand,
                single_type,
            } => (Operator::CastableAs(self.cast(single_type)?), vec![operand]),
            ExprKind::Parenthesized(Some(inner)) => return self.lowering(inner),
            _ => return Ok(None),
        };
        Ok(Some(Lowering {
            operator,
            operands: Vec::with_capacity(exprs.len()),
            exprs,
        }))
    }

    fn cast(&self, single_type: &SingleType) -> Result<Box<Cast>, StaticError> {
        let target = self
            .cast_target(&single_type.name)
            .map_err(|kind| StaticError {
                kind,
                span: single_type.span,
            })?;
        let mut namespaces = BTreeMap::new();
        if matches!(target, NamedType::Of(AtomicType::QName)) {
            let default = self.default_element_namespace.as_deref().unwrap_or("");
            let in_scope = self.namespaces().chain([("", default)]);
            namespaces.extend(in_scope.map(|(prefix, uri)| (prefix.to_owned(), uri.into())));
        }
        Ok(Box::new(Cast {
            target,
            optional: single_type.optional,
            namespaces,
        }))
    }

    /// The test of a step along `axis`.
    fn node_test(&self, axis: Axis, test: &NodeTest) -> Result<Test, StaticError> {
        let refused = |kind| StaticError {
            kind,
            span: test.span,
        };
        if axis == Axis::Namespace {
            return Err(refused(StaticErrorKind::NamespaceAxis));
        }
        // The principal node kind of the axis.
        let kind = match axis {
            Axis::Attribute => NodeKind::Attribute,
            _ => NodeKind::Element,
        };
        let (namespace, local) = match &test.kind {
            NodeTestKind::Kind(test) => return self.kind_test(test).map_err(refused),
            NodeTestKind::Name(NameTest::Name(name)) => {
                return self.named(kind, name).map_err(refused);
            }
            NodeTestKind::Name(NameTest::Any) => (None, None),
            NodeTestKind::Name(NameTest::AnyInPrefix(prefix)) => {
                let uri = self
                    .namespace(prefix)
                    .ok_or_else(|| refused(StaticErrorKind::UnboundPrefix))?;
                (Some(Some(uri.to_owned())), None)
            }
            NodeTestKind::Name(NameTest::AnyInUri(uri)) => {
                (Some(Some(uri.clone()).filter(|uri| !uri.is_empty())), None)
            }
            NodeTestKind::Name(NameTest::AnyNamespace(local)) => (None, Some(local.clone())),
        };
        Ok(Test::Of {
            kind,
            namespace,
            local,
        })
    }

    /// The test a kind test stands for.
    pub(crate) fn kind_test(&self, test: &KindTest) -> Result<Test, StaticErrorKind> {
        let of = |kind, local| Test::Of {
            kind,
            namespace: None,
            local,
        };
        Ok(match test {
            KindTest::AnyNode => Test::Any,
            KindTest::Text => of(NodeKind::Text, None),
            KindTest::Comment => of(NodeKind::Comment, None),
            // No axis gives a namespace node.
            KindTest::NamespaceNode => Test::Nothing,
            KindTest::ProcessingInstruction(target) => of(
                NodeKind::ProcessingInstruction,
                // An NCName holds no whitespace, so trimming is all the normalizing it needs.
                target
                    .as_ref()
                    .map(|target| {
                        let name = target.trim_matches(SPACE);
                        let valid = is_ncname(name).then(|| name.to_owned());
                        valid.ok_or(StaticErrorKind::InvalidTargetName)
                    })
                    .transpose()?,
            ),
            KindTest::Document(None) => of(NodeKind::Document, None),
            KindTest::Document(Some(element)) => {
                Test::DocumentWith(Box::new(self.kind_test(element)?))
            }
            KindTest::Element {
                name, type_name, ..
            } => self.typed(
                NodeKind::Element,
                name.as_ref(),
                type_name.as_ref(),
                &["untyped", "anyType"],
            )?,
            KindTest::Attribute { name, type_name } => self.typed(
                NodeKind::Attribute,
                name.as_ref(),
                type_name.as_ref(),
                &["untypedAtomic", "anyAtomicType", "anySimpleType", "anyType"],
            )?,
            KindTest::SchemaElement(name) | KindTest::SchemaAttribute(name) => {
                return Err(match self.resolve(name) {
                    Some(_) => StaticErrorKind::UndeclaredSchemaName,
                    None => StaticErrorKind::UnboundPrefix,
                });
            }
        })
    }

    /// `element(name, type_name)` or `attribute(name, type_name)`; `untyped` holds the types
    /// every node of the kind has.
    fn typed(
        &self,
        kind: NodeKind,
        name: Option<&EQName>,
        type_name: Option<&EQName>,
        untyped: &[&str],
    ) -> Result<Test, StaticErrorKind> {
        let test = match name {
            Some(name) => self.named(kind, name)?,
            None => Test::Of {
                kind,
                namespace: None,
                local: None,
            },
        };
        let Some(type_name) = type_name else {
            return Ok(test);
        };
        let (namespace, local) = self
            .resolve_in(type_name, self.default_element_namespace.as_deref())
            .ok_or(StaticErrorKind::UnboundPrefix)?;
        if namespace.as_deref() != Some(XS) || !TYPES.split_whitespace().any(|t| t == local) {
            return Err(StaticErrorKind::UndeclaredSchemaName);
        }
        Ok(if untyped.contains(&local.as_str()) {
            test
        } else {
            Test::Nothing
        })
    }

    /// The nodes of `kind` called `name`. Only an element name without a prefix takes the default
    /// element namespace.
    fn named(&self, kind: NodeKind, name: &EQName) -> Result<Test, StaticErrorKind> {
        let default = match kind {
            NodeKind::Element => self.default_element_namespace.as_deref(),
            _ => None,
        };
        let (namespace, local) = self
            .resolve_in(name, default)
            .ok_or(StaticErrorKind::UnboundPrefix)?;
        Ok(Test::Of {
            kind,
            namespace: Some(namespace),
            local: Some(local),
        })
    }

    /// `None` for an unbound prefix. A name without a prefix is in no namespace.
    fn resolve(&self, name: &EQName) -> Option<ExpandedName> {
        self.resolve_in(name, None)
    }

    /// As [`resolve`](Self::resolve), with `default` as the namespace of a name without a prefix.
    pub(crate) fn resolve_in(&self, name: &EQName, default: Option<&str>) -> Option<ExpandedName> {
        Some(match name {
            EQName::QName { prefix, local } => {
                let namespace = match prefix {
                    Some(prefix) => Some(self.namespace(prefix)?),
                    None => default,
                };
                expanded(namespace, local)
            }
            EQName::Uri { uri, local } => expanded(Some(uri), local),
        })
    }
}

fn literal(written: &str, target: AtomicType, span: Span) -> Result<Op, StaticError> {
    Atomic::String(written.into())
        .cast(target, &|_| None)
        .map(Op::Literal)
        .map_err(|error| StaticError {
            kind: StaticErrorKind::Literal(error),
            span,
        })
}

/// Whether the value of `op` is decided by the context node and the tree around it: it holds no
/// variable, so nothing bound outside, no call, and no operator that could need the implicit
/// timezone. A number as a predicate counts along the step it is on, which the tree decides.
fn reads_only_its_focus(op: &Op) -> bool {
    let mut only = true;
    op.walk(|op| {
        only &= match op {
            Op::Literal(_)
            | Op::ContextItem
            | Op::Root
            | Op::RootOnce
            | Op::Sequence(_)
            | Op::Path(_)
            | Op::Step { .. }
            | Op::Filter { .. } => true,
            Op::Operator { operator, .. } => matches!(
                operator,
                Operator::Or
                    | Operator::And
                    | Operator::Compare(_)
                    | Operator::Union
                    | Operator::IntersectExcept(_)
            ),
            Op::Variable(_) | Op::Bind { .. } | Op::If(_) | Op::Call(_) => false,
        };
    });
    only
}

/// An operator whose operands are being lowered.
struct Lowering<'a> {
    operator: Operator,
    exprs: Vec<&'a Expr>,
    operands: Vec<Op>,
}

/// The operands of a left-associative run.
fn run_operands<'a, T>(first: &'a Expr, rest: &'a [(T, Expr)]) -> Vec<&'a Expr> {
    let rest = rest.iter().map(|(_, operand)| operand);
    [first].into_iter().chain(rest).collect()
}

/// The dynamic focus: the context item with its position and the size of the sequence it is in.
#[derive(Clone, Copy)]
pub(crate) struct Focus<'c, 'd> {
    pub(crate) item: &'c Item<'d>,
    pub(crate) position: usize,
    pub(crate) size: usize,
}

impl Expression {
    /// The value of the expression in `context`.
    ///
    /// # Errors
    ///
    /// `XPDY0002` for a missing context item or variable value; `XPTY0018` to `XPTY0020` for a
    /// path over what is no node; `XPTY0004` for an operand its operator does not accept;
    /// `XPDY0050` for an operand `treat as` does not match and for `/` in a tree without a
    /// document node; `XPTY0004` for an argument its
    /// function's parameter type does not accept, `FORG0001` for an untyped argument that is no
    /// value of that type, and whatever a function raises; `FOCA0002`, `FONS0004`, `FORG0001`,
    /// `FORG0006`, `FOAR0001`, `FOAR0002`, `FOCA0005` and `FODT0001` to `FODT0003` as XPath
    /// states them; [`ClockNotSupplied`](Error::ClockNotSupplied), naming the operator,
    /// for a comparison or subtraction that needs the implicit timezone;
    /// [`StepBudget`](Error::StepBudget) past the steps of `context`.
    pub fn evaluate<'d>(&self, context: &DynamicContext<'d>) -> Result<Sequence<'d>, Error> {
        let mut steps = context.step_budget;
        let focus = context.context_item.as_ref().map(|item| (item, 1, 1));
        self.evaluate_with(context, focus, &mut steps)
    }

    /// [`evaluate`](Self::evaluate) with the context item, position and size of `focus`, charging
    /// the caller's `steps` instead of the budget of `context`.
    ///
    /// # Errors
    ///
    /// As [`evaluate`](Self::evaluate).
    pub fn evaluate_with<'d>(
        &self,
        context: &DynamicContext<'d>,
        focus: Option<(&Item<'d>, usize, usize)>,
        steps: &mut u64,
    ) -> Result<Sequence<'d>, Error> {
        let focus = focus.map(|(item, position, size)| Focus {
            item,
            position,
            size,
        });
        let programs = ProgramCache::default();
        self.0
            .value(&Scope::new(context, &programs), focus.as_ref(), steps)
    }

    /// How many calls of `matches`, `replace` and `tokenize` the expression holds, and how many
    /// of those had their pattern and flags read at compile time.
    pub fn regex_calls(&self) -> (usize, usize) {
        let (mut calls, mut folded) = (0, 0);
        self.0.walk(|op| {
            if let Op::Call(call) = op {
                calls += usize::from(call.regex);
                folded += usize::from(call.folded.is_some());
            }
        });
        (calls, folded)
    }

    /// Whether the expression has a call that reads the current date and time or the implicit
    /// timezone. A comparison that may need the timezone does not count.
    pub fn reads_clock(&self) -> bool {
        let mut reads = false;
        self.0.walk(|op| {
            if let Op::Call(call) = op {
                reads |= call.clock;
            }
        });
        reads
    }
}

impl Op {
    /// Calls `visit` for the expression and everything below it, in no particular order.
    fn walk<'a>(&'a self, mut visit: impl FnMut(&'a Op)) {
        let mut pending = vec![self];
        while let Some(op) = pending.pop() {
            visit(op);
            match op {
                Self::Literal(_)
                | Self::Variable(_)
                | Self::ContextItem
                | Self::Root
                | Self::RootOnce => {}
                Self::Sequence(operands) | Self::Operator { operands, .. } => {
                    pending.extend(operands);
                }
                Self::Path(path) => pending.extend(path.iter()),
                Self::Step { predicates, .. } => pending.extend(predicates),
                Self::Filter {
                    primary,
                    predicates,
                } => {
                    pending.push(primary);
                    pending.extend(predicates);
                }
                Self::Bind { clauses, body, .. } => {
                    pending.extend(clauses.iter().map(|(_, value)| value));
                    pending.push(body);
                }
                Self::If(parts) => pending.extend(parts.iter()),
                Self::Call(call) => pending.extend(&call.args),
            }
        }
    }

    /// Appends the value to `result`, with `focus` as the context item. Each expression
    /// evaluated, node passed on an axis and item of a variable takes one of the `steps` left.
    fn evaluate<'d>(
        &self,
        scope: &Scope<'_, 'd>,
        focus: Option<&Focus<'_, 'd>>,
        steps: &mut u64,
        result: &mut Sequence<'d>,
    ) -> Result<(), Error> {
        charge(steps, 1)?;
        match self {
            Self::Sequence(operands) => sequence(operands, scope, focus, steps, result),
            Self::Path(path) if matches!(path[0], Op::RootOnce) => {
                root_path(path, scope, focus, steps, result)
            }
            Self::Path(path) => walk_path(path, scope, focus, steps, result),
            Self::Step {
                axis,
                test,
                predicates,
            } => step(*axis, test, predicates, scope, focus, steps, result),
            Self::Filter {
                primary,
                predicates,
            } => filtered(primary, predicates, scope, focus, steps, result),
            Self::Operator { operator, operands } => {
                operate(operator, operands, scope, focus, steps, result)
            }
            Self::Bind {
                binder: Binder::Let,
                clauses,
                body,
            } => bind(clauses, body, scope, focus, steps, result),
            Self::Bind {
                binder,
                clauses,
                body,
            } => iterate(*binder, clauses, body, scope, focus, steps, result),
            Self::If(parts) => conditional(parts, scope, focus, steps, result),
            Self::Call(function) => call(function, scope, focus, steps, result),
            _ => self.leaf(scope, focus, steps, result),
        }
    }

    /// [`evaluate`](Self::evaluate) for an expression without operands.
    fn leaf<'d>(
        &self,
        scope: &Scope<'_, 'd>,
        focus: Option<&Focus<'_, 'd>>,
        steps: &mut u64,
        result: &mut Sequence<'d>,
    ) -> Result<(), Error> {
        match self {
            Self::Literal(value) => result.push(Item::Atomic(value.clone())),
            Self::Variable(name) => {
                let value = scope.value(name).ok_or(Error::NoContextItem)?;
                charge(steps, value.len())?;
                result.extend_from_slice(value);
            }
            Self::ContextItem => {
                result.push(focus.ok_or(Error::NoContextItem)?.item.clone());
            }
            Self::Root | Self::RootOnce => {
                let node = context_node(focus)?;
                let document = node.document();
                if document.kind(document.root()) != NodeKind::Document {
                    return Err(Error::TreatMismatch);
                }
                let root = node.at(document.root());
                result.push(Item::Node(root.expect("the document node is a node")));
            }
            _ => unreachable!("every expression with operands is evaluated by its own function"),
        }
        Ok(())
    }

    fn value<'d>(
        &self,
        scope: &Scope<'_, 'd>,
        focus: Option<&Focus<'_, 'd>>,
        steps: &mut u64,
    ) -> Result<Sequence<'d>, Error> {
        let mut result = Vec::new();
        self.evaluate(scope, focus, steps, &mut result)?;
        Ok(result)
    }
}

/// The variables an expression sees: the clauses bound around it, then the caller's values.
struct Scope<'a, 'd> {
    context: &'a DynamicContext<'d>,
    /// The clauses of one expression, of which the first `values.len()` are bound.
    clauses: &'a [Clause],
    values: &'a [Sequence<'d>],
    outer: Option<&'a Scope<'a, 'd>>,
    /// The programs compiled during the evaluation.
    programs: &'a ProgramCache,
}

impl<'a, 'd> Scope<'a, 'd> {
    fn new(context: &'a DynamicContext<'d>, programs: &'a ProgramCache) -> Self {
        Self {
            context,
            clauses: &[],
            values: &[],
            outer: None,
            programs,
        }
    }

    /// This scope with the first of `clauses` bound to `values`.
    fn with<'b>(&'b self, clauses: &'b [Clause], values: &'b [Sequence<'d>]) -> Scope<'b, 'd> {
        Scope {
            context: self.context,
            clauses,
            values,
            outer: Some(self),
            programs: self.programs,
        }
    }

    fn value(&self, name: &ExpandedName) -> Option<&[Item<'d>]> {
        let mut scope = Some(self);
        while let Some(current) = scope {
            let mut bound = current.clauses.iter().zip(current.values).rev();
            if let Some((_, value)) = bound.find(|((bound, _), _)| bound == name) {
                return Some(value);
            }
            scope = current.outer;
        }
        self.context.value(name).map(Vec::as_slice)
    }
}

/// `let`
fn bind<'d>(
    clauses: &[Clause],
    body: &Op,
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    let mut values = Vec::with_capacity(clauses.len());
    for (_, clause) in clauses {
        let value = clause.value(&scope.with(clauses, &values), focus, steps)?;
        values.push(value);
    }
    charge(steps, 1)?;
    body.evaluate(&scope.with(clauses, &values), focus, steps, result)
}

/// `for`, `some` and `every`: the body once per tuple, each taking a step. The clauses are walked
/// with a stack of their own, as there may be any number of them.
fn iterate<'d>(
    binder: Binder,
    clauses: &[Clause],
    body: &Op,
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    // What is left of each clause begun, and the tuple bound so far.
    let mut tuple: Vec<Sequence<'d>> = Vec::with_capacity(clauses.len());
    let first = clauses[0].1.value(scope, focus, steps)?;
    let mut open = vec![first.into_iter()];
    while let Some(items) = open.last_mut() {
        let next = items.next();
        tuple.truncate(open.len() - 1);
        let Some(item) = next else {
            open.pop();
            continue;
        };
        tuple.push(vec![item]);
        let inner = scope.with(clauses, &tuple);
        if let Some((_, clause)) = clauses.get(tuple.len()) {
            let items = clause.value(&inner, focus, steps)?;
            open.push(items.into_iter());
            continue;
        }
        charge(steps, 1)?;
        let Binder::Quantified(quantifier) = binder else {
            body.evaluate(&inner, focus, steps, result)?;
            continue;
        };
        // One tuple decides: a true one for `some`, a false one for `every`.
        let holds = effective_boolean_value(&body.value(&inner, focus, steps)?)?;
        if holds == (quantifier == Quantifier::Some) {
            result.push(Item::Atomic(Atomic::Boolean(holds)));
            return Ok(());
        }
    }
    if let Binder::Quantified(quantifier) = binder {
        let value = Atomic::Boolean(quantifier == Quantifier::Every);
        result.push(Item::Atomic(value));
    }
    Ok(())
}

/// `if`: only the chosen branch is evaluated.
fn conditional<'d>(
    parts: &[Op; 3],
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    let [condition, then, otherwise] = parts;
    let holds = effective_boolean_value(&condition.value(scope, focus, steps)?)?;
    let branch = if holds { then } else { otherwise };
    branch.evaluate(scope, focus, steps, result)
}

/// A function call: each argument converted to its parameter type, then the body.
fn call<'d>(
    function: &CallOp,
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    let mut values = Vec::with_capacity(function.args.len());
    for (arg, param) in function.args.iter().zip(&function.params) {
        let value = arg.value(scope, focus, steps)?;
        values.push(param.convert(value, steps)?);
    }
    let body = match &function.callee {
        Callee::Builtin(body) => *body,
        Callee::Host(body) => body.as_ref(),
    };
    let mut cx = CallContext::new(
        scope.context,
        focus,
        steps,
        function.folded.as_ref(),
        scope.programs,
    );
    let value = body.call(values, &mut cx)?;
    debug_assert!(
        function.result.matches(&value),
        "a function returned a value outside its result type"
    );
    hand_over(value, steps, result)
}

/// Appends what a call returned, taking the steps the text of its strings stands for. A function
/// of its own, to keep the frame of the recursive caller small.
fn hand_over<'d>(
    mut value: Sequence<'d>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    let built = value.iter().map(|item| match item {
        Item::Atomic(atomic) => atomic.text_len(),
        Item::Node(_) => 0,
    });
    charge(steps, built.sum::<usize>() / BYTES_PER_STEP)?;
    result.append(&mut value);
    Ok(())
}

fn sequence<'d>(
    operands: &[Op],
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    for operand in operands {
        operand.evaluate(scope, focus, steps, result)?;
    }
    Ok(())
}

fn filtered<'d>(
    primary: &Op,
    predicates: &[Op],
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    let items = primary.value(scope, focus, steps)?;
    result.append(&mut filter(items, predicates, scope, steps)?);
    Ok(())
}

/// The `items` the `predicates` keep, applied in turn: each selects by position where its value
/// is a number, else by the effective boolean value.
fn filter<'d>(
    mut items: Sequence<'d>,
    predicates: &[Op],
    scope: &Scope<'_, 'd>,
    steps: &mut u64,
) -> Result<Sequence<'d>, Error> {
    for predicate in predicates {
        let mut kept = Vec::new();
        let size = items.len();
        for (position, item) in (1_usize..).zip(items) {
            let focus = Focus {
                item: &item,
                position,
                size,
            };
            let value = predicate.value(scope, Some(&focus), steps)?;
            let keep = selects(&value, position)?;
            if keep {
                kept.push(item);
            }
        }
        items = kept;
    }
    Ok(items)
}

/// Whether a predicate with `value` keeps what is at `position`: a number selects by position,
/// any other value by its effective boolean value. A function of its own, to keep the frame of
/// the recursive caller small.
fn selects(value: &[Item], position: usize) -> Result<bool, Error> {
    Ok(match value {
        [Item::Atomic(Atomic::Integer(number) | Atomic::Decimal(number))] => {
            *number == Decimal::from(position as i64)
        }
        [Item::Atomic(Atomic::Double(number))] => *number == position as f64,
        _ => effective_boolean_value(value)?,
    })
}

/// An axis step: predicates count along the axis, the result is in document order.
fn step<'d>(
    axis: Axis,
    test: &Test,
    predicates: &[Op],
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    let found = select(axis, test, context_node(focus)?, steps)?;
    let found = found.into_iter().map(Item::Node).collect();
    let mut found = filter(found, predicates, scope, steps)?;
    if is_reverse(axis) {
        found.reverse();
    }
    result.append(&mut found);
    Ok(())
}

/// `E1/E2/…`: what is not a node cannot be stepped from, and the last step gives nodes in
/// document order or values in the order found.
fn walk_path<'d>(
    path: &[Op],
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    let (first, rest) = path.split_first().expect("a path has steps");
    let mut current = first.value(scope, focus, steps)?;
    for (index, step) in rest.iter().enumerate() {
        let mut next = Vec::new();
        for (position, item) in (1_usize..).zip(&current) {
            if !matches!(item, Item::Node(_)) {
                return Err(Error::StepNotNode);
            }
            let focus = Focus {
                item,
                position,
                size: current.len(),
            };
            step.evaluate(scope, Some(&focus), steps, &mut next)?;
        }
        current = match all_nodes(&next) {
            Some(nodes) => in_document_order(nodes).collect(),
            None if index + 1 < rest.len() => return Err(Error::StepNotNode),
            None if next.iter().any(|item| matches!(item, Item::Node(_))) => {
                return Err(Error::MixedPath);
            }
            None => next,
        };
    }
    result.append(&mut current);
    Ok(())
}

/// How much a run keeps of root paths already walked, in items, each value counting one more than
/// its length. A value that does not fit is walked again, which bounds the memory a rule set with
/// many paths over many trees can hold.
const KEPT_ITEMS: usize = 1 << 20;

/// A root path's steps and its value in one tree.
type Walked<'d> = (Arc<[Op]>, Sequence<'d>);

/// The values of root paths walked in a run, by path and tree.
#[derive(Default)]
pub(crate) struct RootPaths<'d> {
    /// Keyed by the addresses of the path's steps and of the document. Both outlive the entry:
    /// it holds the steps, and the document is borrowed for `'d`.
    values: HashMap<(usize, usize), Walked<'d>>,
    items: usize,
}

/// A path from the root: walked for the first context node of a tree, then copied, at a step per
/// item.
fn root_path<'d>(
    path: &Arc<[Op]>,
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    let tree = std::ptr::from_ref(context_node(focus)?.document()).addr();
    let key = (Arc::as_ptr(path).cast::<Op>().addr(), tree);
    if let Some((_, value)) = scope.context.root_paths.borrow().values.get(&key) {
        charge(steps, value.len())?;
        result.extend_from_slice(value);
        return Ok(());
    }
    // Not borrowed here: a predicate may hold a root path of its own.
    let mut value = Vec::new();
    walk_path(path, scope, focus, steps, &mut value)?;
    let mut kept = scope.context.root_paths.borrow_mut();
    if value.len() < KEPT_ITEMS - kept.items {
        kept.items += value.len() + 1;
        kept.values.insert(key, (Arc::clone(path), value.clone()));
    }
    result.append(&mut value);
    Ok(())
}

/// An operator whose operands are being evaluated.
struct Evaluating<'e, 'd> {
    operator: &'e Operator,
    operands: &'e [Op],
    values: Vec<Sequence<'d>>,
}

/// Evaluates an operator and those directly among its operands on a stack of their own, so they
/// take one frame however many of them nest.
fn operate<'d>(
    operator: &Operator,
    operands: &[Op],
    scope: &Scope<'_, 'd>,
    focus: Option<&Focus<'_, 'd>>,
    steps: &mut u64,
    result: &mut Sequence<'d>,
) -> Result<(), Error> {
    let mut open = vec![Evaluating {
        operator,
        operands,
        values: Vec::new(),
    }];
    while let Some(top) = open.last_mut() {
        let decided = match (top.operator, top.values.last()) {
            (Operator::And, Some(value)) => !effective_boolean_value(value)?,
            (Operator::Or, Some(value)) => effective_boolean_value(value)?,
            _ => false,
        };
        match top.operands.get(top.values.len()).filter(|_| !decided) {
            Some(Op::Operator { operator, operands }) => {
                charge(steps, 1)?;
                open.push(Evaluating {
                    operator,
                    operands,
                    values: Vec::new(),
                });
            }
            Some(operand) => top.values.push(operand.value(scope, focus, steps)?),
            None => {
                let value = apply(top.operator, &top.values, decided, scope.context, steps)?;
                open.pop();
                match open.last_mut() {
                    Some(outer) => outer.values.push(value),
                    None => result.extend(value),
                }
            }
        }
    }
    Ok(())
}

/// What `operator` gives for the `values` of its operands. `decided` says that the last value of
/// `and` or `or` settled it.
fn apply<'d>(
    operator: &Operator,
    values: &[Sequence<'d>],
    decided: bool,
    context: &DynamicContext<'d>,
    steps: &mut u64,
) -> Result<Sequence<'d>, Error> {
    let value = match operator {
        Operator::And => Some(Atomic::Boolean(!decided)),
        Operator::Or => Some(Atomic::Boolean(decided)),
        Operator::Compare(op) => {
            comparison(*op, &values[0], &values[1], context, steps)?.map(Atomic::Boolean)
        }
        Operator::Range => return range(&values[0], &values[1], steps),
        Operator::Arithmetic(ops) => calculate(ops, values, context)?,
        Operator::Union => {
            let mut nodes = Vec::new();
            for value in values {
                nodes.append(&mut set_operand(value)?);
            }
            return Ok(in_document_order(nodes).collect());
        }
        Operator::IntersectExcept(ops) => return intersect_except(ops, values),
        Operator::Signed { negative } => {
            let signed = if *negative { negate } else { number };
            atomized(&values[0])?.map(|v| signed(&v)).transpose()?
        }
        Operator::InstanceOf(matcher) => {
            Some(Atomic::Boolean(matcher.matches_within(&values[0], steps)?))
        }
        Operator::TreatAs(matcher) => {
            if !matcher.matches_within(&values[0], steps)? {
                return Err(Error::TreatMismatch);
            }
            return Ok(values[0].clone());
        }
        Operator::CastAs(to) => to.apply(&values[0])?,
        // The operand is evaluated by now: what fails here is the conversion.
        Operator::CastableAs(to) => Some(Atomic::Boolean(to.apply(&values[0]).is_ok())),
    };
    Ok(value.map(Item::Atomic).into_iter().collect())
}

impl Cast {
    /// `None` for an empty operand.
    fn apply(&self, items: &[Item]) -> Result<Option<Atomic>, Error> {
        let Some(value) = atomized(items)? else {
            return if self.optional {
                Ok(None)
            } else {
                Err(Error::OperandType)
            };
        };
        let target = match self.target {
            NamedType::Of(target) => target,
            NamedType::Error => return Err(Error::InvalidValue),
            // The union keeps a value of a member type and else takes the first, `xs:double`.
            numeric if numeric.holds(&value) => return Ok(Some(value)),
            _ => AtomicType::Double,
        };
        let namespaces = |prefix: &str| self.namespaces.get(prefix).cloned();
        value.cast(target, &namespaces).map(Some)
    }
}

fn set_operand<'d>(value: &[Item<'d>]) -> Result<Vec<Node<'d>>, Error> {
    all_nodes(value).ok_or(Error::OperandNotNode)
}

fn intersect_except<'d>(ops: &[SetOp], values: &[Sequence<'d>]) -> Result<Sequence<'d>, Error> {
    let mut nodes = set_operand(&values[0])?;
    for (op, value) in ops.iter().zip(&values[1..]) {
        let mut other = set_operand(value)?;
        other.sort_unstable();
        let keep = *op == SetOp::Intersect;
        nodes.retain(|node| other.binary_search(node).is_ok() == keep);
    }
    Ok(in_document_order(nodes).collect())
}

/// The atomized value of an operand of at most one item.
fn atomized(items: &[Item]) -> Result<Option<Atomic>, Error> {
    match items {
        [] => Ok(None),
        [item] => Ok(Some(item.atomize())),
        _ => Err(Error::OperandType),
    }
}

/// `None` where an operand is empty.
fn calculate(
    ops: &[ArithmeticOp],
    values: &[Sequence],
    context: &DynamicContext,
) -> Result<Option<Atomic>, Error> {
    // Read only where a timezoned value is subtracted from an untimezoned one, or the reverse.
    let timezone = context
        .implicit_timezone("-")
        .and_then(Duration::timezone_minutes);
    let mut result = atomized(&values[0])?;
    for (op, value) in ops.iter().zip(&values[1..]) {
        result = match (result, atomized(value)?) {
            (Some(left), Some(right)) => Some(arithmetic(*op, &left, &right, timezone)?),
            _ => None,
        };
    }
    Ok(result)
}

/// An operand of `to`: an integer, or an untyped value read as one.
fn bound(items: &[Item]) -> Result<Option<Decimal>, Error> {
    let value = match atomized(items)? {
        Some(value @ Atomic::UntypedAtomic(_)) => Some(value.cast(AtomicType::Integer, &|_| None)?),
        value => value,
    };
    match value {
        None => Ok(None),
        Some(Atomic::Integer(number)) => Ok(Some(number)),
        Some(_) => Err(Error::OperandType),
    }
}

/// The integers from `from` to `to`, charged as a whole before the first is made.
fn range<'d>(from: &[Item], to: &[Item], steps: &mut u64) -> Result<Sequence<'d>, Error> {
    let (low, high) = (bound(from)?, bound(to)?);
    let (Some(low), Some(high)) = (low, high) else {
        return Ok(Vec::new());
    };
    if low > high {
        return Ok(Vec::new());
    }
    // A count over `usize` or over the digit limit is over any budget.
    let count = high
        .checked_sub(&low)
        .and_then(|span| span.checked_add(&Decimal::from(1)))
        .ok()
        .and_then(|count| count.to_string().parse::<usize>().ok())
        .ok_or(Error::StepBudget)?;
    charge(steps, count)?;
    let mut result = Vec::new();
    result.try_reserve(count).map_err(|_| Error::StepBudget)?;
    for offset in (0_i64..).take(count) {
        let value = low.checked_add(&Decimal::from(offset))?;
        result.push(Item::Atomic(Atomic::Integer(value)));
    }
    Ok(result)
}

/// The answer of `op` over the values of its operands, `None` for the empty sequence.
fn comparison<'d>(
    op: ComparisonOp,
    left: &[Item<'d>],
    right: &[Item<'d>],
    context: &DynamicContext<'d>,
    steps: &mut u64,
) -> Result<Option<bool>, Error> {
    // Read only where a timezoned value meets an untimezoned one.
    let timezone = context
        .implicit_timezone(written(op))
        .and_then(Duration::timezone_minutes);
    let node = |items: &[Item<'d>]| match items {
        [] => Ok(None),
        [Item::Node(node)] => Ok(Some(*node)),
        _ => Err(Error::OperandType),
    };
    Ok(match op {
        ComparisonOp::General(relation) => {
            let right: Vec<Atomic> = right.iter().map(Item::atomize).collect();
            for left in left {
                let left = left.atomize();
                for right in &right {
                    charge(steps, 1)?;
                    if general_compare(relation, &left, right, timezone)? {
                        return Ok(Some(true));
                    }
                }
            }
            Some(false)
        }
        ComparisonOp::Value(relation) => match (atomized(left)?, atomized(right)?) {
            (Some(left), Some(right)) => Some(value_compare(relation, &left, &right, timezone)?),
            _ => None,
        },
        ComparisonOp::Is | ComparisonOp::Precedes | ComparisonOp::Follows => {
            // Both operands are checked, whether or not the other one is empty.
            let (left, right): (Option<Node>, Option<Node>) = (node(left)?, node(right)?);
            left.zip(right).map(|(left, right)| match op {
                ComparisonOp::Is => left == right,
                ComparisonOp::Precedes => left < right,
                _ => left > right,
            })
        }
    })
}

/// The comparison operator as an expression writes it.
fn written(op: ComparisonOp) -> &'static str {
    let (general, relation) = match op {
        ComparisonOp::General(relation) => (true, relation),
        ComparisonOp::Value(relation) => (false, relation),
        ComparisonOp::Is => return "is",
        ComparisonOp::Precedes => return "<<",
        ComparisonOp::Follows => return ">>",
    };
    let (symbol, word) = match relation {
        Relation::Eq => ("=", "eq"),
        Relation::Ne => ("!=", "ne"),
        Relation::Lt => ("<", "lt"),
        Relation::Le => ("<=", "le"),
        Relation::Gt => (">", "gt"),
        Relation::Ge => (">=", "ge"),
    };
    if general { symbol } else { word }
}

fn context_node<'d>(focus: Option<&Focus<'_, 'd>>) -> Result<Node<'d>, Error> {
    match focus.map(|focus| focus.item) {
        Some(Item::Node(node)) => Ok(*node),
        Some(Item::Atomic(_)) => Err(Error::ContextNotNode),
        None => Err(Error::NoContextItem),
    }
}

/// `None` unless every one of `items` is a node.
fn all_nodes<'d>(items: &[Item<'d>]) -> Option<Vec<Node<'d>>> {
    items
        .iter()
        .map(|item| match item {
            Item::Node(node) => Some(*node),
            Item::Atomic(_) => None,
        })
        .collect()
}

/// `nodes` in document order, each once.
fn in_document_order<'d>(mut nodes: Vec<Node<'d>>) -> impl Iterator<Item = Item<'d>> {
    nodes.sort_unstable();
    nodes.dedup();
    nodes.into_iter().map(Item::Node)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A larger `Op` or `StaticError` grows the frame of every lowering and parsing level, and
    /// the deepest permitted nesting overflows a 1 MiB stack in a debug build.
    #[test]
    fn syntax_tree_values_stay_small() {
        assert!(
            std::mem::size_of::<Op>() <= 64,
            "{}",
            std::mem::size_of::<Op>()
        );
        assert!(
            std::mem::size_of::<StaticError>() <= 48,
            "{}",
            std::mem::size_of::<StaticError>()
        );
    }

    /// The innermost call below any number of `let`, `for`, `some` and `every` bodies.
    fn innermost_call(mut op: &Op) -> &CallOp {
        loop {
            match op {
                Op::Bind { body, .. } => op = body,
                Op::Call(call) => return call,
                other => panic!("no call below the bindings: {other:?}"),
            }
        }
    }

    fn compiled(text: &str) -> Expression {
        StaticContext::default().compile(text).expect(text)
    }

    /// The entries of the pattern cache and the steps taken by one run of `text`.
    fn run_of(text: &str) -> (usize, u64) {
        let context = DynamicContext::default();
        let cache = ProgramCache::default();
        let mut steps = context.step_budget;
        compiled(text)
            .0
            .value(&Scope::new(&context, &cache), None, &mut steps)
            .expect(text);
        let entries = cache.borrow().len();
        (entries, context.step_budget - steps)
    }

    #[test]
    fn a_root_path_value_that_does_not_fit_is_not_kept() {
        let tree = notar_xml::parse(b"<r><a/><a/></r>", &notar_xml::Options::default())
            .expect("well-formed");
        for (taken, kept) in [(KEPT_ITEMS - 3, 1), (KEPT_ITEMS - 2, 0)] {
            let mut context = DynamicContext::default();
            context.context_item = Some(Item::Node(context.add_document(&tree)));
            context.root_paths.borrow_mut().items = taken;
            let value = compiled("/r/a").evaluate(&context).expect("nodes");
            assert_eq!(value.len(), 2);
            assert_eq!(context.root_paths.borrow().values.len(), kept);
        }
    }

    #[test]
    fn regex_calls_counts_the_calls_and_the_folded_ones() {
        let mut host = StaticContext::default();
        host.declare_literal(None, "p", "[0-9]+");
        let mut hidden = host.clone();
        hidden.declare_variable(None, "p");
        let plain = StaticContext::default();
        for (context, text, counted) in [
            (&plain, r#"matches("a", "a")"#, (1, 1)),
            (&plain, r#"let $p := "a" return tokenize(., $p)"#, (1, 1)),
            (&host, r#"replace(., $p, "x")"#, (1, 1)),
            (&host, "for $p in . return matches(., $p)", (1, 0)),
            (&hidden, "matches(., $p)", (1, 0)),
            (&plain, "matches(., string(.))", (1, 0)),
            (&plain, "contains(., 'a')", (0, 0)),
            (
                &host,
                "a/b[matches(., $p)]/(if (.) then -count(tokenize(., .)) else (1, replace(., 'a', 'b')))",
                (3, 2),
            ),
            (
                &host,
                "some $x in (.)[matches(., 'a')] satisfies matches($x, matches(., $p) cast as xs:string)",
                (3, 2),
            ),
        ] {
            let expression = context.compile(text).expect(text);
            assert_eq!(expression.regex_calls(), counted, "{text}");
        }
    }

    #[test]
    fn regex_compile_once_folds_literals_and_literal_variables() {
        for (text, folded) in [
            (r#"matches("a", "[0-9]+")"#, true),
            (r#"matches("a", "[0-9]+", "i")"#, true),
            (r#"replace("a", "[0-9]+", "x", "i")"#, true),
            (r#"tokenize("a", ",")"#, true),
            (r#"let $p := "[0-9]+" return matches("a", $p)"#, true),
            (
                r#"let $p := "[0-9]+", $f := "i" return matches("a", $p, $f)"#,
                true,
            ),
            (r#"for $p in "x" return matches("a", $p)"#, true),
            (r#"let $p := "(" return matches("a", $p)"#, true),
            (
                r#"let $p := "a" return let $p := "b" return matches("a", $p)"#,
                true,
            ),
            (
                r#"let $p := "a" return let $p := string(.) return matches("a", $p)"#,
                false,
            ),
            (
                r#"let $p := "a", $p := concat($p, "b") return matches("a", $p)"#,
                false,
            ),
            (
                r#"let $p := "a" return (let $q := "b" return matches("a", $p))"#,
                true,
            ),
            (r#"matches("a", concat("[0-9]", "+"))"#, false),
            (r#"matches("a", string(.))"#, false),
            (r#"matches("a", "a", string(.))"#, false),
            (
                r#"for $i in 1 to 3 return matches("a", concat("[0-9]", "+"))"#,
                false,
            ),
        ] {
            let expression = compiled(text);
            let call = innermost_call(&expression.0);
            assert_eq!(call.folded.is_some(), folded, "{text}");
        }
    }

    #[test]
    fn regex_compile_once_caches_run_time_patterns_per_run() {
        let one = r#"for $i in 1 to 50 return matches(string($i), concat("[0-9]", "+"))"#;
        let two = r#"for $i in 1 to 50 return (matches(string($i), concat("[0-9]", "+")),
            matches(string($i), concat("[a-z]", "+")))"#;
        let flags = r#"for $i in 1 to 5 return (matches("a", concat("a", ""), "i"),
            matches("a", concat("a", ""), "s"), matches("a", concat("a", ""), "i"))"#;
        let folded = r#"for $i in 1 to 50 return matches(string($i), "[0-9]+")"#;
        assert_eq!(run_of(one).0, 1);
        assert_eq!(run_of(two).0, 2);
        assert_eq!(run_of(flags).0, 2);
        assert_eq!(run_of(folded).0, 0);
        // the first item pays for the compile, each further item the same small amount
        let steps = |items: u32| run_of(&one.replace("50", &items.to_string())).1;
        let (first, second, third) = (steps(1), steps(2), steps(3));
        assert_eq!(third - second, second - first);
        assert!(first > second - first, "{first} {second}");
    }

    #[test]
    fn regex_compile_once_starts_each_run_with_an_empty_cache() {
        let text = r#"for $i in 1 to 5 return matches(string($i), concat("[0-9]", "+"))"#;
        let expression = compiled(text);
        let (_, needed) = run_of(text);
        for _ in 0..2 {
            let mut context = DynamicContext::default();
            context.step_budget = needed;
            assert!(expression.evaluate(&context).is_ok());
            context.step_budget = needed - 1;
            assert_eq!(expression.evaluate(&context), Err(Error::StepBudget));
        }
    }

    #[test]
    fn regex_compile_once_raises_a_folded_error_when_the_call_runs() {
        let context = DynamicContext::default();
        let value = |text: &str| compiled(text).evaluate(&context);
        let untaken = r#"if (false()) then matches("a", "(") else 1"#;
        assert_eq!(value(untaken).unwrap().len(), 1);
        assert_eq!(
            value(r#"if (true()) then matches("a", "(") else 1"#),
            Err(Error::InvalidRegex)
        );
        assert_eq!(
            value(r#"matches("a", "a", "z")"#),
            Err(Error::InvalidRegexFlags)
        );
        assert_eq!(
            value(r#"let $p := "(" return matches("a", $p)"#),
            Err(Error::InvalidRegex)
        );
    }
}
