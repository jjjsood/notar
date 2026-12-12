//! Functions: the trait every function implements, the call context and the built-in table.

use crate::compile::{FN, Focus};
use crate::datetime_functions as datetime;
use crate::format_integer::format_integer;
use crate::node_functions as node;
use crate::numeric_functions as numeric;
use crate::path::charge;
use crate::regex::Program;
use crate::regex_functions::{self as regex, ProgramCache};
use crate::sequence_functions as sequence;
use crate::string_functions as string;
use crate::{Atomic, DynamicContext, Error, Item, Sequence, effective_boolean_value};

/// A function of the function library or of a host. Its arguments arrive converted to the
/// parameter types of its signature by the function conversion rules, so a body never atomizes,
/// casts or counts them again.
///
/// A plain `fn` with this signature is a function.
pub trait Function: Send + Sync {
    /// The value of the call, which has the signature's result type.
    ///
    /// # Errors
    ///
    /// Any [`Error`] the function raises.
    fn call<'d>(
        &self,
        args: Vec<Sequence<'d>>,
        cx: &mut CallContext<'_, 'd>,
    ) -> Result<Sequence<'d>, Error>;
}

impl<F> Function for F
where
    F: for<'c, 'd> Fn(Vec<Sequence<'d>>, &mut CallContext<'c, 'd>) -> Result<Sequence<'d>, Error>
        + Send
        + Sync,
{
    fn call<'d>(
        &self,
        args: Vec<Sequence<'d>>,
        cx: &mut CallContext<'_, 'd>,
    ) -> Result<Sequence<'d>, Error> {
        self(args, cx)
    }
}

/// The state of a caller that registered functions work on, set as [`DynamicContext::host`].
pub trait Host<'d> {
    /// The value of the call of the host's function number `function`.
    ///
    /// # Errors
    ///
    /// Any [`Error`] the function raises; [`Error::Host`] for one of the host's own.
    fn call(
        &'d self,
        function: usize,
        args: Vec<Sequence<'d>>,
        cx: &mut CallContext<'_, 'd>,
    ) -> Result<Sequence<'d>, Error>;
}

/// What a function call reads besides its arguments.
pub struct CallContext<'c, 'd> {
    /// The dynamic context of the evaluation.
    pub context: &'c DynamicContext<'d>,
    /// The context item at the call, `None` where there is none.
    pub focus: Option<&'c Item<'d>>,
    /// The position and size of the context item, `None` where there is no focus.
    pub(crate) place: Option<(usize, usize)>,
    steps: &'c mut u64,
    /// The program of a call whose pattern and flags are constants, compiled once with the expression.
    pub(crate) folded: Option<&'c Result<Program, Error>>,
    /// The programs compiled so far in this evaluation.
    pub(crate) cache: &'c ProgramCache,
}

impl<'c, 'd> CallContext<'c, 'd> {
    pub(crate) fn new(
        context: &'c DynamicContext<'d>,
        focus: Option<&Focus<'c, 'd>>,
        steps: &'c mut u64,
        folded: Option<&'c Result<Program, Error>>,
        cache: &'c ProgramCache,
    ) -> Self {
        Self {
            context,
            focus: focus.map(|focus| focus.item),
            place: focus.map(|focus| (focus.position, focus.size)),
            steps,
            folded,
            cache,
        }
    }

    /// The steps the evaluation has left.
    pub fn steps(&mut self) -> &mut u64 {
        self.steps
    }

    /// Takes `count` of the steps the evaluation has left.
    ///
    /// # Errors
    ///
    /// [`StepBudget`](Error::StepBudget) when fewer are left.
    pub fn charge(&mut self, count: usize) -> Result<(), Error> {
        charge(self.steps, count)
    }
}

/// The number of arguments a function takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arity {
    Exactly(usize),
    /// At least this many, as `fn:concat` takes.
    AtLeast(usize),
}

/// A built-in function. `params` and `result` are sequence types as written after `as`; a
/// `variadic` entry takes any number of arguments from `params.len()` on, each past the last
/// parameter typed as the last.
pub(crate) struct Builtin {
    pub(crate) namespace: &'static str,
    pub(crate) local: &'static str,
    pub(crate) params: &'static [&'static str],
    pub(crate) variadic: bool,
    pub(crate) result: &'static str,
    pub(crate) body: &'static dyn Function,
}

impl Builtin {
    pub(crate) fn arity(&self) -> Arity {
        match self.variadic {
            true => Arity::AtLeast(self.params.len()),
            false => Arity::Exactly(self.params.len()),
        }
    }

    fn takes(&self, arity: usize) -> bool {
        match self.arity() {
            Arity::Exactly(count) => arity == count,
            Arity::AtLeast(count) => arity >= count,
        }
    }
}

pub(crate) fn builtin(namespace: &str, local: &str, arity: usize) -> Option<&'static Builtin> {
    BUILTINS
        .iter()
        .find(|entry| entry.namespace == namespace && entry.local == local && entry.takes(arity))
}

/// A non-variadic function of the function library namespace.
const fn entry(
    local: &'static str,
    params: &'static [&'static str],
    result: &'static str,
    body: &'static dyn Function,
) -> Builtin {
    Builtin {
        namespace: FN,
        local,
        params,
        variadic: false,
        result,
        body,
    }
}

pub(crate) static BUILTINS: &[Builtin] = &[
    Builtin {
        namespace: FN,
        local: "true",
        params: &[],
        variadic: false,
        result: "xs:boolean",
        body: &constant_true,
    },
    Builtin {
        namespace: FN,
        local: "false",
        params: &[],
        variadic: false,
        result: "xs:boolean",
        body: &constant_false,
    },
    Builtin {
        namespace: FN,
        local: "not",
        params: &["item()*"],
        variadic: false,
        result: "xs:boolean",
        body: &not,
    },
    Builtin {
        namespace: FN,
        local: "boolean",
        params: &["item()*"],
        variadic: false,
        result: "xs:boolean",
        body: &boolean,
    },
    entry("string", &[], "xs:string", &string::string_of),
    entry("string", &["item()?"], "xs:string", &string::string_of),
    Builtin {
        namespace: FN,
        local: "concat",
        params: &["xs:anyAtomicType?", "xs:anyAtomicType?"],
        variadic: true,
        result: "xs:string",
        body: &string::concat,
    },
    entry(
        "contains",
        &["xs:string?", "xs:string?"],
        "xs:boolean",
        &string::contains,
    ),
    entry(
        "contains",
        &["xs:string?", "xs:string?", "xs:string"],
        "xs:boolean",
        &string::contains,
    ),
    entry(
        "starts-with",
        &["xs:string?", "xs:string?"],
        "xs:boolean",
        &string::starts_with,
    ),
    entry(
        "starts-with",
        &["xs:string?", "xs:string?", "xs:string"],
        "xs:boolean",
        &string::starts_with,
    ),
    entry(
        "ends-with",
        &["xs:string?", "xs:string?"],
        "xs:boolean",
        &string::ends_with,
    ),
    entry(
        "ends-with",
        &["xs:string?", "xs:string?", "xs:string"],
        "xs:boolean",
        &string::ends_with,
    ),
    entry(
        "substring-before",
        &["xs:string?", "xs:string?"],
        "xs:string",
        &string::substring_before,
    ),
    entry(
        "substring-before",
        &["xs:string?", "xs:string?", "xs:string"],
        "xs:string",
        &string::substring_before,
    ),
    entry(
        "substring-after",
        &["xs:string?", "xs:string?"],
        "xs:string",
        &string::substring_after,
    ),
    entry(
        "substring-after",
        &["xs:string?", "xs:string?", "xs:string"],
        "xs:string",
        &string::substring_after,
    ),
    entry(
        "compare",
        &["xs:string?", "xs:string?"],
        "xs:integer?",
        &string::compare,
    ),
    entry(
        "compare",
        &["xs:string?", "xs:string?", "xs:string"],
        "xs:integer?",
        &string::compare,
    ),
    entry(
        "substring",
        &["xs:string?", "xs:double"],
        "xs:string",
        &string::substring,
    ),
    entry(
        "substring",
        &["xs:string?", "xs:double", "xs:double"],
        "xs:string",
        &string::substring,
    ),
    entry("string-length", &[], "xs:integer", &string::string_length),
    entry(
        "string-length",
        &["xs:string?"],
        "xs:integer",
        &string::string_length,
    ),
    entry(
        "normalize-space",
        &[],
        "xs:string",
        &string::normalize_space,
    ),
    entry(
        "normalize-space",
        &["xs:string?"],
        "xs:string",
        &string::normalize_space,
    ),
    entry(
        "translate",
        &["xs:string?", "xs:string", "xs:string"],
        "xs:string",
        &string::translate,
    ),
    entry(
        "upper-case",
        &["xs:string?"],
        "xs:string",
        &string::upper_case,
    ),
    entry(
        "lower-case",
        &["xs:string?"],
        "xs:string",
        &string::lower_case,
    ),
    entry(
        "string-join",
        &["xs:anyAtomicType*"],
        "xs:string",
        &string::string_join,
    ),
    entry(
        "string-join",
        &["xs:anyAtomicType*", "xs:string"],
        "xs:string",
        &string::string_join,
    ),
    entry(
        "codepoints-to-string",
        &["xs:integer*"],
        "xs:string",
        &string::codepoints_to_string,
    ),
    entry(
        "string-to-codepoints",
        &["xs:string?"],
        "xs:integer*",
        &string::string_to_codepoints,
    ),
    entry(
        "matches",
        &["xs:string?", "xs:string"],
        "xs:boolean",
        &regex::matches,
    ),
    entry(
        "matches",
        &["xs:string?", "xs:string", "xs:string"],
        "xs:boolean",
        &regex::matches,
    ),
    entry(
        "replace",
        &["xs:string?", "xs:string", "xs:string"],
        "xs:string",
        &regex::replace,
    ),
    entry(
        "replace",
        &["xs:string?", "xs:string", "xs:string", "xs:string"],
        "xs:string",
        &regex::replace,
    ),
    entry("tokenize", &["xs:string?"], "xs:string*", &regex::tokenize),
    entry(
        "tokenize",
        &["xs:string?", "xs:string"],
        "xs:string*",
        &regex::tokenize,
    ),
    entry(
        "tokenize",
        &["xs:string?", "xs:string", "xs:string"],
        "xs:string*",
        &regex::tokenize,
    ),
    entry("count", &["item()*"], "xs:integer", &sequence::count),
    entry("exists", &["item()*"], "xs:boolean", &sequence::exists),
    entry("empty", &["item()*"], "xs:boolean", &sequence::empty),
    entry(
        "distinct-values",
        &["xs:anyAtomicType*"],
        "xs:anyAtomicType*",
        &sequence::distinct_values,
    ),
    entry(
        "distinct-values",
        &["xs:anyAtomicType*", "xs:string"],
        "xs:anyAtomicType*",
        &sequence::distinct_values,
    ),
    entry("reverse", &["item()*"], "item()*", &sequence::reverse),
    entry(
        "subsequence",
        &["item()*", "xs:double"],
        "item()*",
        &sequence::subsequence,
    ),
    entry(
        "subsequence",
        &["item()*", "xs:double", "xs:double"],
        "item()*",
        &sequence::subsequence,
    ),
    entry(
        "index-of",
        &["xs:anyAtomicType*", "xs:anyAtomicType"],
        "xs:integer*",
        &sequence::index_of,
    ),
    entry(
        "index-of",
        &["xs:anyAtomicType*", "xs:anyAtomicType", "xs:string"],
        "xs:integer*",
        &sequence::index_of,
    ),
    entry(
        "insert-before",
        &["item()*", "xs:integer", "item()*"],
        "item()*",
        &sequence::insert_before,
    ),
    entry(
        "remove",
        &["item()*", "xs:integer"],
        "item()*",
        &sequence::remove,
    ),
    entry("head", &["item()*"], "item()?", &sequence::head),
    entry("tail", &["item()*"], "item()*", &sequence::tail),
    entry("position", &[], "xs:integer", &sequence::position),
    entry("last", &[], "xs:integer", &sequence::last),
    entry(
        "sum",
        &["xs:anyAtomicType*"],
        "xs:anyAtomicType",
        &sequence::sum,
    ),
    entry(
        "sum",
        &["xs:anyAtomicType*", "xs:anyAtomicType?"],
        "xs:anyAtomicType?",
        &sequence::sum,
    ),
    entry(
        "avg",
        &["xs:anyAtomicType*"],
        "xs:anyAtomicType?",
        &sequence::avg,
    ),
    entry(
        "min",
        &["xs:anyAtomicType*"],
        "xs:anyAtomicType?",
        &sequence::min,
    ),
    entry(
        "min",
        &["xs:anyAtomicType*", "xs:string"],
        "xs:anyAtomicType?",
        &sequence::min,
    ),
    entry(
        "max",
        &["xs:anyAtomicType*"],
        "xs:anyAtomicType?",
        &sequence::max,
    ),
    entry(
        "max",
        &["xs:anyAtomicType*", "xs:string"],
        "xs:anyAtomicType?",
        &sequence::max,
    ),
    entry("abs", &["xs:numeric?"], "xs:numeric?", &numeric::abs),
    entry("floor", &["xs:numeric?"], "xs:numeric?", &numeric::floor),
    entry(
        "ceiling",
        &["xs:numeric?"],
        "xs:numeric?",
        &numeric::ceiling,
    ),
    entry("round", &["xs:numeric?"], "xs:numeric?", &numeric::round),
    entry(
        "round",
        &["xs:numeric?", "xs:integer"],
        "xs:numeric?",
        &numeric::round,
    ),
    entry(
        "round-half-to-even",
        &["xs:numeric?"],
        "xs:numeric?",
        &numeric::round_half_to_even,
    ),
    entry(
        "round-half-to-even",
        &["xs:numeric?", "xs:integer"],
        "xs:numeric?",
        &numeric::round_half_to_even,
    ),
    entry(
        "format-integer",
        &["xs:integer?", "xs:string"],
        "xs:string",
        &format_integer,
    ),
    entry(
        "format-integer",
        &["xs:integer?", "xs:string", "xs:string?"],
        "xs:string",
        &format_integer,
    ),
    entry("number", &[], "xs:double", &numeric::number),
    entry(
        "number",
        &["xs:anyAtomicType?"],
        "xs:double",
        &numeric::number,
    ),
    entry("name", &[], "xs:string", &node::name),
    entry("name", &["node()?"], "xs:string", &node::name),
    entry("local-name", &[], "xs:string", &node::local_name),
    entry("local-name", &["node()?"], "xs:string", &node::local_name),
    entry("namespace-uri", &[], "xs:anyURI", &node::namespace_uri),
    entry(
        "namespace-uri",
        &["node()?"],
        "xs:anyURI",
        &node::namespace_uri,
    ),
    entry("node-name", &[], "xs:QName?", &node::node_name),
    entry("node-name", &["node()?"], "xs:QName?", &node::node_name),
    entry("root", &[], "node()?", &node::root),
    entry("root", &["node()?"], "node()?", &node::root),
    entry("base-uri", &[], "xs:anyURI?", &node::base_uri),
    entry("base-uri", &["node()?"], "xs:anyURI?", &node::base_uri),
    entry("document-uri", &[], "xs:anyURI?", &node::document_uri),
    entry(
        "document-uri",
        &["node()?"],
        "xs:anyURI?",
        &node::document_uri,
    ),
    entry(
        "QName",
        &["xs:string?", "xs:string"],
        "xs:QName",
        &node::qname,
    ),
    entry(
        "resolve-QName",
        &["xs:string?", "element()"],
        "xs:QName?",
        &node::resolve_qname,
    ),
    entry(
        "prefix-from-QName",
        &["xs:QName?"],
        "xs:string?",
        &node::prefix_from_qname,
    ),
    entry(
        "local-name-from-QName",
        &["xs:QName?"],
        "xs:string?",
        &node::local_name_from_qname,
    ),
    entry(
        "namespace-uri-from-QName",
        &["xs:QName?"],
        "xs:anyURI?",
        &node::namespace_uri_from_qname,
    ),
    entry(
        "in-scope-prefixes",
        &["element()"],
        "xs:string*",
        &node::in_scope_prefixes,
    ),
    entry(
        "namespace-uri-for-prefix",
        &["xs:string?", "element()"],
        "xs:anyURI?",
        &node::namespace_uri_for_prefix,
    ),
    entry(
        "current-dateTime",
        &[],
        "xs:dateTime",
        &datetime::current_date_time,
    ),
    entry("current-date", &[], "xs:date", &datetime::current_date),
    entry("current-time", &[], "xs:time", &datetime::current_time),
    entry(
        "implicit-timezone",
        &[],
        "xs:dayTimeDuration",
        &datetime::implicit_timezone,
    ),
    entry(
        "year-from-date",
        &["xs:date?"],
        "xs:integer?",
        &datetime::Extract(datetime::year),
    ),
    entry(
        "month-from-date",
        &["xs:date?"],
        "xs:integer?",
        &datetime::Extract(datetime::month),
    ),
    entry(
        "day-from-date",
        &["xs:date?"],
        "xs:integer?",
        &datetime::Extract(datetime::day),
    ),
    entry(
        "timezone-from-date",
        &["xs:date?"],
        "xs:dayTimeDuration?",
        &datetime::Extract(datetime::timezone),
    ),
    entry(
        "year-from-dateTime",
        &["xs:dateTime?"],
        "xs:integer?",
        &datetime::Extract(datetime::year),
    ),
    entry(
        "month-from-dateTime",
        &["xs:dateTime?"],
        "xs:integer?",
        &datetime::Extract(datetime::month),
    ),
    entry(
        "day-from-dateTime",
        &["xs:dateTime?"],
        "xs:integer?",
        &datetime::Extract(datetime::day),
    ),
    entry(
        "hours-from-dateTime",
        &["xs:dateTime?"],
        "xs:integer?",
        &datetime::Extract(datetime::hours),
    ),
    entry(
        "minutes-from-dateTime",
        &["xs:dateTime?"],
        "xs:integer?",
        &datetime::Extract(datetime::minutes),
    ),
    entry(
        "seconds-from-dateTime",
        &["xs:dateTime?"],
        "xs:decimal?",
        &datetime::Extract(datetime::seconds),
    ),
    entry(
        "timezone-from-dateTime",
        &["xs:dateTime?"],
        "xs:dayTimeDuration?",
        &datetime::Extract(datetime::timezone),
    ),
    entry(
        "hours-from-time",
        &["xs:time?"],
        "xs:integer?",
        &datetime::Extract(datetime::hours),
    ),
    entry(
        "minutes-from-time",
        &["xs:time?"],
        "xs:integer?",
        &datetime::Extract(datetime::minutes),
    ),
    entry(
        "seconds-from-time",
        &["xs:time?"],
        "xs:decimal?",
        &datetime::Extract(datetime::seconds),
    ),
    entry(
        "timezone-from-time",
        &["xs:time?"],
        "xs:dayTimeDuration?",
        &datetime::Extract(datetime::timezone),
    ),
    entry(
        "years-from-duration",
        &["xs:duration?"],
        "xs:integer?",
        &datetime::Extract(datetime::years_of_duration),
    ),
    entry(
        "months-from-duration",
        &["xs:duration?"],
        "xs:integer?",
        &datetime::Extract(datetime::months_of_duration),
    ),
    entry(
        "days-from-duration",
        &["xs:duration?"],
        "xs:integer?",
        &datetime::Extract(datetime::days_of_duration),
    ),
    entry(
        "hours-from-duration",
        &["xs:duration?"],
        "xs:integer?",
        &datetime::Extract(datetime::hours_of_duration),
    ),
    entry(
        "minutes-from-duration",
        &["xs:duration?"],
        "xs:integer?",
        &datetime::Extract(datetime::minutes_of_duration),
    ),
    entry(
        "seconds-from-duration",
        &["xs:duration?"],
        "xs:decimal?",
        &datetime::Extract(datetime::seconds_of_duration),
    ),
    entry(
        "adjust-date-to-timezone",
        &["xs:date?"],
        "xs:date?",
        &datetime::adjust_date,
    ),
    entry(
        "adjust-date-to-timezone",
        &["xs:date?", "xs:dayTimeDuration?"],
        "xs:date?",
        &datetime::adjust_date,
    ),
    entry(
        "adjust-dateTime-to-timezone",
        &["xs:dateTime?"],
        "xs:dateTime?",
        &datetime::adjust_date_time,
    ),
    entry(
        "adjust-dateTime-to-timezone",
        &["xs:dateTime?", "xs:dayTimeDuration?"],
        "xs:dateTime?",
        &datetime::adjust_date_time,
    ),
    entry(
        "adjust-time-to-timezone",
        &["xs:time?"],
        "xs:time?",
        &datetime::adjust_time,
    ),
    entry(
        "adjust-time-to-timezone",
        &["xs:time?", "xs:dayTimeDuration?"],
        "xs:time?",
        &datetime::adjust_time,
    ),
    entry(
        "dateTime",
        &["xs:date?", "xs:time?"],
        "xs:dateTime?",
        &datetime::date_time,
    ),
];

pub(crate) fn truth<'d>(value: bool) -> Result<Sequence<'d>, Error> {
    Ok(vec![Item::Atomic(Atomic::Boolean(value))])
}

fn constant_true<'d>(
    _: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Result<Sequence<'d>, Error> {
    truth(true)
}

fn constant_false<'d>(
    _: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Result<Sequence<'d>, Error> {
    truth(false)
}

fn boolean<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Result<Sequence<'d>, Error> {
    truth(effective_boolean_value(&args[0])?)
}

fn not<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Result<Sequence<'d>, Error> {
    truth(!effective_boolean_value(&args[0])?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::StaticContext;

    #[test]
    fn function_registry_listing_signatures_compile() {
        let context = StaticContext::default();
        for entry in BUILTINS {
            for text in entry.params.iter().chain([&entry.result]) {
                assert!(
                    context.compile_sequence_type(text).is_ok(),
                    "{}: {text}",
                    entry.local
                );
            }
        }
    }
}
