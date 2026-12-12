//! The XPath 3.1 parser: spans, terminal delimitation and static errors.

use notar_xpath::{
    Construct, Expr, ExprKind, Span, StaticContext, StaticError, StaticErrorKind, parse,
    parse_sequence_type, parse_to_brace,
};

#[test]
fn avt_stops_at_the_first_unmatched_brace() {
    for (text, stop) in [
        ("1}", 1),
        (r#""}"}"#, 3),
        ("Q{a}b}", 5),
        ("(: } :) 1}", 9),
        ("1 }'", 2),
        ("1}} (: ", 1),
        ("1", 1),
        ("1 (: } :)", 9),
    ] {
        let (expr, end) = parse_to_brace(text).unwrap_or_else(|e| panic!("{text:?}: {e}"));
        assert_eq!(end, stop, "{text:?}");
        assert_eq!(expr, parse(&text[..stop]).expect(text), "{text:?}");
        let (_, end) = StaticContext::default().compile_to_brace(text).expect(text);
        assert_eq!(end, stop, "{text:?}");
    }
}

#[test]
fn avt_counts_the_braces_of_the_expression() {
    // The inner `}` closes the constructor, so the refusal names it instead of a missing brace.
    let error = parse_to_brace("map{1:2}}").expect_err("a map constructor");
    assert_eq!(
        *error.kind(),
        StaticErrorKind::Unsupported(Construct::MapConstructor)
    );
}

#[test]
fn avt_refuses_an_empty_or_invalid_expression() {
    for text in ["}", " (: :) }", "", "1 +}", "'}", "(: }"] {
        let error = parse_to_brace(text).expect_err(text);
        assert_eq!(error.code(), Some("XPST0003"), "{text:?}");
    }
}

fn slice(text: &str, span: Span) -> &str {
    &text[span.start..span.end]
}

/// Parses `text`, asserting that the root spans all of it.
fn parsed(text: &str) -> Expr {
    let expr = parse(text).unwrap_or_else(|e| panic!("{text:?}: {e} at {:?}", e.span()));
    assert_eq!(slice(text, expr.span), text, "root span of {text:?}");
    expr
}

fn failed(text: &str) -> StaticError {
    match parse(text) {
        Ok(expr) => panic!("{text:?} parsed as {expr:?}"),
        Err(error) => error,
    }
}

mod grammar {
    use notar_xpath::{
        Axis, ComparisonOp, EQName, ItemTypeKind, KindTest, NameTest, NodeTestKind, Occurrence,
        Relation, SequenceType,
    };

    use super::*;

    const SUPPORTED: &[&str] = &[
        "1, 2, 3",
        "for $x in 1 to 3, $y in $x return $x + $y",
        "let $x := 1, $y := $x return $y",
        "some $x in (1, 2), $y in (3) satisfies $x = $y",
        "every $x in a satisfies $x",
        "if (a) then b else if (c) then d else e",
        "a or b or c and d and e",
        "1 = 2",
        "1 != 2",
        "1 < 2",
        "1 <= 2",
        "1 > 2",
        "1 >= 2",
        "1 eq 2",
        "1 ne 2",
        "1 lt 2",
        "1 le 2",
        "1 gt 2",
        "1 ge 2",
        "a is b",
        "a << b",
        "a >> b",
        "1 to 10",
        "1 + 2 - 3",
        "1 * 2 div 3 idiv 4 mod 5",
        "a union b | c",
        "a intersect b except c",
        "$x instance of xs:integer?",
        "$x instance of empty-sequence()",
        "$x treat as node()+",
        "$x treat as element()*",
        "$x castable as xs:date?",
        "$x cast as xs:integer",
        "$x cast as Q{u}t instance of item() and true()",
        "- + - 1",
        "/",
        "/a",
        "//a",
        "a/b//c",
        "child::a/descendant::b/attribute::c/self::d/descendant-or-self::e",
        "following-sibling::a/following::b/namespace::c/parent::d/ancestor::e",
        "preceding-sibling::a/preceding::b/ancestor-or-self::c",
        "../@id/@*",
        "*",
        "p:*",
        "*:local",
        "Q{urn:x}*",
        "Q{urn:x}local",
        "Q{}local",
        "a[1][b = 'c']",
        "$x[1]",
        "1",
        "1.5",
        ".5",
        "1.",
        "1.5e-3",
        "'a'",
        "\"say \"\"hi\"\"\"",
        "$p:x",
        "$Q{u}x",
        "()",
        "(1, 2)",
        ".",
        "f()",
        "p:f(1, (2, 3))",
        "Q{u}f(.)",
        "node()",
        "text()",
        "comment()",
        "namespace-node()",
        "processing-instruction()",
        "processing-instruction(a)",
        "processing-instruction('a')",
        "document-node()",
        "document-node(element(a))",
        "document-node(schema-element(a))",
        "element(*)",
        "element(a, T?)",
        "attribute(*, T)",
        "schema-element(a)",
        "schema-attribute(a)",
        "1 (: a (: nested :) comment :) + 2",
    ];

    #[test]
    fn every_supported_form_spans_its_text() {
        for text in SUPPORTED {
            parsed(text);
            let wrapped = format!(" (: lead (: in :) :)\n\t{text} (: tail :) ");
            let expr = parse(&wrapped).unwrap_or_else(|e| panic!("{wrapped:?}: {e}"));
            assert_eq!(slice(&wrapped, expr.span), *text);
        }
    }

    #[test]
    fn left_out_productions_are_in_the_grammar() {
        for text in [
            "map {}",
            "map { 'a' : 1, 'b' : map { } }",
            "[]",
            "[1, 2]",
            "array {}",
            "array { 1, 2 }",
            "$m?name",
            "$m?1",
            "$m?(1 + 1)",
            "$m?*",
            "?name",
            "a => f(1) => $g() => (h#1)()",
            "function() { }",
            "function($a, $b as xs:integer) as item()* { $a }",
            "p:f#2",
            "$f()",
            "f(?, ?)",
            "a ! b ! c",
            "a || b || c",
            "$x instance of function(*)",
            "$x instance of function(item()*, xs:string) as xs:boolean",
            "$x instance of map(*)",
            "$x instance of map(xs:string, item()*)",
            "$x instance of array(*)",
            "$x instance of array(xs:integer+)",
            "$x instance of (function(*))?",
        ] {
            let error = failed(text);
            assert!(
                matches!(error.kind(), StaticErrorKind::Unsupported(_)),
                "{text:?}: {error}"
            );
        }
    }

    #[test]
    fn child_spans_slice_to_their_own_text() {
        let text = " (: c :) (1 + 2) * count(//a[ . = 'x' ]) ";
        let expr = parse(text).expect("an expression");
        let ExprKind::Arithmetic { first, rest } = &expr.kind else {
            panic!("{expr:?}")
        };
        assert_eq!(slice(text, first.span), "(1 + 2)");
        let call = &rest[0].1;
        assert_eq!(slice(text, call.span), "count(//a[ . = 'x' ])");
        let ExprKind::FunctionCall { arguments, .. } = &call.kind else {
            panic!("{call:?}")
        };
        let notar_xpath::Argument::Expr(path) = &arguments[0] else {
            panic!("{arguments:?}")
        };
        let ExprKind::Path { from_root, steps } = &path.kind else {
            panic!("{path:?}")
        };
        assert!(from_root);
        assert_eq!(slice(text, steps[0].span), "//");
        assert_eq!(slice(text, steps[1].span), "a[ . = 'x' ]");
        let ExprKind::AxisStep { predicates, .. } = &steps[1].kind else {
            panic!("{steps:?}")
        };
        assert_eq!(slice(text, predicates[0].span), ". = 'x'");
    }

    #[test]
    fn abbreviations_expand_to_their_axes() {
        let axis = |text: &str| match parsed(text).kind {
            ExprKind::AxisStep { axis, test, .. } => (axis, test.kind),
            other => panic!("{text}: {other:?}"),
        };
        let any_node = NodeTestKind::Kind(KindTest::AnyNode);
        assert_eq!(axis(".."), (Axis::Parent, any_node));
        let a = NodeTestKind::Name(NameTest::Name(EQName::QName {
            prefix: None,
            local: "a".into(),
        }));
        assert_eq!(axis("@a"), (Axis::Attribute, a.clone()));
        assert_eq!(axis("a"), (Axis::Child, a));
        assert_eq!(axis("attribute()").0, Axis::Attribute);
        assert_eq!(axis("schema-attribute(a)").0, Axis::Attribute);
        assert_eq!(axis("namespace-node()").0, Axis::Namespace);
    }

    #[test]
    fn values_are_kept_lexically() {
        let ExprKind::Sequence(items) = parsed("007, 1.50, 1E3, 'a''b', Q{ u  v }x").kind else {
            panic!("a sequence")
        };
        assert_eq!(items[0].kind, ExprKind::Integer("007".into()));
        assert_eq!(items[1].kind, ExprKind::Decimal("1.50".into()));
        assert_eq!(items[2].kind, ExprKind::Double("1E3".into()));
        assert_eq!(items[3].kind, ExprKind::String("a'b".into()));
        let ExprKind::AxisStep { test, .. } = &items[4].kind else {
            panic!("{items:?}")
        };
        assert_eq!(
            test.kind,
            NodeTestKind::Name(NameTest::Name(EQName::Uri {
                uri: "u v".into(),
                local: "x".into()
            }))
        );
        let ExprKind::Comparison { op, .. } = parsed("1 le 2").kind else {
            panic!("a comparison")
        };
        assert_eq!(op, ComparisonOp::Value(Relation::Le));
    }

    #[test]
    fn sequence_types() {
        let items = [
            "node()",
            "text()",
            "comment()",
            "namespace-node()",
            "processing-instruction(a)",
            "document-node(element(a))",
            "element(a, xs:string?)",
            "attribute(a, xs:string)",
            "schema-element(a)",
            "schema-attribute(a)",
            "item()",
            "xs:integer",
            "(xs:integer)",
        ];
        for item in items {
            for (suffix, occurrence) in [
                ("", Occurrence::One),
                ("?", Occurrence::Optional),
                ("*", Occurrence::ZeroOrMore),
                (" +", Occurrence::OneOrMore),
            ] {
                let text = format!("  {item}{suffix} (: t :)");
                let parsed = parse_sequence_type(&text).unwrap_or_else(|e| panic!("{text:?}: {e}"));
                assert_eq!(
                    slice(&text, parsed.span),
                    text[2..text.len() - 8].trim_end()
                );
                assert_eq!(parsed.occurrence, occurrence, "{text:?}");
                let kind = parsed.item.expect("a type of item");
                assert_eq!(slice(&text, kind.span), item);
                assert_eq!(item == "item()", kind.kind == ItemTypeKind::AnyItem);
            }
        }
        let empty = parse_sequence_type("empty-sequence()").expect("a type");
        assert!(empty.item.is_none());
        assert!(parse_sequence_type("empty-sequence()?").is_err());
        assert!(parse_sequence_type("xs:integer, 1").is_err());
    }

    #[test]
    fn results_are_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<Expr>();
        check::<SequenceType>();
        check::<StaticError>();
    }
}

mod lexer {
    use super::*;

    fn name_of(expr: &Expr) -> &str {
        match &expr.kind {
            ExprKind::AxisStep { test, .. } => match &test.kind {
                notar_xpath::NodeTestKind::Name(notar_xpath::NameTest::Name(
                    notar_xpath::EQName::QName { local, .. },
                )) => local,
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn hyphens_belong_to_names() {
        assert_eq!(name_of(&parsed("a-b")), "a-b");
        for text in ["a - b", "a -b"] {
            assert!(matches!(parsed(text).kind, ExprKind::Arithmetic { .. }));
        }
        assert_eq!(failed("a- b").span(), Span { start: 3, end: 4 });
    }

    #[test]
    fn keywords_are_names_where_a_name_is_expected() {
        let text = "div div div";
        let ExprKind::Arithmetic { first, rest } = parsed(text).kind else {
            panic!("a division")
        };
        assert_eq!((name_of(&first), name_of(&rest[0].1)), ("div", "div"));
        for text in [
            "a/if",
            "if",
            "for",
            "let/some/every",
            "and and and",
            "to to to",
            "instance instance of item()",
            "map",
            "array/function",
        ] {
            parsed(text);
        }
    }

    #[test]
    fn a_star_is_a_wildcard_or_multiplication_by_position() {
        assert!(matches!(parsed("a/*").kind, ExprKind::Path { .. }));
        assert!(matches!(parsed("2 * 3").kind, ExprKind::Arithmetic { .. }));
        assert!(matches!(parsed("* * *").kind, ExprKind::Arithmetic { .. }));
        assert!(matches!(
            parsed("(/) * 5").kind,
            ExprKind::Arithmetic { .. }
        ));
        let error = failed("/ * 5");
        assert_eq!(error.code(), Some("XPST0003"));
        assert_eq!(error.span(), Span { start: 4, end: 5 });
        assert!(matches!(parsed("/ < 5").kind, ExprKind::Comparison { .. }));
        assert!(matches!(parsed("/ union").kind, ExprKind::Path { .. }));
    }

    #[test]
    fn numeric_literals_need_a_separator_before_a_name() {
        for text in ["1.", ".5", "1e3", "10 div 3", "1.e2", "10 div(3)"] {
            parsed(text);
        }
        for text in ["10div 3", "10 div3", "1.e", "1e", "1.5x", "1Q{}a"] {
            assert_eq!(failed(text).code(), Some("XPST0003"), "{text}");
        }
    }

    #[test]
    fn doubled_quotes_are_one_character() {
        assert_eq!(parsed("'it''s'").kind, ExprKind::String("it's".into()));
        assert_eq!(parsed("\"it's\"").kind, ExprKind::String("it's".into()));
    }

    #[test]
    fn occurrence_indicators_bind_to_the_type() {
        let text = "4 treat as item() + - 5";
        let ExprKind::Arithmetic { first, .. } = parsed(text).kind else {
            panic!("a subtraction")
        };
        assert_eq!(slice(text, first.span), "4 treat as item() +");
    }

    #[test]
    fn if_is_never_a_function() {
        let error = failed("if(1)");
        assert_eq!(error.code(), Some("XPST0003"));
        assert!(error.to_string().contains("`then`"), "{error}");
    }

    #[test]
    fn names_are_written_without_inner_space() {
        for text in [
            "p :a",
            "p: a",
            "Q {u}a",
            "Q{u} a",
            "Q{u}(::)a",
            "p: *",
            "* :a",
            "Q{{}a",
        ] {
            assert_eq!(failed(text).code(), Some("XPST0003"), "{text}");
        }
    }
}

mod syntax_error {
    use super::*;

    #[test]
    fn malformed_input_names_the_offending_token_and_what_was_expected() {
        for (text, start, end, expected) in [
            ("(1", 2, 2, "`)`"),
            ("1)", 1, 2, "end of the expression"),
            ("a[1", 3, 3, "`]`"),
            ("1 +", 3, 3, "an expression"),
            ("a/", 2, 2, "an expression"),
            ("//", 2, 2, "an expression"),
            ("a = 'x", 4, 6, "closing quote"),
            ("1 (: a (: b :)", 2, 14, "`:)`"),
            ("switch(1)", 0, 6, "reserved"),
            ("item()", 0, 4, "reserved"),
            ("a/typeswitch()", 2, 12, "reserved"),
            ("if#1", 0, 2, "reserved"),
            ("1 = 2 = 3", 6, 7, "end of the expression"),
            ("1 eq 2 lt 3", 7, 9, "end of the expression"),
            ("1 to 2 to 3", 7, 9, "end of the expression"),
            ("", 0, 0, "an expression"),
            ("  \n ", 4, 4, "an expression"),
            ("sibling::a", 0, 7, "an axis"),
            ("$x instance item()", 12, 16, "`of`"),
            ("for $x in 1 satisfies 2", 12, 21, "`return`"),
            ("1 § 2", 2, 4, "a token"),
        ] {
            let error = failed(text);
            assert_eq!(error.code(), Some("XPST0003"), "{text:?}: {error}");
            assert_eq!(error.span(), Span { start, end }, "{text:?}: {error}");
            assert!(
                error.to_string().contains(expected),
                "{text:?}: {error} does not name {expected}"
            );
        }
    }

    #[test]
    fn sequence_types_report_syntax_errors() {
        let error = parse_sequence_type("item(").expect_err("unbalanced");
        assert_eq!(error.code(), Some("XPST0003"));
        assert_eq!(error.span(), Span { start: 5, end: 5 });
    }
}

mod unsupported {
    use notar_xpath::Construct::{self, *};

    use super::*;

    fn refused(text: &str, construct: Construct, node: &str) {
        let error = failed(text);
        assert_eq!(
            error.kind(),
            &StaticErrorKind::Unsupported(construct),
            "{text:?}"
        );
        assert_eq!(error.code(), None);
        assert_eq!(slice(text, error.span()), node, "{text:?}");
    }

    #[test]
    fn each_left_out_construct_is_named_with_its_span() {
        for (construct, node, nested) in [
            (MapConstructor, "map { 1 : 2 }", "count(map { 1 : 2 })"),
            (ArrayConstructor, "[1, 2]", "a[[1, 2]]"),
            (ArrayConstructor, "array { 1 }", "1 + array { 1 }"),
            (Lookup, "$m?k", "count($m?k)"),
            (UnaryLookup, "?k", "a[?k]"),
            (Arrow, "1 => f()", "(1 => f()) + 1"),
            (
                InlineFunction,
                "function($a) { $a }",
                "f(function($a) { $a })",
            ),
            (NamedFunctionReference, "f#1", "a/f#1"),
            (DynamicCall, "$f(1)", "if ($f(1)) then 1 else 2"),
            (SimpleMap, "b ! c", "count(a[b ! c])"),
            (StringConcatenation, "1 || 2", "for $x in a return 1 || 2"),
        ] {
            refused(node, construct, node);
            refused(nested, construct, node);
        }
        refused("f(?, 1)", ArgumentPlaceholder, "?");
        refused("count(f(?, 1))", ArgumentPlaceholder, "?");
        refused("$a(1)[2]", DynamicCall, "$a(1)");
    }

    #[test]
    fn type_tests_are_named_with_their_span() {
        for (construct, node) in [
            (MapTest, "map(*)"),
            (MapTest, "map(xs:string, item())"),
            (ArrayTest, "array(*)"),
            (ArrayTest, "array(item())"),
            (FunctionTest, "function(*)"),
            (FunctionTest, "function() as item()"),
            (FunctionTest, "function(item()) as item()"),
        ] {
            refused(&format!("$x instance of {node}"), construct, node);
            refused(&format!("a[$x treat as ({node})*]"), construct, node);
            let error = parse_sequence_type(node).expect_err(node);
            assert_eq!(error.kind(), &StaticErrorKind::Unsupported(construct));
            assert_eq!(slice(node, error.span()), node);
        }
    }

    #[test]
    fn the_first_construct_in_reading_order_wins() {
        refused("(a ! b) || c", StringConcatenation, "(a ! b) || c");
        refused("(a ! b) + $f()", SimpleMap, "a ! b");
    }

    #[test]
    fn a_syntax_error_or_reserved_name_wins() {
        for text in [
            "1 ! 2)",
            "map {} )",
            "map(1)",
            "function(1)",
            "array(1)",
            "map#1",
        ] {
            assert_eq!(failed(text).code(), Some("XPST0003"), "{text}");
        }
    }

    #[test]
    fn the_message_names_the_construct() {
        assert_eq!(
            failed("1 ! 2").to_string(),
            "the simple map operator `!` is not supported"
        );
    }
}

mod depth_limit {
    use notar_xpath::MAX_DEPTH;

    use super::*;

    /// Runs `check` on a thread with the 1 MiB stack a wasm module has by default.
    fn on_small_stack(check: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(check)
            .expect("a thread")
            .join()
            .expect("the check passes");
    }

    fn nested(open: &str, inner: &str, close: &str, depth: usize) -> String {
        format!("{}{inner}{}", open.repeat(depth), close.repeat(depth))
    }

    #[test]
    fn hostile_nesting_is_an_error() {
        on_small_stack(|| {
            for text in ["(".repeat(100_000), "a[".repeat(100_000)] {
                assert_eq!(failed(&text).kind(), &StaticErrorKind::DepthLimit);
            }
            let types = "function(".repeat(100_000);
            let error = parse_sequence_type(&types).expect_err("too deep");
            assert_eq!(error.kind(), &StaticErrorKind::DepthLimit);
            assert_eq!(error.code(), None);
        });
    }

    #[test]
    fn the_limit_is_exact() {
        on_small_stack(|| {
            let depth = MAX_DEPTH as usize;
            parsed(&nested("(", "1", ")", depth));
            let over = failed(&nested("(", "1", ")", depth + 1));
            assert_eq!(over.kind(), &StaticErrorKind::DepthLimit);
            assert_eq!(over.span().start, depth + 1);
        });
    }

    /// Every precedence level at every level of nesting takes the most stack per level.
    #[test]
    fn the_costliest_nesting_fits_the_small_stack() {
        on_small_stack(|| {
            let depth = MAX_DEPTH as usize;
            let ladder = "0 or 0 and 0 = 0 to 0 + 0 * 0 union 0 except -a/b[";
            parsed(&nested(ladder, "1", "]", depth));
            parsed(&nested("f(", "1", ")", depth));
            // Each repetition opens two levels.
            parsed(&nested("if (1) then f(", "1", ") else 2", depth / 2));
            let types = nested("function(", "item()", ") as item()", depth);
            let error = parse_sequence_type(&types).expect_err("a function test");
            assert!(matches!(error.kind(), StaticErrorKind::Unsupported(_)));
            let maps = nested("map { 1 : ", "1", " }", depth);
            assert!(matches!(
                failed(&maps).kind(),
                StaticErrorKind::Unsupported(_)
            ));
        });
    }

    #[test]
    fn long_flat_runs_do_not_nest() {
        on_small_stack(|| {
            let chain = vec!["1"; 100_000].join(" + ");
            drop(parsed(&chain));
            drop(parsed(&format!("{}1", "-".repeat(100_000))));
            drop(parsed(&vec!["a"; 100_000].join("/")));
            drop(parsed(&format!("a{}", "[1]".repeat(100_000))));
        });
    }
}
