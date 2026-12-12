//! The pattern parser: one recursive-descent pass that emits the program as it reads.

use std::collections::BTreeMap;

use super::class::{self, CharClass};
use super::{Flags, Inst, MAX_PATTERN_LEN, MAX_PROGRAM_LEN, Program};
use crate::{Error, MAX_DEPTH};

/// The largest repeat count.
const MAX_COUNT: u64 = i32::MAX as u64;

/// A jump distance; a program holds far fewer than `i32::MAX` instructions because the pattern
/// is at most `MAX_PATTERN_LEN` bytes and unrolling stops at `MAX_PROGRAM_LEN`.
fn distance(instructions: usize) -> i32 {
    i32::try_from(instructions).expect("a program is far shorter than i32::MAX instructions")
}

pub(super) fn compile(pattern: &str, flags: Flags) -> Result<Program, Error> {
    if pattern.len() > MAX_PATTERN_LEN {
        return Err(Error::InvalidRegex);
    }
    let mut parser = Parser {
        chars: pattern.chars().collect(),
        pos: 0,
        flags,
        in_class: false,
        out: Vec::new(),
        classes: Vec::new(),
        class_index: BTreeMap::new(),
        escapes: BTreeMap::new(),
        closed: vec![true],
        marks: 0,
        counters: 0,
        has_backreference: false,
    };
    if flags.literal {
        for c in pattern.chars() {
            parser.literal(c);
        }
    } else {
        parser.alternation(0)?;
        if parser.peek().is_some() {
            return Err(Error::InvalidRegex);
        }
    }
    parser.out.push(Inst::Match);
    Ok(Program {
        insts: parser.out,
        classes: parser.classes,
        groups: parser.closed.len() - 1,
        marks: parser.marks,
        counters: parser.counters,
        has_backreference: parser.has_backreference,
        memoizable: !parser.has_backreference && parser.counters == 0,
    })
}

/// What an escape inside or outside a class stands for.
enum Escape {
    Char(char),
    Class(CharClass),
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    flags: Flags,
    /// Whether the cursor is inside `[ ]`, where whitespace is kept under `x`.
    in_class: bool,
    out: Vec<Inst>,
    classes: Vec<CharClass>,
    class_index: BTreeMap<CharClass, usize>,
    /// The classes of `\d`, `\p{L}` and the other multi-character escapes read so far.
    escapes: BTreeMap<(char, String), CharClass>,
    /// Whether the capture group with this number has been closed; slot 0 is the whole match.
    closed: Vec<bool>,
    marks: usize,
    counters: usize,
    has_backreference: bool,
}

impl Parser {
    // --- reading ---

    /// Moves past the whitespace that `x` removes.
    fn skip_space(&mut self) {
        if self.flags.strip_space && !self.in_class {
            while self
                .chars
                .get(self.pos)
                .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
            {
                self.pos += 1;
            }
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_space();
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek();
        self.pos += usize::from(c.is_some());
        c
    }

    fn eat(&mut self, c: char) -> bool {
        let found = self.peek() == Some(c);
        self.pos += usize::from(found);
        found
    }

    /// The character `ahead` positions after the cursor; only used inside a class.
    fn peek_at(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.pos + ahead).copied()
    }

    // --- structure ---

    /// `branch ('|' branch)*`; whether it can match the empty string.
    fn alternation(&mut self, depth: u32) -> Result<bool, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::InvalidRegex);
        }
        let mut jumps = Vec::new();
        let mut nullable = false;
        loop {
            let start = self.out.len();
            nullable |= self.branch(depth)?;
            if !self.eat('|') {
                break;
            }
            let length = self.out.len() - start;
            self.out.insert(
                start,
                Inst::Split {
                    first: 1,
                    second: distance(length + 2),
                },
            );
            jumps.push(self.out.len());
            self.out.push(Inst::Jump(0));
        }
        let end = self.out.len();
        for at in jumps {
            self.out[at] = Inst::Jump(distance(end - at));
        }
        Ok(nullable)
    }

    fn branch(&mut self, depth: u32) -> Result<bool, Error> {
        let mut nullable = true;
        while !matches!(self.peek(), None | Some('|' | ')')) {
            nullable &= self.piece(depth)?;
        }
        Ok(nullable)
    }

    /// An atom and its quantifier; whether it can match the empty string.
    fn piece(&mut self, depth: u32) -> Result<bool, Error> {
        let start = self.out.len();
        let nullable = self.atom(depth)?;
        let Some((min, max)) = self.quantifier()? else {
            return Ok(nullable);
        };
        let greedy = !self.eat('?');
        if matches!(self.peek(), Some('?' | '*' | '+' | '{')) {
            return Err(Error::InvalidRegex);
        }
        self.repeat(start, min, max, greedy, nullable);
        Ok(nullable || min == 0)
    }

    /// Emits one atom; whether it can match the empty string.
    fn atom(&mut self, depth: u32) -> Result<bool, Error> {
        let c = self.next().ok_or(Error::InvalidRegex)?;
        match c {
            '(' => {
                let group = if self.eat('?') {
                    if !self.eat(':') {
                        return Err(Error::InvalidRegex);
                    }
                    None
                } else {
                    self.closed.push(false);
                    let group = self.closed.len() - 1;
                    self.out.push(Inst::Save(2 * group));
                    Some(group)
                };
                let nullable = self.alternation(depth + 1)?;
                if !self.eat(')') {
                    return Err(Error::InvalidRegex);
                }
                if let Some(group) = group {
                    self.out.push(Inst::Save(2 * group + 1));
                    self.closed[group] = true;
                }
                Ok(nullable)
            }
            '[' => {
                let class = self.class_expr(depth)?;
                self.class_inst(class);
                Ok(false)
            }
            '.' => {
                self.class_inst(class::dot(self.flags.dot_all));
                Ok(false)
            }
            '^' => {
                let inst = if self.flags.multi_line {
                    Inst::LineStart
                } else {
                    Inst::TextStart
                };
                self.out.push(inst);
                Ok(true)
            }
            '$' => {
                let inst = if self.flags.multi_line {
                    Inst::LineEnd
                } else {
                    Inst::TextEnd
                };
                self.out.push(inst);
                Ok(true)
            }
            '\\' => self.escape_atom(),
            '?' | '*' | '+' | '{' | '}' | ']' | ')' => Err(Error::InvalidRegex),
            c => {
                self.literal(c);
                Ok(false)
            }
        }
    }

    /// An escape outside a class: a character, a class or a back-reference.
    fn escape_atom(&mut self) -> Result<bool, Error> {
        let c = self.next().ok_or(Error::InvalidRegex)?;
        match c {
            '1'..='9' => {
                self.back_reference(c)?;
                Ok(true)
            }
            _ => {
                match self.escape(c)? {
                    Escape::Char(c) => self.literal(c),
                    Escape::Class(class) => self.class_inst(class),
                }
                Ok(false)
            }
        }
    }

    /// `\1` to `\9` and further digits as long as the number names a group already opened; the
    /// group it names must be closed.
    fn back_reference(&mut self, first: char) -> Result<(), Error> {
        let mut ends = vec![self.pos];
        let mut numbers = vec![u64::from(first as u8 - b'0')];
        while let Some(digit) = self.peek().filter(char::is_ascii_digit) {
            self.pos += 1;
            let previous = numbers[numbers.len() - 1];
            numbers.push(
                previous
                    .saturating_mul(10)
                    .saturating_add(u64::from(digit as u8 - b'0')),
            );
            ends.push(self.pos);
        }
        let named = |number: u64| {
            usize::try_from(number)
                .ok()
                .filter(|&group| group < self.closed.len())
        };
        let (length, group) = numbers
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, &number)| named(number).map(|group| (index, group)))
            .ok_or(Error::InvalidRegex)?;
        if !self.closed[group] {
            return Err(Error::InvalidRegex);
        }
        self.pos = ends[length];
        self.has_backreference = true;
        self.out.push(Inst::BackRef {
            group,
            case_blind: self.flags.case_blind,
        });
        Ok(())
    }

    /// The meaning of the character after a backslash, the digits aside.
    fn escape(&mut self, c: char) -> Result<Escape, Error> {
        Ok(match c {
            'n' => Escape::Char('\n'),
            'r' => Escape::Char('\r'),
            't' => Escape::Char('\t'),
            '\\' | '|' | '.' | '-' | '^' | '?' | '*' | '+' | '{' | '}' | '(' | ')' | '[' | ']'
            | '$' => Escape::Char(c),
            's' | 'S' | 'i' | 'I' | 'c' | 'C' | 'd' | 'D' | 'w' | 'W' | 'p' | 'P' => {
                Escape::Class(self.multi_escape(c)?)
            }
            _ => return Err(Error::InvalidRegex),
        })
    }

    /// The class of `\s \S \i \I \c \C \d \D \w \W \p{..} \P{..}`.
    fn multi_escape(&mut self, c: char) -> Result<CharClass, Error> {
        let name = if matches!(c, 'p' | 'P') {
            if !self.eat('{') {
                return Err(Error::InvalidRegex);
            }
            let mut name = String::new();
            loop {
                match self.next().ok_or(Error::InvalidRegex)? {
                    '}' => break,
                    c => name.push(c),
                }
            }
            name
        } else {
            String::new()
        };
        let key = (c, name);
        if let Some(class) = self.escapes.get(&key) {
            return Ok(class.clone());
        }
        let class = match c {
            'd' => class::digit(),
            'D' => class::digit().complement(),
            's' => class::space(),
            'S' => class::space().complement(),
            'i' => class::name_start(),
            'I' => class::name_start().complement(),
            'c' => class::name_char(),
            'C' => class::name_char().complement(),
            'w' => class::word(),
            'W' => class::word().complement(),
            'p' => class::property(&key.1)?,
            _ => class::property(&key.1)?.complement(),
        };
        self.escapes.insert(key, class.clone());
        Ok(class)
    }

    // --- classes ---

    /// The class after a `[`, up to and including its `]`, subtraction included.
    fn class_expr(&mut self, depth: u32) -> Result<CharClass, Error> {
        if depth > MAX_DEPTH {
            return Err(Error::InvalidRegex);
        }
        let outer = std::mem::replace(&mut self.in_class, true);
        let class = self.class_body(depth);
        self.in_class = outer;
        class
    }

    fn class_body(&mut self, depth: u32) -> Result<CharClass, Error> {
        let negate = self.eat('^');
        let mut characters = Vec::new();
        let mut escapes = CharClass::default();
        let mut subtraction = None;
        let mut items = 0;
        loop {
            let c = self.next().ok_or(Error::InvalidRegex)?;
            match c {
                ']' if items > 0 => break,
                ']' | '[' => return Err(Error::InvalidRegex),
                '-' if self.peek_at(0) == Some('[') => {
                    if items == 0 {
                        return Err(Error::InvalidRegex);
                    }
                    self.pos += 1;
                    subtraction = Some(self.class_expr(depth + 1)?);
                    if !self.eat(']') {
                        return Err(Error::InvalidRegex);
                    }
                    break;
                }
                '-' if self.peek_at(0) == Some('-') => return Err(Error::InvalidRegex),
                '-' => characters.push((u32::from('-'), u32::from('-'))),
                '\\' => {
                    let escaped = self.next().ok_or(Error::InvalidRegex)?;
                    match self.escape(escaped)? {
                        Escape::Char(low) => self.class_range(low, &mut characters)?,
                        Escape::Class(class) => escapes = escapes.union(&class),
                    }
                }
                low => self.class_range(low, &mut characters)?,
            }
            items += 1;
        }
        let mut set = CharClass::from_ranges(characters);
        if self.flags.case_blind {
            set = set.case_closed();
        }
        let mut class = set.union(&escapes);
        if negate {
            class = class.complement();
        }
        if let Some(subtracted) = subtraction {
            class = class.subtract(&subtracted);
        }
        Ok(class)
    }

    /// A character of a class and the range it starts, if it is followed by `-` and an end.
    fn class_range(&mut self, low: char, characters: &mut Vec<(u32, u32)>) -> Result<(), Error> {
        let range_follows =
            self.peek_at(0) == Some('-') && !matches!(self.peek_at(1), Some('[' | ']'));
        if !range_follows {
            characters.push((u32::from(low), u32::from(low)));
            return Ok(());
        }
        self.pos += 1;
        let high = match self.next().ok_or(Error::InvalidRegex)? {
            '-' | '[' => return Err(Error::InvalidRegex),
            '\\' => {
                let escaped = self.next().ok_or(Error::InvalidRegex)?;
                match self.escape(escaped)? {
                    Escape::Char(high) => high,
                    Escape::Class(_) => return Err(Error::InvalidRegex),
                }
            }
            high => high,
        };
        if high < low {
            return Err(Error::InvalidRegex);
        }
        characters.push((u32::from(low), u32::from(high)));
        Ok(())
    }

    // --- emitting ---

    fn class_inst(&mut self, class: CharClass) {
        let index = match self.class_index.get(&class) {
            Some(&index) => index,
            None => {
                self.classes.push(class.clone());
                self.class_index.insert(class, self.classes.len() - 1);
                self.classes.len() - 1
            }
        };
        self.out.push(Inst::Class(index));
    }

    /// Emits a character that matches itself, or its case variants under `i`.
    fn literal(&mut self, c: char) {
        if self.flags.case_blind {
            let variants: Vec<(u32, u32)> = class::case_variants(c)
                .map(|v| (u32::from(v), u32::from(v)))
                .collect();
            if !variants.is_empty() {
                let class = CharClass::from_ranges(
                    variants.into_iter().chain([(u32::from(c), u32::from(c))]),
                );
                self.class_inst(class);
                return;
            }
        }
        self.out.push(Inst::Char(c));
    }

    // --- quantifiers ---

    /// `?`, `*`, `+`, `{n}`, `{n,}` or `{n,m}` as the bounds of the repeat.
    fn quantifier(&mut self) -> Result<Option<(u32, Option<u32>)>, Error> {
        let bounds = match self.peek() {
            Some('?') => (0, Some(1)),
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('{') => {
                self.pos += 1;
                return self.braces().map(Some);
            }
            _ => return Ok(None),
        };
        self.pos += 1;
        Ok(Some(bounds))
    }

    /// The rest of `{n}`, `{n,}` or `{n,m}` after its opening brace.
    fn braces(&mut self) -> Result<(u32, Option<u32>), Error> {
        let min = self.count()?;
        if self.eat('}') {
            return Ok((min, Some(min)));
        }
        if !self.eat(',') {
            return Err(Error::InvalidRegex);
        }
        if self.eat('}') {
            return Ok((min, None));
        }
        let max = self.count()?;
        if max < min || !self.eat('}') {
            return Err(Error::InvalidRegex);
        }
        Ok((min, Some(max)))
    }

    fn count(&mut self) -> Result<u32, Error> {
        let mut value: u64 = 0;
        let mut digits = 0;
        while let Some(digit) = self.peek().and_then(|c| c.to_digit(10)) {
            self.pos += 1;
            digits += 1;
            value = value * 10 + u64::from(digit);
            if value > MAX_COUNT {
                return Err(Error::InvalidRegex);
            }
        }
        match digits {
            0 => Err(Error::InvalidRegex),
            _ => Ok(u32::try_from(value).expect("a count is at most i32::MAX")),
        }
    }

    /// Repeats the code emitted since `start` between `min` and `max` times.
    fn repeat(&mut self, start: usize, min: u32, max: Option<u32>, greedy: bool, nullable: bool) {
        let body = self.out.split_off(start);
        match (min, max) {
            (0, Some(0)) => {}
            (1, Some(1)) => self.out.extend(body),
            (0, Some(1)) => self.optional(&body, greedy),
            (0, None) => self.star(&body, greedy, nullable),
            (1, None) => self.plus(&body, greedy, nullable),
            _ => self.counted(&body, min, max, greedy, nullable),
        }
    }

    fn split(greedy: bool, body: usize, other: usize) -> Inst {
        let (body, other) = (distance(body), distance(other));
        match greedy {
            true => Inst::Split {
                first: body,
                second: other,
            },
            false => Inst::Split {
                first: other,
                second: body,
            },
        }
    }

    fn optional(&mut self, body: &[Inst], greedy: bool) {
        self.out.push(Self::split(greedy, 1, body.len() + 1));
        self.out.extend_from_slice(body);
    }

    fn mark(&mut self) -> usize {
        self.marks += 1;
        self.out.push(Inst::Mark(self.marks - 1));
        self.marks - 1
    }

    fn star(&mut self, body: &[Inst], greedy: bool, nullable: bool) {
        let length = body.len();
        match nullable {
            false => {
                self.out.push(Self::split(greedy, 1, length + 2));
                self.out.extend_from_slice(body);
                self.out.push(Inst::Jump(-distance(length + 1)));
            }
            true => {
                self.out.push(Self::split(greedy, 1, length + 4));
                let mark = self.mark();
                self.out.extend_from_slice(body);
                self.out.push(Inst::EmptyCheck { mark, exit: 2 });
                self.out.push(Inst::Jump(-distance(length + 3)));
            }
        }
    }

    fn plus(&mut self, body: &[Inst], greedy: bool, nullable: bool) {
        let length = body.len();
        let back = if nullable { length + 2 } else { length };
        if nullable {
            let mark = self.mark();
            self.out.extend_from_slice(body);
            self.out.push(Inst::EmptyCheck { mark, exit: 2 });
        } else {
            self.out.extend_from_slice(body);
        }
        // the loop-back jumps to the start of the iteration, which is `back` instructions earlier
        let (back_to, on) = (distance(back), 1);
        self.out.push(match greedy {
            true => Inst::Split {
                first: -back_to,
                second: on,
            },
            false => Inst::Split {
                first: on,
                second: -back_to,
            },
        });
    }

    /// Unrolls the repeat while the program stays within `MAX_PROGRAM_LEN`, else loops a counter.
    fn counted(&mut self, body: &[Inst], min: u32, max: Option<u32>, greedy: bool, nullable: bool) {
        let length = body.len() as u64;
        let unrolled = match max {
            Some(max) => u64::from(min) * length + u64::from(max - min) * (length + 1),
            None => u64::from(min) * length + 1 + if nullable { 2 } else { 0 },
        };
        // the final `Match` counts too
        if (self.out.len() as u64) + unrolled + 1 > MAX_PROGRAM_LEN as u64 {
            return self.counter_loop(body, min, max, greedy, nullable);
        }
        match max {
            Some(max) => {
                for _ in 0..min {
                    self.out.extend_from_slice(body);
                }
                let optional = (max - min) as usize;
                for index in 0..optional {
                    self.out.push(Self::split(
                        greedy,
                        1,
                        (optional - index) * (body.len() + 1),
                    ));
                    self.out.extend_from_slice(body);
                }
            }
            None => {
                for _ in 1..min {
                    self.out.extend_from_slice(body);
                }
                self.plus(body, greedy, nullable);
            }
        }
    }

    fn counter_loop(
        &mut self,
        body: &[Inst],
        min: u32,
        max: Option<u32>,
        greedy: bool,
        nullable: bool,
    ) {
        let optional_start = self.out.len();
        let counter = self.counters;
        self.counters += 1;
        self.out.push(Inst::CountStart { counter });
        let mut iteration = body.len();
        if nullable {
            iteration += 2;
            let mark = self.mark();
            self.out.extend_from_slice(body);
            self.out.push(Inst::EmptyCheck { mark, exit: 2 });
        } else {
            self.out.extend_from_slice(body);
        }
        self.out.push(Inst::CountLoop {
            counter,
            min: min.max(1),
            max,
            greedy,
            body: -distance(iteration),
        });
        if min == 0 {
            let length = self.out.len() - optional_start;
            self.out
                .insert(optional_start, Self::split(greedy, 1, length + 1));
        }
    }
}
