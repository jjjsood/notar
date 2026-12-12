//! The XSD and XPath 3.1 regular expression dialect, compiled to a program.

mod class;
mod matcher;
mod parse;
#[rustfmt::skip]
mod tables;

#[cfg(test)]
mod tests;

use class::CharClass;
pub(crate) use matcher::{Captures, Matcher};

use crate::Error;

/// The longest pattern, in bytes, that is compiled.
pub(crate) const MAX_PATTERN_LEN: usize = 65_536;

/// The number of instructions up to which counted repeats are unrolled; a repeat that would
/// pass it compiles to a counter loop.
pub(crate) const MAX_PROGRAM_LEN: usize = 65_536;

/// One instruction of a [`Program`] for a backtracking matcher.
///
/// A jump distance is relative to the instruction that holds it, so a run of instructions can be
/// copied anywhere. Consuming instructions take one `char` and advance by its UTF-8 length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inst {
    /// Consumes this character.
    Char(char),
    /// Consumes a character of `classes[index]`.
    Class(usize),
    /// Continues at `first`, and at `second` if that fails.
    Split { first: i32, second: i32 },
    /// Continues at the distance given.
    Jump(i32),
    /// Stores the position in capture slot `2 * group` (group start) or `2 * group + 1` (group
    /// end); group 0 is the whole match, which holds no slots.
    Save(usize),
    /// Consumes what capture group `group` matched; an unset group fails. With `case_blind` the
    /// comparison ignores case variants.
    BackRef { group: usize, case_blind: bool },
    /// At the start of the input.
    TextStart,
    /// At the end of the input.
    TextEnd,
    /// At the start of the input or after a line feed that does not end the input.
    LineStart,
    /// At the end of the input or before a line feed.
    LineEnd,
    /// Stores the position in progress slot `mark`; the matcher restores it on backtrack.
    Mark(usize),
    /// Continues at `exit` if the position equals the one in progress slot `mark`, which means
    /// the iteration that ends here consumed nothing and the loop is left; else falls through.
    EmptyCheck { mark: usize, exit: i32 },
    /// Pushes counter `counter` set to zero; the matcher restores the one below it on backtrack.
    CountStart { counter: usize },
    /// Ends one iteration of a counted loop whose body starts `body` away: counts it, then with
    /// fewer than `min` iterations continues at the body, with `max` iterations (or more) falls
    /// through, and otherwise tries the body first if `greedy` and falling through first if not.
    /// `min` is at least 1.
    CountLoop {
        counter: usize,
        min: u32,
        max: Option<u32>,
        greedy: bool,
        body: i32,
    },
    /// The pattern matched.
    Match,
}

/// A compiled pattern, the input of the backtracking matcher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Program {
    pub(crate) insts: Vec<Inst>,
    /// The character classes `Inst::Class` indexes; no two are equal.
    pub(crate) classes: Vec<CharClass>,
    /// The number of capture groups, group 0 not counted.
    pub(crate) groups: usize,
    /// The number of progress slots `Inst::Mark` indexes.
    pub(crate) marks: usize,
    /// The number of counters `Inst::CountStart` indexes.
    pub(crate) counters: usize,
    pub(crate) has_backreference: bool,
    /// Whether the (instruction, position) pairs alone decide how a match can continue, which
    /// bounds the work by program size times input length: no back-reference and no counter loop.
    pub(crate) memoizable: bool,
}

/// Compiles a pattern of the XSD and XPath 3.1 regular expression dialect.
///
/// # Errors
///
/// [`InvalidRegexFlags`](Error::InvalidRegexFlags) for a flags string outside `s m i x q` and one
/// trailing `;`; [`InvalidRegex`](Error::InvalidRegex) for a pattern outside the dialect, longer
/// than [`MAX_PATTERN_LEN`] bytes, nested deeper than [`MAX_DEPTH`](crate::MAX_DEPTH), or with a
/// repeat count over `i32::MAX`.
pub(crate) fn compile(pattern: &str, flags: &str) -> Result<Program, Error> {
    parse::compile(pattern, Flags::parse(flags)?)
}

/// The flags of a regular expression; every one of them acts when the pattern is compiled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Flags {
    /// `s`: `.` matches a line feed and a carriage return too.
    pub(crate) dot_all: bool,
    /// `m`: `^` and `$` match at every line boundary.
    pub(crate) multi_line: bool,
    /// `i`: literals and ranges match their case variants.
    pub(crate) case_blind: bool,
    /// `x`: whitespace outside `[ ]` is removed from the pattern.
    pub(crate) strip_space: bool,
    /// `q`: the whole pattern is literal text.
    pub(crate) literal: bool,
}

impl Flags {
    /// Reads a flags string: any run of `s`, `m`, `i`, `x` and `q`, then at most one `;`.
    /// Under `q` the flags `s`, `m` and `x` have no effect.
    ///
    /// # Errors
    ///
    /// [`InvalidRegexFlags`](Error::InvalidRegexFlags) for any other character, and for anything
    /// after the `;`.
    pub(crate) fn parse(text: &str) -> Result<Self, Error> {
        let text = text.strip_suffix(';').unwrap_or(text);
        let mut flags = Self::default();
        for c in text.chars() {
            match c {
                's' => flags.dot_all = true,
                'm' => flags.multi_line = true,
                'i' => flags.case_blind = true,
                'x' => flags.strip_space = true,
                'q' => flags.literal = true,
                _ => return Err(Error::InvalidRegexFlags),
            }
        }
        if flags.literal {
            flags.dot_all = false;
            flags.multi_line = false;
            flags.strip_space = false;
        }
        Ok(flags)
    }
}
