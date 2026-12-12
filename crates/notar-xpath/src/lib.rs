//! XPath values and their arithmetic, the XPath 3.1 data model, parser and evaluator.

mod ast;
mod atomic;
mod compile;
mod context;
mod datetime_functions;
mod decimal;
mod error;
mod format_integer;
mod function;
mod lexical;
mod node_functions;
mod numeric_functions;
mod operators;
mod parse;
mod path;
mod regex;
mod regex_functions;
mod sequence_functions;
mod sequence_type;
mod string_functions;
mod temporal;
mod xdm;

pub use ast::*;
pub use atomic::{Atomic, AtomicType, QName};
pub use compile::Expression;
pub use context::{
    BYTES_PER_STEP, DEFAULT_STEP_BUDGET, DynamicContext, RegisterError, StaticContext,
};
pub use decimal::{Decimal, DecimalError, MAX_DIGITS, NumericKind};
pub use error::{Construct, Error, StaticError, StaticErrorKind, UnknownFunction};
pub use function::{Arity, CallContext, Function, Host};
pub use parse::{MAX_DEPTH, parse, parse_sequence_type, parse_to_brace};
pub use sequence_type::SequenceMatcher;
pub use temporal::{DateTime, Duration};
pub use xdm::{Item, Node, Sequence, effective_boolean_value};
