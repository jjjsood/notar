//! Running a compiled stylesheet.
//!
//! The instruction tree is walked recursively, so the call depth also bounds the native stack.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use notar_xml::{Document, NodeId, NodeKind, TreeBuilder, is_name_char, is_name_start};
use notar_xpath::{
    Atomic, BYTES_PER_STEP, CallContext, DEFAULT_STEP_BUDGET, DateTime, Duration, DynamicContext,
    Expression, Host, Item, Node, Sequence, SequenceMatcher, effective_boolean_value,
};

use crate::compile::XSL;
use crate::pattern::parent;
use crate::{
    Content, Function, Instruction, Level, LiteralElement, ModeRef, Name, Part, Pattern, Rule,
    Stylesheet, ValueTemplate, Variable,
};

/// The default of [`RunOptions::max_call_depth`]. At this depth, in a debug build, template
/// recursion takes 800 KiB of stack and a plain function recursion 940 KiB, which is under half of
/// the 2 MiB of a spawned thread.
const DEFAULT_MAX_CALL_DEPTH: u32 = 100;

/// The stack the active calls may fill per level of the call depth. A function call keeps the
/// nesting of its expression on the stack, about 2 KiB per level of nesting in a debug build, so
/// the depth alone does not bound the stack.
const STACK_PER_CALL: usize = 14 << 10;

/// The sequence constructors that may nest per level of the call depth, on average.
const CONSTRUCTORS_PER_CALL: u32 = 2;

/// The numbers a run serves the functions of the stylesheet language under; a declared function
/// has its index in [`Stylesheet::functions`].
pub(crate) const CURRENT: usize = usize::MAX;
pub(crate) const DOCUMENT: usize = usize::MAX - 1;
pub(crate) const SYSTEM_PROPERTY: usize = usize::MAX - 2;

/// A function of the stylesheet as the expressions know it: the run they are evaluated in
/// answers the call.
pub(crate) struct Forward(pub(crate) usize);

impl notar_xpath::Function for Forward {
    fn call<'d>(
        &self,
        args: Vec<Sequence<'d>>,
        cx: &mut CallContext<'_, 'd>,
    ) -> Result<Sequence<'d>, notar_xpath::Error> {
        match cx.context.host {
            Some(host) => host.call(self.0, args, cx),
            // An expression of the stylesheet evaluated outside a run.
            None => Err(notar_xpath::Error::Host(None)),
        }
    }
}

/// What `document()` takes its trees from: the tree for an href, given with
/// [`Stylesheet::base_uri`], or `None`. A run asks once per href.
pub type Resolver = Arc<dyn Fn(&str, Option<&str>) -> Option<Arc<Document>> + Send + Sync>;

/// What one run reads besides the stylesheet and its input.
#[non_exhaustive]
pub struct RunOptions {
    /// Values for global `xsl:param`s. A name the stylesheet does not declare is ignored.
    pub parameters: BTreeMap<Name, Vec<Atomic>>,
    pub current_date_time: Option<DateTime>,
    /// The timezone of values written without one, as an `xs:dayTimeDuration`.
    pub implicit_timezone: Option<Duration>,
    /// The steps the whole run may take: every instruction is one, as is every node copied or
    /// looked at by a pattern, and every step of an XPath evaluation. Default
    /// [`DEFAULT_STEP_BUDGET`].
    pub step_budget: u64,
    /// The template and function calls that may be active at once, built-in rules included. Sequence
    /// constructors nested more than twice as deep exceed it too, as do calls that fill more
    /// than 14 KiB of stack per level on average. Default 100, with room for 1.4 MiB of stack; a
    /// larger value needs a larger stack.
    pub max_call_depth: u32,
    /// Nodes of the result and of each temporary tree. Default 4,000,000.
    pub max_nodes: u32,
    /// Without one, every call of `document()` fails.
    pub resolver: Option<Resolver>,
}

impl fmt::Debug for RunOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunOptions")
            .field("parameters", &self.parameters)
            .field("current_date_time", &self.current_date_time)
            .field("implicit_timezone", &self.implicit_timezone)
            .field("step_budget", &self.step_budget)
            .field("max_call_depth", &self.max_call_depth)
            .field("max_nodes", &self.max_nodes)
            .finish_non_exhaustive()
    }
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            parameters: BTreeMap::new(),
            current_date_time: None,
            implicit_timezone: None,
            step_budget: DEFAULT_STEP_BUDGET,
            max_call_depth: DEFAULT_MAX_CALL_DEPTH,
            max_nodes: notar_xml::Options::default().max_nodes,
            resolver: None,
        }
    }
}

/// Why a run returned no result.
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub enum RunError {
    /// The run took more than [`RunOptions::step_budget`] steps.
    StepBudget { maximum: u64 },
    /// Calls nested beyond [`RunOptions::max_call_depth`], or filling the stack that depth allows.
    CallDepth { maximum: u32 },
    /// An expression raised a dynamic or type error.
    XPath(notar_xpath::Error),
    /// A tree exceeded a limit.
    Tree(notar_xml::Error),
    /// A dynamic or type error of XSLT.
    Dynamic { code: &'static str, message: String },
}

impl RunError {
    /// The XSLT or XPath error code, where there is one.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::XPath(error) => error.code(),
            Self::Dynamic { code, .. } => Some(code),
            Self::StepBudget { .. } | Self::CallDepth { .. } | Self::Tree(_) => None,
        }
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StepBudget { maximum } => {
                write!(f, "the run exceeds the step budget of {maximum}")
            }
            Self::CallDepth { maximum } => {
                write!(f, "calls nest beyond the call depth limit of {maximum}")
            }
            Self::XPath(error) => match error.code() {
                Some(code) => write!(f, "{code}: {error}"),
                None => error.fmt(f),
            },
            Self::Tree(error) => error.fmt(f),
            Self::Dynamic { code, message } => write!(f, "{code}: {message}"),
        }
    }
}

impl std::error::Error for RunError {}

impl From<notar_xml::Error> for RunError {
    fn from(error: notar_xml::Error) -> Self {
        Self::Tree(error)
    }
}

fn dynamic(code: &'static str, message: impl Into<String>) -> RunError {
    RunError::Dynamic {
        code,
        message: message.into(),
    }
}

/// The temporary and resolved trees of a run, a chain that only grows at its end, so that a tree
/// can be read while later ones are added.
#[derive(Default)]
struct Trees(OnceCell<Box<(Arc<Document>, Trees)>>);

/// Without recursion, however long the chain.
impl Drop for Trees {
    fn drop(&mut self) {
        let mut next = self.0.take();
        while let Some(mut link) = next {
            next = link.1.0.take();
        }
    }
}

/// Where a sequence constructor puts what it constructs.
enum Output<'d> {
    /// Into a tree, as the content of its open node.
    Tree {
        builder: Box<TreeBuilder>,
        /// The elements open.
        depth: usize,
        /// The last thing added was an atomic value.
        atomic: bool,
    },
    /// Into a sequence; a constructed node is a parentless tree of its own.
    Items(Sequence<'d>),
}

impl Output<'_> {
    fn tree(builder: TreeBuilder) -> Self {
        Self::Tree {
            builder: Box::new(builder),
            depth: 0,
            atomic: false,
        }
    }

    fn into_document(self) -> Document {
        match self {
            Self::Tree { builder, .. } => builder.finish(),
            Self::Items(_) => unreachable!("the output was made as a tree"),
        }
    }
}

type Params<'s, 'd> = [(&'s Name, Sequence<'d>)];

/// What a run and the function calls inside it share.
struct State<'s, 'd> {
    stylesheet: &'s Stylesheet,
    options: &'s RunOptions,
    /// The steps the run started with.
    budget: u64,
    /// Where the stack stood when the run started.
    stack: usize,
    /// The end of the trees.
    trees: Cell<&'d Trees>,
    calls: Cell<u32>,
    constructors: Cell<u32>,
    /// The global variables bound so far.
    globals: RefCell<Vec<(&'s Name, Sequence<'d>)>>,
    /// What `current()` returns.
    current: RefCell<Option<Item<'d>>>,
    /// The document node `document()` returned for each href.
    resolved: RefCell<BTreeMap<String, Node<'d>>>,
    /// The cause of the last [`notar_xpath::Error::Host`].
    error: RefCell<Option<RunError>>,
    /// The ties seen, `None` where they are not counted.
    ties: Option<Cell<u64>>,
}

/// The state of the run or of one function call in it.
struct Run<'s, 'd> {
    state: &'d State<'s, 'd>,
    /// The documents and the variable values.
    context: DynamicContext<'d>,
    steps: u64,
    /// The context item, its position and the size of the sequence it is in.
    focus: Option<(Item<'d>, usize, usize)>,
    mode: Option<&'s Name>,
    /// The current template rule.
    rule: Option<&'s Rule>,
    /// The local variables bound, each with the value its name had before.
    locals: Vec<(&'s Name, Option<Sequence<'d>>)>,
    /// How many of `locals` are hidden from the code running, being a caller's.
    hidden: usize,
}

impl Stylesheet {
    /// Applies the templates of the unnamed mode to the document node of `input`.
    ///
    /// # Errors
    ///
    /// [`RunError`] for a dynamic or type error and for a run past a limit of `options`.
    pub fn run(&self, input: &Document, options: &RunOptions) -> Result<Document, RunError> {
        let mut steps = options.step_budget;
        self.run_within(input, options, &mut steps)
    }

    /// [`run`](Self::run) on a budget of `steps` in place of [`RunOptions::step_budget`], leaving
    /// the unspent ones in `steps`, after a failed run too: several runs can share one budget.
    /// Fails as `run` does.
    pub fn run_within(
        &self,
        input: &Document,
        options: &RunOptions,
        steps: &mut u64,
    ) -> Result<Document, RunError> {
        self.execute(input, options, None, steps)
            .map(|(result, _)| result)
    }

    /// [`run`](Self::run), also counting the template rules chosen by declaration order: another
    /// template of the same priority matches the node too, and the later one is taken. Finding
    /// that out takes further steps of [`RunOptions::step_budget`]. Fails as `run` does.
    pub fn run_counting_ties(
        &self,
        input: &Document,
        options: &RunOptions,
    ) -> Result<(Document, u64), RunError> {
        let mut steps = options.step_budget;
        self.execute(input, options, Some(Cell::new(0)), &mut steps)
    }

    /// Runs `body` with a context that answers calls of this stylesheet's functions, the root
    /// node of `input` and `steps`, which the body and the calls spend.
    ///
    /// # Errors
    ///
    /// What `body` returns, as a [`RunError`].
    pub fn with_functions<T>(
        &self,
        input: &Document,
        options: &RunOptions,
        steps: &mut u64,
        body: impl for<'d> FnOnce(
            &mut DynamicContext<'d>,
            Node<'d>,
            &mut u64,
        ) -> Result<T, notar_xpath::Error>,
    ) -> Result<T, RunError> {
        let trees = Trees::default();
        let state = State::new(self, options, *steps, &trees, None);
        let mut context = state.context();
        let root = context.add_document(input);
        body(&mut context, root, steps).map_err(|error| state.lower(error))
    }

    fn execute(
        &self,
        input: &Document,
        options: &RunOptions,
        ties: Option<Cell<u64>>,
        steps: &mut u64,
    ) -> Result<(Document, u64), RunError> {
        let trees = Trees::default();
        let state = State::new(self, options, *steps, &trees, ties);
        let context = state.context();
        let root = context.add_document(input);
        let focus = Some((Item::Node(root), 1, 1));
        let mut run = Run::new(&state, context, *steps, focus);
        let mut result = Output::tree(TreeBuilder::new(options.max_nodes));
        let outcome = run
            .globals()
            .and_then(|()| run.apply(vec![Item::Node(root)], None, &[], &mut result));
        *steps = run.steps;
        outcome?;
        let ties = state.ties.as_ref().map_or(0, Cell::get);
        Ok((result.into_document(), ties))
    }
}

impl<'d> Host<'d> for State<'_, 'd> {
    fn call(
        &'d self,
        function: usize,
        args: Vec<Sequence<'d>>,
        cx: &mut CallContext<'_, 'd>,
    ) -> Result<Sequence<'d>, notar_xpath::Error> {
        let argument = || args.first().expect("the signature takes one argument");
        let result = match function {
            CURRENT => match self.current.borrow().clone() {
                Some(item) => Ok(vec![item]),
                None => Err(dynamic("XTDE1360", "there is no current item")),
            },
            DOCUMENT => self.document(argument(), cx),
            SYSTEM_PROPERTY => self.system_property(argument()),
            _ => self.function(function, args, cx),
        };
        result.map_err(|error| self.raise(error))
    }
}

impl<'s, 'd> State<'s, 'd> {
    fn new(
        stylesheet: &'s Stylesheet,
        options: &'s RunOptions,
        budget: u64,
        trees: &'d Trees,
        ties: Option<Cell<u64>>,
    ) -> Self {
        Self {
            stylesheet,
            options,
            budget,
            stack: stack_address(),
            trees: Cell::new(trees),
            calls: Cell::new(0),
            constructors: Cell::new(0),
            globals: RefCell::default(),
            current: RefCell::default(),
            resolved: RefCell::default(),
            error: RefCell::default(),
            ties,
        }
    }

    /// A context with the clock of the options, which this state answers calls for.
    fn context(&'d self) -> DynamicContext<'d> {
        let mut context = DynamicContext::default();
        context.current_date_time = self.options.current_date_time;
        context.implicit_timezone = self.options.implicit_timezone;
        context.host = Some(self);
        context
    }

    /// The run error an evaluation that ended in `error` stands for.
    fn lower(&self, error: notar_xpath::Error) -> RunError {
        match error {
            notar_xpath::Error::StepBudget => RunError::StepBudget {
                maximum: self.budget,
            },
            notar_xpath::Error::Host(_) => self.error.take().unwrap_or(RunError::XPath(error)),
            error => RunError::XPath(error),
        }
    }

    /// `error` as the evaluation that made the call gets it.
    fn raise(&self, error: RunError) -> notar_xpath::Error {
        match error {
            RunError::XPath(error) => error,
            RunError::StepBudget { .. } => notar_xpath::Error::StepBudget,
            error => {
                let code = error.code();
                self.error.replace(Some(error));
                notar_xpath::Error::Host(code)
            }
        }
    }

    /// Enters a tree in the run and returns its root node.
    fn keep(&self, context: &DynamicContext<'d>, document: Arc<Document>) -> Node<'d> {
        let link = self
            .trees
            .get()
            .0
            .get_or_init(|| Box::new((document, Trees::default())));
        self.trees.set(&link.1);
        context.add_document(&link.0)
    }

    /// Runs the declared function number `index`, with no context item and with the globals and
    /// its parameters as the only variables.
    fn function(
        &'d self,
        index: usize,
        args: Vec<Sequence<'d>>,
        cx: &mut CallContext<'_, 'd>,
    ) -> Result<Sequence<'d>, RunError> {
        let function = &self.stylesheet.functions[index];
        let current = self.current.take();
        let mut run = Run::new(self, cx.context.scoped(), *cx.steps(), None);
        // A scoped context has no variables, so each call binds every global again.
        for (name, value) in self.globals.borrow().iter() {
            run.swap(name, Some(value.clone()));
        }
        let result = run.call(function, args);
        *cx.steps() = run.steps;
        self.current.replace(current);
        result
    }

    /// The document nodes of the hrefs in `hrefs`, in document order.
    fn document(
        &self,
        hrefs: &Sequence<'d>,
        cx: &mut CallContext<'_, 'd>,
    ) -> Result<Sequence<'d>, RunError> {
        let mut nodes = Vec::with_capacity(hrefs.len());
        for item in hrefs {
            let href = item.atomize().to_string();
            let known = self.resolved.borrow().get(&href).copied();
            let node = match known {
                Some(node) => node,
                None => {
                    let base = self.stylesheet.base_uri.as_deref();
                    let resolver = self.options.resolver.as_ref();
                    let tree = resolver.and_then(|resolve| resolve(&href, base));
                    let tree = tree.ok_or_else(|| {
                        dynamic("FODC0002", format!("there is no document `{href}`"))
                    })?;
                    let node = self.keep(cx.context, tree);
                    self.resolved.borrow_mut().insert(href, node);
                    node
                }
            };
            nodes.push(node);
        }
        nodes.sort();
        nodes.dedup();
        Ok(nodes.into_iter().map(Item::Node).collect())
    }

    /// The system property `name` writes with a prefix of the stylesheet element.
    fn system_property(&self, name: &Sequence<'d>) -> Result<Sequence<'d>, RunError> {
        let name: Vec<String> = name.iter().map(|item| item.atomize().to_string()).collect();
        let name = name.concat();
        let name = name.trim_matches([' ', '\t', '\r', '\n']);
        let invalid = || {
            let message = format!("`{name}` is not a QName with a declared prefix");
            dynamic("XTDE1390", message)
        };
        let (prefix, local) = qname(name).ok_or_else(invalid)?;
        let namespace = match prefix {
            None => None,
            Some(prefix) => {
                let mut bound = self.stylesheet.namespaces.iter();
                let found = bound.find(|(known, _)| known == prefix);
                Some(found.ok_or_else(invalid)?.1.as_str())
            }
        };
        let value = match (namespace, local) {
            (Some(XSL), "version") => "2.0",
            (Some(XSL), "vendor" | "product-name") => "Notar",
            (Some(XSL), "product-version") => env!("CARGO_PKG_VERSION"),
            // `xsl:vendor-url` among them.
            _ => "",
        };
        Ok(vec![Item::Atomic(Atomic::String(value.into()))])
    }
}

impl<'s, 'd> Run<'s, 'd> {
    fn new(
        state: &'d State<'s, 'd>,
        context: DynamicContext<'d>,
        steps: u64,
        focus: Option<(Item<'d>, usize, usize)>,
    ) -> Self {
        Self {
            state,
            context,
            steps,
            focus,
            mode: None,
            rule: None,
            locals: Vec::new(),
            hidden: 0,
        }
    }

    /// The value of a call of `function` with `args`, converted to its declared types.
    fn call(
        &mut self,
        function: &'s Function,
        args: Vec<Sequence<'d>>,
    ) -> Result<Sequence<'d>, RunError> {
        for (param, value) in function.params.iter().zip(args) {
            let what = &param.name.local;
            let value = self.convert(value, param.as_type.as_ref(), what, "XPTY0004")?;
            self.bind_local(&param.name, value);
        }
        let value = self.deeper(|run| run.items(&function.body))?;
        let what = &function.name.local;
        self.convert(value, function.as_type.as_ref(), what, "XTTE0780")
    }

    fn error(&self, error: notar_xpath::Error) -> RunError {
        self.state.lower(error)
    }

    fn charge(&mut self) -> Result<(), RunError> {
        self.charge_steps(1)
    }

    /// Takes the steps `bytes` of built text stand for.
    fn charge_bytes(&mut self, bytes: usize) -> Result<(), RunError> {
        self.charge_steps((bytes / BYTES_PER_STEP) as u64)
    }

    fn charge_steps(&mut self, count: u64) -> Result<(), RunError> {
        let left = self.steps.checked_sub(count);
        self.steps = left.ok_or(RunError::StepBudget {
            maximum: self.state.budget,
        })?;
        Ok(())
    }

    fn eval(&mut self, expression: &Expression) -> Result<Sequence<'d>, RunError> {
        let focus = self.focus.as_ref();
        let current = focus.map(|(item, ..)| item.clone());
        self.state.current.replace(current);
        let focus = focus.map(|(item, position, size)| (item, *position, *size));
        expression
            .evaluate_with(&self.context, focus, &mut self.steps)
            .map_err(|error| self.error(error))
    }

    fn test(&mut self, expression: &Expression) -> Result<bool, RunError> {
        let value = self.eval(expression)?;
        effective_boolean_value(&value).map_err(|error| self.error(error))
    }

    fn matches(&mut self, pattern: &Pattern, node: Node<'d>) -> Result<bool, RunError> {
        self.state.current.replace(Some(Item::Node(node)));
        pattern
            .matches(node, &self.context, &mut self.steps)
            .map_err(|error| self.error(error))
    }

    /// `value` under the declared type, `code` being the error of a value that does not convert.
    fn convert(
        &mut self,
        value: Sequence<'d>,
        as_type: Option<&SequenceMatcher>,
        name: &str,
        code: &'static str,
    ) -> Result<Sequence<'d>, RunError> {
        let Some(as_type) = as_type else {
            return Ok(value);
        };
        as_type
            .convert(value, &mut self.steps)
            .map_err(|error| match error {
                notar_xpath::Error::StepBudget => self.error(error),
                error => dynamic(code, format!("the value of {name}: {error}")),
            })
    }

    /// Evaluates the global parameters and then the variables. One that reads a global without
    /// a value yet is tried again after the others.
    fn globals(&mut self) -> Result<(), RunError> {
        let stylesheet = self.state.stylesheet;
        let options = self.state.options;
        let mut pending = Vec::new();
        for parameter in &stylesheet.parameters {
            let Some(supplied) = options.parameters.get(&parameter.name) else {
                pending.push(parameter);
                continue;
            };
            let value = supplied.iter().cloned().map(Item::Atomic).collect();
            let as_type = parameter.as_type.as_ref();
            let value = self.convert(value, as_type, &parameter.name.local, "XTTE0590")?;
            self.bind_global(&parameter.name, value);
        }
        pending.extend(&stylesheet.variables);
        while !pending.is_empty() {
            let mut waiting = Vec::new();
            for &global in &pending {
                match self.value(global, "XTTE0570") {
                    Ok(value) => self.bind_global(&global.name, value),
                    Err(RunError::XPath(notar_xpath::Error::NoContextItem)) => waiting.push(global),
                    Err(error) => return Err(error),
                }
            }
            if waiting.len() == pending.len() {
                let name = &waiting[0].name.local;
                return Err(dynamic(
                    "XTDE0640",
                    format!("the value of ${name} depends on itself"),
                ));
            }
            pending = waiting;
        }
        Ok(())
    }

    fn bind_global(&mut self, name: &'s Name, value: Sequence<'d>) {
        self.state.globals.borrow_mut().push((name, value.clone()));
        self.swap(name, Some(value));
    }

    fn bind_local(&mut self, name: &'s Name, value: Sequence<'d>) {
        let namespace = name.namespace.as_deref();
        let previous = self.context.bind(namespace, &name.local, value);
        self.locals.push((name, previous));
    }

    /// Gives `name` the value `value`, or none, and returns the one it had.
    fn swap(&mut self, name: &Name, value: Option<Sequence<'d>>) -> Option<Sequence<'d>> {
        let namespace = name.namespace.as_deref();
        match value {
            Some(value) => self.context.bind(namespace, &name.local, value),
            None => self.context.unbind(namespace, &name.local),
        }
    }

    /// Takes the local variables bound after the first `mark` out of scope.
    fn unwind(&mut self, mark: usize) {
        while self.locals.len() > mark {
            if let Some((name, previous)) = self.locals.pop() {
                self.swap(name, previous);
            }
        }
    }

    /// Runs `call` with the caller's local variables out of sight, so that a global one of them
    /// shadows is what the called code reads.
    fn hiding(
        &mut self,
        call: impl FnOnce(&mut Self) -> Result<(), RunError>,
    ) -> Result<(), RunError> {
        let (from, to) = (self.hidden, self.locals.len());
        let mut values = Vec::with_capacity(to - from);
        for at in (from..to).rev() {
            let (name, previous) = (self.locals[at].0, self.locals[at].1.take());
            values.push(self.swap(name, previous));
        }
        self.hidden = to;
        let result = call(self);
        self.hidden = from;
        for (at, value) in (from..to).zip(values.into_iter().rev()) {
            let name = self.locals[at].0;
            self.locals[at].1 = self.swap(name, value);
        }
        result
    }

    /// The value of a variable, parameter or argument.
    fn value(
        &mut self,
        variable: &'s Variable,
        code: &'static str,
    ) -> Result<Sequence<'d>, RunError> {
        let value = match &variable.content {
            Content::Select(select) => self.eval(select)?,
            Content::Body(body) if variable.as_type.is_some() => self.items(body)?,
            Content::Body(body) if body.is_empty() => {
                vec![Item::Atomic(Atomic::String("".into()))]
            }
            Content::Body(body) => {
                let mut output = Output::tree(TreeBuilder::new(self.state.options.max_nodes));
                self.sequence(body, &mut output)?;
                vec![self.keep(output.into_document())]
            }
        };
        let what = &variable.name.local;
        self.convert(value, variable.as_type.as_ref(), what, code)
    }

    /// Enters a temporary tree in the run and returns its root node.
    fn keep(&mut self, document: Document) -> Item<'d> {
        Item::Node(self.state.keep(&self.context, Arc::new(document)))
    }

    /// The sequence `body` constructs.
    fn items(&mut self, body: &'s [Instruction]) -> Result<Sequence<'d>, RunError> {
        let mut output = Output::Items(Vec::new());
        self.sequence(body, &mut output)?;
        match output {
            Output::Items(items) => Ok(items),
            Output::Tree { .. } => unreachable!("the output was made as a list"),
        }
    }

    /// Runs a sequence constructor. The variables it declares end with it.
    fn sequence(
        &mut self,
        body: &'s [Instruction],
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let maximum = self.state.options.max_call_depth;
        let constructors = &self.state.constructors;
        if constructors.get() >= maximum.saturating_mul(CONSTRUCTORS_PER_CALL) {
            return Err(RunError::CallDepth { maximum });
        }
        constructors.set(constructors.get() + 1);
        let mark = self.locals.len();
        let mut result = Ok(());
        for instruction in body {
            result = self.instruction(instruction, output);
            if result.is_err() {
                break;
            }
        }
        self.unwind(mark);
        constructors.set(constructors.get() - 1);
        result
    }

    // Each arm with locals of its own is a function: a debug build gives one frame the room of
    // all arms.
    fn instruction(
        &mut self,
        instruction: &'s Instruction,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        self.charge()?;
        match instruction {
            Instruction::Literal(element) => self.literal(element, output),
            Instruction::Text(text) => self.text(text, output),
            Instruction::ValueOf { content, separator } => {
                self.value_of(content, separator.as_ref(), output)
            }
            Instruction::Attribute {
                name,
                namespaces,
                content,
            } => self.attribute(name, namespaces, content, output),
            Instruction::Comment(body) => self.comment(body, output),
            Instruction::Sequence(content) => self.copied(content, output),
            Instruction::Number { count, level } => self.number(count.as_ref(), *level, output),
            Instruction::If { test, body } => {
                if self.test(test)? {
                    self.sequence(body, output)
                } else {
                    Ok(())
                }
            }
            Instruction::Choose {
                branches,
                otherwise,
            } => self.choose(branches, otherwise, output),
            Instruction::ForEach { select, body } => self.for_each(select, body, output),
            Instruction::ApplyTemplates {
                select,
                mode,
                params,
            } => self.apply_templates(select.as_deref(), mode, params, output),
            Instruction::CallTemplate { template, params } => {
                self.call_template(*template, params, output)
            }
            Instruction::NextMatch { params } => self.next_match(params, output),
            Instruction::Variable(variable) => self.declare(variable),
        }
    }

    fn declare(&mut self, variable: &'s Variable) -> Result<(), RunError> {
        let value = self.value(variable, "XTTE0570")?;
        self.bind_local(&variable.name, value);
        Ok(())
    }

    fn choose(
        &mut self,
        branches: &'s [(std::sync::Arc<Expression>, Vec<Instruction>)],
        otherwise: &'s [Instruction],
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        for (test, body) in branches {
            if self.test(test)? {
                return self.sequence(body, output);
            }
        }
        self.sequence(otherwise, output)
    }

    fn for_each(
        &mut self,
        select: &Expression,
        body: &'s [Instruction],
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let items = self.eval(select)?;
        let size = items.len();
        let focus = self.focus.take();
        let rule = self.rule.take();
        let mut result = Ok(());
        for (at, item) in items.into_iter().enumerate() {
            self.focus = Some((item, at + 1, size));
            result = self.sequence(body, output);
            if result.is_err() {
                break;
            }
        }
        self.focus = focus;
        self.rule = rule;
        result
    }

    fn arguments(
        &mut self,
        params: &'s [Variable],
    ) -> Result<Vec<(&'s Name, Sequence<'d>)>, RunError> {
        params
            .iter()
            .map(|param| Ok((&param.name, self.value(param, "XTTE0590")?)))
            .collect()
    }

    fn context_node(&self, code: &'static str) -> Result<Node<'d>, RunError> {
        match &self.focus {
            Some((Item::Node(node), ..)) => Ok(*node),
            _ => Err(dynamic(code, "the context item is not a node")),
        }
    }

    fn apply_templates(
        &mut self,
        select: Option<&Expression>,
        mode: &'s ModeRef,
        params: &'s [Variable],
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let nodes = match select {
            Some(select) => self.eval(select)?,
            None => children(self.context_node("XTTE0510")?),
        };
        let mode = match mode {
            ModeRef::Current => self.mode,
            ModeRef::Named(name) => name.as_ref(),
        };
        let params = self.arguments(params)?;
        self.hiding(|run| run.apply(nodes, mode, &params, output))
    }

    fn apply(
        &mut self,
        nodes: Sequence<'d>,
        mode: Option<&'s Name>,
        params: &Params<'s, 'd>,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let size = nodes.len();
        let focus = self.focus.take();
        let (outer_mode, rule) = (self.mode, self.rule);
        self.mode = mode;
        let mut result = Ok(());
        for (at, item) in nodes.into_iter().enumerate() {
            result = match item {
                Item::Node(node) => {
                    self.focus = Some((item, at + 1, size));
                    self.dispatch(node, None, params, output)
                }
                Item::Atomic(_) => Err(dynamic("XTTE0520", "templates apply to nodes only")),
            };
            if result.is_err() {
                break;
            }
        }
        self.focus = focus;
        (self.mode, self.rule) = (outer_mode, rule);
        result
    }

    /// The rule of the current mode for `node`: the first that matches, or the first that matches
    /// among those tried after the rule `after`.
    fn find(&mut self, node: Node<'d>, after: Option<&Rule>) -> Result<Option<&'s Rule>, RunError> {
        let stylesheet = self.state.stylesheet;
        let Some(mode) = stylesheet.modes.get(&self.mode.cloned()) else {
            return Ok(None);
        };
        let (document, id) = (node.document(), node.id());
        let name = document.local_name(id).map(|local| Name {
            namespace: document.namespace_uri(id).map(str::to_owned),
            local: local.to_owned(),
        });
        let mut passed = after.is_none();
        let mut candidates = mode.candidates(document.kind(id), name.as_ref());
        while let Some(rule) = candidates.next() {
            if !passed {
                passed = after.is_some_and(|after| std::ptr::eq(after, rule));
                continue;
            }
            // A union with a priority of its own is one rule.
            if after.is_some_and(|a| a.template == rule.template && a.priority == rule.priority) {
                continue;
            }
            if self.rule_matches(rule, node)? {
                if let Some(ties) = &self.state.ties {
                    // Equal priorities are tried one after the other.
                    for other in candidates.take_while(|other| other.priority == rule.priority) {
                        if other.template != rule.template && self.rule_matches(other, node)? {
                            ties.set(ties.get() + 1);
                            break;
                        }
                    }
                }
                return Ok(Some(rule));
            }
        }
        Ok(None)
    }

    /// Whether the pattern of `rule` matches `node`, which is then the current item.
    fn rule_matches(&mut self, rule: &Rule, node: Node<'d>) -> Result<bool, RunError> {
        self.state.current.replace(Some(Item::Node(node)));
        let matched = rule.pattern.matches(node, &self.context, &mut self.steps);
        matched.map_err(|error| self.error(error))
    }

    /// Takes one level of the call depth for `call`.
    fn deeper<T>(
        &mut self,
        call: impl FnOnce(&mut Self) -> Result<T, RunError>,
    ) -> Result<T, RunError> {
        let maximum = self.state.options.max_call_depth;
        let calls = &self.state.calls;
        let levels = maximum.max(DEFAULT_MAX_CALL_DEPTH) as usize;
        let filled = self.state.stack.abs_diff(stack_address());
        if calls.get() >= maximum || filled > levels.saturating_mul(STACK_PER_CALL) {
            return Err(RunError::CallDepth { maximum });
        }
        calls.set(calls.get() + 1);
        let result = call(self);
        calls.set(calls.get() - 1);
        result
    }

    /// Runs the rule [`find`](Self::find) gives for the context node, else the built-in rule.
    fn dispatch(
        &mut self,
        node: Node<'d>,
        after: Option<&Rule>,
        params: &Params<'s, 'd>,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let rule = self.find(node, after)?;
        self.rule = rule;
        self.deeper(|run| match rule {
            Some(rule) => run.invoke(rule.template, params, output),
            None => run.built_in(node, params, output),
        })
    }

    fn built_in(
        &mut self,
        node: Node<'d>,
        params: &Params<'s, 'd>,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        self.charge()?;
        let (document, id) = (node.document(), node.id());
        match document.kind(id) {
            NodeKind::Document | NodeKind::Element => {
                self.apply(children(node), self.mode, params, output)
            }
            NodeKind::Text | NodeKind::Attribute => {
                self.text(document.value(id).unwrap_or_default(), output)
            }
            _ => Ok(()),
        }
    }

    fn invoke(
        &mut self,
        template: usize,
        params: &Params<'s, 'd>,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let template = &self.state.stylesheet.templates[template];
        let mark = self.locals.len();
        let result = template
            .params
            .iter()
            .try_for_each(|param| self.parameter(param, params))
            .and_then(|()| self.sequence(&template.body, output));
        self.unwind(mark);
        result
    }

    /// Binds a template parameter to the argument of its name, else to its default.
    fn parameter(
        &mut self,
        param: &'s Variable,
        arguments: &Params<'s, 'd>,
    ) -> Result<(), RunError> {
        let argument = arguments.iter().find(|(name, _)| **name == param.name);
        let value = match argument {
            Some((_, value)) => {
                let as_type = param.as_type.as_ref();
                self.convert(value.clone(), as_type, &param.name.local, "XTTE0590")?
            }
            None => self.value(param, "XTTE0570")?,
        };
        self.bind_local(&param.name, value);
        Ok(())
    }

    fn call_template(
        &mut self,
        template: usize,
        params: &'s [Variable],
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let params = self.arguments(params)?;
        self.hiding(|run| run.deeper(|run| run.invoke(template, &params, output)))
    }

    fn next_match(
        &mut self,
        params: &'s [Variable],
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let Some(rule) = self.rule else {
            return Err(dynamic("XTDE0560", "there is no current template rule"));
        };
        let node = self.context_node("XTDE0560")?;
        let params = self.arguments(params)?;
        let result = self.hiding(|run| run.dispatch(node, Some(rule), &params, output));
        self.rule = Some(rule);
        result
    }

    /// Adds a text node.
    fn text(&mut self, text: &str, output: &mut Output<'d>) -> Result<(), RunError> {
        self.charge_bytes(text.len())?;
        match output {
            Output::Tree {
                builder, atomic, ..
            } => {
                *atomic = false;
                builder.text(text)?;
            }
            Output::Items(items) => {
                let mut tree = TreeBuilder::parentless(self.state.options.max_nodes);
                tree.text(text)?;
                items.push(self.keep(tree.finish()));
            }
        }
        Ok(())
    }

    fn literal(
        &mut self,
        element: &'s LiteralElement,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        if let Output::Items(items) = output {
            let mut tree = Output::tree(TreeBuilder::parentless(self.state.options.max_nodes));
            self.element(element, &mut tree)?;
            items.push(self.keep(tree.into_document()));
            return Ok(());
        }
        self.element(element, output)
    }

    /// Writes a literal result element into a tree.
    fn element(
        &mut self,
        element: &'s LiteralElement,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        self.start_tag(element, output)?;
        self.sequence(&element.body, output)?;
        if let Output::Tree {
            builder,
            depth,
            atomic,
        } = output
        {
            builder.end_element();
            *depth -= 1;
            *atomic = false;
        }
        Ok(())
    }

    fn start_tag(
        &mut self,
        element: &'s LiteralElement,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let Output::Tree {
            builder,
            depth,
            atomic,
        } = output
        else {
            unreachable!("an element is written into a tree");
        };
        let declarations: Vec<(&str, &str)> = element
            .namespaces
            .iter()
            .map(|(prefix, namespace)| (&**prefix, &**namespace))
            .collect();
        builder.start_element(
            &written(element.prefix.as_deref(), &element.name.local),
            element.name.namespace.as_deref(),
            &declarations,
        )?;
        for attribute in &element.attributes {
            let value = self.template_value(&attribute.value)?;
            builder.attribute(
                &written(attribute.prefix.as_deref(), &attribute.name.local),
                attribute.name.namespace.as_deref(),
                &value,
            )?;
        }
        *depth += 1;
        *atomic = false;
        Ok(())
    }

    /// The value of an attribute value template.
    fn template_value(&mut self, template: &ValueTemplate) -> Result<String, RunError> {
        let mut value = String::new();
        for part in &template.0 {
            match part {
                Part::Text(text) => value.push_str(text),
                Part::Expression(expression) => {
                    let items = self.eval(expression)?;
                    value.push_str(&self.joined(items, " ")?);
                }
            }
        }
        Ok(value)
    }

    /// The string `content` constructs for a text, attribute or comment node. Without
    /// `separator`, a `select` is joined by spaces and content by nothing.
    fn string(
        &mut self,
        content: &'s Content,
        separator: Option<&str>,
    ) -> Result<String, RunError> {
        let (items, default) = match content {
            Content::Select(select) => (self.eval(select)?, " "),
            Content::Body(body) => (self.items(body)?, ""),
        };
        self.joined(items, separator.unwrap_or(default))
    }

    /// `items` as one string: zero-length text nodes dropped, adjacent text nodes merged, the rest
    /// atomized and joined by `separator`.
    fn joined(&mut self, items: Sequence, separator: &str) -> Result<String, RunError> {
        let mut result = String::new();
        let mut first = true;
        let mut after_text = false;
        for item in items {
            let text = matches!(
                item,
                Item::Node(node) if node.document().kind(node.id()) == NodeKind::Text
            );
            let value = item.atomize().to_string();
            if text && value.is_empty() {
                continue;
            }
            if !(first || text && after_text) {
                self.charge_bytes(separator.len())?;
                result.push_str(separator);
            }
            self.charge_bytes(value.len())?;
            result.push_str(&value);
            first = false;
            after_text = text;
        }
        Ok(result)
    }

    fn value_of(
        &mut self,
        content: &'s Content,
        separator: Option<&ValueTemplate>,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let separator = separator.map(|s| self.template_value(s)).transpose()?;
        let value = self.string(content, separator.as_deref())?;
        self.text(&value, output)
    }

    fn comment(
        &mut self,
        body: &'s [Instruction],
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let items = self.items(body)?;
        let mut data = self.joined(items, "")?;
        // A space keeps `--` and a final `-` out of the comment.
        while data.contains("--") {
            data = data.replace("--", "- -");
        }
        if data.ends_with('-') {
            data.push(' ');
        }
        match output {
            Output::Tree {
                builder, atomic, ..
            } => {
                *atomic = false;
                builder.comment(&data)?;
            }
            Output::Items(items) => {
                let mut tree = TreeBuilder::parentless(self.state.options.max_nodes);
                tree.comment(&data)?;
                items.push(self.keep(tree.finish()));
            }
        }
        Ok(())
    }

    fn attribute(
        &mut self,
        name: &ValueTemplate,
        namespaces: &[(String, String)],
        content: &'s Content,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let (name, namespace) = self.attribute_name(name, namespaces)?;
        let value = self.string(content, None)?;
        match output {
            Output::Tree {
                builder,
                depth,
                atomic,
            } => {
                *atomic = false;
                add_attribute(builder, *depth, &name, namespace, &value)
            }
            Output::Items(items) => {
                let mut tree = TreeBuilder::parentless(self.state.options.max_nodes);
                tree.attribute(&name, namespace, &value)?;
                items.push(self.keep(tree.finish()));
                Ok(())
            }
        }
    }

    /// The name an `xsl:attribute` gives its attribute, and its namespace.
    fn attribute_name<'n>(
        &mut self,
        name: &ValueTemplate,
        namespaces: &'n [(String, String)],
    ) -> Result<(String, Option<&'n str>), RunError> {
        let name = self.template_value(name)?;
        let name = name.trim_matches([' ', '\t', '\r', '\n']);
        let (prefix, _) =
            qname(name).ok_or_else(|| dynamic("XTDE0850", format!("`{name}` is not a QName")))?;
        if name == "xmlns" {
            return Err(dynamic("XTDE0855", "an attribute cannot be named `xmlns`"));
        }
        let namespace = match prefix {
            None => None,
            Some(prefix) => {
                let bound = namespaces.iter().find(|(known, _)| known == prefix);
                let undeclared = || format!("the prefix of `{name}` is not declared");
                Some(&*bound.ok_or_else(|| dynamic("XTDE0860", undeclared()))?.1)
            }
        };
        Ok((name.to_owned(), namespace))
    }

    /// `xsl:sequence`: references into a sequence, copies into a tree.
    fn copied(&mut self, content: &'s Content, output: &mut Output<'d>) -> Result<(), RunError> {
        let items = match content {
            Content::Select(select) => self.eval(select)?,
            Content::Body(body) => return self.sequence(body, output),
        };
        match output {
            Output::Items(list) => list.extend(items),
            Output::Tree {
                builder,
                depth,
                atomic,
            } => {
                for item in items {
                    match item {
                        Item::Atomic(value) => {
                            if *atomic {
                                builder.text(" ")?;
                            }
                            let value = value.to_string();
                            self.charge_bytes(value.len())?;
                            builder.text(&value)?;
                            *atomic = true;
                        }
                        Item::Node(node) => {
                            self.copy(node, builder, *depth)?;
                            *atomic = false;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Writes a deep copy of `node` into `builder`, which has `depth` elements open. The walk
    /// does not recurse: a tree may be nested to any depth.
    fn copy(
        &mut self,
        node: Node<'d>,
        builder: &mut TreeBuilder,
        depth: usize,
    ) -> Result<(), RunError> {
        let (document, top) = (node.document(), node.id());
        // The elements of the source that are open in the copy.
        let mut open: Vec<NodeId> = Vec::new();
        let mut next = match document.kind(top) {
            NodeKind::Document => document.children(top).next(),
            _ => Some(top),
        };
        loop {
            let Some(at) = next else {
                let Some(element) = open.pop() else {
                    return Ok(());
                };
                builder.end_element();
                next = document.next_sibling(element).filter(|_| element != top);
                continue;
            };
            self.charge()?;
            let name = || document.name(at).unwrap_or_default();
            let value = || document.value(at).unwrap_or_default();
            self.charge_bytes(value().len())?;
            match document.kind(at) {
                NodeKind::Element => {
                    // The namespaces in scope at the top; below it, what each element declares.
                    let declarations: Vec<(&str, &str)> = if at == top {
                        document.in_scope_namespaces(at).collect()
                    } else {
                        document
                            .namespace_declarations(at)
                            .filter_map(|d| document.name(d).zip(document.value(d)))
                            .collect()
                    };
                    builder.start_element(name(), document.namespace_uri(at), &declarations)?;
                    for attribute in document.attributes(at) {
                        self.charge()?;
                        self.charge_bytes(document.value(attribute).map_or(0, str::len))?;
                        builder.attribute(
                            document.name(attribute).unwrap_or_default(),
                            document.namespace_uri(attribute),
                            document.value(attribute).unwrap_or_default(),
                        )?;
                    }
                    open.push(at);
                    next = document.children(at).next();
                    continue;
                }
                NodeKind::Text => builder.text(value())?,
                NodeKind::Comment => builder.comment(value())?,
                NodeKind::ProcessingInstruction => {
                    builder.processing_instruction(name(), value())?;
                }
                NodeKind::Attribute => {
                    add_attribute(builder, depth, name(), document.namespace_uri(at), value())?
                }
                NodeKind::Document | NodeKind::NamespaceDeclaration => {
                    unreachable!("neither is a child nor a node of a sequence here")
                }
            }
            next = document.next_sibling(at).filter(|_| at != top);
        }
    }

    /// `xsl:number` with the default format.
    fn number(
        &mut self,
        count: Option<&Pattern>,
        level: Level,
        output: &mut Output<'d>,
    ) -> Result<(), RunError> {
        let node = self.context_node("XTTE0990")?;
        let mut numbers = Vec::new();
        let mut at = Some(node);
        while let Some(candidate) = at {
            if self.counts(count, node, candidate)? {
                let mut number = 1_usize;
                for sibling in preceding_siblings(candidate) {
                    self.charge()?;
                    if self.counts(count, node, sibling)? {
                        number += 1;
                    }
                }
                numbers.push(number.to_string());
                if level == Level::Single {
                    break;
                }
            }
            self.charge()?;
            at = parent(candidate);
        }
        numbers.reverse();
        self.text(&numbers.join("."), output)
    }

    /// Whether `xsl:number` at `node` counts `candidate`: what matches `count`, else what has
    /// the kind and name of `node`.
    fn counts(
        &mut self,
        count: Option<&Pattern>,
        node: Node<'d>,
        candidate: Node<'d>,
    ) -> Result<bool, RunError> {
        if let Some(pattern) = count {
            return self.matches(pattern, candidate);
        }
        let kind = |n: Node| n.document().kind(n.id());
        let namespace = |n: Node<'d>| n.document().namespace_uri(n.id());
        let local = |n: Node<'d>| n.document().local_name(n.id());
        Ok(kind(node) == kind(candidate)
            && local(node) == local(candidate)
            && namespace(node) == namespace(candidate))
    }
}

fn children(node: Node) -> Sequence {
    let children = node.document().children(node.id());
    children
        .filter_map(|id| node.at(id))
        .map(Item::Node)
        .collect()
}

/// The siblings before `node`; an attribute has none.
fn preceding_siblings(node: Node) -> impl Iterator<Item = Node> {
    let (document, id) = (node.document(), node.id());
    let parent = document
        .parent(id)
        .filter(|_| document.kind(id) != NodeKind::Attribute);
    parent
        .into_iter()
        .flat_map(|parent| document.children(parent))
        .take_while(move |&sibling| sibling != id)
        .filter_map(move |sibling| node.at(sibling))
}

/// Adds an attribute to a tree with `depth` elements open, where it still can be one's.
fn add_attribute(
    builder: &mut TreeBuilder,
    depth: usize,
    name: &str,
    namespace: Option<&str>,
    value: &str,
) -> Result<(), RunError> {
    if !builder.in_start_tag() {
        return Err(if depth == 0 {
            dynamic("XTDE0420", format!("the attribute `{name}` has no element"))
        } else {
            let message = format!("the attribute `{name}` follows the element's content");
            dynamic("XTDE0410", message)
        });
    }
    Ok(builder.attribute(name, namespace, value)?)
}

fn written(prefix: Option<&str>, local: &str) -> String {
    match prefix {
        Some(prefix) => format!("{prefix}:{local}"),
        None => local.to_owned(),
    }
}

/// An address in the stack frame of the call, to measure how much of the stack is in use.
#[inline(never)]
fn stack_address() -> usize {
    let local = 0_u8;
    std::ptr::from_ref(std::hint::black_box(&local)) as usize
}

/// The prefix and local part of `name`, where it is a lexical QName.
fn qname(name: &str) -> Option<(Option<&str>, &str)> {
    let (prefix, local) = match name.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, name),
    };
    let mut parts = prefix.into_iter().chain([local]);
    parts.all(is_ncname).then_some((prefix, local))
}

fn is_ncname(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c != ':' && is_name_start(c))
        && chars.all(|c| c != ':' && is_name_char(c))
}
