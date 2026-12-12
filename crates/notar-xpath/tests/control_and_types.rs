//! `for`, `let`, the quantifiers, `if` and the expressions over types.

use notar_xml::Document;
use notar_xpath::{
    Atomic, AtomicType, Construct, DynamicContext, Error, Expression, Item, Sequence,
    StaticContext, StaticError, StaticErrorKind,
};

fn document(xml: &str) -> Document {
    notar_xml::parse(xml.as_bytes(), &notar_xml::Options::default()).expect(xml)
}

/// The namespace `p` and the variable `$x`.
fn static_context() -> StaticContext {
    let mut context = StaticContext::default();
    context.declare_namespace("p", "urn:p");
    context.declare_variable(None, "x");
    context
}

fn compiled(text: &str) -> Expression {
    static_context().compile(text).expect(text)
}

fn refused(text: &str) -> StaticError {
    static_context().compile(text).expect_err(text)
}

/// The value written out, one string per item.
fn written(text: &str, context: &DynamicContext) -> Vec<String> {
    let value = compiled(text).evaluate(context).expect(text);
    value.iter().map(string_value).collect()
}

fn string_value(item: &Item) -> String {
    match item {
        Item::Atomic(value) => value.to_string(),
        Item::Node(node) => node.document().string_value(node.id()).into_owned(),
    }
}

fn code(text: &str, context: &DynamicContext) -> Option<&'static str> {
    let error = compiled(text).evaluate(context).expect_err(text);
    error.code()
}

/// `$x` bound to the string `outer`.
fn bound_x<'d>() -> DynamicContext<'d> {
    let mut context = DynamicContext::default();
    let outer: Sequence = vec![Item::Atomic(Atomic::String("outer".into()))];
    context.bind(None, "x", outer);
    context
}

fn check(context: &DynamicContext, rows: &[(&str, &[&str])]) {
    for (text, expected) in rows {
        assert_eq!(written(text, context), *expected, "{text}");
    }
}

mod for_expr {
    use super::*;

    #[test]
    fn the_body_is_concatenated_over_the_product_of_the_clauses() {
        check(
            &bound_x(),
            &[
                (
                    "for $a in (1, 2), $b in ($a, 10) return $b",
                    &["1", "10", "2", "10"],
                ),
                (
                    "for $a in (1, 2), $b in (3, 4), $c in 5 return ($a, $b, $c)",
                    &["1", "3", "5", "1", "4", "5", "2", "3", "5", "2", "4", "5"],
                ),
                ("for $a in () return 1", &[]),
                ("for $a in (1, 2), $b in () return 1", &[]),
                ("for $a in (1, 2), $b in (3 to $a + 1) return $b", &["3"]),
                ("for $a in (1, 2) return ()", &[]),
                // A later clause and the body see the range variable, not the outer one.
                ("for $x in (1, 2), $y in $x return $y", &["1", "2"]),
                ("for $y in $x, $x in 2 return ($y, $x)", &["outer", "2"]),
                ("for $x in 1, $x in ($x, 2) return $x", &["1", "2"]),
                ("(for $x in 1 return $x), $x", &["1", "outer"]),
                ("for $p:x in 1 return ($p:x, $x)", &["1", "outer"]),
                (
                    "for $a in 1 return for $b in 2 return ($a, $b, $x)",
                    &["1", "2", "outer"],
                ),
            ],
        );
    }

    #[test]
    fn nodes_are_bound_as_they_are() {
        let xml = document("<r><i>a</i><i>b</i></r>");
        let context = at_root(&xml);
        check(
            &context,
            &[
                ("for $i in r/i return $i", &["a", "b"]),
                ("for $i in r/i return $i is r/i[1]", &["true", "false"]),
                // The context item is the one outside.
                ("for $i in (1, 2) return r/i[$i]", &["a", "b"]),
            ],
        );
    }

    #[test]
    fn any_number_of_clauses_takes_no_stack() {
        let clauses: Vec<String> = (0..5000).map(|i| format!("$v{i} in {i}")).collect();
        let text = format!("for {} return $v4999", clauses.join(", "));
        assert_eq!(written(&text, &DynamicContext::default()), ["4999"]);
    }
}

mod let_expr {
    use super::*;

    #[test]
    fn each_clause_sees_the_earlier_ones_and_shadows_outer_names() {
        check(
            &bound_x(),
            &[
                (
                    "let $a := (1, 2), $b := ($a, 3) return $b",
                    &["1", "2", "3"],
                ),
                ("let $a := () return ($a, 1)", &["1"]),
                ("let $x := 1 return $x", &["1"]),
                (
                    "let $x := ($x, 1), $x := ($x, 2) return $x",
                    &["outer", "1", "2"],
                ),
                ("(let $x := 1 return $x), $x", &["1", "outer"]),
                ("let $a := 1 return let $a := $a + 1 return $a", &["2"]),
            ],
        );
    }

    #[test]
    fn an_unbound_name_is_refused_at_compile_time() {
        for text in [
            "let $a := $b, $b := 1 return $a",
            "let $a := $a return 1",
            "(let $a := 1 return $a), $a",
            "for $a in $a return 1",
            "some $a in 1, $b in $c satisfies 1",
        ] {
            assert_eq!(refused(text).code(), Some("XPST0008"), "{text}");
        }
        assert_eq!(refused("let $q:a := 1 return 1").code(), Some("XPST0081"));
    }
}

mod quantified {
    use super::*;

    #[test]
    fn some_needs_one_tuple_and_every_needs_all() {
        check(
            &bound_x(),
            &[
                ("some $a in (1, 2) satisfies $a = 2", &["true"]),
                ("some $a in (1, 2) satisfies $a = 3", &["false"]),
                ("every $a in (1, 2) satisfies $a > 0", &["true"]),
                ("every $a in (1, 2) satisfies $a > 1", &["false"]),
                ("some $a in () satisfies 1", &["false"]),
                ("every $a in () satisfies 0", &["true"]),
                ("some $a in (1, 2), $b in () satisfies 1", &["false"]),
                ("every $a in (1, 2), $b in () satisfies 0", &["true"]),
                (
                    "some $a in (1, 2), $b in ($a, 5) satisfies $a + $b = 7",
                    &["true"],
                ),
                (
                    "every $a in (1, 2), $b in ($a, 5) satisfies $b >= $a",
                    &["true"],
                ),
                ("some $x in 1 satisfies $x = 1", &["true"]),
                // Tuples after the deciding one are not looked at.
                ("some $a in (1, 0) satisfies 1 idiv $a = 1", &["true"]),
                ("every $a in (2, 0) satisfies 1 idiv $a = 1", &["false"]),
            ],
        );
        assert_eq!(
            code("some $a in 1 satisfies (1, 2)", &bound_x()),
            Some("FORG0006")
        );
    }
}

mod if_expr {
    use super::*;

    #[test]
    fn only_the_chosen_branch_is_evaluated() {
        let xml = document("<r/>");
        let context = at_root(&xml);
        check(
            &context,
            &[
                ("if (1) then 1 else (1 div 0)", &["1"]),
                ("if (0) then (1 div 0) else 2", &["2"]),
                ("if (()) then 1 else (2, 3)", &["2", "3"]),
                ("if (r) then 'node' else 'none'", &["node"]),
                ("if (nothing) then 'node' else 'none'", &["none"]),
                ("if ('') then 1 else if (1) then 2 else 3", &["2"]),
            ],
        );
        assert_eq!(
            code("if ((1, 2)) then 1 else 2", &context),
            Some("FORG0006")
        );
        assert_eq!(
            code("if (1) then (1 div 0) else 2", &context),
            Some("FOAR0001")
        );
    }
}

mod type_and_control_budget {
    use super::*;

    #[test]
    fn every_tuple_takes_a_step() {
        for text in [
            "for $a in 1 to 100, $b in 1 to 100 return ()",
            "for $a in 1 to 100 return for $b in 1 to 100 return ()",
            "some $a in 1 to 100, $b in 1 to 100 satisfies 0",
            "every $a in 1 to 100, $b in 1 to 100 satisfies 1",
            "some $a in 1 to 100 satisfies some $b in 1 to 100 satisfies 0",
        ] {
            let expression = compiled(text);
            let mut context = DynamicContext::default();
            context.step_budget = 1_000;
            assert_eq!(
                expression.evaluate(&context),
                Err(Error::StepBudget),
                "{text}"
            );
            context.step_budget = notar_xpath::DEFAULT_STEP_BUDGET;
            expression.evaluate(&context).expect(text);
        }
    }
}

/// An element `r` with an attribute, a text, a comment and a processing instruction.
const PARTS: &str = "<r a='1'>t<!--c--><?pi d?></r>";

/// `xml` as the context item, and `$x`.
fn at_root(xml: &Document) -> DynamicContext<'_> {
    let mut context = bound_x();
    context.context_item = Some(Item::Node(context.add_document(xml)));
    context
}

fn truth(text: &str, context: &DynamicContext, expected: bool) {
    assert_eq!(written(text, context), [expected.to_string()], "{text}");
}

mod sequence_type {
    use super::*;

    /// Operand, sequence type and whether the one matches the other.
    const ROWS: &[(&str, &str, bool)] = &[
        ("()", "empty-sequence()", true),
        ("1", "empty-sequence()", false),
        ("()", "item()", false),
        ("()", "item()?", true),
        ("()", "item()*", true),
        ("()", "item()+", false),
        ("1", "item()", true),
        ("(1, 'a')", "item()", false),
        ("(1, 'a')", "item()?", false),
        ("(1, 'a')", "item()*", true),
        ("(1, 'a')", "item()+", true),
        ("r", "item()", true),
        ("'a'", "xs:string", true),
        ("1", "xs:string", false),
        ("1", "xs:integer", true),
        ("1", "xs:decimal", true),
        ("1.0", "xs:integer", false),
        ("1.0", "xs:decimal", true),
        ("1e0", "xs:double", true),
        ("1e0", "xs:decimal", false),
        ("1", "xs:double", false),
        ("(1, 2.5)", "xs:decimal+", true),
        ("(1, 2.5)", "xs:integer*", false),
        ("1", "xs:numeric", true),
        ("(1, 2.5, 3e0)", "xs:numeric*", true),
        ("'1'", "xs:numeric", false),
        ("(1, 'a')", "xs:anyAtomicType+", true),
        ("r", "xs:anyAtomicType", false),
        ("r", "xs:untypedAtomic", false),
        ("r/@a", "xs:untypedAtomic", false),
        ("r/@a cast as xs:untypedAtomic", "xs:untypedAtomic", true),
        ("r/@a cast as xs:untypedAtomic", "xs:string", false),
        ("1 = 1", "xs:boolean", true),
        ("'u' cast as xs:anyURI", "xs:anyURI", true),
        ("'u' cast as xs:anyURI", "xs:string", false),
        ("'p:a' cast as xs:QName", "xs:QName", true),
        ("'2026-01-02' cast as xs:date", "xs:date", true),
        ("'2026-01-02' cast as xs:date", "xs:dateTime", false),
        (
            "'2026-01-02T03:04:05' cast as xs:dateTime",
            "xs:dateTime",
            true,
        ),
        ("'03:04:05' cast as xs:time", "xs:time", true),
        ("'P1D' cast as xs:duration", "xs:duration", true),
        ("'P1D' cast as xs:duration", "xs:dayTimeDuration", false),
        ("'P1D' cast as xs:dayTimeDuration", "xs:duration", true),
        (
            "'P1D' cast as xs:dayTimeDuration",
            "xs:dayTimeDuration",
            true,
        ),
        (
            "'P1D' cast as xs:dayTimeDuration",
            "xs:yearMonthDuration",
            false,
        ),
        ("'P1M' cast as xs:yearMonthDuration", "xs:duration", true),
        (
            "'P1M' cast as xs:yearMonthDuration",
            "xs:yearMonthDuration",
            true,
        ),
        ("1", "Q{http://www.w3.org/2001/XMLSchema}integer", true),
        ("1", "(xs:integer)", true),
        ("1", "node()", false),
        ("r", "node()", true),
        ("(r, r/@a, r/text())", "node()+", true),
        (".", "document-node()", true),
        (".", "document-node(element(r))", true),
        (".", "document-node(element(s))", false),
        ("r", "document-node()", false),
        ("r", "element()", true),
        ("r", "element(*)", true),
        ("r", "element(r)", true),
        ("r", "element(s)", false),
        ("r/@a", "element()", false),
        ("r", "element(r, xs:untyped)", true),
        ("r", "element(*, xs:anyType)", true),
        ("r", "element(r, xs:string)", false),
        ("r/@a", "attribute()", true),
        ("r/@a", "attribute(*)", true),
        ("r/@a", "attribute(a)", true),
        ("r/@a", "attribute(b)", false),
        ("r/@a", "attribute(a, xs:untypedAtomic)", true),
        ("r/@a", "attribute(a, xs:anySimpleType)", true),
        ("r/@a", "attribute(a, xs:integer)", false),
        ("r/text()", "text()", true),
        ("r", "text()", false),
        ("r/comment()", "comment()", true),
        (
            "r/processing-instruction()",
            "processing-instruction()",
            true,
        ),
        (
            "r/processing-instruction()",
            "processing-instruction(pi)",
            true,
        ),
        (
            "r/processing-instruction()",
            "processing-instruction('pi')",
            true,
        ),
        (
            "r/processing-instruction()",
            "processing-instruction(other)",
            false,
        ),
    ];

    #[test]
    fn instance_of_and_the_matcher_agree() {
        let xml = document(PARTS);
        let context = at_root(&xml);
        for &(operand, sequence_type, expected) in ROWS {
            let text = format!("({operand}) instance of {sequence_type}");
            truth(&text, &context, expected);
            let value = compiled(operand).evaluate(&context).expect(operand);
            let matcher = static_context()
                .compile_sequence_type(sequence_type)
                .expect(sequence_type);
            assert_eq!(matcher.matches(&value), expected, "{text}");
        }
    }

    #[test]
    fn type_names_are_checked_at_compile_time() {
        for (name, code) in [
            ("xs:float", None),
            ("xs:gYear", None),
            ("xs:NOTATION", None),
            ("xs:int", None),
            ("xs:doesNotExist", Some("XPST0051")),
            ("xs:anyType", Some("XPST0051")),
            ("xs:untyped", Some("XPST0051")),
            ("xs:anySimpleType", Some("XPST0051")),
            ("integer", Some("XPST0051")),
            ("p:integer", Some("XPST0051")),
            ("q:integer", Some("XPST0081")),
            ("element(*, xs:doesNotExist)", Some("XPST0008")),
            ("schema-element(r)", Some("XPST0008")),
        ] {
            let in_expression = refused(&format!("() instance of {name}"));
            let alone = static_context().compile_sequence_type(name);
            for error in [in_expression, alone.expect_err(name)] {
                assert_eq!(error.code(), code, "{name}: {error}");
                if code.is_none() {
                    let message = error.to_string();
                    assert_eq!(message, "this atomic type is not supported", "{name}");
                }
            }
        }
        let two = static_context().compile_sequence_type("xs:integer xs:integer");
        assert_eq!(two.expect_err("two types").code(), Some("XPST0003"));
    }

    #[test]
    fn a_processing_instruction_target_is_an_ncname() {
        for target in ["a b", "p:t", "1t", "", " "] {
            let sequence_type = format!("processing-instruction('{target}')");
            let in_expression = refused(&format!("() instance of {sequence_type}"));
            let alone = static_context().compile_sequence_type(&sequence_type);
            for error in [in_expression, alone.expect_err(target)] {
                assert_eq!(error.code(), Some("XPTY0004"), "{target:?}: {error}");
                let message = "a processing instruction target must be an NCName";
                assert_eq!(error.to_string(), message);
            }
        }
        let xml = document("<r><?t x?></r>");
        let context = at_root(&xml);
        let text = "r/processing-instruction() instance of processing-instruction(' t ')";
        truth(text, &context, true);
    }

    #[test]
    fn list_types_are_not_atomic_types() {
        for name in ["xs:NMTOKENS", "xs:IDREFS", "xs:ENTITIES"] {
            for occurrence in ["", "?", "*", "+"] {
                let sequence_type = format!("{name}{occurrence}");
                let alone = static_context().compile_sequence_type(&sequence_type);
                for error in [
                    refused(&format!("() instance of {sequence_type}")),
                    refused(&format!("() treat as {sequence_type}")),
                    alone.expect_err(name),
                ] {
                    assert_eq!(error.code(), Some("XPST0051"), "{sequence_type}: {error}");
                }
            }
        }
    }

    #[test]
    fn an_unprefixed_name_takes_the_default_element_namespace() {
        let mut statics = StaticContext::default();
        statics.default_element_namespace = Some("http://www.w3.org/2001/XMLSchema".to_owned());
        let matcher = statics.compile_sequence_type("integer").expect("a type");
        let one = compiled("1").evaluate(&DynamicContext::default());
        assert!(matcher.matches(&one.expect("a literal")));
    }
}

mod treat_expr {
    use super::*;

    #[test]
    fn the_operand_passes_unchanged_or_raises() {
        let xml = document(PARTS);
        let context = at_root(&xml);
        check(
            &context,
            &[
                ("(1, 2) treat as xs:integer+", &["1", "2"]),
                ("() treat as empty-sequence()", &[]),
                ("1 treat as xs:decimal", &["1"]),
                ("(r treat as element(r))/@a", &["1"]),
                // The value is not converted to the type.
                ("(1 treat as xs:decimal) instance of xs:integer", &["true"]),
            ],
        );
        for text in [
            "1 treat as xs:string",
            "() treat as item()",
            "(1, 2) treat as item()?",
            "r treat as xs:untypedAtomic",
            "1 treat as empty-sequence()",
        ] {
            assert_eq!(code(text, &context), Some("XPDY0050"), "{text}");
        }
    }
}

mod xs_error {
    use super::*;

    #[test]
    fn no_value_is_an_instance() {
        let xml = document(PARTS);
        let context = at_root(&xml);
        for operand in ["1", "'a'", "r", "(1, 2)"] {
            for occurrence in ["", "?", "*", "+"] {
                let text = format!("{operand} instance of xs:error{occurrence}");
                truth(&text, &context, false);
            }
        }
        for (sequence_type, expected) in [
            ("xs:error", false),
            ("xs:error?", true),
            ("xs:error*", true),
            ("xs:error+", false),
        ] {
            truth(
                &format!("() instance of {sequence_type}"),
                &context,
                expected,
            );
            let matcher = static_context().compile_sequence_type(sequence_type);
            let matcher = matcher.expect(sequence_type);
            assert_eq!(matcher.matches(&[]), expected, "{sequence_type}");
        }
    }

    #[test]
    fn nothing_casts_to_it() {
        let xml = document(PARTS);
        let context = at_root(&xml);
        check(
            &context,
            &[
                ("() cast as xs:error?", &[]),
                ("() castable as xs:error?", &["true"]),
                ("() castable as xs:error", &["false"]),
                ("1 castable as xs:error", &["false"]),
                ("1 castable as xs:error?", &["false"]),
                ("'a' castable as xs:error", &["false"]),
            ],
        );
        for (text, expected) in [
            ("1 cast as xs:error", "FORG0001"),
            ("'a' cast as xs:error?", "FORG0001"),
            ("r cast as xs:error", "FORG0001"),
            ("() cast as xs:error", "XPTY0004"),
            ("(1, 2) cast as xs:error", "XPTY0004"),
            ("1 treat as xs:error", "XPDY0050"),
            ("() treat as xs:error", "XPDY0050"),
        ] {
            assert_eq!(code(text, &context), Some(expected), "{text}");
        }
    }
}

mod cast_expr {
    use super::*;

    #[test]
    fn the_atomized_operand_is_converted() {
        let xml = document("<r><n> 12 </n><w>twelve</w></r>");
        let context = at_root(&xml);
        check(
            &context,
            &[
                ("'12' cast as xs:integer", &["12"]),
                ("r/n cast as xs:integer", &["12"]),
                ("(r/n cast as xs:integer) + 1", &["13"]),
                ("1.5 cast as xs:string", &["1.5"]),
                ("() cast as xs:integer?", &[]),
                ("'1' cast as xs:integer?", &["1"]),
                ("'12' castable as xs:integer", &["true"]),
                ("r/w castable as xs:integer", &["false"]),
                ("() castable as xs:integer?", &["true"]),
                ("() castable as xs:integer", &["false"]),
                ("(1, 2) castable as xs:integer", &["false"]),
                ("(1, 2) castable as xs:integer?", &["false"]),
                ("1 castable as xs:date", &["false"]),
                ("4.9E-324 cast as xs:string", &["4.9E-324"]),
                // `xs:numeric` keeps a number and makes a double of anything else.
                ("(1 cast as xs:numeric) instance of xs:integer", &["true"]),
                ("(1.5 cast as xs:numeric) instance of xs:decimal", &["true"]),
                ("('1' cast as xs:numeric) instance of xs:double", &["true"]),
                ("'a' castable as xs:numeric", &["false"]),
            ],
        );
        for (text, expected) in [
            ("'twelve' cast as xs:integer", "FORG0001"),
            ("r/w cast as xs:integer", "FORG0001"),
            ("() cast as xs:integer", "XPTY0004"),
            ("(1, 2) cast as xs:integer", "XPTY0004"),
            ("(1, 2) cast as xs:integer?", "XPTY0004"),
            ("1 cast as xs:date", "XPTY0004"),
            ("'q:a' cast as xs:QName", "FONS0004"),
            // An error of the operand is not the cast's to answer.
            ("(1 div 0) castable as xs:integer", "FOAR0001"),
        ] {
            assert_eq!(code(text, &context), Some(expected), "{text}");
        }
    }

    #[test]
    fn arithmetic_on_cast_durations() {
        let ym = |text: &str| format!("('{text}' cast as xs:yearMonthDuration)");
        let dt = |text: &str| format!("('{text}' cast as xs:dayTimeDuration)");
        for (text, expected) in [
            // Months are divided as doubles: 1 div 0.4e0 is 2.5, a half going up.
            (format!("{} div 0.4", ym("P1M")), "P3M"),
            (format!("{} div 0.4", ym("-P1M")), "-P2M"),
            // Seconds are multiplied by the reciprocal and cut to nanoseconds.
            (
                format!("{} div 3", dt("P1DT2H3M4.5S")),
                "PT8H41M1.499999999S",
            ),
            (
                format!("{} * 0.1e0", dt("-PT0.000000015S")),
                "-PT0.000000001S",
            ),
            (format!("{} div 1e308", dt("P1D")), "PT0S"),
            // A ratio of two durations has 20 places.
            (
                format!("{} div {}", dt("PT1S"), dt("PT3S")),
                "0.33333333333333333333",
            ),
            (
                format!("{} div {}", ym("P14M"), ym("-P13M")),
                "-1.07692307692307692308",
            ),
        ] {
            assert_eq!(
                written(&text, &DynamicContext::default()),
                [expected],
                "{text}"
            );
        }
        for (text, expected) in [
            ("'-P2147483648M' cast as xs:yearMonthDuration", "FODT0002"),
            ("'-2147483648-01-01' cast as xs:date", "FODT0001"),
        ] {
            let context = DynamicContext::default();
            assert_eq!(code(text, &context), Some(expected), "{text}");
        }
    }

    #[test]
    fn a_qname_resolves_against_the_static_namespaces() {
        let mut statics = static_context();
        statics.default_element_namespace = Some("urn:d".to_owned());
        let name = |text: &str| {
            let expression = statics.compile(text).expect(text);
            let value = expression.evaluate(&DynamicContext::default());
            match &value.expect(text)[..] {
                [Item::Atomic(Atomic::QName(name))] => {
                    (name.namespace().map(str::to_owned), name.local().to_owned())
                }
                other => panic!("{text}: {other:?}"),
            }
        };
        let expected = |namespace: &str| (Some(namespace.to_owned()), "a".to_owned());
        assert_eq!(name("'p:a' cast as xs:QName"), expected("urn:p"));
        assert_eq!(name("' a ' cast as xs:QName"), expected("urn:d"));
        let uri = "'a' cast as Q{http://www.w3.org/2001/XMLSchema}QName";
        assert_eq!(name(uri), expected("urn:d"));
        let context = DynamicContext::default();
        truth("'q:a' castable as xs:QName", &context, false);
        truth("'p:a' castable as xs:QName?", &context, true);
    }

    #[test]
    fn the_target_is_checked_at_compile_time() {
        for (name, code) in [
            ("xs:NOTATION", Some("XPST0080")),
            ("xs:anyAtomicType", Some("XPST0080")),
            ("xs:anySimpleType", Some("XPST0080")),
            ("xs:anyType", Some("XPST0051")),
            ("xs:untyped", Some("XPST0051")),
            ("xs:doesNotExist", Some("XPST0051")),
            ("integer", Some("XPST0051")),
            ("q:integer", Some("XPST0081")),
            ("xs:float", None),
            ("xs:gYear", None),
            ("xs:NMTOKENS", None),
            ("xs:IDREFS", None),
            ("xs:ENTITIES", None),
        ] {
            for form in ["cast as", "castable as"] {
                let error = refused(&format!("1 {form} {name}"));
                assert_eq!(error.code(), code, "{form} {name}: {error}");
            }
        }
    }
}

#[test]
fn builtin_type_by_name() {
    use AtomicType as T;
    for (local, expected) in [
        ("anyURI", T::AnyUri),
        ("base64Binary", T::Base64Binary),
        ("boolean", T::Boolean),
        ("date", T::Date),
        ("dateTime", T::DateTime),
        ("decimal", T::Decimal),
        ("ID", T::Id),
        ("integer", T::Integer),
        ("language", T::Language),
        ("normalizedString", T::NormalizedString),
        ("string", T::String),
        ("time", T::Time),
        ("token", T::Token),
        ("Name", T::Name),
        ("NCName", T::NcName),
    ] {
        assert_eq!(T::builtin(local), Some(Ok(expected)), "{local}");
    }
    let unsupported = StaticErrorKind::Unsupported(Construct::AtomicType);
    for local in ["float", "hexBinary", "NMTOKEN", "anyAtomicType", "anyType"] {
        assert_eq!(T::builtin(local), Some(Err(unsupported.clone())), "{local}");
    }
    for local in [
        "Token",
        "doesNotExist",
        "",
        "xs:token",
        "token ",
        "string boolean",
    ] {
        assert_eq!(T::builtin(local), None, "{local:?}");
    }
}

mod derived_type_hierarchy {
    use super::*;

    fn statics() -> StaticContext {
        let mut context = static_context();
        context.declare_namespace("xs", "http://www.w3.org/2001/XMLSchema");
        context
    }

    fn value(text: &str) -> Vec<String> {
        let compiled = statics().compile(text).expect(text);
        let value = compiled.evaluate(&DynamicContext::default()).expect(text);
        value.iter().map(string_value).collect()
    }

    #[test]
    fn a_value_is_an_instance_of_every_type_it_derives_from() {
        for (operand, sequence_type, expected) in [
            ("xs:ID('a')", "xs:ID", true),
            ("xs:ID('a')", "xs:NCName", true),
            ("xs:ID('a')", "xs:Name", true),
            ("xs:ID('a')", "xs:token", true),
            ("xs:ID('a')", "xs:normalizedString", true),
            ("xs:ID('a')", "xs:string", true),
            ("xs:ID('a')", "xs:anyAtomicType", true),
            ("xs:ID('a')", "xs:language", false),
            ("xs:ID('a')", "xs:untypedAtomic", false),
            ("xs:ID('a')", "xs:anyURI", false),
            ("xs:NCName('a')", "xs:ID", false),
            ("xs:Name('a')", "xs:NCName", false),
            ("xs:token('a')", "xs:Name", false),
            ("xs:language('de')", "xs:token", true),
            ("xs:language('de')", "xs:Name", false),
            ("xs:normalizedString('a')", "xs:token", false),
            ("'a'", "xs:normalizedString", false),
            ("xs:base64Binary('')", "xs:base64Binary", true),
            ("xs:base64Binary('')", "xs:string", false),
            ("1", "xs:decimal", true),
            ("xs:dayTimeDuration('P1D')", "xs:duration", true),
        ] {
            let text = format!("{operand} instance of {sequence_type}");
            assert_eq!(value(&text), [expected.to_string()], "{text}");
        }
    }

    #[test]
    fn a_derived_string_is_taken_where_a_string_is() {
        for (text, expected) in [
            ("string-length(xs:ID('abc'))", "3"),
            ("contains(xs:token('abc'), xs:language('ab'))", "true"),
            ("format-integer(7, xs:token('001'))", "007"),
            ("concat(xs:Name('a'), xs:NCName('b'))", "ab"),
            ("xs:ID('a') eq 'a'", "true"),
            ("xs:token('a') lt xs:ID('b')", "true"),
            ("xs:token('urn:a') eq xs:anyURI('urn:a')", "true"),
            ("xs:ID('a') = xs:untypedAtomic('1 x')", "false"),
            ("xs:untypedAtomic('1 x') != xs:NCName('a')", "true"),
            ("boolean(xs:token(''))", "false"),
            ("boolean(xs:normalizedString(' '))", "true"),
            (
                "max((xs:token('a'), xs:anyURI('b'))) instance of xs:string",
                "true",
            ),
            ("min((xs:ID('b'), xs:NCName('a')))", "a"),
            ("index-of((xs:ID('a'), 'b'), 'a')", "1"),
            ("xs:token(' 12 ') cast as xs:integer", "12"),
            ("' a ' cast as xs:token", "a"),
            ("'1a' castable as xs:ID", "false"),
            ("'a' castable as xs:ID", "true"),
        ] {
            assert_eq!(value(text), [expected], "{text}");
        }
    }

    #[test]
    fn argument_conversion_keeps_the_derived_type() {
        let id: Sequence = vec![Item::Atomic(Atomic::Id("a".into()))];
        let untyped: Sequence = vec![Item::Atomic(Atomic::UntypedAtomic(" a ".into()))];
        let convert = |sequence_type: &str, items: &Sequence<'static>| {
            let matcher = statics().compile_sequence_type(sequence_type);
            let matcher = matcher.expect(sequence_type);
            matcher.convert(items.clone(), &mut 100)
        };
        for sequence_type in ["xs:ID", "xs:token", "xs:string"] {
            assert_eq!(convert(sequence_type, &id), Ok(id.clone()));
        }
        assert_eq!(convert("xs:language", &id), Err(Error::ArgumentType));
        assert_eq!(convert("xs:ID", &untyped), Ok(id.clone()));
    }
}

/// A budget bounds the memory of an evaluation too: the bytes of the strings it builds count.
#[test]
fn the_bytes_of_built_strings_take_steps() {
    let long = "a".repeat(1600);
    for text in [
        format!("concat('{long}', '{long}', '{long}', '{long}', '{long}', '{long}')"),
        format!("string-join(for $i in 1 to 6 return '{long}', '')"),
        format!("for $i in 1 to 6 return upper-case('{long}')"),
        format!("replace('aaaaaa', 'a', '{long}')"),
    ] {
        let expression = StaticContext::default().compile(&text).expect(&text);
        let mut context = DynamicContext::default();
        context.step_budget = 400;
        assert_eq!(expression.evaluate(&context), Err(Error::StepBudget));
        context.step_budget = notar_xpath::DEFAULT_STEP_BUDGET;
        expression.evaluate(&context).expect(&text);
    }
}
