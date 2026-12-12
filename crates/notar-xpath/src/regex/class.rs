//! Character classes as sorted codepoint range lists, and the classes the dialect names.

use std::cmp::Ordering;

use super::tables::{BLOCKS, CASE_VARIANTS, CATEGORIES};
use crate::Error;

/// The last codepoint; the surrogate range is part of the classes but no `char` is in it.
const LAST: u32 = 0x10FFFF;

/// The categories `\p{..}` names, besides the one-letter groups; `Cs` is not among them.
const CATEGORY_NAMES: [&str; 29] = [
    "Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl", "No", "Pc", "Pd", "Ps", "Pe", "Pi",
    "Pf", "Po", "Zs", "Zl", "Zp", "Sm", "Sc", "Sk", "So", "Cc", "Cf", "Co", "Cn",
];
const CATEGORY_GROUPS: [u8; 7] = *b"LMNPZSC";

/// The XML 1.0 `NameStartChar` production, `:` included.
const NAME_START: [(u32, u32); 16] = [
    (0x3A, 0x3A),
    (0x41, 0x5A),
    (0x5F, 0x5F),
    (0x61, 0x7A),
    (0xC0, 0xD6),
    (0xD8, 0xF6),
    (0xF8, 0x2FF),
    (0x370, 0x37D),
    (0x37F, 0x1FFF),
    (0x200C, 0x200D),
    (0x2070, 0x218F),
    (0x2C00, 0x2FEF),
    (0x3001, 0xD7FF),
    (0xF900, 0xFDCF),
    (0xFDF0, 0xFFFD),
    (0x10000, 0xEFFFF),
];
/// What `NameChar` adds to `NameStartChar`.
const NAME_EXTRA: [(u32, u32); 5] = [
    (0x2D, 0x2E),
    (0x30, 0x39),
    (0xB7, 0xB7),
    (0x300, 0x36F),
    (0x203F, 0x2040),
];

/// A set of codepoints as sorted, disjoint ranges that never touch.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CharClass {
    ranges: Vec<(u32, u32)>,
}

impl CharClass {
    /// The class of the given inclusive ranges, in any order, overlapping or touching.
    pub(crate) fn from_ranges(ranges: impl IntoIterator<Item = (u32, u32)>) -> Self {
        let mut ranges: Vec<(u32, u32)> = ranges.into_iter().collect();
        ranges.sort_unstable();
        let mut merged: Vec<(u32, u32)> = Vec::with_capacity(ranges.len());
        for (lo, hi) in ranges {
            match merged.last_mut() {
                Some(last) if lo <= last.1.saturating_add(1) => last.1 = last.1.max(hi),
                _ => merged.push((lo, hi)),
            }
        }
        Self { ranges: merged }
    }

    /// The ranges, sorted, disjoint and never touching.
    #[cfg(test)]
    pub(crate) fn ranges(&self) -> &[(u32, u32)] {
        &self.ranges
    }

    /// Whether `c` is in the class.
    pub(crate) fn contains(&self, c: char) -> bool {
        let c = u32::from(c);
        self.ranges
            .binary_search_by(|&(lo, hi)| match (lo <= c, c <= hi) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Less,
                (false, _) => Ordering::Greater,
            })
            .is_ok()
    }

    /// The codepoints in this class or in `other`.
    pub(crate) fn union(&self, other: &Self) -> Self {
        Self::from_ranges(self.ranges.iter().chain(&other.ranges).copied())
    }

    /// The codepoints in this class and not in `other`.
    pub(crate) fn subtract(&self, other: &Self) -> Self {
        let mut ranges = Vec::new();
        let mut first = 0;
        for &(mut lo, hi) in &self.ranges {
            while other.ranges.get(first).is_some_and(|r| r.1 < lo) {
                first += 1;
            }
            for &(cut_lo, cut_hi) in other.ranges[first..].iter().take_while(|r| r.0 <= hi) {
                if cut_lo > lo {
                    ranges.push((lo, cut_lo - 1));
                }
                lo = lo.max(cut_hi + 1);
            }
            if lo <= hi {
                ranges.push((lo, hi));
            }
        }
        Self { ranges }
    }

    /// Every codepoint not in this class.
    pub(crate) fn complement(&self) -> Self {
        Self::all().subtract(self)
    }

    /// This class with the case variants of every codepoint in it.
    pub(crate) fn case_closed(&self) -> Self {
        let variants = self.ranges.iter().flat_map(|&(lo, hi)| {
            let start = CASE_VARIANTS.partition_point(|&(c, _)| c < lo);
            let end = CASE_VARIANTS.partition_point(|&(c, _)| c <= hi);
            CASE_VARIANTS[start..end].iter().map(|&(_, v)| (v, v))
        });
        Self::from_ranges(self.ranges.iter().copied().chain(variants))
    }

    fn all() -> Self {
        Self {
            ranges: vec![(0, LAST)],
        }
    }
}

/// The case variants of `c`, `c` itself not among them: the characters whose lower case or upper
/// case equals that of `c`, by the simple case mappings.
pub(crate) fn case_variants(c: char) -> impl Iterator<Item = char> {
    let c = u32::from(c);
    let start = CASE_VARIANTS.partition_point(|&(first, _)| first < c);
    CASE_VARIANTS[start..]
        .iter()
        .take_while(move |&&(first, _)| first == c)
        .filter_map(|&(_, variant)| char::from_u32(variant))
}

/// The class `\p{name}` stands for: a general category, a one-letter category group, or `Is`
/// and a block name, which may hold spaces.
///
/// # Errors
///
/// [`InvalidRegex`](Error::InvalidRegex) for any other name.
pub(crate) fn property(name: &str) -> Result<CharClass, Error> {
    if let Some(block) = name.strip_prefix("Is") {
        let block: String = block.chars().filter(|&c| c != ' ').collect();
        let ranges = BLOCKS
            .iter()
            .filter(|&&(known, ..)| known == block)
            .map(|&(_, lo, hi)| (lo, hi))
            .collect::<Vec<_>>();
        return match ranges.is_empty() {
            true => Err(Error::InvalidRegex),
            false => Ok(CharClass::from_ranges(ranges)),
        };
    }
    let known = match name.as_bytes() {
        [group] => CATEGORY_GROUPS.contains(group),
        _ => CATEGORY_NAMES.contains(&name),
    };
    if !known {
        return Err(Error::InvalidRegex);
    }
    let prefix = name.as_bytes();
    Ok(CharClass::from_ranges(
        CATEGORIES
            .iter()
            .filter(|&&(_, _, category)| category.starts_with(prefix))
            .map(|&(lo, hi, _)| (lo, hi)),
    ))
}

/// `\d`: the decimal digits, `\p{Nd}`.
pub(crate) fn digit() -> CharClass {
    property("Nd").expect("`Nd` is a category name")
}

/// `\w`: every character except the punctuation, separators and other characters.
pub(crate) fn word() -> CharClass {
    ["P", "Z", "C"]
        .iter()
        .map(|name| property(name).expect("a category group name"))
        .fold(CharClass::default(), |all, group| all.union(&group))
        .complement()
}

/// `\s`: space, tab, line feed and carriage return.
pub(crate) fn space() -> CharClass {
    CharClass::from_ranges([(0x9, 0xA), (0xD, 0xD), (0x20, 0x20)])
}

/// `\i`: the XML 1.0 name start characters, `:` included.
pub(crate) fn name_start() -> CharClass {
    CharClass::from_ranges(NAME_START)
}

/// `\c`: the XML 1.0 name characters, `:` included.
pub(crate) fn name_char() -> CharClass {
    CharClass::from_ranges(NAME_START.into_iter().chain(NAME_EXTRA))
}

/// `.`: every character, or with `dot_all` only those but line feed and carriage return.
pub(crate) fn dot(dot_all: bool) -> CharClass {
    match dot_all {
        true => CharClass::all(),
        false => CharClass::all().subtract(&CharClass::from_ranges([(0xA, 0xA), (0xD, 0xD)])),
    }
}
