//! A content model as the positions of its element and wildcard particles, with one counter for
//! each particle around a position, so that occurrence bounds are never unrolled.

use std::collections::BTreeMap;

use crate::check::{Node, NodeTerm, admits};
use crate::model::{Name, TypeRef, Wildcard};

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Automaton {
    leaves: Vec<Leaf>,
    /// The positions that may come first.
    first: Vec<usize>,
    nullable: bool,
    /// Whether no group but one around a single plain particle repeats. Only then is a finding
    /// named after the occurrence bound it breaks.
    counted: bool,
    /// Positions and steps, those over the room of [`compile`](Self::compile) included.
    size: u64,
    room: u64,
}

/// Why a content model has no automaton.
pub(crate) enum Refused {
    /// Two particles compete for the name in the message.
    Ambiguous(String),
    /// More positions and steps than there is room for.
    TooLarge,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Term {
    Element(Name, TypeRef),
    Any(Wildcard),
}

#[derive(Debug, PartialEq, Eq)]
struct Leaf {
    term: Term,
    /// The particles from the model down to this one.
    levels: Vec<Level>,
    follow: Vec<Step>,
    /// Whether the model may end after it.
    last: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Level {
    /// 0 where an occurrence may be empty.
    min: u32,
    max: Option<u32>,
}

/// From one position to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Step {
    to: usize,
    /// The levels both positions share; those below must have reached their minimum.
    keep: usize,
    /// Whether the innermost shared level occurs once more.
    repeat: bool,
}

/// Where a walk over the children of one element stands.
#[derive(Default)]
pub(crate) struct State {
    /// The position of the last child taken: one, since each child has one particle to go to.
    at: Option<usize>,
    /// The counters that position may have, by level.
    counters: Vec<Vec<u32>>,
}

struct Fragment {
    first: Vec<usize>,
    last: Vec<usize>,
    nullable: bool,
}

impl Term {
    fn takes(&self, name: &Name) -> bool {
        match self {
            Self::Element(own, _) => own == name,
            Self::Any(wildcard) => admits(&wildcard.namespaces, name),
        }
    }
}

/// Whether the counters `a` allow everything `b` does: past its minimum a lower count is freer.
fn covers(levels: &[Level], a: &[u32], b: &[u32]) -> bool {
    levels
        .iter()
        .zip(a.iter().zip(b))
        .all(|(level, (&a, &b))| a == b || (a >= level.min && a < b))
}

impl Leaf {
    fn done(&self, counters: &[u32], from: usize) -> bool {
        self.levels[from..]
            .iter()
            .zip(&counters[from..])
            .all(|(level, &count)| count >= level.min)
    }
}

impl Automaton {
    /// `None` for content without a particle. `room` bounds the positions and the steps between
    /// them together; steps past it are not built.
    pub(crate) fn compile(model: Option<&Node>, room: u64) -> Result<Self, Refused> {
        let mut automaton = Self {
            nullable: true,
            counted: true,
            room,
            ..Self::default()
        };
        if let Some(node) = model {
            let fragment = automaton.build(node, &mut Vec::new());
            for &leaf in &fragment.last {
                automaton.leaves[leaf].last = true;
            }
            automaton.first = fragment.first;
            automaton.nullable = fragment.nullable;
        }
        if automaton.size > room {
            return Err(Refused::TooLarge);
        }
        automaton.unique().map_err(Refused::Ambiguous)?;
        Ok(automaton)
    }

    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// Recursion follows the nesting of the schema document, which its parse limits bound.
    fn build(&mut self, node: &Node, levels: &mut Vec<Level>) -> Fragment {
        let mut fragment = Fragment {
            first: Vec::new(),
            last: Vec::new(),
            nullable: true,
        };
        if node.max == Some(0) {
            return fragment;
        }
        let depth = levels.len();
        let start = self.leaves.len();
        levels.push(Level {
            min: node.min,
            max: node.max,
        });
        let once = node.min == 1 && node.max == Some(1);
        match &node.term {
            NodeTerm::Element(element) => {
                let term = Term::Element(element.name.clone(), element.type_ref);
                self.leaf(term, levels, &mut fragment);
            }
            NodeTerm::Any(wildcard) => {
                self.leaf(Term::Any((*wildcard).clone()), levels, &mut fragment);
            }
            NodeTerm::Sequence(members) => {
                self.counted &= once || plain(members);
                // The positions the next member may follow.
                let mut open: Vec<usize> = Vec::new();
                for member in members {
                    let next = self.build(member, levels);
                    self.connect(&open, &next.first, depth + 1, false);
                    if fragment.nullable {
                        fragment.first.extend(&next.first);
                    }
                    fragment.nullable &= next.nullable;
                    if !next.nullable {
                        open.clear();
                    }
                    open.extend(next.last);
                }
                fragment.last = open;
            }
            NodeTerm::Choice(members) => {
                self.counted &= once || plain(members);
                fragment.nullable = false;
                for member in members {
                    let next = self.build(member, levels);
                    fragment.first.extend(next.first);
                    fragment.last.extend(next.last);
                    fragment.nullable |= next.nullable;
                }
            }
        }
        levels.pop();
        if fragment.nullable {
            for leaf in &mut self.leaves[start..] {
                leaf.levels[depth].min = 0;
            }
        }
        if node.max != Some(1) {
            self.connect(&fragment.last, &fragment.first, depth + 1, true);
        }
        fragment.nullable |= node.min == 0;
        fragment
    }

    fn leaf(&mut self, term: Term, levels: &[Level], fragment: &mut Fragment) {
        let index = self.leaves.len();
        self.size += 1;
        self.leaves.push(Leaf {
            term,
            levels: levels.to_vec(),
            follow: Vec::new(),
            last: false,
        });
        fragment.first.push(index);
        fragment.last.push(index);
        fragment.nullable = false;
    }

    fn connect(&mut self, from: &[usize], to: &[usize], keep: usize, repeat: bool) {
        let steps = (from.len() as u64).saturating_mul(to.len() as u64);
        self.size = self.size.saturating_add(steps);
        if self.size > self.room {
            return;
        }
        for &leaf in from {
            let steps = to.iter().map(|&to| Step { to, keep, repeat });
            self.leaves[leaf].follow.extend(steps);
        }
    }

    /// Unique Particle Attribution: at no point do two particles take one name.
    fn unique(&self) -> Result<(), String> {
        let start = |&to| Step {
            to,
            keep: 0,
            repeat: false,
        };
        self.distinct(None, &self.first.iter().map(start).collect::<Vec<_>>())?;
        for leaf in &self.leaves {
            self.distinct(Some(leaf), &leaf.follow)?;
        }
        Ok(())
    }

    fn distinct(&self, from: Option<&Leaf>, steps: &[Step]) -> Result<(), String> {
        // Two steps cannot both be open where one repeats a level of a fixed count that the
        // other leaves.
        let excludes = |a: &Step, b: &Step| {
            a.repeat
                && b.keep < a.keep
                && from.is_some_and(|leaf| {
                    let level = leaf.levels[a.keep - 1];
                    level.max == Some(level.min)
                })
        };
        let clash = |a: &Step, b: &Step| a.to != b.to && !excludes(a, b) && !excludes(b, a);
        let mut named: BTreeMap<&Name, Vec<&Step>> = BTreeMap::new();
        let mut wildcards = Vec::new();
        for step in steps {
            match &self.leaves[step.to].term {
                Term::Element(name, _) => {
                    let same = named.entry(name).or_default();
                    if same.iter().any(|other| clash(step, other)) {
                        return Err(format!("two particles take the element {name}"));
                    }
                    same.push(step);
                }
                Term::Any(_) => wildcards.push(step),
            }
        }
        for (index, wildcard) in wildcards.iter().enumerate() {
            // Any two wildcards of this language share a namespace.
            if wildcards[..index].iter().any(|o| clash(wildcard, o)) {
                return Err("two wildcards take one element".to_owned());
            }
            for (name, same) in &named {
                if self.leaves[wildcard.to].term.takes(name)
                    && same.iter().any(|o| clash(wildcard, o))
                {
                    return Err(format!("an element and a wildcard take {name}"));
                }
            }
        }
        Ok(())
    }

    /// Calls `found` with each position and counters that may come next.
    fn next(&self, state: &State, name: Option<&Name>, mut found: impl FnMut(usize, Vec<u32>)) {
        let wanted = |to: usize| name.is_none_or(|name| self.leaves[to].term.takes(name));
        let Some(at) = state.at else {
            for &to in self.first.iter().filter(|&&to| wanted(to)) {
                found(to, vec![1; self.leaves[to].levels.len()]);
            }
            return;
        };
        let leaf = &self.leaves[at];
        for step in leaf.follow.iter().filter(|step| wanted(step.to)) {
            for counters in &state.counters {
                if !leaf.done(counters, step.keep) {
                    continue;
                }
                let mut next = counters[..step.keep].to_vec();
                if step.repeat {
                    let level = leaf.levels[step.keep - 1];
                    let count = &mut next[step.keep - 1];
                    match level.max {
                        Some(max) if *count >= max => continue,
                        Some(_) => *count += 1,
                        // Without a maximum, counts past the minimum are alike.
                        None => *count = (*count + 1).min(level.min.max(1)),
                    }
                }
                next.resize(self.leaves[step.to].levels.len(), 1);
                found(step.to, next);
            }
        }
    }

    /// The most counts a walk follows side by side at one position, from the bounds alone.
    /// There is one where the particles counting inside the outermost have fixed bounds;
    /// otherwise each count below its minimum is one of its own.
    pub(crate) fn counts(&self) -> u64 {
        let of = |leaf: &Leaf| {
            let counting = || leaf.levels.iter().filter(|level| level.max != Some(1));
            if counting().skip(1).all(|level| level.max == Some(level.min)) {
                return 1;
            }
            counting().fold(1u64, |counts, level| {
                counts.saturating_mul(level.min.max(1).into())
            })
        };
        self.leaves.iter().map(of).max().unwrap_or(1)
    }

    /// Takes a child of that name, or leaves `state` as it is.
    ///
    /// The counters kept are those no others cover. The schema bounds their number, not the
    /// document, and [`counts`](Self::counts) is held under
    /// [`Limits::max_counters`](crate::Limits::max_counters).
    pub(crate) fn take(&self, state: &mut State, name: &Name) -> Option<&Term> {
        let mut at = None;
        let mut counters: Vec<Vec<u32>> = Vec::new();
        self.next(state, Some(name), |to, next| {
            let leaf = &self.leaves[to];
            if counters.iter().any(|c| covers(&leaf.levels, c, &next)) {
                return;
            }
            counters.retain(|c| !covers(&leaf.levels, &next, c));
            counters.push(next);
            at = Some(to);
        });
        let at = at?;
        *state = State {
            at: Some(at),
            counters,
        };
        Some(&self.leaves[at].term)
    }

    pub(crate) fn may_end(&self, state: &State) -> bool {
        state.at.map_or(self.nullable, |at| {
            let leaf = &self.leaves[at];
            leaf.last && state.counters.iter().any(|c| leaf.done(c, 0))
        })
    }

    pub(crate) fn may_continue(&self, state: &State) -> bool {
        let mut any = false;
        self.next(state, None, |_, _| any = true);
        any
    }

    /// The count, minimum and maximum of the particle the last child went to, where it is one
    /// that counts: a bound of two or more.
    pub(crate) fn occurrence(&self, state: &State) -> Option<(u32, u32, Option<u32>)> {
        if !self.counted {
            return None;
        }
        let levels = &self.leaves[state.at?].levels;
        let index = levels.iter().position(|l| l.max != Some(1))?;
        let Level { min, max } = levels[index];
        (min >= 2 || max.is_some_and(|max| max >= 2)).then(|| (state.counters[0][index], min, max))
    }
}

fn plain(members: &[Node]) -> bool {
    match members {
        [] => true,
        [one] => {
            matches!(one.term, NodeTerm::Element(_) | NodeTerm::Any(_))
                && one.min == 1
                && one.max == Some(1)
        }
        _ => false,
    }
}
