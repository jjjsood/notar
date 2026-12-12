use proptest::prelude::*;

use super::*;
use crate::Error;

fn flags(text: &str) -> Result<Flags, Error> {
    Flags::parse(text)
}

#[test]
fn regex_flags_error_codes() {
    assert_eq!(Error::InvalidRegexFlags.code(), Some("FORX0001"));
    assert_eq!(Error::InvalidRegex.code(), Some("FORX0002"));
}

proptest! {
    #[test]
    fn regex_flags_accepts_every_string_over_smixq(text in "[smixq]{0,12}", semicolon in any::<bool>()) {
        let text = if semicolon { format!("{text};") } else { text };
        prop_assert!(flags(&text).is_ok(), "{text:?}");
    }

    #[test]
    fn regex_flags_refuses_any_other_character(
        before in "[smixq]{0,6}",
        other in any::<char>().prop_filter("a flag", |c| !"smixq;".contains(*c)),
        after in "[smixq]{0,6}",
    ) {
        prop_assert_eq!(flags(&format!("{before}{other}{after}")).err(), Some(Error::InvalidRegexFlags));
    }

    #[test]
    fn regex_flags_semicolon_only_last(before in "[smixq]{0,6}", after in "[smixq;]{1,6}") {
        prop_assert_eq!(flags(&format!("{before};{after}")).err(), Some(Error::InvalidRegexFlags));
    }
}

#[test]
fn regex_flags_set_the_flags_they_name() {
    let f = flags("six").unwrap();
    assert!(f.dot_all && f.case_blind && f.strip_space && !f.multi_line && !f.literal);
    let f = flags("m;").unwrap();
    assert!(f.multi_line && !f.dot_all && !f.case_blind && !f.strip_space);
    assert_eq!(flags("").unwrap(), flags(";").unwrap());
}

#[test]
fn regex_flags_literal_overrides_x_m_s() {
    let f = flags("qxmsi").unwrap();
    assert!(f.literal && f.case_blind && !f.strip_space && !f.multi_line && !f.dot_all);
}

#[test]
fn regex_flags_rows_the_recording_names() {
    for ok in ["ii", "si", "", ";"] {
        assert!(flags(ok).is_ok(), "{ok:?}");
    }
    for bad in ["z", "I", " i", "j", ";j", ";;", "i ;", ";i"] {
        assert_eq!(flags(bad).err(), Some(Error::InvalidRegexFlags), "{bad:?}");
    }
}

mod classes {
    use proptest::prelude::*;

    use crate::Error;
    use crate::regex::class::{self, CharClass};

    fn has(class: &CharClass, c: char) -> bool {
        class.contains(c)
    }

    fn model(universe: u32, ranges: &[(u32, u32)]) -> Vec<bool> {
        (0..universe)
            .map(|c| ranges.iter().any(|&(lo, hi)| lo <= c && c <= hi))
            .collect()
    }

    fn small_ranges() -> impl Strategy<Value = Vec<(u32, u32)>> {
        prop::collection::vec((0..120u32, 0..12u32), 0..8)
            .prop_map(|v| v.into_iter().map(|(lo, len)| (lo, lo + len)).collect())
    }

    fn agrees(class: &CharClass, expected: &[bool]) -> Result<(), TestCaseError> {
        for (c, want) in expected.iter().enumerate() {
            prop_assert_eq!(
                class.contains(char::from_u32(c as u32).unwrap()),
                *want,
                "at {}",
                c
            );
        }
        for pair in class.ranges().windows(2) {
            prop_assert!(
                pair[0].1 + 1 < pair[1].0,
                "not sorted and merged: {:?}",
                class.ranges()
            );
        }
        Ok(())
    }

    proptest! {
        #[test]
        fn regex_class_membership_set_operations(a in small_ranges(), b in small_ranges()) {
            let (x, y) = (CharClass::from_ranges(a.clone()), CharClass::from_ranges(b.clone()));
            let (ma, mb) = (model(140, &a), model(140, &b));
            agrees(&x, &ma)?;
            agrees(&x.union(&y), &ma.iter().zip(&mb).map(|(p, q)| *p || *q).collect::<Vec<_>>())?;
            agrees(&x.subtract(&y), &ma.iter().zip(&mb).map(|(p, q)| *p && !*q).collect::<Vec<_>>())?;
            agrees(&x.complement(), &ma.iter().map(|p| !*p).collect::<Vec<_>>())?;
            let last = char::MAX;
            prop_assert!(x.complement().contains(last) != x.contains(last));
            prop_assert_eq!(x.complement().complement(), x);
        }
    }

    #[test]
    fn regex_class_membership_escapes() {
        let digit = class::digit();
        assert!(has(&digit, '5') && has(&digit, '\u{663}') && !has(&digit, 'a'));
        let word = class::word();
        assert!(has(&word, 'a') && has(&word, '\u{E9}') && has(&word, '5'));
        assert!(!has(&word, '_') && !has(&word, ' ') && !has(&word, '-') && !has(&word, '\u{A0}'));
        let space = class::space();
        assert!(" \t\n\r".chars().all(|c| has(&space, c)));
        assert!(!has(&space, '\u{A0}') && !has(&space, 'a') && !has(&space, '\u{B}'));
        let dot = class::dot(false);
        assert!(has(&dot, 'a') && has(&dot, '\u{1F600}') && !has(&dot, '\n') && !has(&dot, '\r'));
        let dot_all = class::dot(true);
        assert!(has(&dot_all, '\n') && has(&dot_all, '\r'));
        let (start, name) = (class::name_start(), class::name_char());
        assert!(has(&start, 'a') && has(&start, '_') && has(&start, ':') && !has(&start, '1'));
        assert!(has(&name, '1') && has(&name, '-') && has(&name, '.') && !has(&name, ' '));
    }

    #[test]
    fn regex_class_membership_name_classes_equal_notar_xml() {
        let (start, name) = (class::name_start(), class::name_char());
        for c in (0..=0x10FFFFu32).filter_map(char::from_u32) {
            assert_eq!(
                start.contains(c),
                notar_xml::is_name_start(c),
                "\\i at {:X}",
                c as u32
            );
            assert_eq!(
                name.contains(c),
                notar_xml::is_name_char(c),
                "\\c at {:X}",
                c as u32
            );
        }
    }

    #[test]
    fn regex_class_membership_properties() {
        let prop = |name: &str, c: char| class::property(name).unwrap().contains(c);
        assert!(prop("L", 'a') && prop("L", '\u{4E00}') && !prop("L", '1'));
        assert!(prop("Lu", 'A') && !prop("Lu", 'a') && prop("Ll", 'a'));
        assert!(prop("Sc", '\u{20AC}') && prop("So", '\u{1F600}') && prop("Nd", '\u{663}'));
        assert!(prop("IsBasicLatin", 'a') && !prop("IsBasicLatin", '\u{E9}'));
        assert!(prop("IsLatin-1Supplement", '\u{E9}') && !prop("IsLatin-1Supplement", 'a'));
        assert!(prop("IsGreek", '\u{3B1}') && prop("IsGreekandCoptic", '\u{3B1}'));
        assert!(prop("Is BasicLatin", 'a'));
        assert!(!prop("IsSupplementaryPrivateUseArea-A", '\u{1F600}'));
        assert!(prop("IsSupplementaryPrivateUseArea-A", '\u{F0000}'));
        assert!(prop("IsCombiningDiacriticalMarks", '\u{301}'));
        assert!(prop("IsPrivateUse", '\u{F0000}') && prop("IsPrivateUse", '\u{E000}'));
        assert!(prop("IsPrivateUse", '\u{10FFFF}') && !prop("IsPrivateUse", 'a'));
        assert!(
            prop("IsCombiningMarksforSymbols", '\u{20D0}')
                && prop("IsCyrillicSupplementary", '\u{500}')
        );
    }

    #[test]
    fn regex_class_membership_property_names() {
        for name in ["L", "M", "N", "P", "Z", "S", "C"] {
            assert!(class::property(name).is_ok(), "{name}");
        }
        for name in [
            "Lu", "Ll", "Lt", "Lm", "Lo", "Mn", "Mc", "Me", "Nd", "Nl", "No", "Pc", "Pd", "Ps",
            "Pe", "Pi", "Pf", "Po", "Zs", "Zl", "Zp", "Sm", "Sc", "Sk", "So", "Cc", "Cf", "Co",
            "Cn",
        ] {
            assert!(class::property(name).is_ok(), "{name}");
        }
        for name in [
            "",
            "Foo",
            "IsLatin",
            "isbasiclatin",
            "IsNoSuchBlock",
            "Cs",
            "l",
            "LU",
            " L",
            "L ",
            "Is",
            "IsbasicLatin",
        ] {
            assert_eq!(
                class::property(name).err(),
                Some(Error::InvalidRegex),
                "{name:?}"
            );
        }
    }

    #[test]
    fn regex_unicode_version_edges_categories() {
        let category = |name: &str, c: char| class::property(name).unwrap().contains(c);
        for (name, c) in [
            ("Sc", '\u{20BA}'),
            ("Cn", '\u{61C}'),
            ("Zs", '\u{180E}'),
            ("Cf", '\u{604}'),
            ("Cn", '\u{605}'),
            ("Cn", '\u{20BB}'),
            ("So", '\u{1F600}'),
        ] {
            assert!(category(name, c), "{name} at {:X}", c as u32);
        }
        assert!(!category("Cf", '\u{180E}') && !category("Sc", '\u{20BB}'));
    }

    #[test]
    fn regex_unicode_version_edges_blocks() {
        for name in [
            "ArabicExtended-A",
            "SundaneseSupplement",
            "MeeteiMayekExtensions",
            "MeroiticHieroglyphs",
            "MeroiticCursive",
            "SoraSompeng",
            "Chakma",
            "Sharada",
            "Takri",
            "Miao",
            "ArabicMathematicalAlphabeticSymbols",
        ] {
            assert_eq!(
                class::property(&format!("Is{name}")).err(),
                Some(Error::InvalidRegex),
                "{name}"
            );
        }
        for name in [
            "Greek",
            "CombiningMarksforSymbols",
            "CyrillicSupplementary",
            "PrivateUse",
        ] {
            assert!(class::property(&format!("Is{name}")).is_ok(), "{name}");
        }
    }

    #[test]
    fn regex_case_variants_of_characters() {
        let variants = |c: char| {
            let mut all: Vec<char> = class::case_variants(c).collect();
            all.sort();
            all
        };
        assert_eq!(variants('k'), ['K', '\u{212A}']);
        assert_eq!(variants('K'), ['k', '\u{212A}']);
        assert_eq!(variants('\u{212A}'), ['K', 'k']);
        assert!(variants('i').contains(&'\u{130}') && variants('I').contains(&'i'));
        for none in ['\u{DF}', '\u{1E9E}', '1', '\u{1F600}'] {
            assert_eq!(variants(none), [], "{none:?}");
        }
    }

    #[test]
    fn regex_case_variants_table() {
        use crate::regex::tables::CASE_VARIANTS;

        let mut firsts: Vec<u32> = CASE_VARIANTS.iter().map(|&(c, _)| c).collect();
        firsts.dedup();
        assert_eq!(firsts.len(), 2089);
        assert!(CASE_VARIANTS.windows(2).all(|w| w[0] < w[1]));
        // symmetric: a variant of a character has that character as a variant
        assert!(
            CASE_VARIANTS
                .iter()
                .all(|&(c, v)| CASE_VARIANTS.binary_search(&(v, c)).is_ok())
        );
    }

    #[test]
    fn regex_case_variants_of_classes() {
        let closed = CharClass::from_ranges([(u32::from('A'), u32::from('Z'))]).case_closed();
        assert!(
            has(&closed, 'a')
                && has(&closed, 'z')
                && has(&closed, '\u{212A}')
                && has(&closed, '\u{130}')
        );
        assert!(!has(&closed, '1') && !has(&closed, '\u{DF}'));
        let sharp = CharClass::from_ranges([(0xDF, 0xDF)]).case_closed();
        assert_eq!(sharp.ranges(), [(0xDF, 0xDF)]);
        assert!(!has(&class::property("Lu").unwrap(), 'a'));
    }
}

mod programs {
    use proptest::prelude::*;

    use super::{CHARACTER_ROWS, COMPILE_ROWS};
    use crate::regex::class;
    use crate::regex::{Inst, MAX_PATTERN_LEN, MAX_PROGRAM_LEN, Program, compile};
    use crate::{Error, MAX_DEPTH};

    fn program(pattern: &str, flags: &str) -> Program {
        let program =
            compile(pattern, flags).unwrap_or_else(|e| panic!("{pattern:?} {flags:?}: {e}"));
        well_formed(&program);
        program
    }

    fn insts(pattern: &str) -> Vec<Inst> {
        program(pattern, "").insts
    }

    fn code(pattern: &str, flags: &str) -> Option<&'static str> {
        compile(pattern, flags)
            .err()
            .map(|e| e.code().expect("a regex error has a code"))
    }

    fn lands(at: usize, offset: i32, len: usize) -> bool {
        usize::try_from(at as i64 + i64::from(offset)).is_ok_and(|target| target < len)
    }

    /// Every jump lands inside the program and every index is in range.
    fn well_formed(p: &Program) {
        let len = p.insts.len();
        assert_eq!(p.insts.last(), Some(&Inst::Match));
        for (at, inst) in p.insts.iter().enumerate() {
            let ok = match *inst {
                Inst::Split { first, second } => lands(at, first, len) && lands(at, second, len),
                Inst::Jump(offset) => lands(at, offset, len),
                Inst::EmptyCheck { mark, exit } => mark < p.marks && lands(at, exit, len),
                Inst::CountLoop {
                    body,
                    counter,
                    min,
                    max,
                    ..
                } => {
                    lands(at, body, len)
                        && counter < p.counters
                        && min >= 1
                        && max.is_none_or(|m| m >= min)
                }
                Inst::CountStart { counter } => counter < p.counters,
                Inst::Mark(mark) => mark < p.marks,
                Inst::Class(index) => index < p.classes.len(),
                Inst::Save(slot) => slot < 2 * (p.groups + 1),
                Inst::BackRef { group, .. } => (1..=p.groups).contains(&group),
                _ => true,
            };
            assert!(ok, "instruction {at} {inst:?} of {:?}", p.insts);
        }
        assert_eq!(p.memoizable, !p.has_backreference && p.counters == 0);
    }

    #[test]
    fn regex_compile_matches_saxon() {
        let mut differences = Vec::new();
        for &(id, pattern, flags, expected) in COMPILE_ROWS {
            // Saxon takes the Java-regex flag `j` after `;`; this engine refuses it.
            let expected = if matches!(id, "flag-40" | "flag-41") {
                "FORX0001"
            } else {
                expected
            };
            let actual = code(pattern, flags).unwrap_or("");
            if actual != expected {
                differences.push(format!(
                    "{id} {pattern:?} {flags:?}: expected {expected:?}, got {actual:?}"
                ));
            }
        }
        assert!(
            differences.is_empty(),
            "{} rows differ:\n{}",
            differences.len(),
            differences.join("\n")
        );
    }

    #[test]
    fn regex_class_membership_recorded_rows() {
        let mut differences = Vec::new();
        for &(id, pattern, flags, input, expected) in CHARACTER_ROWS {
            let p = program(pattern, flags);
            let mut consumers = p
                .insts
                .iter()
                .filter(|i| matches!(i, Inst::Char(_) | Inst::Class(_)));
            let (Some(only), None) = (consumers.next(), consumers.next()) else {
                panic!(
                    "{id} {pattern:?}: not one consuming instruction in {:?}",
                    p.insts
                );
            };
            let actual = match *only {
                Inst::Char(c) => c == input,
                Inst::Class(index) => p.classes[index].contains(input),
                _ => unreachable!(),
            };
            if actual != expected {
                differences.push(format!(
                    "{id} {pattern:?} on {input:?}: expected {expected}, got {actual}"
                ));
            }
        }
        assert!(
            differences.is_empty(),
            "{} rows differ:\n{}",
            differences.len(),
            differences.join("\n")
        );
    }

    #[test]
    fn regex_class_membership_dot_and_anchors() {
        let p = program("^.$", "s");
        assert_eq!(
            p.insts,
            [Inst::TextStart, Inst::Class(0), Inst::TextEnd, Inst::Match]
        );
        assert!(p.classes[0].contains('\n') && p.classes[0].contains('\r'));
        let p = program("^.$", "m");
        assert_eq!(
            p.insts,
            [Inst::LineStart, Inst::Class(0), Inst::LineEnd, Inst::Match]
        );
        assert!(
            !p.classes[0].contains('\n')
                && !p.classes[0].contains('\r')
                && p.classes[0].contains('x')
        );
        assert_eq!(program(".", "").classes[0], class::dot(false));
    }

    #[test]
    fn regex_compile_shapes() {
        use Inst::*;
        assert_eq!(insts(""), [Match]);
        assert_eq!(insts("ab"), [Char('a'), Char('b'), Match]);
        assert_eq!(
            insts("a|b"),
            [
                Split {
                    first: 1,
                    second: 3
                },
                Char('a'),
                Jump(2),
                Char('b'),
                Match
            ]
        );
        assert_eq!(
            insts("a|b|c"),
            [
                Split {
                    first: 1,
                    second: 3
                },
                Char('a'),
                Jump(5),
                Split {
                    first: 1,
                    second: 3
                },
                Char('b'),
                Jump(2),
                Char('c'),
                Match
            ]
        );
        assert_eq!(
            insts("a?"),
            [
                Split {
                    first: 1,
                    second: 2
                },
                Char('a'),
                Match
            ]
        );
        assert_eq!(
            insts("a??"),
            [
                Split {
                    first: 2,
                    second: 1
                },
                Char('a'),
                Match
            ]
        );
        assert_eq!(
            insts("a*"),
            [
                Split {
                    first: 1,
                    second: 3
                },
                Char('a'),
                Jump(-2),
                Match
            ]
        );
        assert_eq!(
            insts("a*?"),
            [
                Split {
                    first: 3,
                    second: 1
                },
                Char('a'),
                Jump(-2),
                Match
            ]
        );
        assert_eq!(
            insts("a+"),
            [
                Char('a'),
                Split {
                    first: -1,
                    second: 1
                },
                Match
            ]
        );
        assert_eq!(
            insts("a+?"),
            [
                Char('a'),
                Split {
                    first: 1,
                    second: -1
                },
                Match
            ]
        );
        assert_eq!(insts("(a)"), [Save(2), Char('a'), Save(3), Match]);
        assert_eq!(insts("(?:a)"), [Char('a'), Match]);
        assert_eq!(insts("()"), [Save(2), Save(3), Match]);
        assert_eq!(
            insts("a|"),
            [
                Split {
                    first: 1,
                    second: 3
                },
                Char('a'),
                Jump(1),
                Match
            ]
        );
        assert_eq!(
            insts("|a"),
            [
                Split {
                    first: 1,
                    second: 2
                },
                Jump(2),
                Char('a'),
                Match
            ]
        );
        assert_eq!(insts("^a$"), [TextStart, Char('a'), TextEnd, Match]);
        assert_eq!(
            program("^a$", "m").insts,
            [LineStart, Char('a'), LineEnd, Match]
        );
        let p = program("(a)(?:b)(c)", "");
        assert_eq!(
            (p.groups, p.has_backreference, p.memoizable),
            (2, false, true)
        );
        assert_eq!((p.marks, p.counters), (0, 0));
    }

    #[test]
    fn regex_compile_empty_iteration_guard() {
        use Inst::*;
        let body = [
            Save(2),
            Split {
                first: 1,
                second: 2,
            },
            Char('a'),
            Save(3),
        ];
        let star = [
            vec![
                Split {
                    first: 1,
                    second: 8,
                },
                Mark(0),
            ],
            body.to_vec(),
            vec![EmptyCheck { mark: 0, exit: 2 }, Jump(-7), Match],
        ];
        assert_eq!(insts("(a?)*"), star.concat());
        let plus = [
            vec![Mark(0)],
            body.to_vec(),
            vec![
                EmptyCheck { mark: 0, exit: 2 },
                Split {
                    first: -6,
                    second: 1,
                },
                Match,
            ],
        ];
        assert_eq!(insts("(a?)+"), plus.concat());
        assert_eq!(program("(a?)*", "").marks, 1);
        assert_eq!(program("a*", "").marks, 0);
        // an anchor matches the empty string too
        assert_eq!(program("^*", "").marks, 1);
        assert_eq!(program("(a|)+", "").marks, 1);
        assert_eq!(program("(a|b)+", "").marks, 0);
    }

    #[test]
    fn regex_counted_repeat_unrolls_within_the_cap() {
        use Inst::*;
        assert_eq!(insts("a{3}"), [Char('a'), Char('a'), Char('a'), Match]);
        assert_eq!(
            insts("a{2,}"),
            [
                Char('a'),
                Char('a'),
                Split {
                    first: -1,
                    second: 1
                },
                Match
            ]
        );
        assert_eq!(
            insts("a{2,4}"),
            [
                Char('a'),
                Char('a'),
                Split {
                    first: 1,
                    second: 4
                },
                Char('a'),
                Split {
                    first: 1,
                    second: 2
                },
                Char('a'),
                Match
            ]
        );
        assert_eq!(
            insts("a{0,2}"),
            [
                Split {
                    first: 1,
                    second: 4
                },
                Char('a'),
                Split {
                    first: 1,
                    second: 2
                },
                Char('a'),
                Match
            ]
        );
        assert_eq!(
            insts("a{1,2}?"),
            [
                Char('a'),
                Split {
                    first: 2,
                    second: 1
                },
                Char('a'),
                Match
            ]
        );
        assert_eq!(insts("a{1}"), insts("a"));
        assert_eq!(insts("a{0}"), [Match]);
        assert_eq!(insts("a{0,1}"), insts("a?"));
        assert_eq!(insts("a{0,}"), insts("a*"));
        assert_eq!(insts("a{1,}"), insts("a+"));
        let p = program("(a){0}", "");
        assert_eq!((p.insts, p.groups), (vec![Match], 1));
        for pattern in ["a{3}", "(ab){2,5}", "a{0,9}?", "(a|b){4,}"] {
            let p = program(pattern, "");
            assert!(p.memoizable && p.counters == 0, "{pattern}");
            assert!(
                !p.insts
                    .iter()
                    .any(|i| matches!(i, CountStart { .. } | CountLoop { .. })),
                "{pattern}"
            );
        }
        // a back-reference makes the program non-memoizable, whatever the repeats
        let p = program("(a)\\1a{3}", "");
        assert!(!p.memoizable && p.has_backreference && p.counters == 0);
    }

    #[test]
    fn regex_counted_repeat_loops_past_the_cap() {
        use Inst::*;
        let max = i32::MAX as u32;
        let p = program("a{2147483647}", "");
        assert_eq!(
            p.insts,
            [
                CountStart { counter: 0 },
                Char('a'),
                CountLoop {
                    counter: 0,
                    min: max,
                    max: Some(max),
                    greedy: true,
                    body: -1
                },
                Match
            ]
        );
        assert!(!p.memoizable && p.counters == 1 && !p.has_backreference);
        assert_eq!(
            insts("a{0,2147483647}"),
            [
                Split {
                    first: 1,
                    second: 4
                },
                CountStart { counter: 0 },
                Char('a'),
                CountLoop {
                    counter: 0,
                    min: 1,
                    max: Some(max),
                    greedy: true,
                    body: -1
                },
                Match
            ]
        );
        let p = program("(ab){100000,}", "");
        assert!(p.insts.len() < 10 && !p.memoizable);
        assert!(p.insts.contains(&CountLoop {
            counter: 0,
            min: 100_000,
            max: None,
            greedy: true,
            body: -4
        }));
        let p = program("a{70000}?", "");
        assert!(p.insts.contains(&CountLoop {
            counter: 0,
            min: 70_000,
            max: Some(70_000),
            greedy: false,
            body: -1
        }));
        assert!(!p.memoizable);
        // the loop of a body that matches the empty string stops on an empty iteration
        let p = program("(a?){100000,}", "");
        assert!(
            p.insts.iter().any(|i| matches!(i, EmptyCheck { .. })) && p.marks == 1 && !p.memoizable
        );
    }

    #[test]
    fn regex_counted_repeat_cap_boundary() {
        let fits = program("a{65535}", "");
        assert_eq!(fits.insts.len(), MAX_PROGRAM_LEN);
        assert!(fits.memoizable && fits.counters == 0);
        let over = program("a{65536}", "");
        assert!(over.insts.len() < 5 && !over.memoizable);
        // two repeats that each fit alone but not together: the second becomes a loop
        let p = program("a{40000}b{40000}", "");
        assert_eq!(p.counters, 1);
        assert!(p.insts.len() <= MAX_PROGRAM_LEN);
    }

    #[test]
    fn regex_counted_repeat_nested() {
        let p = program("((a{1000}){1000}){1000}", "");
        assert!(
            p.insts.len() <= MAX_PROGRAM_LEN,
            "{} instructions",
            p.insts.len()
        );
        assert!(!p.memoizable && p.counters == 2);
        let p = program("(((((a{100}){100}){100}){100}){100}){100}", "");
        assert!(
            p.insts.len() <= MAX_PROGRAM_LEN,
            "{} instructions",
            p.insts.len()
        );
    }

    #[test]
    fn regex_counted_repeat_counts() {
        assert_eq!(code("a{2147483648}", ""), Some("FORX0002"));
        assert_eq!(code("a{4294967296}", ""), Some("FORX0002"));
        assert_eq!(code("a{99999999999999999999999999}", ""), Some("FORX0002"));
        assert_eq!(code("a{2,1}", ""), Some("FORX0002"));
        assert_eq!(code("a{2147483647,2147483646}", ""), Some("FORX0002"));
        for bad in [
            "a{", "a{}", "a{,}", "a{,2}", "a{x}", "a{1", "a{1,", "a{1,2", "a{ 1 }", "a{1 ,2}",
            "a{1}{2}", "a{1}*", "a{1}?+",
        ] {
            assert_eq!(code(bad, ""), Some("FORX0002"), "{bad}");
        }
        assert_eq!(code("a{ 1 , 2 }", "x"), None);
    }

    #[test]
    fn regex_backref_compile() {
        use Inst::*;
        let p = program("(a)\\1", "");
        assert_eq!(
            p.insts,
            [
                Save(2),
                Char('a'),
                Save(3),
                BackRef {
                    group: 1,
                    case_blind: false
                },
                Match
            ]
        );
        assert!(p.has_backreference && !p.memoizable && p.groups == 1);
        let nine = "(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)";
        let p = program(&format!("{nine}\\10"), "");
        assert_eq!(
            p.insts[p.insts.len() - 2],
            BackRef {
                group: 10,
                case_blind: false
            }
        );
        assert_eq!(p.groups, 10);
        let p = program(&format!("{nine}\\11"), "");
        assert_eq!(
            p.insts[p.insts.len() - 3..],
            [
                BackRef {
                    group: 1,
                    case_blind: false
                },
                Char('1'),
                Match
            ]
        );
        assert_eq!(
            insts("(a)\\10"),
            [
                Save(2),
                Char('a'),
                Save(3),
                BackRef {
                    group: 1,
                    case_blind: false
                },
                Char('0'),
                Match
            ]
        );
        assert_eq!(program("(?:a)(b)\\1", "").groups, 1);
        assert!(program("(a)|\\1", "").has_backreference);
        assert!(program("(a)\\1{2}", "").has_backreference);
        assert!(!program("(a)", "").has_backreference && program("(a)", "").memoizable);
        for bad in [
            "(a)\\2",
            "\\1",
            "(a\\1)",
            "(?:ab)\\1",
            "\\0",
            "(a)\\0",
            "\\10",
            "((a)\\1\\3)",
            "(a)[\\1]",
            // a multi-digit reference that names a group still open
            "(a)(b)(c)(d)(e)(f)(g)(h)(i)(j\\10)",
            "(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k\\11)",
            "((((((((((.))))))))))(\\11)9",
        ] {
            assert_eq!(code(bad, ""), Some("FORX0002"), "{bad}");
        }
        // fewer groups opened than the number names: the digits split
        assert_eq!(
            insts("((a)\\21)")[4..6],
            [
                BackRef {
                    group: 2,
                    case_blind: false
                },
                Char('1')
            ]
        );
        assert!(compile("((a)\\2)\\1", "").is_ok());
        assert_eq!(
            program("(a)\\1", "i").insts[3],
            BackRef {
                group: 1,
                case_blind: true
            }
        );
    }

    #[test]
    fn regex_case_variants_literals() {
        for text in ["k", "K", "\u{212A}"] {
            let p = program(text, "i");
            assert_eq!(p.insts.len(), 2, "{text}");
            let Inst::Class(index) = p.insts[0] else {
                panic!("{text}: {:?}", p.insts)
            };
            let ranges = p.classes[index].ranges();
            assert_eq!(
                ranges,
                [(0x4B, 0x4B), (0x6B, 0x6B), (0x212A, 0x212A)],
                "{text}"
            );
        }
        assert!(program("i", "i").classes[0].contains('\u{130}'));
        assert_eq!(
            program("\u{DF}", "i").insts,
            [Inst::Char('\u{DF}'), Inst::Match]
        );
        assert_eq!(
            program("\u{1E9E}", "i").insts,
            [Inst::Char('\u{1E9E}'), Inst::Match]
        );
        assert_eq!(program("a", "").insts, [Inst::Char('a'), Inst::Match]);
        let p = program("SS", "i");
        assert_eq!(p.insts.len(), 3);
        assert!(
            p.classes
                .iter()
                .all(|c| c.contains('s') && c.contains('S') && !c.contains('\u{DF}'))
        );
        assert_eq!(program("k", "qi").classes[0].ranges().len(), 3);
    }

    #[test]
    fn regex_case_variants_classes() {
        let class = |pattern: &str| program(pattern, "i").classes.remove(0);
        let c = class("[A-Z-[IO]]");
        assert!(c.contains('a') && c.contains('z') && c.contains('\u{212A}') && c.contains('K'));
        assert!(!c.contains('i') && !c.contains('o') && !c.contains('I') && !c.contains('O'));
        let c = class("[^Q]");
        assert!(!c.contains('q') && !c.contains('Q') && c.contains('a') && c.contains('\u{1F600}'));
        let c = class("\\p{Lu}");
        assert!(c.contains('A') && !c.contains('a'));
        let c = class("[\\p{Lu}k]");
        assert!(c.contains('A') && !c.contains('a') && c.contains('K') && c.contains('\u{212A}'));
        let c = class("\\P{Lu}");
        assert!(c.contains('a') && !c.contains('A'));
        let c = class("[^\\p{Lu}]");
        assert!(c.contains('a') && !c.contains('A'));
        let c = class("\\w");
        assert_eq!(c, class::word());
        let c = class(".");
        assert_eq!(c, class::dot(false));
        assert!(!program("[a-z]", "").classes[0].contains('A'));
        assert!(program("[a-z]", "i").classes[0].contains('A'));
    }

    #[test]
    fn regex_flags_under_q() {
        use Inst::*;
        assert_eq!(
            program("a.b", "q").insts,
            [Char('a'), Char('.'), Char('b'), Match]
        );
        for text in [
            "(",
            ")",
            "[",
            "\\",
            "a{",
            "*",
            "^$",
            "\\1",
            "[a-z-[b]]",
            "(?",
            "a b",
        ] {
            let p = program(text, "q");
            assert_eq!(p.insts.len(), text.chars().count() + 1, "{text}");
            assert!(
                p.insts[..p.insts.len() - 1]
                    .iter()
                    .zip(text.chars())
                    .all(|(i, c)| *i == Char(c)),
                "{text}"
            );
            assert_eq!(p.groups, 0);
        }
        // x, m and s have no effect under q
        assert_eq!(program("a b$.", "qxms").insts, program("a b$.", "q").insts);
        assert_eq!(program("a b", "qx").insts.len(), 4);
    }

    #[test]
    fn regex_flags_under_x() {
        use Inst::*;
        assert_eq!(program("a b c", "x").insts, insts("abc"));
        assert_eq!(program(" a\tb\nc\r", "x").insts, insts("abc"));
        assert_eq!(
            insts("a b c"),
            [Char('a'), Char(' '), Char('b'), Char(' '), Char('c'), Match]
        );
        let p = program("a[ ]b", "x");
        assert!(p.classes[0].contains(' ') && p.insts.len() == 4);
        assert_eq!(code("a\\ b", "x"), Some("FORX0002"));
        assert_eq!(code("a\\ b", ""), Some("FORX0002"));
        assert_eq!(
            program("hello\\ sworld", "x").insts,
            program("hello\\sworld", "").insts
        );
        assert_eq!(program("a#b", "x").insts, insts("a#b"));
        assert_eq!(program("a{ 2 }", "x").insts, insts("a{2}"));
        assert_eq!(program("( ?: a)", "x").insts, insts("(?:a)"));
        assert_eq!(program("a | b", "x").insts, insts("a|b"));
        assert!(program("[ a - z ]", "x").classes[0].contains(' '));
        assert_eq!(code("a b", "x\u{A0}"), Some("FORX0001"));
        assert_eq!(program("a\u{A0}b", "x").insts.len(), 4);
    }

    #[test]
    fn regex_dialect_edges_saxon_accepts_and_refuses() {
        for ok in [
            "^*",
            "$?",
            "^{2}",
            "(^)*",
            "[a-z-b]",
            "[a-c-e]",
            "[\\d-a]",
            "[\\d-]",
            "[^^]",
            "[a^]",
            "[a-z-[^b]]",
            "[a-]",
            "[-a]",
            "[a-a-[a]]",
            "[\\--a]",
            "[+-\\-]",
            "(a)\\1{2}",
            "(a)*\\1",
            "[.]",
            "[$]",
            "[(]",
            "[\\r\\n\\t]",
            "[\\w-[a]]",
            "[\\i-[\\c]]",
            "(?:)",
            "\\$",
            "\\\\",
            "\\|",
            "-",
            "a-b",
            "#",
            "&&",
            "\\P{Is BasicLatin}",
            "a{1}?",
            "a{1,2}?",
            "\\r",
        ] {
            assert_eq!(code(ok, ""), None, "{ok}");
        }
        for bad in [
            "a|*",
            "[+--]",
            "[a--]",
            "[--a]",
            "[a-z-[b]c]",
            "[-[a]]",
            "[a-\\d]",
            "[a-z-[b]-[c]]",
            "[a-z-[b]",
            "}",
            "a}",
            "{",
            "\\#",
            "\\=",
            "\\@",
            "\\_",
            "\\p{ L }",
            "\\pL",
            "\\p",
            "\\p{L",
            "(?:a",
            "(?",
            "(?i:a)",
            "(",
            "a)",
            "[[a]]",
            "[a[b]]",
            "[a-z-[]]",
            "a*??",
            "a+*",
            "a?{2}",
            "[b-a]",
            "\\p{Is}",
            "\\p{IsBasicLatin ",
            "[\\p{Foo}]",
            "[\\1]",
        ] {
            assert_eq!(code(bad, ""), Some("FORX0002"), "{bad}");
        }
    }

    #[test]
    fn regex_hostile_patterns_length_and_depth() {
        assert_eq!(code(&"(".repeat(100_000), ""), Some("FORX0002"));
        assert_eq!(code(&"(".repeat(10_000), ""), Some("FORX0002"));
        assert_eq!(
            code(&format!("[{}]", "a".repeat(1_000_000)), ""),
            Some("FORX0002")
        );
        assert_eq!(code(&"a".repeat(MAX_PATTERN_LEN + 1), ""), Some("FORX0002"));
        assert_eq!(code(&"a".repeat(MAX_PATTERN_LEN), ""), None);
        assert_eq!(
            code(&"a".repeat(MAX_PATTERN_LEN + 1), "q"),
            Some("FORX0002")
        );
        let depth = MAX_DEPTH as usize;
        let nested = |n: usize| format!("{}a{}", "(".repeat(n), ")".repeat(n));
        assert_eq!(code(&nested(depth), ""), None);
        assert_eq!(code(&nested(depth + 1), ""), Some("FORX0002"));
        assert_eq!(code(&nested(depth + 1), "q"), None);
        let subtracted = |n: usize| format!("{}a{}", "[a-".repeat(n), "]".repeat(n));
        assert_eq!(code(&subtracted(depth + 1), ""), None);
        assert_eq!(code(&subtracted(depth + 2), ""), Some("FORX0002"));
        assert_eq!(code(&"[".repeat(20_000), ""), Some("FORX0002"));
        assert_eq!(code(&"(?:".repeat(10_000), ""), Some("FORX0002"));
        assert_eq!(code(&"a|".repeat(30_000), ""), None);
    }

    #[test]
    fn regex_hostile_patterns_repeated_escapes_share_one_class() {
        let p = program(&"\\w".repeat(30_000), "");
        assert_eq!((p.classes.len(), p.insts.len()), (1, 30_001));
        let p = program(&"[\\p{L}]".repeat(5_000), "");
        assert_eq!(p.classes.len(), 1);
        assert_eq!(
            program(&"\\p{Lu}\\p{Ll}".repeat(1_000), "").classes.len(),
            2
        );
    }

    #[test]
    fn regex_hostile_patterns_nested_repeats_stay_small() {
        let mut pattern = String::from("a");
        for _ in 0..90 {
            pattern = format!("({pattern}{{2,3}})");
        }
        let p = program(&pattern, "");
        assert!(
            p.insts.len() <= MAX_PROGRAM_LEN + 1_000,
            "{} instructions",
            p.insts.len()
        );
        let p = program(&format!("{}a{}", "(a*".repeat(90), ")*".repeat(90)), "");
        assert!(p.insts.len() < 2_000);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn regex_hostile_patterns_arbitrary_strings(pattern in "\\PC{0,64}", flags in "\\PC{0,4}") {
            if let Ok(p) = compile(&pattern, &flags) {
                well_formed(&p);
            }
        }

        #[test]
        fn regex_hostile_patterns_dialect_metacharacters(
            pattern in "[()\\[\\]{}|?*+.^$\\\\:\\-,0-9a-dkpPsSdDwWiIcCx&#]{0,48}",
            flags in "[smixq;]{0,3}",
        ) {
            match compile(&pattern, &flags) {
                Ok(p) => well_formed(&p),
                Err(e) => prop_assert!(matches!(e, Error::InvalidRegex | Error::InvalidRegexFlags)),
            }
        }

        #[test]
        fn regex_hostile_patterns_quantified_groups(
            body in "[a-c|()?*+]{0,12}",
            min in 0u32..5,
            extra in prop::option::of(0u32..5),
            lazy in any::<bool>(),
        ) {
            let range = match extra {
                Some(extra) => format!("{{{min},{}}}", min + extra),
                None => format!("{{{min},}}"),
            };
            let pattern = format!("({body}){range}{}", if lazy { "?" } else { "" });
            if let Ok(p) = compile(&pattern, "") {
                well_formed(&p);
            }
        }
    }
}

/// `(id, pattern, flags, error code)` of every recorded row whose verdict falls at compile time;
/// an empty code is a pattern that compiles.
const COMPILE_ROWS: &[(&str, &str, &str, &str)] = &[
    ("block-01", "\\p{IsBasicLatin}", "", ""),
    ("block-02", "\\p{IsBasicLatin}", "", ""),
    ("block-03", "\\p{IsLatin-1Supplement}", "", ""),
    ("block-04", "\\p{IsLatin-1Supplement}", "", ""),
    ("block-05", "\\p{IsGreek}", "", ""),
    ("block-06", "\\p{IsGreekandCoptic}", "", ""),
    ("block-07", "\\P{IsBasicLatin}", "", ""),
    ("block-08", "\\p{IsNoSuchBlock}", "", "FORX0002"),
    ("block-09", "\\p{isbasiclatin}", "", "FORX0002"),
    ("block-10", "\\p{Is BasicLatin}", "", ""),
    ("block-11", "\\p{IsCombiningDiacriticalMarks}", "", ""),
    ("block-12", "\\p{IsSupplementaryPrivateUseArea-A}", "", ""),
    ("block-13", "[\\p{IsBasicLatin}]", "", ""),
    ("block-14", "[^\\p{IsBasicLatin}]", "", ""),
    ("block-15", "\\P{IsBasicLatin}", "", ""),
    ("block-16", "\\p{IsBasicLatin}", "", ""),
    ("category-01", "\\p{L}", "", ""),
    ("category-02", "\\P{L}", "", ""),
    ("category-03", "\\p{Lu}", "", ""),
    ("category-04", "\\p{Lu}", "", ""),
    ("category-05", "\\p{Sc}", "", ""),
    ("category-06", "\\p{Foo}", "", "FORX0002"),
    ("category-07", "\\p{}", "", "FORX0002"),
    ("category-08", "\\p{IsLatin}", "", "FORX0002"),
    ("category-09", "\\p{So}", "", ""),
    ("category-10", "^.$", "", ""),
    ("category-11", "[\u{1F600}]", "", ""),
    ("subtract-01", "[a-z-[aeiou]]", "", ""),
    ("subtract-02", "[a-z-[aeiou]]", "", ""),
    ("subtract-03", "[a-z-[aeiou-[e]]]", "", ""),
    ("subtract-04", "[\\d-[5]]", "", ""),
    ("subtract-05", "[\\p{L}-[a-c]]", "", ""),
    ("subtract-06", "[\\p{L}-[a-c]]", "", ""),
    ("subtract-07", "[a-z-[aeiou]]", "", ""),
    ("subtract-08", "[a-z-[aeiou]]", "", ""),
    ("subtract-09", "[^a-z-[aeiou]]", "", ""),
    ("subtract-10", "[a-]", "", ""),
    ("subtract-11", "[-a]", "", ""),
    ("subtract-12", "[a\\-z]", "", ""),
    ("subtract-13", "\\-", "", ""),
    ("subtract-14", "[z-a]", "", "FORX0002"),
    ("subtract-15", "[a-a]", "", ""),
    ("subtract-16", "[a-z-[]]", "", "FORX0002"),
    ("idc-01", "\\i", "", ""),
    ("idc-02", "\\i", "", ""),
    ("idc-03", "\\i", "", ""),
    ("idc-04", "\\i", "", ""),
    ("idc-05", "\\c", "", ""),
    ("idc-06", "\\c", "", ""),
    ("idc-07", "\\c", "", ""),
    ("idc-08", "\\I", "", ""),
    ("idc-09", "\\C", "", ""),
    ("idc-10", "^\\i\\c*$", "", ""),
    ("idc-11", "^\\i\\c*$", "", ""),
    ("idc-12", "[\\i-[:]]", "", ""),
    ("idc-13", "[\\i-[:]]", "", ""),
    ("idc-14", "\\c+", "", ""),
    ("flag-01", "a.b", "", ""),
    ("flag-02", "a.b", "s", ""),
    ("flag-03", "a.b", "", ""),
    ("flag-04", "a.b", "s", ""),
    ("flag-05", ".", "", ""),
    ("flag-06", "^b$", "", ""),
    ("flag-07", "^b$", "m", ""),
    ("flag-08", "a$", "", ""),
    ("flag-09", "a$", "m", ""),
    ("flag-10", "a$", "", ""),
    ("flag-11", "a$", "m", ""),
    ("flag-12", "a$", "m", ""),
    ("flag-13", "^b", "m", ""),
    ("flag-14", "abc", "", ""),
    ("flag-15", "abc", "i", ""),
    ("flag-16", "k", "i", ""),
    ("flag-17", "SS", "i", ""),
    ("flag-18", "i", "i", ""),
    ("flag-19", "a b c", "", ""),
    ("flag-20", "a b c", "x", ""),
    ("flag-21", "a b c", "x", ""),
    ("flag-22", "a[ ]b", "x", ""),
    ("flag-23", "a\\ b", "x", "FORX0002"),
    ("flag-24", "a#comment\u{A}bc", "x", ""),
    ("flag-25", "a.b", "q", ""),
    ("flag-26", "a.b", "q", ""),
    ("flag-27", "a.b", "", ""),
    ("flag-28", "a.b", "", ""),
    ("flag-29", "a$b", "q", ""),
    ("flag-30", ".", "q", ""),
    ("flag-31", ".", "", ""),
    ("flag-32", ".", "q", ""),
    ("flag-33", "abc", "ii", ""),
    ("flag-34", "abc", "si", ""),
    ("flag-35", "abc", "", ""),
    ("flag-36", "abc", "z", "FORX0001"),
    ("flag-37", "abc", "I", "FORX0001"),
    ("flag-38", "abc", " i", "FORX0001"),
    ("flag-39", "a", "j", "FORX0001"),
    ("flag-40", "a", ";j", ""),
    ("flag-41", "(?i)a", ";j", ""),
    ("flag-42", "(?i)a", "", "FORX0002"),
    ("flag-43", "(?:a)", "", ""),
    ("flag-44", "a", ";", ""),
    ("flag-45", "b", "i", ""),
    ("flag-46", "x", "i", ""),
    ("flag-47", "b", "z", "FORX0001"),
    ("flag-48", ",", "z", "FORX0001"),
    ("backref-01", "(ab)\\1", "", ""),
    ("backref-02", "(a)(b)\\2\\1", "", ""),
    ("backref-03", "(a)\\2", "", "FORX0002"),
    ("backref-04", "\\1", "", "FORX0002"),
    ("backref-05", "(a)\\1", "", ""),
    ("backref-06", "(a)\\1", "i", ""),
    ("backref-07", "(?:ab)\\1", "", "FORX0002"),
    ("backref-08", "(a)|\\1", "", ""),
    ("backref-09", "(a\\1)", "", "FORX0002"),
    ("backref-10", "(b)", "", ""),
    ("backref-11", "b", "", ""),
    ("backref-12", "b", "", ""),
    ("backref-13", "b", "", ""),
    ("backref-14", "b", "", ""),
    ("backref-15", "b", "", ""),
    ("backref-16", "b", "", ""),
    ("backref-17", "b", "", ""),
    ("backref-18", "(b)", "", ""),
    ("backref-19", "(b)", "", ""),
    ("backref-20", "(b)", "", ""),
    ("backref-21", "(b)", "", ""),
    ("backref-22", "(b)(c)", "", ""),
    ("backref-23", "a", "", ""),
    ("backref-24", "(b)", "", ""),
    ("backref-25", "(?:b)", "", ""),
    ("backref-26", "a.*c", "", ""),
    ("backref-27", "a.*?c", "", ""),
    ("backref-28", "a|ab", "", ""),
    ("backref-29", "ab|a", "", ""),
    ("backref-30", "(a)|(b)", "", ""),
    ("backref-31", "b", "", ""),
    ("invalid-01", "(", "", "FORX0002"),
    ("invalid-02", ")", "", "FORX0002"),
    ("invalid-03", "[", "", "FORX0002"),
    ("invalid-04", "]", "", "FORX0002"),
    ("invalid-05", "a{2,1}", "", "FORX0002"),
    ("invalid-06", "a{", "", "FORX0002"),
    ("invalid-07", "a\\{", "", ""),
    ("invalid-08", "*", "", "FORX0002"),
    ("invalid-09", "a**", "", "FORX0002"),
    ("invalid-10", "a*?", "", ""),
    ("invalid-11", "a+?", "", ""),
    ("invalid-12", "a??", "", ""),
    ("invalid-13", "a++", "", "FORX0002"),
    ("invalid-14", "a*+", "", "FORX0002"),
    ("invalid-15", "\\", "", "FORX0002"),
    ("invalid-16", "\\q", "", "FORX0002"),
    ("invalid-17", "\\d", "", ""),
    ("invalid-18", "\\d", "", ""),
    ("invalid-19", "\\w", "", ""),
    ("invalid-20", "\\w", "", ""),
    ("invalid-21", "\\w", "", ""),
    ("invalid-22", "\\W", "", ""),
    ("invalid-23", "\\s", "", ""),
    ("invalid-24", "\\s", "", ""),
    ("invalid-25", "\\S", "", ""),
    ("invalid-26", "\\b", "", "FORX0002"),
    ("invalid-27", "\\B", "", "FORX0002"),
    ("invalid-28", "\\A", "", "FORX0002"),
    ("invalid-29", "\\z", "", "FORX0002"),
    ("invalid-30", "\\Z", "", "FORX0002"),
    ("invalid-31", "\\t", "", ""),
    ("invalid-32", "\\t", "", ""),
    ("invalid-33", "\\n", "", ""),
    ("invalid-34", "\\x61", "", "FORX0002"),
    ("invalid-35", "\\u", "", "FORX0002"),
    ("invalid-36", "(?=a)", "", "FORX0002"),
    ("invalid-37", "(?!b)", "", "FORX0002"),
    ("invalid-38", "(?<=a)", "", "FORX0002"),
    ("invalid-39", "(?<n>a)", "", "FORX0002"),
    ("invalid-40", "(?#c)a", "", "FORX0002"),
    ("invalid-41", "a|", "", ""),
    ("invalid-42", "|a", "", ""),
    ("invalid-43", "()", "", ""),
    ("invalid-44", "a{0}", "", ""),
    ("invalid-45", "a{2}", "", ""),
    ("invalid-46", "a{2,}", "", ""),
    ("invalid-47", "^a{,2}$", "", "FORX0002"),
    ("invalid-48", "a{1,2}{3}", "", "FORX0002"),
    ("invalid-49", "^", "", ""),
    ("invalid-50", "^$", "", ""),
    ("invalid-51", "$", "", ""),
    ("invalid-52", "[a-z&&[^b]]", "", "FORX0002"),
    ("invalid-53", "\\p{Ll}\\P{Lu}", "", ""),
    ("invalid-54", "[\\p{Ll}\\p{Lu}]", "", ""),
    ("invalid-55", "[\\^]", "", ""),
    ("invalid-56", "[^]", "", "FORX0002"),
    ("invalid-57", "[]", "", "FORX0002"),
    ("invalid-58", "[]]", "", "FORX0002"),
    ("invalid-59", "\\.", "", ""),
    ("invalid-60", "\\/", "", "FORX0002"),
    ("invalid-61", "\\/", "", "FORX0002"),
    ("invalid-62", "\\-", "", ""),
    ("invalid-63", "\\ ", "", "FORX0002"),
    ("invalid-64", "[\\q]", "", "FORX0002"),
    ("unicode-01", "\\p{Sc}", "", ""),
    ("unicode-02", "\\p{Cn}", "", ""),
    ("unicode-03", "\\p{Zs}", "", ""),
    ("unicode-04", "\\p{IsArabicExtended-A}", "", "FORX0002"),
    ("unicode-05", "\\p{IsPrivateUse}", "", ""),
    ("unicode-06", "\\i", "", ""),
    ("unicode-07", "\\p{Cs}", "", "FORX0002"),
    ("unicode-08", "\u{DF}", "i", ""),
    ("unicode-09", "hello\\ sworld", "x", ""),
];

/// `(id, pattern, flags, input character, recorded result)` of the rows that test one character.
const CHARACTER_ROWS: &[(&str, &str, &str, char, bool)] = &[
    ("block-01", "\\p{IsBasicLatin}", "", 'a', true),
    ("block-02", "\\p{IsBasicLatin}", "", '\u{E9}', false),
    ("block-03", "\\p{IsLatin-1Supplement}", "", '\u{E9}', true),
    ("block-04", "\\p{IsLatin-1Supplement}", "", 'a', false),
    ("block-05", "\\p{IsGreek}", "", '\u{3B1}', true),
    ("block-06", "\\p{IsGreekandCoptic}", "", '\u{3B1}', true),
    ("block-07", "\\P{IsBasicLatin}", "", 'a', false),
    ("block-10", "\\p{Is BasicLatin}", "", 'a', true),
    (
        "block-11",
        "\\p{IsCombiningDiacriticalMarks}",
        "",
        'a',
        false,
    ),
    (
        "block-12",
        "\\p{IsSupplementaryPrivateUseArea-A}",
        "",
        '\u{1F600}',
        false,
    ),
    ("block-13", "[\\p{IsBasicLatin}]", "", '\u{E9}', false),
    ("block-14", "[^\\p{IsBasicLatin}]", "", '\u{E9}', true),
    ("category-01", "\\p{L}", "", 'a', true),
    ("category-02", "\\P{L}", "", '1', true),
    ("category-03", "\\p{Lu}", "", 'a', false),
    ("category-04", "\\p{Lu}", "", 'A', true),
    ("category-05", "\\p{Sc}", "", '\u{20AC}', true),
    ("category-09", "\\p{So}", "", '\u{1F600}', true),
    ("category-10", "^.$", "", '\u{1F600}', true),
    ("subtract-01", "[a-z-[aeiou]]", "", 'b', true),
    ("subtract-02", "[a-z-[aeiou]]", "", 'a', false),
    ("subtract-03", "[a-z-[aeiou-[e]]]", "", 'e', true),
    ("subtract-04", "[\\d-[5]]", "", '5', false),
    ("subtract-05", "[\\p{L}-[a-c]]", "", 'a', false),
    ("subtract-06", "[\\p{L}-[a-c]]", "", 'd', true),
    ("subtract-09", "[^a-z-[aeiou]]", "", 'b', false),
    ("subtract-10", "[a-]", "", '-', true),
    ("subtract-11", "[-a]", "", '-', true),
    ("subtract-12", "[a\\-z]", "", '-', true),
    ("subtract-13", "\\-", "", '-', true),
    ("subtract-15", "[a-a]", "", 'a', true),
    ("idc-01", "\\i", "", 'a', true),
    ("idc-02", "\\i", "", '1', false),
    ("idc-03", "\\i", "", ':', true),
    ("idc-04", "\\i", "", '_', true),
    ("idc-05", "\\c", "", '1', true),
    ("idc-06", "\\c", "", '-', true),
    ("idc-07", "\\c", "", ' ', false),
    ("idc-08", "\\I", "", 'a', false),
    ("idc-09", "\\C", "", '-', false),
    ("idc-12", "[\\i-[:]]", "", 'a', true),
    ("idc-13", "[\\i-[:]]", "", ':', false),
    ("flag-05", ".", "", '\u{D}', false),
    ("flag-16", "k", "i", '\u{212A}', true),
    ("flag-18", "i", "i", '\u{130}', true),
    ("flag-43", "(?:a)", "", 'a', true),
    ("flag-44", "a", ";", 'a', true),
    ("invalid-17", "\\d", "", 'a', false),
    ("invalid-18", "\\d", "", '\u{663}', true),
    ("invalid-19", "\\w", "", 'a', true),
    ("invalid-20", "\\w", "", '\u{E9}', true),
    ("invalid-21", "\\w", "", '_', false),
    ("invalid-22", "\\W", "", 'a', false),
    ("invalid-23", "\\s", "", '\u{A0}', false),
    ("invalid-24", "\\s", "", ' ', true),
    ("invalid-25", "\\S", "", 'a', true),
    ("invalid-31", "\\t", "", 'a', false),
    ("invalid-32", "\\t", "", '\u{9}', true),
    ("invalid-33", "\\n", "", '\u{A}', true),
    ("invalid-54", "[\\p{Ll}\\p{Lu}]", "", 'a', true),
    ("invalid-55", "[\\^]", "", '^', true),
    ("invalid-59", "\\.", "", 'a', false),
    ("invalid-62", "\\-", "", 'a', false),
    ("unicode-01", "\\p{Sc}", "", '\u{20BA}', true),
    ("unicode-02", "\\p{Cn}", "", '\u{61C}', true),
    ("unicode-03", "\\p{Zs}", "", '\u{180E}', true),
    ("unicode-05", "\\p{IsPrivateUse}", "", '\u{F0000}', true),
    ("unicode-06", "\\i", "", '\u{2070}', true),
    ("unicode-08", "\u{DF}", "i", '\u{1E9E}', false),
];

mod matching {
    use proptest::prelude::*;

    use crate::Error;
    use crate::regex::{Captures, Matcher, Program, compile};

    const AMPLE: u64 = u64::MAX / 2;

    fn program(pattern: &str, flags: &str) -> Program {
        compile(pattern, flags).unwrap_or_else(|e| panic!("{pattern:?} {flags:?}: {e}"))
    }

    /// The first match of `pattern` in `input` at or after byte offset `from`.
    fn find_from(pattern: &str, flags: &str, input: &str, from: usize) -> Option<Captures> {
        let program = program(pattern, flags);
        let mut steps = AMPLE;
        Matcher::new(&program, input)
            .find_at(from, &mut steps)
            .unwrap_or_else(|e| panic!("{pattern:?} on {input:?}: {e}"))
    }

    fn find(pattern: &str, input: &str) -> Option<Captures> {
        find_from(pattern, "", input, 0)
    }

    /// The span of the whole match.
    fn span(pattern: &str, input: &str) -> Option<(usize, usize)> {
        find(pattern, input).map(|captures| captures[0].expect("group 0 is set"))
    }

    #[test]
    fn regex_match_leftmost_first_alternation() {
        assert_eq!(span("a|ab", "ab"), Some((0, 1)));
        assert_eq!(span("ab|a", "ab"), Some((0, 2)));
        assert_eq!(span("b", "aab"), Some((2, 3)));
        assert_eq!(span("c", "aab"), None);
        assert_eq!(span("a", ""), None);
    }

    #[test]
    fn regex_match_greedy_and_reluctant() {
        assert_eq!(span("a*", "aaa"), Some((0, 3)));
        assert_eq!(span("a*?", "aaa"), Some((0, 0)));
        assert_eq!(span("a+?", "aaa"), Some((0, 1)));
        assert_eq!(span("a??a", "a"), Some((0, 1)));
        assert_eq!(span("a{2,3}", "aaaa"), Some((0, 3)));
        assert_eq!(span("a{2,3}?", "aaaa"), Some((0, 2)));
        assert_eq!(span("a{2,}", "aaaa"), Some((0, 4)));
        assert_eq!(span("a{2}", "a"), None);
    }

    #[test]
    fn regex_match_captures_are_the_last_iteration() {
        let c = find("(a)(b)?", "ac").unwrap();
        assert_eq!(c, vec![Some((0, 1)), Some((0, 1)), None]);
        let c = find("(a|b)*", "ab").unwrap();
        assert_eq!(c, vec![Some((0, 2)), Some((1, 2))]);
        let c = find("((a)|(b))+", "ab").unwrap();
        assert_eq!(c[1], Some((1, 2)));
        assert_eq!(c[3], Some((1, 2)));
    }

    #[test]
    fn regex_match_positions_are_utf8_byte_offsets() {
        assert_eq!(span("\u{e9}+", "x\u{e9}\u{e9}y"), Some((1, 5)));
        assert_eq!(span(".", "\u{1F600}"), Some((0, 4)));
        assert_eq!(
            find_from("\u{e9}", "", "\u{e9}\u{e9}", 2).unwrap()[0],
            Some((2, 4))
        );
        assert_eq!(span("$", "a\u{e9}"), Some((3, 3)));
    }

    #[test]
    fn regex_match_anchors() {
        assert_eq!(span("^a", "ba"), None);
        assert_eq!(span("a$", "ab"), None);
        assert_eq!(span("a$", "ba"), Some((1, 2)));
        assert_eq!(span("^$", ""), Some((0, 0)));
        let c = find_from("^a", "m", "a\na", 0).unwrap();
        assert_eq!(c[0], Some((0, 1)));
        let c = find_from("^a", "m", "b\na", 0).unwrap();
        assert_eq!(c[0], Some((2, 3)));
        let c = find_from("a$", "m", "a\nb", 0).unwrap();
        assert_eq!(c[0], Some((0, 1)));
        assert_eq!(find_from("^a", "", "a", 1), None);
        // a line feed that ends the input starts no line
        assert_eq!(find_from("^$", "m", "ab\n", 0), None);
        assert_eq!(find_from("^$", "m", "a\n\nb", 0).unwrap()[0], Some((2, 2)));
        assert_eq!(find_from("^$", "m", "", 0).unwrap()[0], Some((0, 0)));
    }

    #[test]
    fn regex_match_back_references() {
        assert_eq!(span("(a+)\\1", "aaaa"), Some((0, 4)));
        assert_eq!(span("(a+)\\1", "aaa"), Some((0, 2)));
        assert_eq!(span("(a)\\1", "ab"), None);
        assert_eq!(find_from("(a)\\1", "i", "aA", 0).unwrap()[0], Some((0, 2)));
        assert_eq!(find_from("(a)\\1", "", "aA", 0), None);
        assert_eq!(span("(\u{e9})\\1", "\u{e9}\u{e9}"), Some((0, 4)));
    }

    #[test]
    fn regex_match_counter_loops() {
        let long = "a".repeat(70_000);
        assert_eq!(span("a{70000}", &long), Some((0, 70_000)));
        assert_eq!(span("^a{70000}", &long[1..]), None);
        assert_eq!(span("a{69990,70000}", &long), Some((0, 70_000)));
        assert_eq!(span("a{69990,70000}?", &long), Some((0, 69_990)));
        let pairs = "ab".repeat(40_001);
        assert_eq!(span("(ab){40000,}", &pairs), Some((0, 80_002)));
        assert_eq!(span("(ab){40000,}?", &pairs), Some((0, 80_000)));
        assert_eq!(span("^(ab){40000,}c", &pairs), None);
        // a counter loop inside a loop restarts its count each time
        let input = format!("{0}b{0}b", "a".repeat(30_500));
        assert_eq!(span("(a{30000,31000}b){2}", &input), Some((0, 61_002)));
    }

    #[test]
    fn regex_match_empty_iterations_end() {
        assert_eq!(span("(a*)*b", "aaa"), None);
        assert_eq!(span("(a*)*", "aa"), Some((0, 2)));
        assert_eq!(span("(a*)+", "aa"), Some((0, 2)));
        assert_eq!(span("(a?){3}", "a"), Some((0, 1)));
        assert_eq!(span("(a*)*\\1", "aaaa"), Some((0, 4)));
        assert_eq!(span("(a|b*)*\\1c", "abbc"), Some((0, 4)));
        assert_eq!(span("(a?){40000,}b", "aab"), Some((0, 3)));
        assert_eq!(span("(a*)*?b", "aab"), Some((0, 3)));
    }

    #[test]
    fn regex_match_empty_iteration_after_progress_keeps_its_captures() {
        // the second iteration is empty and ends where the first did, which the matcher must not
        // mistake for a branch it has already given up
        let program = program("($|([ab]))*", "");
        for plain in [false, true] {
            let mut matcher = Matcher::new(&program, "a");
            if plain {
                matcher = matcher.without_memo();
            }
            let mut steps = AMPLE;
            let found = matcher.find_at(0, &mut steps).unwrap().unwrap();
            assert_eq!(
                found,
                vec![Some((0, 1)), Some((1, 1)), Some((0, 1))],
                "{plain}"
            );
        }
    }

    #[test]
    fn regex_match_scan_continues_after_a_match() {
        let program = program("a+|b", "");
        let mut steps = AMPLE;
        let mut matcher = Matcher::new(&program, "aab ba");
        let mut found = Vec::new();
        let mut from = 0;
        while let Some(c) = matcher.find_at(from, &mut steps).unwrap() {
            let (start, end) = c[0].unwrap();
            found.push((start, end));
            from = end;
        }
        assert_eq!(found, vec![(0, 2), (2, 3), (4, 5), (5, 6)]);
    }

    /// The first match of `pattern` over `input`, and the steps charged for it.
    fn steps_of(pattern: &str, input: &str, budget: u64) -> (Result<Option<Captures>, Error>, u64) {
        let program = program(pattern, "");
        let mut steps = budget;
        let found = Matcher::new(&program, input).find_at(0, &mut steps);
        (found, budget - steps)
    }

    #[test]
    fn regex_memo_linear() {
        for pattern in ["(a|a)*b", "(a*)*b"] {
            let (first, small) = steps_of(pattern, &"a".repeat(1_000), AMPLE);
            let (second, large) = steps_of(pattern, &"a".repeat(2_000), AMPLE);
            assert_eq!((first, second), (Ok(None), Ok(None)), "{pattern}");
            assert!(
                large * 2 <= small * 5,
                "{pattern}: {small} steps at 1000, {large} at 2000"
            );
        }
    }

    #[test]
    fn regex_budget_exhausted() {
        for (pattern, input) in [
            ("(a*)*\\1b", "a".repeat(30)),
            ("(a|aa){1,70000}b", "a".repeat(40)),
        ] {
            assert!(!program(pattern, "").memoizable, "{pattern}");
            let first = steps_of(pattern, &input, 1_000_000);
            let second = steps_of(pattern, &input, 1_000_000);
            assert_eq!(first.0, Err(Error::StepBudget), "{pattern}");
            assert_eq!(first, second, "{pattern}");
            assert_eq!(first.1, 1_000_000, "{pattern}");
        }
    }

    #[test]
    fn regex_budget_charges_each_instruction() {
        let (found, used) = steps_of("ab", "ab", AMPLE);
        assert!(found.unwrap().is_some());
        // `Char`, `Char`, `Match`
        assert_eq!(used, 3);
        let (found, _) = steps_of("ab", "ab", 2);
        assert_eq!(found, Err(Error::StepBudget));
    }

    #[test]
    fn regex_memo_set_spills_to_a_sparse_set_past_its_bound() {
        let program = program("ba{1000}", "");
        let input = format!("{}b{}", "a".repeat(70_000), "a".repeat(1_000));
        assert!(program.insts.len() * (input.len() + 1) > 1 << 26);
        let mut steps = AMPLE;
        let found = Matcher::new(&program, &input).find_at(0, &mut steps);
        assert_eq!(found.unwrap().unwrap()[0], Some((70_000, 71_001)));
        let mut steps = AMPLE;
        let found = Matcher::new(&program, &input[1..]).find_at(0, &mut steps);
        assert_eq!(found.unwrap().unwrap()[0], Some((69_999, 71_000)));
    }

    fn pattern_strategy() -> impl Strategy<Value = String> {
        let leaf = prop_oneof![
            Just("a".to_owned()),
            Just("b".to_owned()),
            Just("^".to_owned()),
            Just("$".to_owned()),
            Just("[ab]".to_owned()),
            Just(String::new()),
        ];
        leaf.prop_recursive(4, 16, 3, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 1..4).prop_map(|parts| parts.concat()),
                prop::collection::vec(inner.clone(), 2..4).prop_map(|parts| parts.join("|")),
                inner.clone().prop_map(|p| format!("({p})")),
                (
                    inner,
                    prop::sample::select(vec!["*", "+", "?", "{0,2}", "*?", "+?", "??", "{1,2}?"])
                )
                    .prop_map(|(p, q)| format!("({p}){q}")),
            ]
        })
    }

    /// Every match of a scan that starts at 0 and goes on at each match's end, one character
    /// further after an empty match.
    fn scan(matcher: &mut Matcher<'_>, input: &str) -> Result<Vec<Captures>, Error> {
        let mut steps = 5_000_000;
        let mut found = Vec::new();
        let mut from = 0;
        while from <= input.len() {
            let Some(captures) = matcher.find_at(from, &mut steps)? else {
                break;
            };
            let (start, end) = captures[0].expect("group 0 is set");
            from = match end > start {
                true => end,
                false => end + input[end..].chars().next().map_or(1, char::len_utf8),
            };
            found.push(captures);
        }
        Ok(found)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(2048))]

        #[test]
        fn regex_memo_agrees(pattern in pattern_strategy(), input in "[ab]{0,12}") {
            let Ok(program) = compile(&pattern, "") else {
                return Err(TestCaseError::reject("not a pattern"));
            };
            prop_assert!(program.memoizable);
            let plain = scan(&mut Matcher::new(&program, &input).without_memo(), &input);
            // a pattern the unmemoized matcher cannot finish in budget has no answer to compare
            prop_assume!(plain.is_ok());
            let memoized = scan(&mut Matcher::new(&program, &input), &input);
            prop_assert_eq!(memoized, plain, "{:?} on {:?}", pattern, input);
        }
    }
}
