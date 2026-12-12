//! The backtracking matcher: runs a [`Program`] over a string with an explicit stack on the heap,
//! charging one step per instruction.

use std::collections::BTreeSet;

use super::class::case_variants;
use super::{Inst, Program};
use crate::Error;
use crate::path::charge;

/// The most (instruction, position) pairs a dense bitset holds, 8 MiB; a larger product uses a
/// sparse set, which holds at most one entry per step charged.
const DENSE_BITS: usize = 1 << 26;

/// An unset capture slot or progress mark.
const UNSET: usize = usize::MAX;

/// The spans of a match as byte offsets: group 0 is the whole match, `None` is a group that
/// took no part in it.
pub(crate) type Captures = Vec<Option<(usize, usize)>>;

/// What the matcher undoes or tries again when a path fails; the stack is popped from the top.
#[derive(Clone, Copy)]
enum Frame {
    /// Continue at `pc` with the input at `pos`.
    Retry { pc: u32, pos: usize },
    /// Put `old` back in capture slot `slot`.
    Slot { slot: u32, old: usize },
    /// Put `old` back in progress mark `mark`.
    Mark { mark: u32, old: usize },
    /// Put `old` back in counter `counter`.
    Counter { counter: u32, old: u32 },
    /// Every path from the branch at `pc` with the input at `pos` has failed once this frame is
    /// popped by a backtrack.
    Failed { pc: u32, pos: usize },
}

/// The (instruction, position) pairs from which no path reaches `Match`.
enum Seen {
    Dense {
        /// Bits per instruction.
        width: usize,
        words: Vec<u64>,
    },
    Sparse(BTreeSet<(usize, usize)>),
}

impl Seen {
    fn new(instructions: usize, input_len: usize) -> Self {
        let width = input_len + 1;
        match instructions.checked_mul(width) {
            Some(bits) if bits <= DENSE_BITS => Self::Dense {
                width,
                words: vec![0; bits.div_ceil(64)],
            },
            _ => Self::Sparse(BTreeSet::new()),
        }
    }

    fn contains(&self, pc: usize, pos: usize) -> bool {
        match self {
            Self::Dense { width, words } => {
                let bit = pc * width + pos;
                words[bit / 64] & (1 << (bit % 64)) != 0
            }
            Self::Sparse(pairs) => pairs.contains(&(pc, pos)),
        }
    }

    fn insert(&mut self, pc: usize, pos: usize) {
        match self {
            Self::Dense { width, words } => {
                let bit = pc * *width + pos;
                words[bit / 64] |= 1 << (bit % 64);
            }
            Self::Sparse(pairs) => {
                pairs.insert((pc, pos));
            }
        }
    }
}

/// A search over one input. It holds the visited pairs between searches, so one matcher serves
/// the whole scan of `replace` or `tokenize`.
pub(crate) struct Matcher<'a> {
    program: &'a Program,
    input: &'a str,
    seen: Option<Seen>,
    stack: Vec<Frame>,
    /// Capture slots `2 * group` and `2 * group + 1`.
    slots: Vec<usize>,
    marks: Vec<usize>,
    counters: Vec<u32>,
}

impl<'a> Matcher<'a> {
    pub(crate) fn new(program: &'a Program, input: &'a str) -> Self {
        Self {
            program,
            input,
            seen: program
                .memoizable
                .then(|| Seen::new(program.insts.len(), input.len())),
            stack: Vec::new(),
            slots: vec![UNSET; 2 * (program.groups + 1)],
            marks: vec![UNSET; program.marks],
            counters: vec![0; program.counters],
        }
    }

    /// Runs a memoizable program without the visited set.
    #[cfg(test)]
    pub(crate) fn without_memo(mut self) -> Self {
        self.seen = None;
        self
    }

    /// The leftmost match that starts at byte offset `from` or later, the first alternative that
    /// succeeds at the leftmost start. Each instruction executed takes one of `steps`.
    ///
    /// # Errors
    ///
    /// [`StepBudget`](Error::StepBudget) when the steps run out.
    pub(crate) fn find_at(
        &mut self,
        from: usize,
        steps: &mut u64,
    ) -> Result<Option<Captures>, Error> {
        let mut start = from;
        loop {
            if let Some(end) = self.run(start, steps)? {
                self.slots[0] = start;
                self.slots[1] = end;
                let found = self.captures();
                self.reset();
                return Ok(Some(found));
            }
            match self.input[start..].chars().next() {
                Some(c) => start += c.len_utf8(),
                None => return Ok(None),
            }
        }
    }

    fn captures(&self) -> Captures {
        self.slots
            .chunks(2)
            .map(|pair| match pair {
                [start, end] if *start != UNSET && *end != UNSET => Some((*start, *end)),
                _ => None,
            })
            .collect()
    }

    /// Back to the state before a search: undoes what the successful path changed. The branches
    /// still open on that path are not known to fail.
    fn reset(&mut self) {
        while self.unwind(false).is_some() {}
        self.slots[..2].fill(UNSET);
    }

    fn backtrack(&mut self) -> Option<(usize, usize)> {
        self.unwind(true)
    }

    /// Pops frames, undoing each, up to the next one to retry; `record` notes the branches whose
    /// paths have all failed.
    fn unwind(&mut self, record: bool) -> Option<(usize, usize)> {
        while let Some(frame) = self.stack.pop() {
            match frame {
                Frame::Retry { pc, pos } => return Some((pc as usize, pos)),
                Frame::Failed { pc, pos } => {
                    if let (true, Some(seen)) = (record, &mut self.seen) {
                        seen.insert(pc as usize, pos);
                    }
                }
                Frame::Slot { slot, old } => self.slots[slot as usize] = old,
                Frame::Mark { mark, old } => self.marks[mark as usize] = old,
                Frame::Counter { counter, old } => self.counters[counter as usize] = old,
            }
        }
        None
    }

    /// Whether `group` matched text and the input at `pos` continues with it; the length of the
    /// text consumed.
    fn back_reference(&self, group: usize, case_blind: bool, pos: usize) -> Option<usize> {
        let (start, end) = (self.slots[2 * group], self.slots[2 * group + 1]);
        if start == UNSET || end == UNSET {
            return None;
        }
        let rest = &self.input[pos..];
        let mut taken = 0;
        let mut remaining = rest.chars();
        for expected in self.input[start..end].chars() {
            let actual = remaining.next()?;
            let same = expected == actual
                || (case_blind && case_variants(expected).any(|variant| variant == actual));
            if !same {
                return None;
            }
            taken += actual.len_utf8();
        }
        Some(taken)
    }

    /// One attempt from `start`: the end of the match, or `None` when every path fails.
    fn run(&mut self, start: usize, steps: &mut u64) -> Result<Option<usize>, Error> {
        let program = self.program;
        let (mut pc, mut pos) = (0, start);
        loop {
            charge(steps, 1)?;
            let inst = &program.insts[pc];
            if *inst == Inst::Match {
                return Ok(Some(pos));
            }
            let known_to_fail = match (&self.seen, inst) {
                (Some(seen), Inst::Split { .. }) => {
                    let known = seen.contains(pc, pos);
                    if !known {
                        self.stack.push(Frame::Failed {
                            pc: u32::try_from(pc)
                                .expect("a program has fewer than 2^32 instructions"),
                            pos,
                        });
                    }
                    known
                }
                _ => false,
            };
            let next = if known_to_fail {
                None
            } else {
                self.step(inst, pc, pos)
            };
            match next.or_else(|| self.backtrack()) {
                Some(go) => (pc, pos) = go,
                None => return Ok(None),
            }
        }
    }

    /// Executes `inst` at (`pc`, `pos`): where the path goes on, or `None` if it fails.
    fn step(&mut self, inst: &Inst, pc: usize, pos: usize) -> Option<(usize, usize)> {
        let at = |offset: i32| {
            Some((
                pc.checked_add_signed(offset as isize)
                    .expect("a jump lands inside the program"),
                pos,
            ))
        };
        let input = self.input;
        let rest = &input[pos..];
        let advance = |taken: usize| Some((pc + 1, pos + taken));
        match *inst {
            Inst::Char(expected) => match rest.chars().next() {
                Some(c) if c == expected => advance(c.len_utf8()),
                _ => None,
            },
            Inst::Class(index) => match rest.chars().next() {
                Some(c) if self.program.classes[index].contains(c) => advance(c.len_utf8()),
                _ => None,
            },
            Inst::Split { first, second } => {
                let retry = pc
                    .checked_add_signed(second as isize)
                    .expect("a jump lands inside the program");
                self.stack.push(Frame::Retry {
                    pc: u32::try_from(retry).expect("a program has fewer than 2^32 instructions"),
                    pos,
                });
                at(first)
            }
            Inst::Jump(offset) => at(offset),
            Inst::Save(slot) => {
                self.stack.push(Frame::Slot {
                    slot: slot as u32,
                    old: self.slots[slot],
                });
                self.slots[slot] = pos;
                advance(0)
            }
            Inst::BackRef { group, case_blind } => {
                let taken = self.back_reference(group, case_blind, pos)?;
                advance(taken)
            }
            Inst::TextStart => (pos == 0).then(|| (pc + 1, pos)),
            Inst::TextEnd => rest.is_empty().then(|| (pc + 1, pos)),
            Inst::LineStart => {
                let after_line_feed =
                    pos > 0 && !rest.is_empty() && input.as_bytes()[pos - 1] == b'\n';
                (pos == 0 || after_line_feed).then(|| (pc + 1, pos))
            }
            Inst::LineEnd => (rest.is_empty() || rest.starts_with('\n')).then(|| (pc + 1, pos)),
            Inst::Mark(mark) => {
                self.stack.push(Frame::Mark {
                    mark: mark as u32,
                    old: self.marks[mark],
                });
                self.marks[mark] = pos;
                advance(0)
            }
            Inst::EmptyCheck { mark, exit } => match self.marks[mark] == pos {
                true => at(exit),
                false => advance(0),
            },
            Inst::CountStart { counter } => {
                self.stack.push(Frame::Counter {
                    counter: counter as u32,
                    old: self.counters[counter],
                });
                self.counters[counter] = 0;
                advance(0)
            }
            Inst::CountLoop {
                counter,
                min,
                max,
                greedy,
                body,
            } => {
                let old = self.counters[counter];
                self.stack.push(Frame::Counter {
                    counter: counter as u32,
                    old,
                });
                let count = old.saturating_add(1);
                self.counters[counter] = count;
                if count < min {
                    return at(body);
                }
                if max.is_some_and(|max| count >= max) {
                    return advance(0);
                }
                let (first, second) = match greedy {
                    true => (body, 1),
                    false => (1, body),
                };
                let retry = pc
                    .checked_add_signed(second as isize)
                    .expect("a jump lands inside the program");
                self.stack.push(Frame::Retry {
                    pc: u32::try_from(retry).expect("a program has fewer than 2^32 instructions"),
                    pos,
                });
                at(first)
            }
            Inst::Match => unreachable!("`run` ends the search at `Match`"),
        }
    }
}
