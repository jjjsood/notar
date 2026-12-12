#![doc = include_str!("../FORMAT.md")]

pub mod awaiting;
pub mod compare;
pub mod expectation;

pub use awaiting::{Awaiting, parse_awaiting, read_awaiting, settle};
pub use compare::{Difference, Exception, compare, parse_exceptions, read_exceptions};
pub use expectation::{
    Error, Expectation, ExpressionResult, ExpressionRow, ExpressionTable, Finding, Item,
    MustangVerdict, Outcome, PhiveVerdict, Reference, SaxonResult, Verdict, canonical_svrl,
    manifest_sha256, parse, parse_expressions, read, read_expressions, read_reference,
};
