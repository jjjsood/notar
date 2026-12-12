//! `matches`, `replace` and `tokenize`, which run the regular expression dialect of
//! [`regex`](crate::regex) on the backtracking matcher.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Deref;
use std::rc::Rc;

use crate::path::charge;
use crate::regex::{self, Captures, Flags, Matcher, Program};
use crate::string_functions::text;
use crate::{Atomic, CallContext, Error, Item, Sequence};

type Call<'d> = Result<Sequence<'d>, Error>;

/// The programs compiled during one evaluation, by pattern and flags.
pub(crate) type ProgramCache = RefCell<BTreeMap<(String, String), Rc<Program>>>;

/// A program that is folded into the call or shared with the run's cache.
enum Compiled<'c> {
    Folded(&'c Program),
    Cached(Rc<Program>),
}

impl Deref for Compiled<'_> {
    type Target = Program;

    fn deref(&self) -> &Program {
        match self {
            Self::Folded(program) => program,
            Self::Cached(program) => program,
        }
    }
}

/// The program of the call: the one folded at compile time, else the run's cached program for
/// `pattern` and `flags`, compiled and charged one step per instruction on a miss.
fn program<'c>(
    cx: &mut CallContext<'c, '_>,
    pattern: &str,
    flags: &str,
) -> Result<Compiled<'c>, Error> {
    if let Some(folded) = cx.folded {
        return folded
            .as_ref()
            .map(Compiled::Folded)
            .map_err(|error| *error);
    }
    let key = (pattern.to_owned(), flags.to_owned());
    if let Some(program) = cx.cache.borrow().get(&key) {
        return Ok(Compiled::Cached(Rc::clone(program)));
    }
    let program = Rc::new(regex::compile(pattern, flags)?);
    cx.charge(program.insts.len())?;
    cx.cache.borrow_mut().insert(key, Rc::clone(&program));
    Ok(Compiled::Cached(program))
}

/// The pattern and flags arguments of a call, whose flags are the argument at `flags_at`.
fn pattern_and_flags<'a>(args: &'a [Sequence<'_>], flags_at: usize) -> (&'a str, &'a str) {
    (text(&args[1]), args.get(flags_at).map_or("", |a| text(a)))
}

fn string<'d>(value: &str) -> Item<'d> {
    Item::Atomic(Atomic::String(value.into()))
}

/// Fails with `FORX0003` if the pattern matches the empty string.
fn refuse_empty_match(program: &Program, steps: &mut u64) -> Result<(), Error> {
    match Matcher::new(program, "").find_at(0, steps)? {
        Some(_) => Err(Error::RegexMatchesEmpty),
        None => Ok(()),
    }
}

/// Hands `each` every match of `program` in `input`, left to right and not overlapping.
fn scan(
    program: &Program,
    input: &str,
    steps: &mut u64,
    mut each: impl FnMut(&Captures, &mut u64) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut matcher = Matcher::new(program, input);
    let mut from = 0;
    while let Some(captures) = matcher.find_at(from, steps)? {
        charge(steps, captures.len())?;
        let (start, end) = captures[0].expect("a match holds group 0");
        each(&captures, steps)?;
        // A program that cannot match the empty string never does here; stepping on keeps the
        // scan finite all the same.
        from = match end > start {
            true => end,
            false => match input[end..].chars().next() {
                Some(c) => end + c.len_utf8(),
                None => break,
            },
        };
    }
    Ok(())
}

pub(crate) fn matches<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let (pattern, flags) = pattern_and_flags(&args, 2);
    let program = program(cx, pattern, flags)?;
    let found = Matcher::new(&program, text(&args[0]))
        .find_at(0, cx.steps())?
        .is_some();
    Ok(vec![Item::Atomic(Atomic::Boolean(found))])
}

/// One part of a replacement string.
enum Piece {
    Text(String),
    /// The text of this capture group, nothing if it did not match or does not exist.
    Group(usize),
}

/// Reads a replacement string. Under `literal` the whole string is text.
///
/// `$` and a digit run name a group: the first digit always, further digits as long as the
/// number stays within `groups`. `\$` and `\\` are text.
fn replacement(template: &str, groups: usize, literal: bool) -> Result<Vec<Piece>, Error> {
    if literal {
        return Ok(vec![Piece::Text(template.to_owned())]);
    }
    let mut pieces = Vec::new();
    let mut plain = String::new();
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(escaped @ ('$' | '\\')) => plain.push(escaped),
                _ => return Err(Error::InvalidReplacement),
            },
            '$' => {
                let first = chars
                    .next()
                    .and_then(|d| d.to_digit(10))
                    .ok_or(Error::InvalidReplacement)?;
                let mut group = first as usize;
                while let Some(digit) = chars.peek().and_then(|d| d.to_digit(10)) {
                    let longer = group * 10 + digit as usize;
                    if longer > groups {
                        break;
                    }
                    group = longer;
                    chars.next();
                }
                if !plain.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut plain)));
                }
                pieces.push(Piece::Group(group));
            }
            _ => plain.push(c),
        }
    }
    if !plain.is_empty() {
        pieces.push(Piece::Text(plain));
    }
    Ok(pieces)
}

pub(crate) fn replace<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let (pattern, flags) = pattern_and_flags(&args, 3);
    let program = program(cx, pattern, flags)?;
    refuse_empty_match(&program, cx.steps())?;
    let pieces = replacement(text(&args[2]), program.groups, Flags::parse(flags)?.literal)?;
    let input = text(&args[0]);
    let mut result = String::with_capacity(input.len());
    let mut copied = 0;
    scan(&program, input, cx.steps(), |captures, steps| {
        let (start, end) = captures[0].expect("a match holds group 0");
        result.push_str(&input[copied..start]);
        copied = end;
        for piece in &pieces {
            let added = match piece {
                Piece::Text(plain) => plain,
                Piece::Group(group) => match captures.get(*group) {
                    Some(Some((from, to))) => &input[*from..*to],
                    _ => "",
                },
            };
            charge(steps, 1 + added.len())?;
            result.push_str(added);
        }
        Ok(())
    })?;
    result.push_str(&input[copied..]);
    Ok(vec![string(&result)])
}

pub(crate) fn tokenize<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let input = text(&args[0]);
    if args.len() == 1 {
        let xml_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r');
        cx.charge(input.len())?;
        return Ok(input
            .split(xml_space)
            .filter(|token| !token.is_empty())
            .map(string)
            .collect());
    }
    let (pattern, flags) = pattern_and_flags(&args, 2);
    let program = program(cx, pattern, flags)?;
    if input.is_empty() {
        return Ok(Vec::new());
    }
    refuse_empty_match(&program, cx.steps())?;
    let mut tokens = Vec::new();
    let mut copied = 0;
    scan(&program, input, cx.steps(), |captures, steps| {
        let (start, end) = captures[0].expect("a match holds group 0");
        charge(steps, 1)?;
        tokens.push(string(&input[copied..start]));
        copied = end;
        Ok(())
    })?;
    tokens.push(string(&input[copied..]));
    Ok(tokens)
}
