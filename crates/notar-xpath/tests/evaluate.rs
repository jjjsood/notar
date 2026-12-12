//! Compiling and evaluating expressions against `notar-xml` documents.

use notar_xml::{Document, NodeKind};
use notar_xpath::{
    Atomic, AtomicType, Construct, DynamicContext, Error, Expression, Item, Node, Sequence, Span,
    StaticContext, StaticError, StaticErrorKind, UnknownFunction,
};

fn document(xml: &str) -> Document {
    notar_xml::parse(xml.as_bytes(), &notar_xml::Options::default()).expect(xml)
}

fn atomic(text: &str, target: AtomicType) -> Atomic {
    Atomic::String(text.into())
        .cast(target, &|_| None)
        .expect(text)
}

fn string(text: &str) -> Atomic {
    Atomic::String(text.into())
}

fn untyped(text: &str) -> Atomic {
    Atomic::UntypedAtomic(text.into())
}

/// The element `a`, its attribute `x` and its children: element, text, comment and processing
/// instruction.
fn parts<'d>(root: Node<'d>) -> [Node<'d>; 6] {
    let document = root.document();
    let at = |id| root.at(id).expect("not a namespace declaration");
    let a = document.children(root.id()).next().expect("an element");
    let x = document.attributes(a).next().expect("an attribute");
    let mut children = document.children(a).map(at);
    let mut child = || children.next().expect("a child");
    [at(a), at(x), child(), child(), child(), child()]
}

/// Compiles with the namespace `p`, the variables `$x` and `$p:x` and nothing else.
fn static_context() -> StaticContext {
    let mut context = StaticContext::default();
    context.declare_namespace("p", "urn:p");
    context.declare_variable(None, "x");
    context.declare_variable(Some("urn:p"), "x");
    context
}

fn compiled(text: &str) -> Expression {
    static_context().compile(text).expect(text)
}

fn refused(text: &str) -> StaticError {
    static_context().compile(text).expect_err(text)
}

fn evaluated<'d>(text: &str, context: &DynamicContext<'d>) -> Sequence<'d> {
    compiled(text).evaluate(context).expect(text)
}

fn integers<'d>(values: &[&str]) -> Sequence<'d> {
    values
        .iter()
        .map(|v| Item::Atomic(atomic(v, AtomicType::Integer)))
        .collect()
}

/// The 1 MiB stack a wasm module has by default. The frames of a native Windows build are larger
/// than those of a wasm module, so a run on Windows gets 8 MiB.
const SMALL_STACK: usize = if cfg!(windows) { 8 } else { 1 } << 20;

/// Runs `check` on a thread with the stack of a wasm module.
fn on_small_stack(check: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(check)
        .expect("a thread")
        .join()
        .expect("the check passes");
}

fn nested(open: &str, inner: &str, close: &str, depth: usize) -> String {
    format!("{}{inner}{}", open.repeat(depth), close.repeat(depth))
}

const SAMPLE: &str = "<a xmlns:p='urn:p' x='1'><b>t<i>u</i></b>v<!--c--><?p d?></a>";

mod xdm {
    use notar_xpath::effective_boolean_value;

    use super::*;

    #[test]
    fn nodes_keep_identity_and_document_order() {
        let sample = document(SAMPLE);
        let context = DynamicContext::default();
        let root = context.add_document(&sample);
        let [a, x, b, v, comment, pi] = parts(root);
        assert_eq!(a, parts(root)[0]);
        assert_ne!(a, x);
        let ordered = [root, a, x, b, v, comment, pi];
        assert!(ordered.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(a.id(), sample.children(sample.root()).next().expect("a"));
        assert!(std::ptr::eq(a.document(), &sample));
    }

    #[test]
    fn documents_order_by_registration() {
        let (first, second) = (document("<a/>"), document("<a/>"));
        for _ in 0..3 {
            for (early, late) in [(&first, &second), (&second, &first)] {
                let context = DynamicContext::default();
                let early_root = context.add_document(early);
                let late_root = context.add_document(late);
                assert!(early_root < late_root);
                // Every node of the earlier document precedes the later document.
                let element = early.children(early.root()).next().expect("a");
                assert!(early_root.at(element).expect("an element") < late_root);
                assert_eq!(context.add_document(early), early_root);
                assert_eq!(context.add_document(late), late_root);
            }
        }
    }

    #[test]
    fn a_namespace_declaration_is_no_node() {
        let sample = document(SAMPLE);
        let context = DynamicContext::default();
        let root = context.add_document(&sample);
        let a = sample.children(sample.root()).next().expect("a");
        let declaration = sample.namespace_declarations(a).next().expect("xmlns:p");
        assert_eq!(sample.kind(declaration), NodeKind::NamespaceDeclaration);
        assert_eq!(root.at(declaration), None);
    }

    #[test]
    fn atomization_follows_the_node_kind() {
        let sample = document(SAMPLE);
        let context = DynamicContext::default();
        let root = context.add_document(&sample);
        let [a, x, b, v, comment, pi] = parts(root);
        for (node, value) in [
            (root, untyped("tuv")),
            (a, untyped("tuv")),
            (x, untyped("1")),
            (b, untyped("tu")),
            (v, untyped("v")),
            (comment, string("c")),
            (pi, string("d")),
        ] {
            let atomized = Item::Node(node).atomize();
            assert_eq!(atomized, value);
        }
        let date = atomic("2026-01-02", AtomicType::Date);
        assert_eq!(Item::Atomic(date.clone()).atomize(), date);
    }

    #[test]
    fn effective_boolean_value_of_the_qualifying_sequences() {
        let sample = document("<a/>");
        let context = DynamicContext::default();
        let node = Item::Node(context.add_document(&sample));
        let value = |a: Atomic| vec![Item::Atomic(a)];
        let typed = |text, target| value(atomic(text, target));
        for (sequence, expected) in [
            (vec![], false),
            (vec![node.clone()], true),
            (
                vec![node.clone(), Item::Atomic(Atomic::Boolean(false))],
                true,
            ),
            (value(Atomic::Boolean(true)), true),
            (value(Atomic::Boolean(false)), false),
            (value(string("")), false),
            (value(string("false")), true),
            (value(untyped("")), false),
            (value(untyped("0")), true),
            (typed("", AtomicType::AnyUri), false),
            (typed("urn:a", AtomicType::AnyUri), true),
            (typed("0", AtomicType::Integer), false),
            (typed("7", AtomicType::Integer), true),
            (typed("0.0", AtomicType::Decimal), false),
            (typed("-0.5", AtomicType::Decimal), true),
            (typed("-0", AtomicType::Double), false),
            (typed("NaN", AtomicType::Double), false),
            (typed("INF", AtomicType::Double), true),
        ] {
            assert_eq!(
                effective_boolean_value(&sequence),
                Ok(expected),
                "{sequence:?}"
            );
        }
    }

    #[test]
    fn other_sequences_have_no_effective_boolean_value() {
        let sample = document("<a/>");
        let context = DynamicContext::default();
        let node = Item::Node(context.add_document(&sample));
        let truth = Item::Atomic(Atomic::Boolean(true));
        for sequence in [
            vec![truth.clone(), truth.clone()],
            vec![truth, node],
            vec![Item::Atomic(atomic("2026-01-02", AtomicType::Date))],
        ] {
            let error = effective_boolean_value(&sequence).expect_err("no value");
            assert_eq!(error, Error::NoEffectiveBooleanValue);
            assert_eq!(error.code(), Some("FORG0006"));
        }
    }
}

mod primary {
    use notar_xpath::MAX_DIGITS;

    use super::*;

    #[test]
    fn literals_have_their_type() {
        let context = DynamicContext::default();
        for (text, value) in [
            ("42", atomic("42", AtomicType::Integer)),
            ("4.2", atomic("4.2", AtomicType::Decimal)),
            (".5", atomic("0.5", AtomicType::Decimal)),
            ("5.", atomic("5", AtomicType::Decimal)),
            ("4.2e0", Atomic::Double(4.2)),
            (".5E+1", Atomic::Double(5.0)),
            ("1e999", Atomic::Double(f64::INFINITY)),
            ("'it''s'", string("it's")),
            (r#""say ""hi""""#, string(r#"say "hi""#)),
            ("''", string("")),
        ] {
            let result = evaluated(text, &context);
            assert_eq!(result, [Item::Atomic(value)], "{text}");
        }
    }

    #[test]
    fn parentheses_and_commas_give_one_flat_sequence() {
        let context = DynamicContext::default();
        assert_eq!(evaluated("()", &context), []);
        assert_eq!(evaluated("((), ())", &context), []);
        assert_eq!(evaluated("((7))", &context), integers(&["7"]));
        let flat = evaluated("(1, (), (2, 3))", &context);
        assert_eq!(flat, integers(&["1", "2", "3"]));
        assert_eq!(evaluated("1, 2, 3", &context), flat);
    }

    #[test]
    fn variables_and_the_context_item_give_their_values() {
        let sample = document("<a/>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&sample);
        context.context_item = Some(Item::Node(root));
        context.bind(None, "x", integers(&["1", "2"]));
        context.bind(Some("urn:p"), "x", vec![Item::Node(root)]);
        assert_eq!(evaluated("$x", &context), integers(&["1", "2"]));
        assert_eq!(evaluated("$p:x", &context), [Item::Node(root)]);
        assert_eq!(evaluated("$Q{urn:p}x", &context), [Item::Node(root)]);
        assert_eq!(evaluated("$Q{}x", &context), integers(&["1", "2"]));
        assert_eq!(evaluated(".", &context), [Item::Node(root)]);
        let pair = integers(&["1", "2"]);
        assert_eq!(
            evaluated("$x, ., $x", &context),
            [&pair[..], &[Item::Node(root)], &pair].concat(),
            "bound sequences join the surrounding one"
        );
    }

    #[test]
    fn an_integer_over_the_digit_limit_does_not_compile() {
        let text = "9".repeat(MAX_DIGITS as usize + 1);
        let error = refused(&text);
        assert_eq!(error.kind(), &StaticErrorKind::Literal(Error::DigitLimit));
        assert_eq!(error.code(), None);
        assert_eq!(
            error.span(),
            Span {
                start: 0,
                end: text.len()
            }
        );
    }
}

mod static_context {
    use super::*;

    fn check(text: &str, kind: StaticErrorKind, code: Option<&str>, name: &str) {
        let error = refused(text);
        assert_eq!(error.kind(), &kind, "{text}");
        assert_eq!(error.code(), code, "{text}");
        let span = error.span();
        assert_eq!(&text[span.start..span.end], name, "{text}");
    }

    #[test]
    fn an_unknown_function_name_or_arity_is_refused() {
        let fn_namespace = "http://www.w3.org/2005/xpath-functions";
        let xs_namespace = "http://www.w3.org/2001/XMLSchema";
        for (text, name, namespace, local, arity) in [
            ("f()", "f", fn_namespace, "f", 0),
            ("fn:true(1)", "fn:true", fn_namespace, "true", 1),
            ("Q{urn:x}g(1)", "Q{urn:x}g", "urn:x", "g", 1),
            ("1, p:f($nowhere)", "p:f", "urn:p", "f", 1),
            ("(: c :) xs:date (., 1)", "xs:date", xs_namespace, "date", 2),
        ] {
            let kind = StaticErrorKind::UnknownFunction(Box::new(UnknownFunction {
                namespace: Some(namespace.to_owned()),
                local: local.to_owned(),
                arity,
            }));
            check(text, kind, Some("XPST0017"), name);
        }
    }

    #[test]
    fn an_unbound_prefix_is_reported_on_the_name() {
        for (text, name) in [("$q:x", "q:x"), ("(1, $ q:x)", "q:x"), ("q:f()", "q:f")] {
            check(text, StaticErrorKind::UnboundPrefix, Some("XPST0081"), name);
        }
    }

    #[test]
    fn an_undeclared_variable_is_reported_on_the_name() {
        for (text, name) in [
            ("$y", "y"),
            ("1, $ (: c :) p:y", "p:y"),
            ("$xml:x", "xml:x"),
            ("$Q{ urn:q }x", "Q{ urn:q }x"),
        ] {
            check(
                text,
                StaticErrorKind::UndeclaredVariable,
                Some("XPST0008"),
                name,
            );
        }
    }

    #[test]
    fn forms_not_evaluated_are_unsupported() {
        use Construct::{AtomicType, SimpleMap};
        for (text, construct, spanned) in [
            ("1 ! 2", SimpleMap, "1 ! 2"),
            ("1 cast as xs:float", AtomicType, "xs:float"),
        ] {
            check(text, StaticErrorKind::Unsupported(construct), None, spanned);
        }
    }

    #[test]
    fn syntax_errors_pass_through() {
        assert_eq!(refused("1,").code(), Some("XPST0003"));
    }
}

mod compiled {
    use notar_xpath::MAX_DEPTH;

    use super::*;

    #[test]
    fn one_expression_runs_on_two_threads() {
        fn shared<T: Send + Sync>(_: &T) {}
        let expression = compiled(".");
        shared(&expression);
        let documents = [document("<a/>"), document("<b/>")];
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for one in &documents {
                scope.spawn(|| {
                    let mut context = DynamicContext::default();
                    let root = context.add_document(one);
                    context.context_item = Some(Item::Node(root));
                    barrier.wait();
                    for _ in 0..100 {
                        let result = expression.evaluate(&context).expect("a node");
                        let [Item::Node(node)] = result[..] else {
                            panic!("{result:?}");
                        };
                        assert!(std::ptr::eq(node.document(), one));
                    }
                });
            }
        });
    }

    #[test]
    fn the_deepest_nesting_fits_the_small_stack() {
        on_small_stack(|| {
            let depth = MAX_DEPTH as usize;
            let text = nested("(1,", "1", ")", depth);
            let expression = compiled(&text);
            let result = expression.evaluate(&DynamicContext::default());
            assert_eq!(result.expect("a sequence").len(), depth + 1);
            assert!(!format!("{expression:?}").is_empty());
        });
    }

    #[test]
    fn hostile_nesting_is_an_error_on_the_small_stack() {
        on_small_stack(|| {
            let error = refused(&"(1,".repeat(100_000));
            assert_eq!(error.kind(), &StaticErrorKind::DepthLimit);
            // The tallest tree the parser builds within its limit.
            let ladder = "0 or 1 and 0 = 0 to 0 + 0 * 0 union 0 except -a/b[";
            let expression = compiled(&nested(ladder, "1", "]", MAX_DEPTH as usize));
            let error = expression.evaluate(&DynamicContext::default());
            assert_eq!(error, Err(Error::NoContextItem));
            // The same operators with operands that let the deepest predicate be reached.
            let ladder = "0 or 1 and 1 = 1 to 1 + 1 * . union . except -./self::node()[";
            let expression = compiled(&nested(ladder, "1", "]", MAX_DEPTH as usize));
            let fixture = document("<a>1</a>");
            let mut context = DynamicContext::default();
            context.context_item = Some(Item::Node(context.add_document(&fixture)));
            let error = expression.evaluate(&context);
            assert_eq!(error, Err(Error::OperandNotNode));
            assert!(!format!("{expression:?}").is_empty());
        });
    }
}

mod budget {
    use notar_xpath::DEFAULT_STEP_BUDGET;

    use super::*;

    #[test]
    fn an_absent_value_is_an_error() {
        let context = DynamicContext::default();
        for text in [".", "$x", "$p:x", "1, ."] {
            let error = compiled(text).evaluate(&context).expect_err(text);
            assert_eq!(error, Error::NoContextItem, "{text}");
            assert_eq!(error.code(), Some("XPDY0002"));
        }
    }

    /// The smallest budget under which `expression` has a value.
    fn needed(expression: &Expression, context: &mut DynamicContext) -> u64 {
        for budget in 0..100 {
            context.step_budget = budget;
            match expression.evaluate(context) {
                Ok(_) => return budget,
                Err(error) => assert_eq!(error, Error::StepBudget),
            }
        }
        panic!("{expression:?} needs 100 steps or more");
    }

    #[test]
    fn evaluate_shared_budget_is_the_callers_counter() {
        let mut context = DynamicContext::default();
        let expression = compiled("(1, 2, 3)");
        let mut steps = 1000;
        expression
            .evaluate_with(&context, None, &mut steps)
            .expect("a value");
        let once = 1000 - steps;
        assert!(once > 0);
        for (left, second) in [(2 * once, true), (2 * once - 1, false)] {
            let mut steps = left;
            let run = |steps: &mut u64| expression.evaluate_with(&context, None, steps);
            assert!(run(&mut steps).is_ok());
            match run(&mut steps) {
                Ok(_) => assert!(second && steps == 0),
                Err(error) => assert!(!second && error == Error::StepBudget),
            }
        }
        // `evaluate` gives each call the whole budget of the context.
        context.step_budget = once;
        for _ in 0..2 {
            expression.evaluate(&context).expect("a value");
        }
    }

    #[test]
    fn evaluate_shared_budget_comes_with_the_callers_focus() {
        let mut context = DynamicContext::default();
        context.context_item = Some(Item::Atomic(string("not this")));
        let item = Item::Atomic(string("c"));
        let mut steps = 1000;
        let value = compiled("(position(), last(), .)")
            .evaluate_with(&context, Some((&item, 3, 7)), &mut steps)
            .expect("a value");
        let mut expected = integers(&["3", "7"]);
        expected.push(item);
        assert_eq!(value, expected);
        let error = compiled(".").evaluate_with(&context, None, &mut steps);
        assert_eq!(error, Err(Error::NoContextItem));
    }

    #[test]
    fn the_budget_is_exact_and_repeatable() {
        let mut context = DynamicContext::default();
        assert_eq!(context.step_budget, DEFAULT_STEP_BUDGET);
        context.context_item = Some(Item::Atomic(string("c")));
        context.bind(None, "x", integers(&["1", "2"]));
        let mut last = 0;
        for text in [".", "(1, 2)", "($x, (), (., 2, 3))"] {
            let expression = compiled(text);
            let steps = needed(&expression, &mut context);
            assert!(steps > last, "{text}: {steps} steps after {last}");
            last = steps;
            assert_eq!(needed(&expression, &mut context), steps, "{text}");
            context.step_budget = steps - 1;
            let error = expression.evaluate(&context).expect_err(text);
            assert_eq!(error, Error::StepBudget);
            assert_eq!(error.code(), Some("XPDY0130"));
            // Each evaluation starts with the whole budget.
            context.step_budget = steps;
            for _ in 0..2 {
                expression.evaluate(&context).expect(text);
            }
        }
    }
}

mod dynamic_context {
    use super::*;

    #[test]
    fn a_missing_clock_names_the_function_that_asks() {
        let context = DynamicContext::default();
        // A missing date shows only when it is read.
        evaluated("1", &context);
        for function in ["current-date", "current-time"] {
            for error in [
                context.current_date_time(function).expect_err(function),
                context.implicit_timezone(function).expect_err(function),
            ] {
                assert_eq!(error, Error::ClockNotSupplied(function));
                assert_eq!(error.code(), None);
                assert!(error.to_string().contains(function), "{error}");
            }
        }
    }

    #[test]
    fn a_supplied_clock_is_returned_as_given() {
        let Atomic::DateTime(now) = atomic("2026-01-02T03:04:05+01:00", AtomicType::DateTime)
        else {
            unreachable!()
        };
        let Atomic::DayTimeDuration(zone) = atomic("-PT5H30M", AtomicType::DayTimeDuration) else {
            unreachable!()
        };
        let mut context = DynamicContext::default();
        context.current_date_time = Some(now);
        context.implicit_timezone = Some(zone);
        assert_eq!(context.current_date_time("current-date"), Ok(now));
        assert_eq!(context.implicit_timezone("current-date"), Ok(zone));
    }
}

mod nesting_option {
    use notar_xpath::MAX_DEPTH;

    use super::*;

    /// Whether `(((1)))`, nested `depth` deep, is within `limit`.
    fn compiles(limit: u32, depth: u32) -> bool {
        let mut context = StaticContext::default();
        context.max_depth = limit;
        match context.compile(&nested("(", "1", ")", depth as usize)) {
            Ok(_) => true,
            Err(error) => {
                assert_eq!(error.kind(), &StaticErrorKind::DepthLimit);
                false
            }
        }
    }

    #[test]
    fn the_callers_limit_is_exact() {
        assert_eq!(StaticContext::default().max_depth, MAX_DEPTH);
        for limit in [0, 3, 40] {
            assert!(compiles(limit, limit), "{limit}");
            assert!(!compiles(limit, limit + 1), "{limit}");
        }
    }

    #[test]
    fn the_limit_does_not_go_above_the_parsers() {
        on_small_stack(|| {
            for limit in [MAX_DEPTH + 1, u32::MAX] {
                assert!(compiles(limit, MAX_DEPTH), "{limit}");
                assert!(!compiles(limit, MAX_DEPTH + 1), "{limit}");
            }
        });
    }

    #[test]
    fn the_message_names_no_fixed_limit() {
        let mut context = StaticContext::default();
        context.max_depth = 0;
        let error = context.compile("(1)").expect_err("too deep");
        assert_eq!(error.to_string(), "nesting exceeds the depth limit");
    }
}

#[test]
fn reads_clock_is_true_for_the_calls_that_read_the_clock() {
    for text in [
        "current-dateTime()",
        "fn:current-date()",
        "current-time()",
        "implicit-timezone()",
        "adjust-date-to-timezone(xs:date('2020-01-01'))",
        "adjust-dateTime-to-timezone(xs:dateTime('2020-01-01T00:00:00'))",
        "adjust-time-to-timezone(xs:time('00:00:00'))",
        "(1, 2)[. lt year-from-date(current-date())]",
        "for $i in (1, 2) return ($i, current-time())",
    ] {
        assert!(compiled(text).reads_clock(), "{text}");
    }
    for text in [
        "1",
        "xs:date('2020-01-01') lt xs:date('2020-01-02')",
        "adjust-date-to-timezone(xs:date('2020-01-01'), ())",
        "adjust-dateTime-to-timezone(xs:dateTime('2020-01-01T00:00:00'), ())",
        "adjust-time-to-timezone(xs:time('00:00:00'), ())",
        "dateTime(xs:date('2020-01-01'), xs:time('00:00:00'))",
    ] {
        assert!(!compiled(text).reads_clock(), "{text}");
    }
}

fn nothing<'d>(
    _: Vec<Sequence<'d>>,
    _: &mut notar_xpath::CallContext<'_, 'd>,
) -> Result<Sequence<'d>, Error> {
    Ok(Vec::new())
}

#[test]
fn function_registry_host_takes_only_new_functions_of_a_language() {
    use notar_xpath::RegisterError;

    let mut context = StaticContext::default();
    let current = context.register_language_function("current", &[], "item()*", nothing);
    assert_eq!(current, Ok(()));
    context.compile("current()").expect("registered");
    for taken in ["current", "current-date"] {
        let again = context.register_language_function(taken, &[], "item()*", nothing);
        assert_eq!(again, Err(RegisterError::Duplicate), "{taken}");
    }
    let library = "http://www.w3.org/2005/xpath-functions";
    assert_eq!(
        context.register_function(library, "other", &[], "item()*", nothing),
        Err(RegisterError::ReservedNamespace)
    );
    assert_eq!(Error::Host(Some("FODC0002")).code(), Some("FODC0002"));
    assert_eq!(Error::Host(None).code(), None);
}
