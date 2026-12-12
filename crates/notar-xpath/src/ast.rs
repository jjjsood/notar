//! The syntax tree of an XPath 3.1 expression. Names are kept as written: no prefix is resolved.

/// Byte offsets `start..end` into the parsed text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

/// An expression and the text it was read from, parentheses included.
#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

/// What an [`Expr`] is.
///
/// A run of operators of one precedence level, of predicates, of path steps or of unary signs is
/// one node holding a list, so the height of the tree follows the nesting of the text only.
#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    /// Two or more expressions separated by commas.
    Sequence(Vec<Expr>),
    For {
        bindings: Vec<Binding>,
        body: Box<Expr>,
    },
    Let {
        bindings: Vec<Binding>,
        body: Box<Expr>,
    },
    Quantified {
        quantifier: Quantifier,
        bindings: Vec<Binding>,
        satisfies: Box<Expr>,
    },
    If {
        condition: Box<Expr>,
        then: Box<Expr>,
        otherwise: Box<Expr>,
    },
    Or(Vec<Expr>),
    And(Vec<Expr>),
    Comparison {
        op: ComparisonOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// `||`
    Concat(Vec<Expr>),
    /// `to`
    Range {
        from: Box<Expr>,
        to: Box<Expr>,
    },
    /// A left-associative run of additive or of multiplicative operators.
    Arithmetic {
        first: Box<Expr>,
        rest: Vec<(ArithmeticOp, Expr)>,
    },
    Union(Vec<Expr>),
    IntersectExcept {
        first: Box<Expr>,
        rest: Vec<(SetOp, Expr)>,
    },
    InstanceOf {
        operand: Box<Expr>,
        sequence_type: Box<SequenceType>,
    },
    TreatAs {
        operand: Box<Expr>,
        sequence_type: Box<SequenceType>,
    },
    CastableAs {
        operand: Box<Expr>,
        single_type: SingleType,
    },
    CastAs {
        operand: Box<Expr>,
        single_type: SingleType,
    },
    /// `=>`
    Arrow {
        operand: Box<Expr>,
        calls: Vec<ArrowCall>,
    },
    /// Signs in the order written.
    Unary {
        signs: Vec<Sign>,
        operand: Box<Expr>,
    },
    /// `!`
    SimpleMap(Vec<Expr>),
    /// Steps joined by `/`. A `//` is a step of its own, `descendant-or-self::node()`. A lone `/`
    /// has no steps.
    Path {
        from_root: bool,
        steps: Vec<Expr>,
    },
    /// A step along an axis; abbreviated forms are expanded.
    AxisStep {
        axis: Axis,
        test: Box<NodeTest>,
        predicates: Vec<Expr>,
    },
    /// A primary expression followed by predicates, argument lists or lookups.
    Postfix {
        primary: Box<Expr>,
        postfixes: Vec<Postfix>,
    },
    /// The digits as written.
    Integer(String),
    /// The literal as written.
    Decimal(String),
    /// The literal as written.
    Double(String),
    /// The value, quotes removed and doubled quotes undone.
    String(String),
    Variable(EQName),
    /// `()` holds nothing.
    Parenthesized(Option<Box<Expr>>),
    ContextItem,
    FunctionCall {
        name: EQName,
        arguments: Vec<Argument>,
    },
    NamedFunctionReference {
        name: EQName,
        arity: String,
    },
    InlineFunction {
        params: Vec<Param>,
        result: Option<Box<SequenceType>>,
        body: Option<Box<Expr>>,
    },
    /// Key and value pairs.
    MapConstructor(Vec<(Expr, Expr)>),
    /// `[a, b]`
    SquareArray(Vec<Expr>),
    /// `array { a }`
    CurlyArray(Option<Box<Expr>>),
    UnaryLookup(KeySpecifier),
}

/// `$name in value` or `$name := value`.
#[derive(Clone, Debug, PartialEq)]
pub struct Binding {
    pub name: EQName,
    pub value: Expr,
    pub span: Span,
}

/// `some` or `every`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quantifier {
    Some,
    Every,
}

/// A general, value or node comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComparisonOp {
    /// `=`, `!=`, `<`, `<=`, `>`, `>=`
    General(Relation),
    /// `eq`, `ne`, `lt`, `le`, `gt`, `ge`
    Value(Relation),
    /// `is`
    Is,
    /// `<<`
    Precedes,
    /// `>>`
    Follows,
}

/// The relation a general or value comparison tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

/// An additive or multiplicative operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArithmeticOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    IntegerDivide,
    Modulo,
}

/// `intersect` or `except`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOp {
    Intersect,
    Except,
}

/// A unary sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Plus,
    Minus,
}

/// The direction of a step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Child,
    Descendant,
    Attribute,
    SelfAxis,
    DescendantOrSelf,
    FollowingSibling,
    Following,
    Namespace,
    Parent,
    Ancestor,
    PrecedingSibling,
    Preceding,
    AncestorOrSelf,
}

/// Which nodes of an axis a step selects, and the text saying so.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeTest {
    pub kind: NodeTestKind,
    pub span: Span,
}

/// A test by name or by kind.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeTestKind {
    Name(NameTest),
    Kind(KindTest),
}

/// A name or wildcard a node's name has to match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameTest {
    Name(EQName),
    /// `*`
    Any,
    /// `prefix:*`
    AnyInPrefix(String),
    /// `Q{uri}*`
    AnyInUri(String),
    /// `*:local`
    AnyNamespace(String),
}

/// A kind test. A name or type of `None` accepts any.
#[derive(Clone, Debug, PartialEq)]
pub enum KindTest {
    AnyNode,
    Text,
    Comment,
    NamespaceNode,
    ProcessingInstruction(Option<String>),
    /// Holds an element or schema-element test.
    Document(Option<Box<KindTest>>),
    Element {
        name: Option<EQName>,
        type_name: Option<EQName>,
        nillable: bool,
    },
    Attribute {
        name: Option<EQName>,
        type_name: Option<EQName>,
    },
    SchemaElement(EQName),
    SchemaAttribute(EQName),
}

/// A name as written: `local`, `prefix:local` or `Q{uri}local`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EQName {
    QName {
        prefix: Option<String>,
        local: String,
    },
    /// The namespace name has its whitespace normalized.
    Uri { uri: String, local: String },
}

/// A predicate, argument list or lookup following a primary expression.
#[derive(Clone, Debug, PartialEq)]
pub struct Postfix {
    pub kind: PostfixKind,
    pub span: Span,
}

/// What a [`Postfix`] is.
#[derive(Clone, Debug, PartialEq)]
pub enum PostfixKind {
    Predicate(Expr),
    Arguments(Vec<Argument>),
    Lookup(KeySpecifier),
}

/// One argument of a call.
#[derive(Clone, Debug, PartialEq)]
pub enum Argument {
    Expr(Expr),
    /// `?`
    Placeholder(Span),
}

/// What follows the `?` of a lookup.
#[derive(Clone, Debug, PartialEq)]
pub enum KeySpecifier {
    Name(String),
    Integer(String),
    Parenthesized(Box<Expr>),
    Wildcard,
}

/// One `=> function(arguments)`.
#[derive(Clone, Debug, PartialEq)]
pub struct ArrowCall {
    pub function: ArrowFunction,
    pub arguments: Vec<Argument>,
    pub span: Span,
}

/// The function an arrow applies.
#[derive(Clone, Debug, PartialEq)]
pub enum ArrowFunction {
    Name(EQName),
    /// A variable or a parenthesized expression.
    Expr(Box<Expr>),
}

/// A parameter of an inline function.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: EQName,
    pub sequence_type: Option<SequenceType>,
    pub span: Span,
}

/// A sequence type: the type of its items and how many there may be.
#[derive(Clone, Debug, PartialEq)]
pub struct SequenceType {
    /// `None` for `empty-sequence()`.
    pub item: Option<Box<ItemType>>,
    pub occurrence: Occurrence,
    pub span: Span,
}

/// How many items a sequence type allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Occurrence {
    One,
    /// `?`
    Optional,
    /// `*`
    ZeroOrMore,
    /// `+`
    OneOrMore,
}

/// The type of one item.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemType {
    pub kind: ItemTypeKind,
    pub span: Span,
}

/// What an [`ItemType`] is.
#[derive(Clone, Debug, PartialEq)]
pub enum ItemTypeKind {
    Kind(KindTest),
    /// `item()`
    AnyItem,
    /// `function(*)`
    AnyFunction,
    Function {
        params: Vec<SequenceType>,
        result: Box<SequenceType>,
    },
    /// `map(*)`
    AnyMap,
    Map {
        key: EQName,
        value: Box<SequenceType>,
    },
    /// `array(*)`
    AnyArray,
    Array(Box<SequenceType>),
    AtomicOrUnion(EQName),
    Parenthesized(Box<ItemType>),
}

/// The target of `cast as` and `castable as`.
#[derive(Clone, Debug, PartialEq)]
pub struct SingleType {
    pub name: EQName,
    /// Written with `?`.
    pub optional: bool,
    pub span: Span,
}
