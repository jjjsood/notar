//! What compiling an expression and evaluating it take from the caller.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use notar_xml::Document;

use crate::compile::{FN, RootPaths, XS};
use crate::function::{BUILTINS, Function, Host, builtin};
use crate::sequence_type::constructors;
use crate::{Arity, DateTime, Duration, Error, Item, MAX_DEPTH, Node, Sequence, StaticError};

/// The namespaces of the function library, which a host function cannot be registered in.
const RESERVED_NAMESPACES: [&str; 6] = [
    "http://www.w3.org/2005/xpath-functions",
    "http://www.w3.org/2001/XMLSchema",
    "http://www.w3.org/2005/xpath-functions/math",
    "http://www.w3.org/2005/xpath-functions/map",
    "http://www.w3.org/2005/xpath-functions/array",
    "http://www.w3.org/XML/1998/namespace",
];

/// Why a function was not registered.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegisterError {
    /// The namespace is one of `fn`, `xs`, `math`, `map`, `array` and `xml`.
    ReservedNamespace,
    /// The function would be in no namespace.
    EmptyNamespace,
    /// A function of this name and arity is registered.
    Duplicate,
    /// A parameter or result type that is no sequence type this engine evaluates.
    InvalidSignature(StaticError),
}

impl fmt::Display for RegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ReservedNamespace => f.write_str("the namespace belongs to the function library"),
            Self::EmptyNamespace => f.write_str("a function needs a namespace"),
            Self::Duplicate => f.write_str("a function of this name and arity is registered"),
            Self::InvalidSignature(error) => write!(f, "invalid function signature: {error}"),
        }
    }
}

impl std::error::Error for RegisterError {}

/// A function a host registered, with its signature as sequence-type text.
#[derive(Clone)]
pub(crate) struct HostFunction {
    pub(crate) params: Vec<String>,
    pub(crate) result: String,
    pub(crate) body: Arc<dyn Function>,
}

/// The steps an evaluation may take unless the caller sets another budget. Not calibrated
/// against real rule sets.
pub const DEFAULT_STEP_BUDGET: u64 = 100_000_000;

/// The bytes of built text that take one step, so that a step budget bounds memory too.
pub const BYTES_PER_STEP: usize = 16;

/// A namespace name, `None` for no namespace, and a local name.
pub(crate) type ExpandedName = (Option<String>, String);

/// An empty `namespace` is no namespace.
pub(crate) fn expanded(namespace: Option<&str>, local: &str) -> ExpandedName {
    let namespace = namespace.filter(|uri| !uri.is_empty());
    (namespace.map(str::to_owned), local.to_owned())
}

/// What compiling an expression reads.
#[derive(Clone)]
pub struct StaticContext {
    /// The namespace of an element name written without a prefix.
    pub default_element_namespace: Option<String>,
    /// The deepest nesting compiled. A value above [`MAX_DEPTH`] counts as [`MAX_DEPTH`].
    pub max_depth: u32,
    namespaces: BTreeMap<String, String>,
    variables: BTreeSet<ExpandedName>,
    /// The variables in scope while lowering that are bound to a string literal.
    literals: BTreeMap<ExpandedName, Arc<str>>,
    /// Keyed by namespace, local name and arity.
    functions: BTreeMap<(String, String, usize), HostFunction>,
}

impl fmt::Debug for StaticContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StaticContext")
            .field("default_element_namespace", &self.default_element_namespace)
            .field("max_depth", &self.max_depth)
            .field("namespaces", &self.namespaces)
            .field("variables", &self.variables)
            .field("functions", &self.functions.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// The prefixes `xml`, `xs` and `fn`, no variable, and [`MAX_DEPTH`].
impl Default for StaticContext {
    fn default() -> Self {
        let namespaces = [
            ("xml", "http://www.w3.org/XML/1998/namespace"),
            ("xs", "http://www.w3.org/2001/XMLSchema"),
            ("fn", "http://www.w3.org/2005/xpath-functions"),
        ];
        Self {
            default_element_namespace: None,
            max_depth: MAX_DEPTH,
            namespaces: namespaces
                .map(|(prefix, uri)| (prefix.to_owned(), uri.to_owned()))
                .into(),
            variables: BTreeSet::new(),
            literals: BTreeMap::new(),
            functions: BTreeMap::new(),
        }
    }
}

impl StaticContext {
    /// Binds `prefix` to the namespace `uri`; an empty `uri` leaves the prefix unbound.
    pub fn declare_namespace(&mut self, prefix: &str, uri: &str) {
        self.namespaces.insert(prefix.to_owned(), uri.to_owned());
    }

    /// Puts a variable in scope, which hides a string literal declared under the same name.
    pub fn declare_variable(&mut self, namespace: Option<&str>, local: &str) {
        let name = expanded(namespace, local);
        self.literals.remove(&name);
        self.variables.insert(name);
    }

    /// Puts a variable in scope whose value is the string `value`, so a `matches`, `replace` or
    /// `tokenize` call taking its pattern or flags from it compiles them once. The value of the
    /// variable at evaluation must be that string.
    pub fn declare_literal(&mut self, namespace: Option<&str>, local: &str, value: &str) {
        self.declare_variable(namespace, local);
        self.literals
            .insert(expanded(namespace, local), value.into());
    }

    /// Adds `Q{namespace}local`; `params` and `result` are sequence types as written after `as`.
    ///
    /// # Errors
    ///
    /// [`RegisterError`] for a library or empty namespace, a name and arity already registered
    /// and a type that is no sequence type; the context stays unchanged.
    pub fn register_function(
        &mut self,
        namespace: &str,
        local: &str,
        params: &[&str],
        result: &str,
        body: impl Function + 'static,
    ) -> Result<(), RegisterError> {
        if namespace.is_empty() {
            return Err(RegisterError::EmptyNamespace);
        }
        if RESERVED_NAMESPACES.contains(&namespace) {
            return Err(RegisterError::ReservedNamespace);
        }
        self.insert(namespace, local, params, result, body)
    }

    /// Adds `fn:local`, a function of a language built on XPath such as `current` of XSLT.
    ///
    /// # Errors
    ///
    /// As [`register_function`](Self::register_function); a name and arity the function library
    /// holds is a [`Duplicate`](RegisterError::Duplicate).
    pub fn register_language_function(
        &mut self,
        local: &str,
        params: &[&str],
        result: &str,
        body: impl Function + 'static,
    ) -> Result<(), RegisterError> {
        if builtin(FN, local, params.len()).is_some() {
            return Err(RegisterError::Duplicate);
        }
        self.insert(FN, local, params, result, body)
    }

    fn insert(
        &mut self,
        namespace: &str,
        local: &str,
        params: &[&str],
        result: &str,
        body: impl Function + 'static,
    ) -> Result<(), RegisterError> {
        let key = (namespace.to_owned(), local.to_owned(), params.len());
        if self.functions.contains_key(&key) {
            return Err(RegisterError::Duplicate);
        }
        let types = Self::default();
        for text in params.iter().chain([&result]) {
            types
                .compile_sequence_type(text)
                .map_err(RegisterError::InvalidSignature)?;
        }
        let function = HostFunction {
            params: params.iter().map(|text| (*text).to_owned()).collect(),
            result: result.to_owned(),
            body: Arc::new(body),
        };
        self.functions.insert(key, function);
        Ok(())
    }

    /// The functions a call can name: the library's, the `xs:` constructors, then those registered
    /// here.
    pub fn functions(&self) -> impl Iterator<Item = (Option<&str>, &str, Arity)> {
        let built_in = BUILTINS
            .iter()
            .map(|entry| (Some(entry.namespace), entry.local, entry.arity()));
        let constructors = constructors().map(|local| (Some(XS), local, Arity::Exactly(1)));
        let hosted = self.functions.keys().map(|(namespace, local, arity)| {
            (
                Some(namespace.as_str()),
                local.as_str(),
                Arity::Exactly(*arity),
            )
        });
        built_in.chain(constructors).chain(hosted)
    }

    pub(crate) fn host_function(
        &self,
        namespace: &str,
        local: &str,
        arity: usize,
    ) -> Option<&HostFunction> {
        self.functions
            .get(&(namespace.to_owned(), local.to_owned(), arity))
    }

    pub(crate) fn namespace(&self, prefix: &str) -> Option<&str> {
        self.namespaces
            .get(prefix)
            .map(String::as_str)
            .filter(|uri| !uri.is_empty())
    }

    /// The bound prefixes with their namespaces.
    pub(crate) fn namespaces(&self) -> impl Iterator<Item = (&str, &str)> {
        self.namespaces
            .iter()
            .filter(|(_, uri)| !uri.is_empty())
            .map(|(prefix, uri)| (prefix.as_str(), uri.as_str()))
    }

    pub(crate) fn declares(&self, name: &ExpandedName) -> bool {
        self.variables.contains(name)
    }

    /// The string literal the variable `name` is bound to.
    pub(crate) fn literal(&self, name: &ExpandedName) -> Option<&str> {
        self.literals.get(name).map(|value| &**value)
    }
}

/// What an evaluation reads. The current date and the timezone come from the caller only.
pub struct DynamicContext<'d> {
    /// The context item, the value of `.`.
    pub context_item: Option<Item<'d>>,
    /// The steps one evaluation may take. Every expression evaluated is one, as is every node
    /// passed on an axis, item read from a variable, made by `to` or copied from a root path
    /// walked before, pair of a general comparison and tuple of `for`, `let`, `some` or `every`.
    pub step_budget: u64,
    /// The current date and time.
    pub current_date_time: Option<DateTime>,
    /// The timezone of values written without one, as an `xs:dayTimeDuration`.
    pub implicit_timezone: Option<Duration>,
    /// What registered functions reach the caller's state through.
    pub host: Option<&'d dyn Host<'d>>,
    /// Shared with the contexts made by [`scoped`](Self::scoped).
    documents: Rc<RefCell<Vec<&'d Document>>>,
    /// Shared as the documents are.
    pub(crate) root_paths: Rc<RefCell<RootPaths<'d>>>,
    variables: BTreeMap<ExpandedName, Sequence<'d>>,
}

impl fmt::Debug for DynamicContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicContext")
            .field("context_item", &self.context_item)
            .field("step_budget", &self.step_budget)
            .field("current_date_time", &self.current_date_time)
            .field("implicit_timezone", &self.implicit_timezone)
            .field("documents", &self.documents.borrow().len())
            .field("variables", &self.variables)
            .finish_non_exhaustive()
    }
}

/// No context item, document, variable value, date or host, and [`DEFAULT_STEP_BUDGET`].
impl Default for DynamicContext<'_> {
    fn default() -> Self {
        Self {
            context_item: None,
            step_budget: DEFAULT_STEP_BUDGET,
            current_date_time: None,
            implicit_timezone: None,
            host: None,
            documents: Rc::default(),
            root_paths: Rc::default(),
            variables: BTreeMap::new(),
        }
    }
}

impl<'d> DynamicContext<'d> {
    /// The root node of `document`. Documents order by their first registration here.
    pub fn add_document(&self, document: &'d Document) -> Node<'d> {
        let mut documents = self.documents.borrow_mut();
        let known = documents.iter().position(|d| std::ptr::eq(*d, document));
        let index = known.unwrap_or_else(|| {
            documents.push(document);
            documents.len() - 1
        });
        Node::root(document, index)
    }

    /// A context without context item and variable values that shares the documents of this one
    /// and the values of the root paths walked in them, with the same budget, date, timezone and
    /// host.
    pub fn scoped(&self) -> Self {
        Self {
            context_item: None,
            step_budget: self.step_budget,
            current_date_time: self.current_date_time,
            implicit_timezone: self.implicit_timezone,
            host: self.host,
            documents: Rc::clone(&self.documents),
            root_paths: Rc::clone(&self.root_paths),
            variables: BTreeMap::new(),
        }
    }

    /// Gives a variable its value and returns the one it had.
    pub fn bind(
        &mut self,
        namespace: Option<&str>,
        local: &str,
        value: Sequence<'d>,
    ) -> Option<Sequence<'d>> {
        self.variables.insert(expanded(namespace, local), value)
    }

    /// Takes a variable's value away and returns it.
    pub fn unbind(&mut self, namespace: Option<&str>, local: &str) -> Option<Sequence<'d>> {
        self.variables.remove(&expanded(namespace, local))
    }

    /// The supplied current date and time, for the function or operator named `function`.
    ///
    /// # Errors
    ///
    /// [`ClockNotSupplied`](Error::ClockNotSupplied) naming `function` when there is none.
    pub fn current_date_time(&self, function: &'static str) -> Result<DateTime, Error> {
        self.current_date_time
            .ok_or(Error::ClockNotSupplied(function))
    }

    /// The supplied implicit timezone, for the function or operator named `function`.
    ///
    /// # Errors
    ///
    /// As [`current_date_time`](Self::current_date_time()).
    pub fn implicit_timezone(&self, function: &'static str) -> Result<Duration, Error> {
        self.implicit_timezone
            .ok_or(Error::ClockNotSupplied(function))
    }

    pub(crate) fn value(&self, name: &ExpandedName) -> Option<&Sequence<'d>> {
        self.variables.get(name)
    }
}
