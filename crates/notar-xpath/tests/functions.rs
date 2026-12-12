//! The function registry: resolution, conversion of arguments, host functions and the boolean
//! functions.

use notar_xml::Document;
use notar_xpath::{
    Arity, Atomic, CallContext, Decimal, DynamicContext, Error, Function, Item, RegisterError,
    Sequence, StaticContext, StaticError, StaticErrorKind,
};

const FN: &str = "http://www.w3.org/2005/xpath-functions";
const XS: &str = "http://www.w3.org/2001/XMLSchema";
const MATH: &str = "http://www.w3.org/2005/xpath-functions/math";

fn document(xml: &str) -> Document {
    notar_xml::parse(xml.as_bytes(), &notar_xml::Options::default()).expect(xml)
}

type Call<'d> = Result<Sequence<'d>, Error>;

/// Returns its first argument as it received it.
fn echo<'d>(mut args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    Ok(args.remove(0))
}

/// Returns the call's context item, which in a predicate is the one being filtered.
fn focus<'d>(_: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    Ok(cx.focus.cloned().into_iter().collect())
}

/// Returns the step budget of the dynamic context.
fn budget<'d>(_: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let budget = i64::try_from(cx.context.step_budget).expect("a small budget");
    Ok(vec![Item::Atomic(Atomic::Integer(Decimal::from(budget)))])
}

fn one<'d>(_: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    Ok(vec![string("one")])
}

fn two<'d>(_: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    Ok(vec![string("two")])
}

fn other<'d>(_: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    Ok(vec![string("u")])
}

fn spin<'d>(_: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    loop {
        cx.charge(1)?;
    }
}

fn host() -> StaticContext {
    let mut context = StaticContext::default();
    context.declare_namespace("t", "urn:t");
    context.declare_namespace("u", "urn:u");
    context.declare_namespace("f", FN);
    let functions: [(&str, &[&str], &str); 7] = [
        ("text", &["xs:string?"], "item()*"),
        ("double", &["xs:double"], "item()*"),
        ("numeric", &["xs:numeric?"], "item()*"),
        ("items", &["item()*"], "item()*"),
        ("optional", &["xs:string?"], "item()*"),
        ("one", &["xs:string"], "item()*"),
        ("many", &["xs:integer+"], "item()*"),
    ];
    for (local, params, result) in functions {
        context
            .register_function("urn:t", local, params, result, echo)
            .expect(local);
    }
    context
}

fn refused(context: &StaticContext, text: &str) -> StaticError {
    context.compile(text).expect_err(text)
}

fn string(text: &str) -> Item<'static> {
    Item::Atomic(Atomic::String(text.into()))
}

mod resolve {
    use super::*;

    fn unknown(text: &str, name: &str, message: &str) {
        let context = host();
        let error = refused(&context, text);
        assert_eq!(error.code(), Some("XPST0017"), "{text}");
        assert!(
            matches!(error.kind(), StaticErrorKind::UnknownFunction(_)),
            "{text}"
        );
        assert_eq!(error.to_string(), message, "{text}");
        let span = error.span();
        assert_eq!(&text[span.start..span.end], name, "{text}");
    }

    #[test]
    fn function_registry_resolve_one_entry_by_any_spelling() {
        let context = host();
        let dynamic = DynamicContext::default();
        for text in [
            "true()",
            "fn:true()",
            "Q{http://www.w3.org/2005/xpath-functions}true()",
            "f:true()",
            "(: c :) fn:true (  )",
        ] {
            let value = context.compile(text).expect(text).evaluate(&dynamic);
            assert_eq!(
                value,
                Ok(vec![Item::Atomic(Atomic::Boolean(true))]),
                "{text}"
            );
        }
        assert!(context.compile("f:not(1)").is_ok());
    }

    #[test]
    fn function_registry_resolve_unknown_name_or_arity_is_static() {
        let fn_name =
            |local: &str, arity: usize| format!("unknown function Q{{{FN}}}{local}#{arity}");
        unknown("fn:true(1)", "fn:true", &fn_name("true", 1));
        unknown(
            "fn:format-date(., 1)",
            "fn:format-date",
            &fn_name("format-date", 2),
        );
        unknown(
            "Q{http://www.w3.org/2005/xpath-functions/math}pi()",
            "Q{http://www.w3.org/2005/xpath-functions/math}pi",
            &format!("unknown function Q{{{MATH}}}pi#0"),
        );
        unknown(
            "xs:date(., 1)",
            "xs:date",
            &format!("unknown function Q{{{XS}}}date#2"),
        );
        unknown("foo()", "foo", &fn_name("foo", 0));
        unknown("Q{}foo(1, 2)", "Q{}foo", "unknown function Q{}foo#2");
    }

    #[test]
    fn function_registry_resolve_nested_calls_are_static_too() {
        let fn_name = |local: &str| format!("unknown function Q{{{FN}}}{local}#0");
        unknown("not(foo())", "foo", &fn_name("foo"));
        unknown("(1, 2)[foo()]", "foo", &fn_name("foo"));
        unknown("a/b[not(bar())]", "bar", &fn_name("bar"));
        unknown("if (true()) then 1 else baz()", "baz", &fn_name("baz"));
    }

    #[test]
    fn function_registry_resolve_names_the_outermost_call() {
        let message = format!("unknown function Q{{{FN}}}outer#1");
        unknown("outer(inner())", "outer", &message);
    }

    #[test]
    fn function_registry_resolve_an_unbound_prefix_is_not_a_function_error() {
        let error = refused(&host(), "q:f()");
        assert_eq!(error.kind(), &StaticErrorKind::UnboundPrefix);
    }
}

mod conversion {
    use super::*;

    fn run<'d>(text: &str, context: &DynamicContext<'d>) -> Call<'d> {
        host().compile(text).expect(text).evaluate(context)
    }

    #[test]
    fn function_registry_conversion_atomizes_and_casts_untyped() {
        let document = document("<a x='1.5' y='abc'/>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        let a = root
            .at(document.children(root.id()).next().unwrap())
            .unwrap();
        context.context_item = Some(Item::Node(a));
        assert_eq!(run("t:text(@x)", &context), Ok(vec![string("1.5")]));
        assert_eq!(
            run("t:double(@x)", &context),
            Ok(vec![Item::Atomic(Atomic::Double(1.5))])
        );
        assert_eq!(run("t:double(@y)", &context), Err(Error::InvalidValue));
        assert_eq!(
            run("t:numeric(@x)", &context),
            Ok(vec![Item::Atomic(Atomic::Double(1.5))])
        );
    }

    #[test]
    fn function_registry_conversion_promotes_numbers_and_uris() {
        let context = DynamicContext::default();
        assert_eq!(
            run("t:double(1)", &context),
            Ok(vec![Item::Atomic(Atomic::Double(1.0))])
        );
        assert_eq!(
            run("t:double(1.5)", &context),
            Ok(vec![Item::Atomic(Atomic::Double(1.5))])
        );
        assert_eq!(
            run("t:text('u' cast as xs:anyURI)", &context),
            Ok(vec![string("u")])
        );
        let numeric = run("t:numeric(1)", &context).expect("an integer is numeric");
        assert_eq!(numeric[0], Item::Atomic(Atomic::Integer(Decimal::from(1))));
    }

    #[test]
    fn function_registry_conversion_keeps_items_for_item_parameters() {
        let document = document("<a x='1'/>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        let a = root
            .at(document.children(root.id()).next().unwrap())
            .unwrap();
        context.context_item = Some(Item::Node(a));
        let value = run("t:items((@x, 'z'))", &context).expect("items");
        assert!(matches!(value[0], Item::Node(_)));
        assert_eq!(value[1], string("z"));
    }

    #[test]
    fn function_registry_conversion_refuses_wrong_cardinality_and_type() {
        let context = DynamicContext::default();
        for text in [
            "t:optional((1, 2))",
            "t:one(())",
            "t:many(())",
            "t:text('2020-01-01' cast as xs:date)",
            "t:text(1)",
            "t:double('1')",
        ] {
            assert_eq!(run(text, &context), Err(Error::ArgumentType), "{text}");
        }
        assert_eq!(Error::ArgumentType.code(), Some("XPTY0004"));
    }

    #[test]
    fn function_registry_conversion_accepts_empty_for_an_optional_parameter() {
        assert_eq!(
            run("t:optional(())", &DynamicContext::default()),
            Ok(vec![])
        );
        assert_eq!(
            run("t:many((1, 2))", &DynamicContext::default()).map(|v| v.len()),
            Ok(2)
        );
    }
}

mod registry {
    use super::*;

    fn names(context: &StaticContext) -> Vec<(Option<String>, String, Arity)> {
        context
            .functions()
            .map(|(namespace, local, arity)| {
                (namespace.map(str::to_owned), local.to_owned(), arity)
            })
            .collect()
    }

    #[test]
    fn function_registry_host_resolves_like_a_built_in() {
        let mut context = StaticContext::default();
        context.declare_namespace("t", "urn:t");
        context.declare_namespace("u", "urn:u");
        let registered = [
            context.register_function("urn:t", "focus", &[], "item()*", focus),
            context.register_function("urn:t", "budget", &[], "item()*", budget),
            context.register_function("urn:t", "same", &["item()*"], "item()*", one),
            context.register_function("urn:t", "same", &["item()*", "item()*"], "item()*", two),
            context.register_function("urn:u", "same", &["item()*"], "item()*", other),
        ];
        assert!(registered.iter().all(Result::is_ok), "{registered:?}");
        let run = |text: &str| {
            let mut dynamic = DynamicContext::default();
            dynamic.step_budget = 1000;
            dynamic.context_item = Some(string("ctx"));
            context.compile(text).expect(text).evaluate(&dynamic)
        };
        assert_eq!(run("t:same(1)"), Ok(vec![string("one")]));
        assert_eq!(run("t:same(1, 2)"), Ok(vec![string("two")]));
        assert_eq!(run("u:same(1)"), Ok(vec![string("u")]));
        assert_eq!(run("Q{urn:u}same(1)"), Ok(vec![string("u")]));
        assert_eq!(run("t:focus()"), Ok(vec![string("ctx")]));
        assert_eq!(
            run("t:budget()"),
            Ok(vec![Item::Atomic(Atomic::Integer(Decimal::from(1000)))])
        );
        assert_eq!(
            run("('a', 'b')[t:focus() = 'b']"),
            Ok(vec![string("b")]),
            "a predicate sets the focus"
        );
        assert!(context.compile("t:same(1, 2, 3)").is_err());
    }

    #[test]
    fn function_registry_host_takes_a_function_with_state() {
        struct Answer(&'static str);
        impl Function for Answer {
            fn call<'d>(&self, _: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
                Ok(vec![string(self.0)])
            }
        }
        let mut context = StaticContext::default();
        context.declare_namespace("t", "urn:t");
        let registered =
            context.register_function("urn:t", "state", &[], "item()*", Answer("kept"));
        assert_eq!(registered, Ok(()));
        let value = context.compile("t:state()").unwrap();
        assert_eq!(
            value.evaluate(&DynamicContext::default()),
            Ok(vec![string("kept")])
        );
    }

    #[test]
    fn function_registry_host_evaluates_on_two_threads() {
        let mut context = StaticContext::default();
        context.declare_namespace("t", "urn:t");
        context
            .register_function("urn:t", "focus", &[], "item()*", focus)
            .unwrap();
        let expression = context.compile("t:focus()").unwrap();
        std::thread::scope(|scope| {
            let threads = ["one", "two"].map(|text| {
                let expression = &expression;
                scope.spawn(move || {
                    let mut dynamic = DynamicContext::default();
                    dynamic.context_item = Some(string(text));
                    expression.evaluate(&dynamic)
                })
            });
            let [one, two] = threads.map(|thread| thread.join().unwrap());
            assert_eq!(one, Ok(vec![string("one")]));
            assert_eq!(two, Ok(vec![string("two")]));
        });
    }

    #[test]
    fn function_registry_host_refused_leaves_the_context_unchanged() {
        let mut context = host();
        let before = names(&context);
        let mut register = |namespace: &str, local: &str, params: &[&str], result: &str| {
            context.register_function(namespace, local, params, result, echo)
        };
        for reserved in [
            FN,
            XS,
            MATH,
            "http://www.w3.org/2005/xpath-functions/map",
            "http://www.w3.org/2005/xpath-functions/array",
            "http://www.w3.org/XML/1998/namespace",
        ] {
            assert_eq!(
                register(reserved, "g", &[], "item()*"),
                Err(RegisterError::ReservedNamespace),
                "{reserved}"
            );
        }
        assert_eq!(
            register("", "g", &[], "item()*"),
            Err(RegisterError::EmptyNamespace)
        );
        assert_eq!(
            register("urn:t", "text", &["item()*"], "item()*"),
            Err(RegisterError::Duplicate)
        );
        for (params, result) in [
            (&["xs:nonsense"][..], "item()*"),
            (&["xs:string"][..], "xs:nonsense"),
            (&["("][..], "item()*"),
            (&[][..], "p:unbound"),
        ] {
            assert!(
                matches!(
                    register("urn:t", "g", params, result),
                    Err(RegisterError::InvalidSignature(_))
                ),
                "{params:?} as {result}"
            );
        }
        assert_eq!(names(&context), before);
        assert!(context.compile("t:g()").is_err());
    }

    #[test]
    fn function_registry_host_refused_a_body_that_charges_runs_out_of_steps() {
        let mut context = StaticContext::default();
        context.declare_namespace("t", "urn:t");
        context
            .register_function("urn:t", "spin", &[], "item()*", spin)
            .unwrap();
        let mut dynamic = DynamicContext::default();
        dynamic.step_budget = 1000;
        let value = context.compile("t:spin()").unwrap().evaluate(&dynamic);
        assert_eq!(value, Err(Error::StepBudget));
    }

    #[test]
    fn function_registry_listing_has_each_built_in_once() {
        let listed = names(&StaticContext::default());
        for (local, arity) in [("true", 0), ("false", 0), ("not", 1), ("boolean", 1)] {
            let entry = (Some(FN.to_owned()), local.to_owned(), Arity::Exactly(arity));
            assert_eq!(listed.iter().filter(|e| **e == entry).count(), 1, "{local}");
        }
        for (index, entry) in listed.iter().enumerate() {
            assert!(!listed[..index].contains(entry), "{entry:?} twice");
        }
    }

    #[test]
    fn function_registry_listing_follows_the_context_it_was_added_to() {
        let mut context = StaticContext::default();
        let before = context.clone();
        let other = StaticContext::default();
        context
            .register_function("urn:t", "f", &["item()"], "item()*", echo)
            .unwrap();
        let after = context.clone();
        let entry = (Some("urn:t".to_owned()), "f".to_owned(), Arity::Exactly(1));
        assert!(names(&context).contains(&entry));
        assert!(names(&after).contains(&entry));
        assert!(!names(&before).contains(&entry));
        assert!(!names(&other).contains(&entry));
        assert_eq!(
            names(&context).last(),
            Some(&entry),
            "host entries come last"
        );
    }
}

mod boolean {
    use super::*;

    fn run<'d>(text: &str, context: &DynamicContext<'d>) -> Call<'d> {
        StaticContext::default()
            .compile(text)
            .expect(text)
            .evaluate(context)
    }

    fn truth(text: &str, expected: bool) {
        let context = DynamicContext::default();
        for call in ["boolean", "not"] {
            let want = if call == "not" { !expected } else { expected };
            let value = run(&format!("{call}({text})"), &context);
            assert_eq!(
                value,
                Ok(vec![Item::Atomic(Atomic::Boolean(want))]),
                "{call}({text})"
            );
        }
    }

    #[test]
    fn boolean_functions_constants() {
        let context = DynamicContext::default();
        let boolean = |value| Ok(vec![Item::Atomic(Atomic::Boolean(value))]);
        assert_eq!(run("true()", &context), boolean(true));
        assert_eq!(run("false()", &context), boolean(false));
    }

    #[test]
    fn boolean_functions_follow_the_effective_boolean_value() {
        for (text, expected) in [
            ("()", false),
            ("true()", true),
            ("false()", false),
            ("''", false),
            ("'a'", true),
            ("'' cast as xs:anyURI", false),
            ("'u' cast as xs:anyURI", true),
            ("'' cast as xs:untypedAtomic", false),
            ("'a' cast as xs:untypedAtomic", true),
            ("0", false),
            ("1", true),
            ("0.0", false),
            ("0.5", true),
            ("0e0", false),
            ("2e0", true),
            ("'NaN' cast as xs:double", false),
            ("'INF' cast as xs:double", true),
        ] {
            truth(text, expected);
        }
    }

    #[test]
    fn boolean_functions_a_node_first_is_true() {
        let document = document("<a/>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        context.context_item = Some(Item::Node(root));
        for text in ["boolean(.)", "boolean((., 1, 2))", "not((., 'a'))"] {
            let value = run(text, &context).expect(text);
            let expected = !text.starts_with("not");
            assert_eq!(
                value,
                vec![Item::Atomic(Atomic::Boolean(expected))],
                "{text}"
            );
        }
    }

    #[test]
    fn boolean_functions_refuse_what_has_no_value() {
        let context = DynamicContext::default();
        for text in [
            "boolean((1, 2))",
            "not((1, 2))",
            "boolean(('a', 'b'))",
            "boolean('2020-01-01' cast as xs:date)",
            "not('2020-01-01' cast as xs:date)",
        ] {
            assert_eq!(
                run(text, &context),
                Err(Error::NoEffectiveBooleanValue),
                "{text}"
            );
        }
        assert_eq!(Error::NoEffectiveBooleanValue.code(), Some("FORG0006"));
    }
}

mod string {
    use super::*;

    const CODEPOINT: &str = "http://www.w3.org/2005/xpath-functions/collation/codepoint";

    fn run<'d>(text: &str, context: &DynamicContext<'d>) -> Call<'d> {
        StaticContext::default()
            .compile(text)
            .expect(text)
            .evaluate(context)
    }

    fn eval(text: &str) -> Sequence<'static> {
        run(text, &DynamicContext::default()).expect(text)
    }

    fn error(text: &str) -> Error {
        run(text, &DynamicContext::default()).expect_err(text)
    }

    fn integer(value: i64) -> Item<'static> {
        Item::Atomic(Atomic::Integer(Decimal::from(value)))
    }

    fn truth(value: bool) -> Item<'static> {
        Item::Atomic(Atomic::Boolean(value))
    }

    fn expect(cases: &[(&str, Item<'static>)]) {
        for (text, item) in cases {
            assert_eq!(eval(text), vec![item.clone()], "{text}");
        }
    }

    #[test]
    fn string_fn_codepoint_counts_positions_in_codepoints() {
        expect(&[
            ("string-length('a𝄞b')", integer(3)),
            ("substring('a𝄞b', 2, 1)", string("𝄞")),
            ("substring('a𝄞b', 3)", string("b")),
            ("translate('a𝄞b', '𝄞', 'x')", string("axb")),
            ("translate('axb', 'x', '𝄞')", string("a𝄞b")),
            ("substring('12345', 1.5, 2.6)", string("234")),
            ("substring('12345', 0 div 0E0, 3)", string("")),
            ("substring('12345', -42, 1 div 0E0)", string("12345")),
            ("substring('12345', -1 div 0E0, 1 div 0E0)", string("")),
            ("substring('12345', 0.49999999999999994, 2)", string("1")),
            ("substring('12345', 0, 3)", string("12")),
            ("substring('12345', 2)", string("2345")),
            ("substring('12345', 5, 5)", string("5")),
            ("substring('12345', 6)", string("")),
        ]);
        assert_eq!(
            eval("string-to-codepoints('a𝄞b')"),
            vec![integer(97), integer(0x1D11E), integer(98)]
        );
    }

    #[test]
    fn string_fn_empty_and_context() {
        expect(&[
            ("string(())", string("")),
            ("string-length(())", integer(0)),
            ("normalize-space(())", string("")),
            ("upper-case(())", string("")),
            ("lower-case(())", string("")),
            ("substring((), 1)", string("")),
            ("substring-before((), 'a')", string("")),
            ("substring-after((), 'a')", string("")),
            ("translate((), 'a', 'b')", string("")),
            ("string-join((), ',')", string("")),
            ("codepoints-to-string(())", string("")),
            ("contains((), ())", truth(true)),
            ("starts-with((), ())", truth(true)),
            ("ends-with((), ())", truth(true)),
            ("contains((), 'a')", truth(false)),
            ("contains('a', ())", truth(true)),
        ]);
        for text in [
            "compare((), 'a')",
            "compare('a', ())",
            "string-to-codepoints(())",
        ] {
            assert_eq!(eval(text), Vec::new(), "{text}");
        }

        let document = document("<a> x  <b>y</b> </a>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        context.context_item = Some(Item::Node(root));
        for (text, expected) in [
            ("string()", string(" x  y ")),
            ("string-length()", integer(6)),
            ("normalize-space()", string("x y")),
        ] {
            assert_eq!(run(text, &context), Ok(vec![expected]), "{text}");
        }
        for text in ["string()", "string-length()", "normalize-space()"] {
            assert_eq!(
                run(text, &DynamicContext::default()),
                Err(Error::NoContextItem),
                "{text}"
            );
        }
        for text in [
            "contains(('a', 'b'), 'a')",
            "string-length(('a', 'b'))",
            "substring('a', (1, 2))",
        ] {
            assert_eq!(error(text), Error::ArgumentType, "{text}");
        }
    }

    #[test]
    fn string_fn_values() {
        expect(&[
            ("string(1.50)", string("1.5")),
            ("string(1e0)", string("1")),
            ("string(true())", string("true")),
            ("normalize-space('  a \t b\n')", string("a b")),
            ("upper-case('abc')", string("ABC")),
            ("lower-case('ABC')", string("abc")),
            ("string-join(('a', 'b', 'c'))", string("abc")),
            ("string-join(('a', 'b', 'c'), '-')", string("a-b-c")),
            ("string-join(('a', 1, 2.5), '')", string("a12.5")),
            ("contains('tattoo', 'tat')", truth(true)),
            ("contains('tattoo', 'tot')", truth(false)),
            ("starts-with('tattoo', 'tat')", truth(true)),
            ("starts-with('tattoo', 'too')", truth(false)),
            ("ends-with('tattoo', 'too')", truth(true)),
            ("ends-with('tattoo', 'tat')", truth(false)),
            ("substring-before('tattoo', 'attoo')", string("t")),
            ("substring-before('tattoo', 'x')", string("")),
            ("substring-before('tattoo', '')", string("")),
            ("substring-after('tattoo', 'tat')", string("too")),
            ("substring-after('tattoo', 'x')", string("")),
            ("substring-after('tattoo', '')", string("tattoo")),
            ("translate('bar', 'abc', 'ABC')", string("BAr")),
            ("translate('--aaa--', 'abc-', 'ABC')", string("AAA")),
            ("translate('aab', 'aa', 'xy')", string("xxb")),
            ("compare('a', 'a')", integer(0)),
            ("compare('a', 'b')", integer(-1)),
            ("compare('b', 'a')", integer(1)),
            ("codepoints-to-string((72, 105))", string("Hi")),
        ]);
    }

    #[test]
    fn string_fn_concat_arity() {
        expect(&[
            ("concat(1, 1.50, ())", string("11.5")),
            ("concat('a', 'b')", string("ab")),
            (
                "concat('a', (), 'c', 4, 5e0, true(), 'g')",
                string("ac45trueg"),
            ),
        ]);
        let twelve = format!("concat({})", ["'x'"; 12].join(", "));
        expect(&[(&twelve, string("xxxxxxxxxxxx"))]);
        for text in ["concat('a')", "concat()"] {
            let error = StaticContext::default().compile(text).expect_err(text);
            assert_eq!(error.code(), Some("XPST0017"), "{text}");
        }
    }

    #[test]
    fn string_fn_collation() {
        for (call, args, expected) in [
            ("contains", "'abc', 'b'", truth(true)),
            ("starts-with", "'abc', 'ab'", truth(true)),
            ("ends-with", "'abc', 'bc'", truth(true)),
            ("substring-before", "'abc', 'b'", string("a")),
            ("substring-after", "'abc', 'b'", string("c")),
            ("compare", "'a', 'B'", integer(1)),
            ("compare", "'𝄞', '\u{FFFD}'", integer(1)),
        ] {
            assert_eq!(
                eval(&format!("{call}({args}, '{CODEPOINT}')")),
                eval(&format!("{call}({args})")),
                "{call}({args})"
            );
            assert_eq!(eval(&format!("{call}({args})")), vec![expected], "{call}");
        }
        for call in [
            "contains",
            "starts-with",
            "ends-with",
            "substring-before",
            "substring-after",
            "compare",
        ] {
            for uri in [
                "http://www.w3.org/2013/collation/UCA?lang=en",
                "http://www.w3.org/2005/xpath-functions/collation/html-ascii-case-insensitive",
                "collation/codepoint",
                "nonsense",
                "",
            ] {
                for args in ["'a', 'b'", "(), ()", "'', ''"] {
                    assert_eq!(
                        error(&format!("{call}({args}, '{uri}')")),
                        Error::UnknownCollation,
                        "{call}({args}, '{uri}')"
                    );
                }
            }
        }
        assert_eq!(Error::UnknownCollation.code(), Some("FOCH0002"));
    }

    #[test]
    fn string_fn_codepoints_and_case() {
        for bad in [0, 0x1F, 0xD800, 0xFFFE, 0x11_0000, -1] {
            assert_eq!(
                error(&format!("codepoints-to-string({bad})")),
                Error::InvalidCodepoint,
                "{bad}"
            );
        }
        assert_eq!(
            error("codepoints-to-string((65, 0))"),
            Error::InvalidCodepoint
        );
        for good in [0x9, 0x20, 0xFFFD, 0x10000, 0x10FFFF] {
            let text = char::from_u32(good).unwrap().to_string();
            assert_eq!(
                eval(&format!("codepoints-to-string({good})")),
                vec![string(&text)],
                "{good}"
            );
        }
        assert_eq!(Error::InvalidCodepoint.code(), Some("FOCH0001"));
        expect(&[
            ("upper-case('ß')", string("SS")),
            ("lower-case('İ')", string("i\u{307}")),
        ]);
    }
}

mod numeric {
    use super::*;
    use proptest::prelude::*;

    fn run<'d>(text: &str, context: &DynamicContext<'d>) -> Call<'d> {
        StaticContext::default()
            .compile(text)
            .expect(text)
            .evaluate(context)
    }

    fn eval(text: &str) -> Sequence<'static> {
        run(text, &DynamicContext::default()).expect(text)
    }

    fn error(text: &str) -> Error {
        run(text, &DynamicContext::default()).expect_err(text)
    }

    /// The type and canonical value of each result, as `Integer 3`.
    fn shown(text: &str, context: &DynamicContext<'_>) -> Vec<String> {
        run(text, context)
            .expect(text)
            .iter()
            .map(|item| match item {
                Item::Atomic(value) => format!("{:?} {value}", value.atomic_type()),
                Item::Node(_) => panic!("{text}: a node"),
            })
            .collect()
    }

    fn expect(cases: &[(&str, &str)]) {
        let context = DynamicContext::default();
        for (text, expected) in cases {
            assert_eq!(shown(text, &context), [*expected], "{text}");
        }
    }

    #[test]
    fn numeric_rounding_keeps_the_type_and_the_exact_value() {
        expect(&[
            ("round(2.5)", "Decimal 3"),
            ("round(-2.5)", "Decimal -2"),
            ("round(-0.5)", "Decimal 0"),
            ("round(2.4999)", "Decimal 2"),
            ("round(3)", "Integer 3"),
            ("round(1.125, 2)", "Decimal 1.13"),
            ("round(-1.125, 2)", "Decimal -1.12"),
            ("round(1234.5678, 2)", "Decimal 1234.57"),
            ("round(1250, -2)", "Integer 1300"),
            ("round(-1250, -2)", "Integer -1200"),
            ("round(1234.5678, -2)", "Decimal 1200"),
            ("round(7, 3)", "Integer 7"),
            ("round-half-to-even(0.5)", "Decimal 0"),
            ("round-half-to-even(1.5)", "Decimal 2"),
            ("round-half-to-even(2.5)", "Decimal 2"),
            ("round-half-to-even(-2.5)", "Decimal -2"),
            ("round-half-to-even(-3.5)", "Decimal -4"),
            ("round-half-to-even(2.675, 2)", "Decimal 2.68"),
            ("round-half-to-even(0.125, 2)", "Decimal 0.12"),
            ("round-half-to-even(-0.125, 2)", "Decimal -0.12"),
            ("round-half-to-even(1250, -2)", "Integer 1200"),
            ("round-half-to-even(1350, -2)", "Integer 1400"),
            ("floor(-2)", "Integer -2"),
            ("floor(2.5)", "Decimal 2"),
            ("floor(-2.5)", "Decimal -3"),
            ("ceiling(2.5)", "Decimal 3"),
            ("ceiling(-0.5)", "Decimal 0"),
            ("ceiling(2.000000000000000000001)", "Decimal 3"),
            ("abs(-3)", "Integer 3"),
            ("abs(-2.5)", "Decimal 2.5"),
            ("abs(-0.0)", "Decimal 0"),
        ]);
    }

    #[test]
    fn numeric_rounding_of_doubles_uses_the_binary_value() {
        expect(&[
            ("round(2.5e0)", "Double 3"),
            ("round(-2.5e0)", "Double -2"),
            ("round(-0.5e0)", "Double -0"),
            ("round(-0.4e0)", "Double -0"),
            ("round(0.4e0)", "Double 0"),
            ("round(0.1e0 + 0.2e0, 1)", "Double 0.3"),
            ("round(35.425e0, 2)", "Double 35.42"),
            ("round(1.135e0, 2)", "Double 1.14"),
            ("round-half-to-even(0.125e0, 2)", "Double 0.12"),
            ("round-half-to-even(2.675e0, 2)", "Double 2.67"),
            ("round-half-to-even(2.5e0)", "Double 2"),
            ("floor(-0.5e0)", "Double -1"),
            ("ceiling(-0.5e0)", "Double -0"),
            ("ceiling(0.5e0)", "Double 1"),
            ("abs(-2.5e0)", "Double 2.5"),
            ("abs(-0e0)", "Double 0"),
            ("round(1250e0, -2)", "Double 1300"),
        ]);
    }

    #[test]
    fn numeric_rounding_keeps_nan_and_infinities() {
        for function in ["abs", "round", "round-half-to-even", "floor", "ceiling"] {
            expect(&[
                (&format!("{function}(1 div 0e0)"), "Double INF"),
                (&format!("{function}(0 div 0e0)"), "Double NaN"),
            ]);
        }
        expect(&[
            ("abs(-1 div 0e0)", "Double INF"),
            ("round(-1 div 0e0)", "Double -INF"),
            ("round(1 div 0e0, 2)", "Double INF"),
            ("round-half-to-even(-1 div 0e0, -2)", "Double -INF"),
        ]);
    }

    #[test]
    fn numeric_rounding_of_long_decimals_is_exact() {
        expect(&[
            (
                "round(123456789012345678901234567.895, 2)",
                "Decimal 123456789012345678901234567.9",
            ),
            (
                "round-half-to-even(1234567890123456789012345.675, 2)",
                "Decimal 1234567890123456789012345.68",
            ),
            (
                "floor(-123456789012345678901234567.5)",
                "Decimal -123456789012345678901234568",
            ),
            ("round(0.000000000000000000000000000001, 29)", "Decimal 0"),
        ]);
    }

    #[test]
    fn numeric_rounding_of_the_empty_sequence_is_empty() {
        for text in [
            "abs(())",
            "floor(())",
            "ceiling(())",
            "round(())",
            "round((), 2)",
            "round-half-to-even(())",
            "round-half-to-even((), 2)",
        ] {
            assert_eq!(eval(text), Vec::new(), "{text}");
        }
    }

    #[test]
    fn numeric_rounding_converts_untyped_values_and_refuses_others() {
        let document = document("<a><b>2.5</b></a>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        context.context_item = Some(Item::Node(root));
        assert_eq!(shown("round(a/b)", &context), ["Double 3"]);
        assert_eq!(shown("abs(a/b)", &context), ["Double 2.5"]);
        for text in [
            "round('a')",
            "round((1, 2))",
            "round(1.5, 1.5)",
            "abs(true())",
        ] {
            assert_eq!(error(text), Error::ArgumentType, "{text}");
        }
    }

    /// `unscaled * 10^-scale` as a decimal literal.
    fn literal(unscaled: i128, scale: u32) -> String {
        let width = scale as usize + 1;
        let digits = format!("{:0>width$}", unscaled.unsigned_abs());
        let (int, frac) = digits.split_at(digits.len() - scale as usize);
        let sign = if unscaled < 0 { "-" } else { "" };
        format!("{sign}{int}.{frac}")
    }

    fn decimal_of(text: &str) -> Decimal {
        match eval(text).as_slice() {
            [Item::Atomic(Atomic::Decimal(value) | Atomic::Integer(value))] => value.clone(),
            other => panic!("{text}: {other:?}"),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn numeric_property_rounding_stays_within_half_a_unit(
            unscaled in any::<i128>(),
            scale in 1u32..=30,
            places in -30i32..=30,
        ) {
            let text = literal(unscaled, scale);
            let value = Decimal::parse_decimal(&text).unwrap();
            let half = if places >= 0 {
                format!("0.{}5", "0".repeat(places as usize))
            } else {
                format!("5{}", "0".repeat((-places - 1) as usize))
            };
            let half = Decimal::parse_decimal(&half).unwrap();
            for function in ["round", "round-half-to-even"] {
                let rounded = decimal_of(&format!("{function}({text}, {places})"));
                let difference = rounded.checked_sub(&value).unwrap();
                prop_assert!(difference <= half, "{function} {text} {places}");
                prop_assert!(-difference <= half, "{function} {text} {places}");
            }
            let low = decimal_of(&format!("floor({text})"));
            let high = decimal_of(&format!("ceiling({text})"));
            prop_assert!(low <= value && value <= high, "{text}");
        }
    }

    #[test]
    fn numeric_number_casts_to_double() {
        let context = DynamicContext::default();
        for (text, expected) in [
            ("number('12.5')", "Double 12.5"),
            ("number(' 1e3 ')", "Double 1000"),
            ("number(true())", "Double 1"),
            ("number(false())", "Double 0"),
            ("number(3)", "Double 3"),
            ("number(2.5)", "Double 2.5"),
            ("number('abc')", "Double NaN"),
            ("number('0x10')", "Double NaN"),
            ("number('')", "Double NaN"),
            ("number(())", "Double NaN"),
            ("number('INF ')", "Double INF"),
            ("number('-INF')", "Double -INF"),
            ("number('2020-01-01' cast as xs:date)", "Double NaN"),
        ] {
            assert_eq!(shown(text, &context), [expected], "{text}");
        }
        assert_eq!(error("number(('1', '2'))"), Error::ArgumentType);
    }

    #[test]
    fn numeric_number_reads_the_context_item_and_untyped_nodes() {
        let document = document("<a> 12 <b>x</b></a>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        context.context_item = Some(Item::Node(root));
        assert_eq!(shown("number(a/b)", &context), ["Double NaN"]);
        assert_eq!(shown("a/number()", &context), ["Double NaN"]);
        assert_eq!(shown("number(a/text()[1])", &context), ["Double 12"]);
        context.context_item = Some(Item::Atomic(Atomic::String(" 7 ".into())));
        assert_eq!(shown("number()", &context), ["Double 7"]);
        assert_eq!(
            run("number()", &DynamicContext::default()),
            Err(Error::NoContextItem)
        );
    }

    fn formatted(text: &str) -> String {
        match eval(text).as_slice() {
            [Item::Atomic(Atomic::String(value))] => value.to_string(),
            other => panic!("{text}: {other:?}"),
        }
    }

    fn check_formats(cases: &[(&str, &str)]) {
        for (text, expected) in cases {
            assert_eq!(formatted(text), *expected, "{text}");
        }
    }

    #[test]
    fn numeric_format_integer_digit_patterns() {
        check_formats(&[
            ("format-integer(7, '00')", "07"),
            ("format-integer(123, '1')", "123"),
            ("format-integer(123, '00001')", "00123"),
            ("format-integer(-123, '99999')", "-00123"),
            ("format-integer(0, '000')", "000"),
            ("format-integer(1234567, '#,##0')", "1,234,567"),
            ("format-integer(1500000, '#,###,000')", "1,500,000"),
            ("format-integer(1234567890, '#,##0')", "1,234,567,890"),
            ("format-integer(1500000, '#')", "1500000"),
            ("format-integer(1500000, '#a')", "1500000"),
            ("format-integer(1234, '\n')", "1234"),
            ("format-integer(1234, '#0')", "1234"),
            ("format-integer(123456789, '00,00,00')", "1,23,45,67,89"),
            ("format-integer(123456789, '000,00,00')", "12345,67,89"),
            ("format-integer(123456789, '0,0,00,0')", "12345,6,78,9"),
            ("format-integer(602347826, '#(000)000-000')", "602)347-826"),
            ("format-integer(12345678901, '# 000')", "12 345 678 901"),
            ("format-integer(1234, '#;##1;')", "1;234"),
            ("format-integer(1, '001;')", "001"),
            (
                "format-integer(1500000, '###\u{10100}0,00')",
                "1500\u{10100}0,00",
            ),
            (
                "format-integer(1234, '\u{661}')",
                "\u{661}\u{662}\u{663}\u{664}",
            ),
            ("format-integer(10, '\u{669}')", "\u{661}\u{660}"),
            (
                "format-integer(1234, '#,\u{104a0}\u{104a0}\u{104a0}')",
                "\u{104a1},\u{104a2}\u{104a3}\u{104a4}",
            ),
            ("format-integer(1234, '\u{fbf4}')", "1234"),
            ("format-integer((), 'Ww')", ""),
        ]);
    }

    #[test]
    fn numeric_format_integer_sequences_and_ordinals() {
        check_formats(&[
            ("format-integer(14, 'I')", "XIV"),
            ("format-integer(1994, 'I')", "MCMXCIV"),
            ("format-integer(3999, 'i')", "mmmcmxcix"),
            ("format-integer(4000, 'I')", "4000"),
            ("format-integer(0, 'I')", "0"),
            ("format-integer(28, 'a')", "ab"),
            ("format-integer(26, 'A')", "Z"),
            ("format-integer(27, 'A')", "AA"),
            ("format-integer(53, 'A')", "BA"),
            ("format-integer(0, 'a')", "0"),
            ("format-integer(-3, 'a')", "-c"),
            ("format-integer(0, 'w')", "zero"),
            ("format-integer(21, 'w')", "twenty-one"),
            ("format-integer(100, 'w')", "one hundred"),
            ("format-integer(123, 'Ww')", "One Hundred and Twenty-Three"),
            ("format-integer(123, 'W')", "ONE HUNDRED AND TWENTY-THREE"),
            (
                "format-integer(1234, 'w')",
                "one thousand two hundred and thirty-four",
            ),
            ("format-integer(1000001, 'w')", "one million and one"),
            ("format-integer(11, 'Ww', 'de')", "Eleven"),
            ("format-integer(100, 'w;o')", "one hundredth"),
            ("format-integer(0, 'w;o')", "zeroth"),
            ("format-integer(21, 'Ww;o')", "Twenty-First"),
            ("format-integer(101, 'w;o')", "one hundred and first"),
            ("format-integer(12, 'w;o')", "twelfth"),
            ("format-integer(20, 'w;o')", "twentieth"),
            ("format-integer(-5, 'Ww;o')", "-Fifth"),
            ("format-integer(2, 'W;o')", "SECOND"),
            ("format-integer(1, 'Ww;t')", "One"),
            ("format-integer(22, '1;o')", "22nd"),
            ("format-integer(-85, '1;o')", "-85th"),
            ("format-integer(-8500, '#,##1;o')", "-8,500th"),
            ("format-integer(1234, '()Ww;o')", "1234th"),
            ("format-integer(1, '1;o(-en)')", "1st"),
            ("format-integer(1, 'b;o')", "1st"),
            ("format-integer(1, '1;c')", "1"),
            (
                "format-integer(18446744073709551615, 'w')",
                "eighteen quintillion four hundred and forty-six quadrillion seven hundred and forty-four trillion seventy-three billion seven hundred and nine million five hundred and fifty-one thousand six hundred and fifteen",
            ),
            (
                "format-integer(18446744073709551616, 'w')",
                "18446744073709551616",
            ),
        ]);
        for (value, suffix) in [
            (1, "st"),
            (2, "nd"),
            (3, "rd"),
            (4, "th"),
            (11, "th"),
            (12, "th"),
            (13, "th"),
            (21, "st"),
            (111, "th"),
            (112, "th"),
        ] {
            assert_eq!(
                formatted(&format!("format-integer({value}, '1;o')")),
                format!("{value}{suffix}")
            );
        }
    }

    #[test]
    fn numeric_format_integer_refuses_invalid_pictures() {
        for picture in [
            "",
            ";",
            "0,",
            ",123",
            "0,,0",
            "0,00,,000",
            "11#0,000",
            "0#",
            "1o",
            "123\u{661}",
            "0,000,",
            "Ww;o(",
            "Ww;o()(",
            "1;o(-er)z",
            "1;oo",
            "1;x",
        ] {
            let failure = error(&format!("format-integer(1500000, '{picture}')"));
            assert_eq!(failure, Error::InvalidPicture, "{picture:?}");
            assert_eq!(failure.code(), Some("FODF1310"));
        }
        check_formats(&[
            ("format-integer(1, '1;o(x)a')", "1st"),
            ("format-integer(1, '1;c(x)t')", "1"),
            ("format-integer(1, '1;a')", "1"),
            ("format-integer(1, '1;ct')", "1"),
        ]);
    }

    #[test]
    fn numeric_hostile_precision_never_builds_a_huge_power() {
        expect(&[
            ("round(1.5, 4294967296)", "Decimal 1.5"),
            ("round(1.5, -4294967296)", "Decimal 0"),
            ("round(1.5, 9223372036854775807)", "Decimal 1.5"),
            (
                "round(1.5, 100000000000000000000000000000000000000000)",
                "Decimal 1.5",
            ),
            (
                "round-half-to-even(1.5, -100000000000000000000000000000000000000000)",
                "Decimal 0",
            ),
            ("round(15, -4294967296)", "Integer 0"),
            ("round(1.5e0, 4294967296)", "Double 1.5"),
            ("round(1.5e0, -4294967296)", "Double 0"),
            ("round(-1.5e0, -4294967296)", "Double -0"),
        ]);
    }

    #[test]
    fn numeric_hostile_results_over_the_digit_limit_overflow() {
        let nines = "9".repeat(4096);
        for text in [
            format!("round({nines}, -1)"),
            format!("round-half-to-even({nines}, -1)"),
        ] {
            assert_eq!(error(&text), Error::NumericOverflow, "{}", &text[..24]);
        }
        assert_eq!(Error::NumericOverflow.code(), Some("FOAR0002"));
    }

    #[test]
    fn numeric_hostile_format_integer_inputs_are_bounded() {
        let picture = "0".repeat(10_000);
        assert_eq!(
            formatted(&format!("format-integer(7, '{picture}')")).len(),
            10_000
        );
        let grouped = "0,".repeat(5_000) + "0";
        assert_eq!(
            formatted(&format!("format-integer(7, '{grouped}')")).len(),
            10_001
        );
        let digits = "7".repeat(4_000);
        for picture in ["0", "#,##0", "w", "Ww;o", "I", "a", "1;o"] {
            let result = formatted(&format!("format-integer({digits}, '{picture}')"));
            assert!(result.len() >= 4_000, "{picture}");
        }
        assert_eq!(
            error(&format!("format-integer(1, '0{}')", ",".repeat(10_000))),
            Error::InvalidPicture
        );
    }
}

mod sequence {
    use super::*;

    const CODEPOINT: &str = "http://www.w3.org/2005/xpath-functions/collation/codepoint";

    fn run<'d>(text: &str, context: &DynamicContext<'d>) -> Call<'d> {
        StaticContext::default()
            .compile(text)
            .expect(text)
            .evaluate(context)
    }

    fn error(text: &str) -> Error {
        run(text, &DynamicContext::default()).expect_err(text)
    }

    /// The type and canonical value of each result, as `Integer 3`.
    fn shown(text: &str, context: &DynamicContext<'_>) -> Vec<String> {
        run(text, context)
            .expect(text)
            .iter()
            .map(|item| match item {
                Item::Atomic(value) => format!("{:?} {value}", value.atomic_type()),
                Item::Node(_) => panic!("{text}: a node"),
            })
            .collect()
    }

    fn expect(cases: &[(&str, &[&str])]) {
        let context = DynamicContext::default();
        for (text, expected) in cases {
            assert_eq!(shown(text, &context), *expected, "{text}");
        }
    }

    fn with_budget(text: &str, budget: u64) -> Call<'static> {
        let mut context = DynamicContext::default();
        context.step_budget = budget;
        run(text, &context)
    }

    #[test]
    fn sequence_functions_resolve() {
        let context = StaticContext::default();
        let arities: [(&str, &[usize]); 17] = [
            ("count", &[1]),
            ("exists", &[1]),
            ("empty", &[1]),
            ("distinct-values", &[1, 2]),
            ("reverse", &[1]),
            ("subsequence", &[2, 3]),
            ("index-of", &[2, 3]),
            ("insert-before", &[3]),
            ("remove", &[2]),
            ("head", &[1]),
            ("tail", &[1]),
            ("position", &[0]),
            ("last", &[0]),
            ("sum", &[1, 2]),
            ("avg", &[1]),
            ("min", &[1, 2]),
            ("max", &[1, 2]),
        ];
        for (name, taken) in arities {
            for arity in 0..=4 {
                let text = format!("{name}({})", vec!["()"; arity].join(", "));
                match taken.contains(&arity) {
                    true => assert!(context.compile(&text).is_ok(), "{text}"),
                    false => {
                        assert_eq!(refused(&context, &text).code(), Some("XPST0017"), "{text}")
                    }
                }
            }
        }
    }

    #[test]
    fn sequence_functions_count_exists_empty() {
        expect(&[
            ("count(())", &["Integer 0"]),
            ("count(5)", &["Integer 1"]),
            ("count((1, 'a', (), (2, 3)))", &["Integer 4"]),
            ("exists(())", &["Boolean false"]),
            ("exists(0)", &["Boolean true"]),
            ("exists((1, 2))", &["Boolean true"]),
            ("exists(false())", &["Boolean true"]),
            ("empty(())", &["Boolean true"]),
            ("empty('')", &["Boolean false"]),
            ("empty((1, 2))", &["Boolean false"]),
        ]);
    }

    #[test]
    fn sequence_functions_keep_nodes_and_mixed_items() {
        let document = document("<r><a/>text<b/></r>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        context.context_item = Some(Item::Node(root));
        for (text, expected) in [
            ("count(r/node())", "Integer 3"),
            ("count((r/a, 1, r/b))", "Integer 3"),
            ("exists(r/c)", "Boolean false"),
            ("empty(r/a)", "Boolean false"),
            ("count(reverse((r/a, 1, r/b)))", "Integer 3"),
            ("count(tail((r/b, r/a, 1)))", "Integer 2"),
            ("count(head((r/b, r/a)))", "Integer 1"),
            ("count(subsequence((r/a, 1, r/b), 2))", "Integer 2"),
        ] {
            assert_eq!(shown(text, &context), [expected], "{text}");
        }
        let value = run("reverse((r/a, 1, r/b))", &context).unwrap();
        assert!(matches!(&value[..], [Item::Node(b), Item::Atomic(_), Item::Node(a)] if b > a));
        let head = run("head((r/b, r/a))", &context).unwrap();
        assert!(matches!(&head[..], [Item::Node(_)]));
    }

    #[test]
    fn sequence_functions_reverse_head_tail() {
        expect(&[
            ("reverse(())", &[]),
            ("reverse(1)", &["Integer 1"]),
            (
                "reverse((1, 'a', 2.5))",
                &["Decimal 2.5", "String a", "Integer 1"],
            ),
            ("head(())", &[]),
            ("head((3, 4, 5))", &["Integer 3"]),
            ("head('x')", &["String x"]),
            ("tail(())", &[]),
            ("tail(1)", &[]),
            ("tail((1, 'b', 3))", &["String b", "Integer 3"]),
        ]);
    }

    #[test]
    fn sequence_functions_subsequence_rounds_doubles() {
        let all: &[&str] = &["Integer 1", "Integer 2", "Integer 3", "Integer 4"];
        expect(&[
            ("subsequence((), 1)", &[]),
            ("subsequence((1, 2, 3, 4), 1)", all),
            ("subsequence((1, 2, 3, 4), 3)", &["Integer 3", "Integer 4"]),
            ("subsequence((1, 2, 3, 4), 0)", all),
            ("subsequence((1, 2, 3, 4), -5)", all),
            ("subsequence((1, 2, 3, 4), 5)", &[]),
            (
                "subsequence((1, 2, 3, 4), 1.5)",
                &["Integer 2", "Integer 3", "Integer 4"],
            ),
            (
                "subsequence((1, 2, 3, 4), 2.5)",
                &["Integer 3", "Integer 4"],
            ),
            (
                "subsequence((1, 2, 3, 4), 2, 2)",
                &["Integer 2", "Integer 3"],
            ),
            (
                "subsequence((1, 2, 3, 4), 2, 1.5)",
                &["Integer 2", "Integer 3"],
            ),
            ("subsequence((1, 2, 3, 4), 2, 1.4)", &["Integer 2"]),
            (
                "subsequence((1, 2, 3, 4), 0, 3)",
                &["Integer 1", "Integer 2"],
            ),
            ("subsequence((1, 2, 3, 4), -1, 3)", &["Integer 1"]),
            (
                "subsequence((1, 2, 3, 4), 3, 100)",
                &["Integer 3", "Integer 4"],
            ),
            ("subsequence((1, 2, 3, 4), 2, 0)", &[]),
            ("subsequence((1, 2, 3, 4), 2, -1)", &[]),
            ("subsequence((1, 2, 3, 4), number('x'))", &[]),
            ("subsequence((1, 2, 3, 4), 1, number('x'))", &[]),
            ("subsequence((1, 2, 3, 4), -1e0 div 0e0, 1e0 div 0e0)", &[]),
            ("subsequence((1, 2, 3, 4), -1e0 div 0e0)", all),
            (
                "subsequence((1, 2, 3, 4), 2, 1e0 div 0e0)",
                &["Integer 2", "Integer 3", "Integer 4"],
            ),
            ("subsequence((1, 2, 3, 4), 1e0 div 0e0)", &[]),
            ("subsequence((1, 2, 3, 4), 1, -1e0 div 0e0)", &[]),
            ("subsequence((1, 2, 3, 4), 1e300)", &[]),
            (
                "subsequence((1, 2, 3, 4), 2, 1e300)",
                &["Integer 2", "Integer 3", "Integer 4"],
            ),
            ("subsequence((1, 2, 3, 4), 4503599627370497, 2)", &[]),
        ]);
    }

    #[test]
    fn sequence_functions_insert_before_and_remove_clamp() {
        let abc: &[&str] = &["String a", "String b", "String c"];
        expect(&[
            ("insert-before((), 1, ())", &[]),
            ("insert-before((), 5, 'x')", &["String x"]),
            (
                "insert-before(('a', 'b', 'c'), 1, 'x')",
                &["String x", "String a", "String b", "String c"],
            ),
            (
                "insert-before(('a', 'b', 'c'), 0, 'x')",
                &["String x", "String a", "String b", "String c"],
            ),
            (
                "insert-before(('a', 'b', 'c'), -9, 'x')",
                &["String x", "String a", "String b", "String c"],
            ),
            (
                "insert-before(('a', 'b', 'c'), 2, ('x', 'y'))",
                &["String a", "String x", "String y", "String b", "String c"],
            ),
            (
                "insert-before(('a', 'b', 'c'), 3, 'x')",
                &["String a", "String b", "String x", "String c"],
            ),
            (
                "insert-before(('a', 'b', 'c'), 4, 'x')",
                &["String a", "String b", "String c", "String x"],
            ),
            (
                "insert-before(('a', 'b', 'c'), 99999999999999999999999999999999999999999, 'x')",
                &["String a", "String b", "String c", "String x"],
            ),
            (
                "insert-before(('a', 'b', 'c'), -99999999999999999999999999999999999999999, 'x')",
                &["String x", "String a", "String b", "String c"],
            ),
            ("insert-before(('a', 'b', 'c'), 2, ())", abc),
            ("remove((), 1)", &[]),
            ("remove(('a', 'b', 'c'), 0)", abc),
            ("remove(('a', 'b', 'c'), -1)", abc),
            ("remove(('a', 'b', 'c'), 4)", abc),
            (
                "remove(('a', 'b', 'c'), 99999999999999999999999999999999999999999)",
                abc,
            ),
            ("remove(('a', 'b', 'c'), 1)", &["String b", "String c"]),
            ("remove(('a', 'b', 'c'), 2)", &["String a", "String c"]),
            ("remove(('a', 'b', 'c'), 3)", &["String a", "String b"]),
            ("remove('a', 1)", &[]),
        ]);
    }

    #[test]
    fn sequence_functions_refuse_wrong_arguments() {
        assert_eq!(error("subsequence((1, 2), 'a')"), Error::ArgumentType);
        assert_eq!(error("subsequence((1, 2), (1, 2))"), Error::ArgumentType);
        assert_eq!(error("subsequence((1, 2), ())"), Error::ArgumentType);
        assert_eq!(error("remove((1, 2), ())"), Error::ArgumentType);
        assert_eq!(error("insert-before((1, 2), 1.5, 3)"), Error::ArgumentType);
        assert_eq!(error("index-of((1, 2), (1, 2))"), Error::ArgumentType);
        assert_eq!(error("index-of((1, 2), ())"), Error::ArgumentType);
    }

    #[test]
    fn sequence_functions_budget() {
        // Each input is built under the budget, and the function over it takes the rest.
        for (input, call, budget) in [
            ("1 to 4000", "count(1 to 4000)", 5_000),
            ("1 to 4000", "reverse(1 to 4000)", 5_000),
            ("1 to 4000", "tail(1 to 4000)", 5_000),
            ("1 to 4000", "index-of(1 to 4000, 7)", 5_000),
            ("1 to 100", "distinct-values(1 to 100)", 2_000),
            ("1 to 4000", "sum(1 to 4000)", 5_000),
            ("1 to 4000", "avg(1 to 4000)", 5_000),
            ("1 to 4000", "min(1 to 4000)", 5_000),
            ("1 to 4000", "max(1 to 4000)", 5_000),
        ] {
            assert!(with_budget(input, budget).is_ok(), "{input}");
            assert_eq!(with_budget(call, budget), Err(Error::StepBudget), "{call}");
        }
        assert_eq!(
            with_budget(
                "distinct-values(for $i in 1 to 600 return $i mod 3)",
                20_000
            )
            .unwrap()
            .len(),
            3
        );
    }

    #[test]
    fn distinct_and_index_of_compare_by_value() {
        expect(&[
            ("distinct-values(())", &[]),
            ("distinct-values((1, 1.0, 1e0))", &["Integer 1"]),
            ("distinct-values((1e0, 1, 1.0))", &["Double 1"]),
            ("distinct-values((1.0, 1e0, 1))", &["Decimal 1"]),
            (
                "distinct-values(('a', 'b', 'a', 'c', 'b'))",
                &["String a", "String b", "String c"],
            ),
            ("distinct-values(('1', 1))", &["String 1", "Integer 1"]),
            (
                "distinct-values((true(), 1, true()))",
                &["Boolean true", "Integer 1"],
            ),
            (
                "distinct-values((number('x'), 1, number('y')))",
                &["Double NaN", "Integer 1"],
            ),
            ("count(distinct-values((0e0, -0e0, 0)))", &["Integer 1"]),
            (
                "distinct-values((1e0 div 0e0, 1e0 div 0e0, 1))",
                &["Double INF", "Integer 1"],
            ),
            ("index-of((), 1)", &[]),
            (
                "index-of((10, 20, 10, 30), 10)",
                &["Integer 1", "Integer 3"],
            ),
            (
                "index-of((1, 'a', 1.0, 'a', 1e0), 1)",
                &["Integer 1", "Integer 3", "Integer 5"],
            ),
            (
                "index-of((1, 'a', 1.0, 'a'), 'a')",
                &["Integer 2", "Integer 4"],
            ),
            ("index-of(('a', 'b'), 1)", &[]),
            ("index-of((1, 2), 'a')", &[]),
            ("index-of((number('x'), 1), number('x'))", &[]),
            ("index-of((number('x'), 1), 1)", &["Integer 2"]),
            ("index-of((true(), 1), true())", &["Integer 1"]),
        ]);
    }

    #[test]
    fn distinct_and_index_of_treat_untyped_values_as_strings() {
        let document = document("<r><a>x</a><b>1</b></r>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        context.context_item = Some(Item::Node(root));
        for (text, expected) in [
            ("count(distinct-values((r/a, 'x')))", "Integer 1"),
            ("count(distinct-values((r/b, 1)))", "Integer 2"),
            ("index-of(('y', 'x'), r/a)", "Integer 2"),
            ("count(index-of((r/b, 1), 1))", "Integer 1"),
        ] {
            assert_eq!(shown(text, &context), [expected], "{text}");
        }
    }

    #[test]
    fn collation_argument_accepts_only_the_codepoint_uri() {
        let accepted = [
            format!("distinct-values(('a', 'A', 'a'), '{CODEPOINT}')"),
            format!("index-of(('a', 'A', 'a'), 'a', '{CODEPOINT}')"),
            format!("min(('a', 'B'), '{CODEPOINT}')"),
            format!("max(('a', 'B'), '{CODEPOINT}')"),
        ];
        let context = DynamicContext::default();
        assert_eq!(shown(&accepted[0], &context), ["String a", "String A"]);
        assert_eq!(shown(&accepted[1], &context), ["Integer 1", "Integer 3"]);
        assert_eq!(shown(&accepted[2], &context), ["String B"]);
        assert_eq!(shown(&accepted[3], &context), ["String a"]);
        for uri in [
            "http://www.example.com/COLLATION/NOT/SUPPORTED",
            "http://www.w3.org/2005/xpath-functions/collation/html-ascii-case-insensitive",
            "http://www.w3.org/2005/xpath-functions/collation/codepoint/",
            "collation/codepoint",
            "codepoint",
            "",
        ] {
            for text in [
                format!("distinct-values(('a', 'b'), '{uri}')"),
                format!("distinct-values((), '{uri}')"),
                format!("index-of(('a', 'b'), 'a', '{uri}')"),
                format!("index-of((), 'a', '{uri}')"),
                format!("min(('a', 'b'), '{uri}')"),
                format!("min((), '{uri}')"),
                format!("max(('a', 'b'), '{uri}')"),
                format!("max((), '{uri}')"),
            ] {
                assert_eq!(error(&text), Error::UnknownCollation, "{text}");
            }
        }
        assert_eq!(Error::UnknownCollation.code(), Some("FOCH0002"));
    }

    #[test]
    fn sum_and_avg() {
        let ym = |text: &str| format!("('{text}' cast as xs:yearMonthDuration)");
        let dt = |text: &str| format!("('{text}' cast as xs:dayTimeDuration)");
        expect(&[
            ("sum(())", &["Integer 0"]),
            ("sum((), 'none')", &["String none"]),
            ("sum((), ())", &[]),
            ("sum((), 7.5)", &["Decimal 7.5"]),
            ("sum(3)", &["Integer 3"]),
            ("sum(1.5)", &["Decimal 1.5"]),
            ("sum((1, 2, 3))", &["Integer 6"]),
            ("sum((1, 2.5))", &["Decimal 3.5"]),
            ("sum((0.1, 0.2, 0.3))", &["Decimal 0.6"]),
            ("sum((1, 2e0))", &["Double 3"]),
            ("sum((1, 1.5, 2e0))", &["Double 4.5"]),
            ("sum((1, 2), 'ignored')", &["Integer 3"]),
            ("sum(number('x'))", &["Double NaN"]),
            ("sum((1, 1e0 div 0e0))", &["Double INF"]),
            (
                "sum((123456789012345678901234567890, 1))",
                &["Integer 123456789012345678901234567891"],
            ),
            (
                &format!("sum(({}, {}))", ym("P1Y"), ym("P2M")),
                &["YearMonthDuration P1Y2M"],
            ),
            (
                &format!("sum(({}, {}))", dt("PT1H"), dt("PT30M")),
                &["DayTimeDuration PT1H30M"],
            ),
            (&format!("sum({})", dt("PT5S")), &["DayTimeDuration PT5S"]),
            (
                &format!("sum((), {})", dt("PT5S")),
                &["DayTimeDuration PT5S"],
            ),
            ("avg(())", &[]),
            ("avg(5)", &["Decimal 5"]),
            ("avg((1, 2))", &["Decimal 1.5"]),
            ("avg((1, 2, 2))", &["Decimal 1.666666666666666667"]),
            ("avg((1e0, 2e0))", &["Double 1.5"]),
            ("avg((1, 2.5e0))", &["Double 1.75"]),
            ("avg((0.1, 0.2, 0.3))", &["Decimal 0.2"]),
            (
                &format!("avg(({}, {}))", ym("P1Y"), ym("P3Y")),
                &["YearMonthDuration P2Y"],
            ),
            (
                &format!("avg(({}, {}))", dt("PT1S"), dt("PT2S")),
                &["DayTimeDuration PT1.5S"],
            ),
            (
                &format!("avg(({}, {}, {}))", dt("P1DT2H"), dt("PT22H"), dt("P1D")),
                &["DayTimeDuration P1D"],
            ),
            (
                &format!("avg(({}, {}, {}))", dt("PT1S"), dt("PT1S"), dt("PT2S")),
                &["DayTimeDuration PT1.333333333S"],
            ),
            (
                &format!("avg(({}, {}, {}))", dt("-PT1S"), dt("-PT1S"), dt("-PT2S")),
                &["DayTimeDuration -PT1.333333333S"],
            ),
        ]);
        let document = document("<r><a>1</a><b>2.5</b><c>x</c></r>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        context.context_item = Some(Item::Node(root));
        assert_eq!(shown("sum((r/a, r/b))", &context), ["Double 3.5"]);
        assert_eq!(shown("avg((r/a, r/b))", &context), ["Double 1.75"]);
        assert_eq!(shown("sum((r/a, 1))", &context), ["Double 2"]);
        assert_eq!(run("sum(r/c)", &context), Err(Error::InvalidValue));
        assert_eq!(run("avg(r/c)", &context), Err(Error::InvalidValue));
        let date = "('2000-01-01' cast as xs:date)";
        for text in [
            "sum('a')".to_string(),
            "sum(('a', 'b'))".to_string(),
            "sum((1, 'a'))".to_string(),
            "sum(true())".to_string(),
            "sum((), 'a') + sum('a')".to_string(),
            "avg('a')".to_string(),
            "avg((1, 'a'))".to_string(),
            "avg(true())".to_string(),
            format!("sum({date})"),
            format!("avg({date})"),
            format!("sum(({date}, {}))", dt("P1D")),
            "sum('P1D' cast as xs:duration)".to_string(),
            format!("sum(({}, {}))", dt("PT1S"), ym("P1M")),
            format!("avg(({}, {}))", dt("PT1S"), ym("P1M")),
            format!("sum((1, {}))", dt("PT1S")),
            format!("sum(({}, 1))", ym("P1M")),
            format!("avg((1, {}))", ym("P1M")),
        ] {
            assert_eq!(error(&text), Error::AggregateType, "{text}");
        }
        assert_eq!(Error::AggregateType.code(), Some("FORG0006"));
    }

    #[test]
    fn min_and_max() {
        let ym = |text: &str| format!("('{text}' cast as xs:yearMonthDuration)");
        let dt = |text: &str| format!("('{text}' cast as xs:dayTimeDuration)");
        let uri = |text: &str| format!("('{text}' cast as xs:anyURI)");
        expect(&[
            ("min(())", &[]),
            ("max(())", &[]),
            ("min(3)", &["Integer 3"]),
            ("max(3)", &["Integer 3"]),
            ("min((3, 1, 2))", &["Integer 1"]),
            ("max((3, 1, 2))", &["Integer 3"]),
            ("min((2, 1.5))", &["Decimal 1.5"]),
            ("max((2, 1.5))", &["Integer 2"]),
            ("min((1, 2.5, 3e0))", &["Double 1"]),
            ("max((1, 2.5, 3e0))", &["Double 3"]),
            ("max((1, 2.5, 0.5e0))", &["Double 2.5"]),
            ("min((1, number('x'), 3))", &["Double NaN"]),
            ("max((number('x'), 1))", &["Double NaN"]),
            ("max((1, 2, number('x')))", &["Double NaN"]),
            ("min((1e0 div 0e0, 5))", &["Double 5"]),
            ("max((1e0 div 0e0, 5))", &["Double INF"]),
            ("min(('b', 'a', 'c'))", &["String a"]),
            ("max(('b', 'a', 'c'))", &["String c"]),
            ("max(('a', 'B'))", &["String a"]),
            ("min(('a', 'B'))", &["String B"]),
            (
                "string-to-codepoints(max((codepoints-to-string(65536), codepoints-to-string(65533))))",
                &["Integer 65536"],
            ),
            (&format!("min(({}, {}))", uri("b"), uri("a")), &["AnyUri a"]),
            (&format!("max(({}, 'a'))", uri("b")), &["String b"]),
            (&format!("min(({}, 'c'))", uri("b")), &["String b"]),
            ("min((true(), false()))", &["Boolean false"]),
            ("max((false(), true(), false()))", &["Boolean true"]),
            (
                "min(('2000-01-02' cast as xs:date, '2000-01-01' cast as xs:date))",
                &["Date 2000-01-01"],
            ),
            (
                "max(('2000-01-02' cast as xs:date, '2000-01-01' cast as xs:date))",
                &["Date 2000-01-02"],
            ),
            (
                "max(('2000-01-01T10:00:00' cast as xs:dateTime, '2000-01-01T11:00:00' cast as xs:dateTime))",
                &["DateTime 2000-01-01T11:00:00"],
            ),
            (
                "min(('10:00:00' cast as xs:time, '09:30:00' cast as xs:time))",
                &["Time 09:30:00"],
            ),
            (
                &format!("min(({}, {}))", ym("P1Y"), ym("P1M")),
                &["YearMonthDuration P1M"],
            ),
            (
                &format!("max(({}, {}))", ym("P1Y"), ym("P13M")),
                &["YearMonthDuration P1Y1M"],
            ),
            (
                &format!("max(({}, {}))", dt("PT1H"), dt("PT61M")),
                &["DayTimeDuration PT1H1M"],
            ),
            (
                &format!("min(({}, {}))", dt("PT1H"), dt("PT59M")),
                &["DayTimeDuration PT59M"],
            ),
            (&format!("min({})", dt("PT1H")), &["DayTimeDuration PT1H"]),
        ]);
        let document = document("<r><a>10</a><b>9</b><c>x</c></r>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        context.context_item = Some(Item::Node(root));
        // Untyped values compare as numbers, not as strings.
        assert_eq!(shown("min((r/a, r/b))", &context), ["Double 9"]);
        assert_eq!(shown("max((r/a, r/b))", &context), ["Double 10"]);
        assert_eq!(shown("min((r/a, 5))", &context), ["Double 5"]);
        assert_eq!(run("min(r/c)", &context), Err(Error::InvalidValue));
        assert_eq!(run("max((1, r/c))", &context), Err(Error::InvalidValue));
        let date = "('2000-01-01' cast as xs:date)";
        let moment = "('2000-01-01T00:00:00' cast as xs:dateTime)";
        for text in [
            "min((1, 'a'))".to_string(),
            "max(('a', 1))".to_string(),
            "max((true(), 1))".to_string(),
            "min((number('x'), 'a'))".to_string(),
            "max(('a', number('x')))".to_string(),
            "min('a' cast as xs:QName)".to_string(),
            "max(('a' cast as xs:QName, 'a' cast as xs:QName))".to_string(),
            "min('P1D' cast as xs:duration)".to_string(),
            "max(('P1D' cast as xs:duration, 'P2D' cast as xs:duration))".to_string(),
            format!("max(({}, {}))", dt("PT1S"), ym("P1M")),
            format!("min(({date}, {moment}))"),
            format!("min(({date}, 1))"),
        ] {
            assert_eq!(error(&text), Error::AggregateType, "{text}");
        }
    }

    #[test]
    fn min_and_max_read_the_implicit_timezone_for_mixed_dates() {
        let (zoned, local) = (
            "'2000-01-01+05:00' cast as xs:date",
            "'2000-01-01' cast as xs:date",
        );
        assert_eq!(
            error(&format!("min(({zoned}, {local}))")),
            Error::ClockNotSupplied("min")
        );
        assert_eq!(
            error(&format!("max(({local}, {zoned}))")),
            Error::ClockNotSupplied("max")
        );
        // A lone value needs no timezone.
        assert_eq!(
            shown(&format!("min({zoned})"), &DynamicContext::default()),
            ["Date 2000-01-01+05:00"]
        );
        let Atomic::Duration(utc) = Atomic::String("PT0S".into())
            .cast(notar_xpath::AtomicType::Duration, &|_| None)
            .unwrap()
        else {
            unreachable!("a cast to `xs:duration` gives a duration");
        };
        let mut context = DynamicContext::default();
        context.implicit_timezone = Some(utc);
        // 2000-01-01+05:00 starts five hours before 2000-01-01 at UTC.
        assert_eq!(
            shown(&format!("min(({local}, {zoned}))"), &context),
            ["Date 2000-01-01+05:00"]
        );
        assert_eq!(
            shown(&format!("max(({zoned}, {local}))"), &context),
            ["Date 2000-01-01"]
        );
    }

    const TREE: &str = "<r><a>1</a><b>2</b><c>3</c><d>4</d></r>";

    fn on_tree(cases: &[(&str, &[&str])]) {
        let document = document(TREE);
        let mut context = DynamicContext::default();
        let root = context.add_document(&document);
        context.context_item = Some(Item::Node(root));
        for (text, expected) in cases {
            assert_eq!(shown(text, &context), *expected, "{text}");
        }
    }

    #[test]
    fn context_functions_in_predicates() {
        expect(&[
            ("(5, 6, 7)[position() = last()]", &["Integer 7"]),
            ("(5, 6, 7)[last() - 1]", &["Integer 6"]),
            ("(5, 6, 7)[position() = 2]", &["Integer 6"]),
            ("(5, 6, 7)[position() > 1]", &["Integer 6", "Integer 7"]),
            ("(5, 6, 7)[last()]", &["Integer 7"]),
            ("(5, 6, 7)[. > 5][last()]", &["Integer 7"]),
            ("(5, 6, 7)[. > 5][position() = 1]", &["Integer 6"]),
            (
                "(5, 6, 7)[position() = (1, last())]",
                &["Integer 5", "Integer 7"],
            ),
            ("()[position() = 1]", &[]),
            // The inner predicate has a focus of its own and the outer one is restored after it.
            (
                "(1, 2, 3)[(count((7, 8)[position() = 1]) + position()) = 2]",
                &["Integer 1"],
            ),
            (
                "(1, 2, 3)[(7, 8)[last()] = 8 and position() = last()]",
                &["Integer 3"],
            ),
            (
                "for $i in (5, 6, 7) return (1, 2)[position() = $i - 5]",
                &["Integer 1", "Integer 2"],
            ),
        ]);
    }

    #[test]
    fn context_functions_on_axes_and_path_steps() {
        on_tree(&[
            ("string(r/c/preceding-sibling::*[1])", &["String 2"]),
            ("string(r/c/preceding-sibling::*[last()])", &["String 1"]),
            ("string(r/c/following-sibling::*[1])", &["String 4"]),
            ("string(r/*[last()])", &["String 4"]),
            ("string(r/*[position() = last() - 1])", &["String 3"]),
            ("count(r/*[position() > 1])", &["Integer 3"]),
            (
                "count(r/c/preceding-sibling::*[position() <= 2])",
                &["Integer 2"],
            ),
            (
                "r/*/position()",
                &["Integer 1", "Integer 2", "Integer 3", "Integer 4"],
            ),
            (
                "r/*/last()",
                &["Integer 4", "Integer 4", "Integer 4", "Integer 4"],
            ),
            (
                "r/*/string(position())",
                &["String 1", "String 2", "String 3", "String 4"],
            ),
            ("(r/*)[last()]/string()", &["String 4"]),
            ("r/*[position() = 2]/string()", &["String 2"]),
        ]);
    }

    #[test]
    fn context_functions_at_the_top_level() {
        let mut context = DynamicContext::default();
        context.context_item = Some(Item::Atomic(Atomic::String("x".into())));
        assert_eq!(shown("position()", &context), ["Integer 1"]);
        assert_eq!(shown("last()", &context), ["Integer 1"]);
        assert_eq!(shown("position() + last()", &context), ["Integer 2"]);
        let none = DynamicContext::default();
        for text in ["position()", "last()", "1 + position()", "count(last())"] {
            assert_eq!(run(text, &none), Err(Error::NoContextItem), "{text}");
        }
        assert_eq!(Error::NoContextItem.code(), Some("XPDY0002"));
        // A predicate supplies a focus of its own where the expression has none.
        assert_eq!(shown("(8, 9)[position() = last()]", &none), ["Integer 9"]);
    }

    #[test]
    fn context_functions_leave_host_functions_the_context_item() {
        let mut context = StaticContext::default();
        context.declare_namespace("t", "urn:t");
        context
            .register_function("urn:t", "focus", &[], "item()*", focus)
            .unwrap();
        let expression = context.compile("(5, 6, 7)[t:focus() = 6]").unwrap();
        assert_eq!(
            expression.evaluate(&DynamicContext::default()),
            Ok(vec![Item::Atomic(Atomic::Integer(Decimal::from(6)))])
        );
    }
}

mod node {
    use super::*;

    fn eval<'d>(doc: &'d Document, text: &str) -> Call<'d> {
        let mut statics = StaticContext::default();
        statics.declare_namespace("d", "urn:d");
        statics.declare_namespace("p", "urn:p");
        statics.declare_namespace("q", "urn:q");
        let mut context = DynamicContext::default();
        let root = context.add_document(doc);
        context.context_item = Some(Item::Node(root));
        statics.compile(text).expect(text).evaluate(&context)
    }

    /// The type and canonical value of each result, as `String r`.
    fn shown(doc: &Document, text: &str) -> Vec<String> {
        eval(doc, text)
            .expect(text)
            .iter()
            .map(|item| match item {
                Item::Atomic(value) => format!("{:?} {value}", value.atomic_type()),
                Item::Node(_) => panic!("{text}: a node"),
            })
            .collect()
    }

    fn expect(doc: &Document, cases: &[(&str, &[&str])]) {
        for (text, expected) in cases {
            assert_eq!(shown(doc, text), *expected, "{text}");
        }
    }

    const NAMES: &str = concat!(
        "<r xmlns='urn:d' xmlns:p='urn:p' a='1' p:b='2'>",
        "<!--c--><?target data?>",
        "<p:x xmlns:p='urn:q' xmlns=''>text<y z='3'/></p:x>",
        "</r>"
    );

    #[test]
    fn fn_node_names() {
        let doc = document(NAMES);
        let nodes: [(&str, [&str; 3]); 7] = [
            ("/d:r", ["r", "r", "urn:d"]),
            ("/d:r/@a", ["a", "a", ""]),
            ("/d:r/@p:b", ["p:b", "b", "urn:p"]),
            ("/d:r/q:x", ["p:x", "x", "urn:q"]),
            ("/d:r/q:x/y", ["y", "y", ""]),
            ("/d:r/q:x/y/@z", ["z", "z", ""]),
            ("/d:r/processing-instruction()", ["target", "target", ""]),
        ];
        for (path, [name, local, uri]) in nodes {
            for (function, want, kind) in [
                ("name", name, "String"),
                ("local-name", local, "String"),
                ("namespace-uri", uri, "AnyUri"),
            ] {
                let expected = [format!("{kind} {want}")];
                let call = format!("{function}({path})");
                assert_eq!(shown(&doc, &call), expected, "{call}");
                // Without an argument the function reads the context item of the step.
                let step = format!("{path}/{function}()");
                assert_eq!(shown(&doc, &step), expected, "{step}");
            }
        }
        // Document, text and comment nodes and an empty argument have no name.
        for path in [
            "/",
            "/d:r/comment()",
            "/d:r/q:x/text()",
            "()",
            "/d:r/nothing",
        ] {
            expect(
                &doc,
                &[
                    (&format!("name({path})"), &["String "]),
                    (&format!("local-name({path})"), &["String "]),
                    (&format!("namespace-uri({path})"), &["AnyUri "]),
                ],
            );
        }
        expect(&doc, &[("/d:r/comment()/name()", &["String "])]);
    }

    #[test]
    fn fn_node_name_and_root() {
        let doc = document(NAMES);
        expect(
            &doc,
            &[
                ("node-name(/d:r)", &["QName r"]),
                (
                    "namespace-uri-from-QName(node-name(/d:r))",
                    &["AnyUri urn:d"],
                ),
                ("node-name(/d:r/q:x)", &["QName p:x"]),
                (
                    "namespace-uri-from-QName(node-name(/d:r/q:x))",
                    &["AnyUri urn:q"],
                ),
                ("node-name(/d:r/@p:b)", &["QName p:b"]),
                ("node-name(/d:r/@a)", &["QName a"]),
                ("namespace-uri-from-QName(node-name(/d:r/@a))", &["AnyUri "]),
                (
                    "node-name(/d:r/processing-instruction())",
                    &["QName target"],
                ),
                (
                    "namespace-uri-from-QName(node-name(/d:r/processing-instruction()))",
                    &["AnyUri "],
                ),
                ("/d:r/q:x/node-name()", &["QName p:x"]),
                (
                    "node-name(/d:r/q:x) eq QName('urn:q', 'x')",
                    &["Boolean true"],
                ),
                (
                    "node-name(/d:r/q:x) eq QName('urn:p', 'x')",
                    &["Boolean false"],
                ),
                ("empty(node-name(/))", &["Boolean true"]),
                ("empty(node-name(/d:r/comment()))", &["Boolean true"]),
                ("empty(node-name(/d:r/q:x/text()))", &["Boolean true"]),
                ("empty(node-name(()))", &["Boolean true"]),
                ("root(/d:r/@a) is /", &["Boolean true"]),
                ("root(/d:r/q:x/text()) is /", &["Boolean true"]),
                ("root(/) is /", &["Boolean true"]),
                ("/d:r/q:x/y/root() is /", &["Boolean true"]),
                ("/d:r/@p:b/root() is /", &["Boolean true"]),
                ("empty(root(()))", &["Boolean true"]),
                ("count(root(/d:r/q:x)/d:r)", &["Integer 1"]),
            ],
        );
    }

    #[test]
    fn fn_node_context_errors() {
        let doc = document(NAMES);
        let statics = StaticContext::default();
        let mut atomic = DynamicContext::default();
        atomic.context_item = Some(Item::Atomic(Atomic::String("x".into())));
        for function in [
            "name",
            "local-name",
            "namespace-uri",
            "node-name",
            "root",
            "base-uri",
            "document-uri",
        ] {
            let call = format!("{function}()");
            let compiled = statics.compile(&call).expect(&call);
            assert_eq!(
                compiled.evaluate(&DynamicContext::default()),
                Err(Error::NoContextItem),
                "{call}"
            );
            assert_eq!(
                compiled.evaluate(&atomic),
                Err(Error::ArgumentType),
                "{call}"
            );
            let filter = format!("(1 to 3)[{function}()]");
            let compiled = statics.compile(&filter).expect(&filter);
            assert_eq!(
                compiled.evaluate(&DynamicContext::default()),
                Err(Error::ArgumentType),
                "{filter}"
            );
            // An atomic argument does not match `node()?`.
            let call = format!("{function}(1)");
            assert!(eval(&doc, &call).is_err(), "{call}");
            for arity in [2, 3] {
                let call = format!("{function}({})", vec!["()"; arity].join(", "));
                assert_eq!(refused(&statics, &call).code(), Some("XPST0017"), "{call}");
            }
        }
        assert_eq!(Error::ArgumentType.code(), Some("XPTY0004"));
        assert_eq!(Error::NoContextItem.code(), Some("XPDY0002"));
        for text in ["in-scope-prefixes()", "name((), 1)"] {
            assert_eq!(refused(&statics, text).code(), Some("XPST0017"), "{text}");
        }
    }

    #[test]
    fn fn_document_and_base_uri() {
        let plain = document("<r><s/></r>");
        expect(
            &plain,
            &[
                ("empty(document-uri(/))", &["Boolean true"]),
                ("empty(base-uri(/))", &["Boolean true"]),
                ("empty(base-uri(/r/s))", &["Boolean true"]),
                ("exists(base-uri(root()))", &["Boolean false"]),
                ("empty(document-uri(()))", &["Boolean true"]),
                ("empty(base-uri(()))", &["Boolean true"]),
            ],
        );

        let named =
            document("<r xml:base='g/' k='v'><s xml:base='../h'>t<!--c--><?p d?></s><u/></r>")
                .with_document_uri("http://d/e/f.xml");
        expect(
            &named,
            &[
                ("document-uri(/)", &["AnyUri http://d/e/f.xml"]),
                ("document-uri(root())", &["AnyUri http://d/e/f.xml"]),
                ("/document-uri()", &["AnyUri http://d/e/f.xml"]),
                ("base-uri(/)", &["AnyUri http://d/e/f.xml"]),
                ("base-uri(/r)", &["AnyUri http://d/e/g/"]),
                ("/r/base-uri()", &["AnyUri http://d/e/g/"]),
                ("base-uri(/r/@k)", &["AnyUri http://d/e/g/"]),
                ("base-uri(/r/s)", &["AnyUri http://d/e/h"]),
                ("base-uri(/r/s/text())", &["AnyUri http://d/e/h"]),
                ("base-uri(/r/s/comment())", &["AnyUri http://d/e/h"]),
                (
                    "base-uri(/r/s/processing-instruction())",
                    &["AnyUri http://d/e/h"],
                ),
                ("base-uri(/r/s/@xml:base)", &["AnyUri http://d/e/h"]),
                ("base-uri(/r/u)", &["AnyUri http://d/e/g/"]),
                ("empty(document-uri(/r))", &["Boolean true"]),
                ("empty(document-uri(/r/@k))", &["Boolean true"]),
                ("exists(base-uri(root()))", &["Boolean true"]),
            ],
        );

        let nested = document(concat!(
            "<r xml:base='http://a/b/c/'>",
            "<e xml:base='../x/'><f xml:base='y/./z/../w?q#f'/>",
            "<g xml:base='http://z/q'><h/></g></e>",
            "<i xml:base='/root'/><j xml:base='//other/p'/><l xml:base='?query'/>",
            "<m xml:base=''/></r>"
        ))
        .with_document_uri("http://ignored/doc.xml");
        expect(
            &nested,
            &[
                ("base-uri(/r)", &["AnyUri http://a/b/c/"]),
                ("base-uri(/r/e)", &["AnyUri http://a/b/x/"]),
                ("base-uri(/r/e/f)", &["AnyUri http://a/b/x/y/w?q#f"]),
                ("base-uri(/r/e/g)", &["AnyUri http://z/q"]),
                ("base-uri(/r/e/g/h)", &["AnyUri http://z/q"]),
                ("base-uri(/r/i)", &["AnyUri http://a/root"]),
                ("base-uri(/r/j)", &["AnyUri http://other/p"]),
                ("base-uri(/r/l)", &["AnyUri http://a/b/c/?query"]),
                ("base-uri(/r/m)", &["AnyUri http://a/b/c/"]),
                ("base-uri(/)", &["AnyUri http://ignored/doc.xml"]),
            ],
        );

        // A base URI given on its own is no document URI, and comes before one.
        let based = document("<r><s xml:base='h'/></r>").with_base_uri("http://d/e/f.xml");
        expect(
            &based,
            &[
                ("empty(document-uri(/))", &["Boolean true"]),
                ("base-uri(/)", &["AnyUri http://d/e/f.xml"]),
                ("base-uri(/r/s)", &["AnyUri http://d/e/h"]),
            ],
        );
        let both = document("<r/>")
            .with_document_uri("urn:name")
            .with_base_uri("urn:base");
        expect(
            &both,
            &[
                ("document-uri(/)", &["AnyUri urn:name"]),
                ("base-uri(/)", &["AnyUri urn:base"]),
            ],
        );

        // A relative xml:base with nothing above it stays as written.
        let relative = document("<r xml:base='rel/dir/'/>");
        expect(&relative, &[("base-uri(/r)", &["AnyUri rel/dir/"])]);
    }
}

mod qname {
    use super::*;

    const SCOPES: &str = concat!(
        "<r xmlns='urn:d' xmlns:p='urn:p'>",
        "<a xmlns:p='urn:q' xmlns:z='urn:z' k='v'><b xmlns=''/></a>",
        "</r>"
    );

    fn eval<'d>(doc: &'d Document, text: &str) -> Call<'d> {
        let mut statics = StaticContext::default();
        statics.declare_namespace("d", "urn:d");
        statics.declare_namespace("fn", FN);
        let mut context = DynamicContext::default();
        let root = context.add_document(doc);
        context.context_item = Some(Item::Node(root));
        statics.compile(text).expect(text).evaluate(&context)
    }

    fn shown(doc: &Document, text: &str) -> Vec<String> {
        eval(doc, text)
            .expect(text)
            .iter()
            .map(|item| match item {
                Item::Atomic(value) => format!("{:?} {value}", value.atomic_type()),
                Item::Node(_) => panic!("{text}: a node"),
            })
            .collect()
    }

    fn expect(doc: &Document, cases: &[(&str, &[&str])]) {
        for (text, expected) in cases {
            assert_eq!(shown(doc, text), *expected, "{text}");
        }
    }

    fn code(doc: &Document, text: &str) -> Option<&'static str> {
        eval(doc, text).expect_err(text).code()
    }

    #[test]
    fn fn_qname_construct() {
        let doc = document("<r/>");
        expect(
            &doc,
            &[
                ("QName('urn:x', 'p:l')", &["QName p:l"]),
                (
                    "namespace-uri-from-QName(QName('urn:x', 'p:l'))",
                    &["AnyUri urn:x"],
                ),
                ("prefix-from-QName(QName('urn:x', 'p:l'))", &["String p"]),
                (
                    "local-name-from-QName(QName('urn:x', 'p:l'))",
                    &["String l"],
                ),
                ("QName('urn:x', 'l')", &["QName l"]),
                (
                    "namespace-uri-from-QName(QName('urn:x', 'l'))",
                    &["AnyUri urn:x"],
                ),
                (
                    "empty(prefix-from-QName(QName('urn:x', 'l')))",
                    &["Boolean true"],
                ),
                ("QName('', 'l')", &["QName l"]),
                ("namespace-uri-from-QName(QName('', 'l'))", &["AnyUri "]),
                ("namespace-uri-from-QName(QName((), 'l'))", &["AnyUri "]),
                ("local-name-from-QName(QName((), 'l'))", &["String l"]),
                (
                    "empty(prefix-from-QName(QName((), 'l')))",
                    &["Boolean true"],
                ),
                ("QName((), 'a-b.c_d')", &["QName a-b.c_d"]),
                ("empty(prefix-from-QName(()))", &["Boolean true"]),
                ("empty(local-name-from-QName(()))", &["Boolean true"]),
                ("empty(namespace-uri-from-QName(()))", &["Boolean true"]),
                (
                    "QName('http://www.w3.org/2005/xpath-functions', 'prefix:local') \
                     eq 'fn:local' cast as xs:QName",
                    &["Boolean true"],
                ),
                (
                    "QName('urn:x', 'p:l') eq QName('urn:x', 'q:l')",
                    &["Boolean true"],
                ),
                (
                    "QName('urn:x', 'p:l') eq QName('urn:y', 'p:l')",
                    &["Boolean false"],
                ),
            ],
        );
        for text in [
            "QName('urn:x', '1a')",
            "QName('urn:x', 'a:')",
            "QName('urn:x', ':a')",
            "QName('urn:x', ' ')",
            "QName('urn:x', '')",
            "QName('urn:x', 'a:b:c')",
            "QName('urn:x', 'a b')",
            "QName('', 'p:l')",
            "QName((), 'p:l')",
            "QName((), '')",
        ] {
            assert_eq!(code(&doc, text), Some("FOCA0002"), "{text}");
        }
        assert_eq!(code(&doc, "QName('urn:x', ())"), Some("XPTY0004"));
    }

    #[test]
    fn fn_qname_refuses_untyped_and_string_arguments() {
        let doc = document(SCOPES);
        for text in [
            "local-name-from-QName(/d:r/d:a/@k)",
            "namespace-uri-from-QName(/d:r/d:a)",
            "prefix-from-QName(/d:r/d:a/@k)",
        ] {
            assert_eq!(code(&doc, text), Some("XPTY0117"), "{text}");
        }
        for text in ["local-name-from-QName('a')", "prefix-from-QName(1)"] {
            assert_eq!(code(&doc, text), Some("XPTY0004"), "{text}");
        }
    }

    #[test]
    fn fn_qname_namespaces() {
        let doc = document(SCOPES);
        expect(
            &doc,
            &[
                (
                    "namespace-uri-from-QName(resolve-QName('p:l', /d:r))",
                    &["AnyUri urn:p"],
                ),
                (
                    "namespace-uri-from-QName(resolve-QName('p:l', /d:r/d:a))",
                    &["AnyUri urn:q"],
                ),
                (
                    "prefix-from-QName(resolve-QName('p:l', /d:r/d:a))",
                    &["String p"],
                ),
                (
                    "local-name-from-QName(resolve-QName('p:l', /d:r))",
                    &["String l"],
                ),
                (
                    "namespace-uri-from-QName(resolve-QName('l', /d:r/d:a))",
                    &["AnyUri urn:d"],
                ),
                (
                    "namespace-uri-from-QName(resolve-QName('z:l', /d:r/d:a/b))",
                    &["AnyUri urn:z"],
                ),
                (
                    "namespace-uri-from-QName(resolve-QName('l', /d:r/d:a/b))",
                    &["AnyUri "],
                ),
                (
                    "namespace-uri-from-QName(resolve-QName('xml:l', /d:r))",
                    &["AnyUri http://www.w3.org/XML/1998/namespace"],
                ),
                ("empty(resolve-QName((), /d:r))", &["Boolean true"]),
                (
                    "resolve-QName('l', /d:r/d:a) eq QName('urn:d', 'l')",
                    &["Boolean true"],
                ),
                ("count(in-scope-prefixes(/d:r))", &["Integer 3"]),
                ("count(in-scope-prefixes(/d:r/d:a))", &["Integer 4"]),
                ("count(in-scope-prefixes(/d:r/d:a/b))", &["Integer 3"]),
                ("'' = in-scope-prefixes(/d:r/d:a)", &["Boolean true"]),
                ("'' = in-scope-prefixes(/d:r/d:a/b)", &["Boolean false"]),
                ("'xml' = in-scope-prefixes(/d:r/d:a/b)", &["Boolean true"]),
                ("'z' = in-scope-prefixes(/d:r)", &["Boolean false"]),
                (
                    "count(distinct-values(in-scope-prefixes(/d:r/d:a))) \
                     = count(in-scope-prefixes(/d:r/d:a))",
                    &["Boolean true"],
                ),
                ("namespace-uri-for-prefix('p', /d:r)", &["AnyUri urn:p"]),
                ("namespace-uri-for-prefix('p', /d:r/d:a)", &["AnyUri urn:q"]),
                ("namespace-uri-for-prefix('', /d:r/d:a)", &["AnyUri urn:d"]),
                ("namespace-uri-for-prefix((), /d:r/d:a)", &["AnyUri urn:d"]),
                (
                    "empty(namespace-uri-for-prefix('', /d:r/d:a/b))",
                    &["Boolean true"],
                ),
                (
                    "empty(namespace-uri-for-prefix((), /d:r/d:a/b))",
                    &["Boolean true"],
                ),
                (
                    "empty(namespace-uri-for-prefix('nope', /d:r))",
                    &["Boolean true"],
                ),
                (
                    "empty(namespace-uri-for-prefix('z', /d:r))",
                    &["Boolean true"],
                ),
                (
                    "namespace-uri-for-prefix('xml', /d:r)",
                    &["AnyUri http://www.w3.org/XML/1998/namespace"],
                ),
            ],
        );
        assert_eq!(
            code(&doc, "resolve-QName('nope:l', /d:r)"),
            Some("FONS0004")
        );
        assert_eq!(code(&doc, "resolve-QName('z:l', /d:r)"), Some("FONS0004"));
        for text in [
            "resolve-QName('1a', /d:r)",
            "resolve-QName('a:', /d:r)",
            "resolve-QName(':a', /d:r)",
            "resolve-QName(' ', /d:r)",
            "resolve-QName('a:b:c', /d:r)",
        ] {
            assert_eq!(code(&doc, text), Some("FOCA0002"), "{text}");
        }
        for text in [
            "resolve-QName('a', /)",
            "resolve-QName('a', /d:r/d:a/@k)",
            "resolve-QName('a', 1)",
            "in-scope-prefixes(/)",
            "in-scope-prefixes(/d:r/d:a/@k)",
            "namespace-uri-for-prefix('p', /)",
            "namespace-uri-for-prefix('p', /d:r/d:a/@k)",
            "namespace-uri-for-prefix('p', ())",
        ] {
            assert_eq!(code(&doc, text), Some("XPTY0004"), "{text}");
        }
    }
}

mod constructor {
    use super::*;

    /// A type, a value of it, and a string outside its lexical space (`None` where every string is
    /// inside).
    const TYPES: [(&str, &str, Option<&str>); 21] = [
        ("string", "a b", None),
        ("boolean", "true", Some("maybe")),
        ("decimal", "1.5", Some("1,5")),
        ("integer", "42", Some("4.2")),
        ("double", "1e3", Some("one")),
        ("QName", "x", Some("1:x")),
        ("anyURI", "urn:a", None),
        ("untypedAtomic", "u", None),
        ("date", "2024-01-02", Some("2024-13-02")),
        ("dateTime", "2024-01-02T03:04:05", Some("2024-01-02")),
        ("time", "03:04:05", Some("25:00:00")),
        ("duration", "P1Y2M", Some("1Y")),
        ("dayTimeDuration", "PT5S", Some("P1Y")),
        ("yearMonthDuration", "P2Y", Some("PT5S")),
        ("normalizedString", "a b", None),
        ("token", "a b", None),
        ("language", "de-DE", Some("de_DE")),
        ("Name", "a:b", Some("1a")),
        ("NCName", "ab", Some("a:b")),
        ("ID", "ab", Some("a b")),
        ("base64Binary", "AQID", Some("AQI")),
    ];

    fn statics() -> StaticContext {
        let mut context = StaticContext::default();
        context.declare_namespace("xs", XS);
        context.declare_namespace("p", "urn:p");
        context
    }

    fn eval<'d>(context: &StaticContext, doc: &'d Document, text: &str) -> Call<'d> {
        let mut dynamic = DynamicContext::default();
        let root = dynamic.add_document(doc);
        dynamic.context_item = Some(Item::Node(root));
        context.compile(text).expect(text).evaluate(&dynamic)
    }

    #[test]
    fn constructor_equals_the_cast_on_every_input_class() {
        let context = statics();
        for (name, valid, invalid) in TYPES {
            let doc = document(&format!("<r>{valid}</r>"));
            let mut inputs = vec![
                "()".to_owned(),
                format!("'{valid}'"),
                "/r".to_owned(),
                format!("('{valid}', '{valid}')"),
            ];
            inputs.extend(invalid.map(|text| format!("'{text}'")));
            for input in inputs {
                let constructed = eval(&context, &doc, &format!("xs:{name}({input})"));
                let cast = eval(&context, &doc, &format!("({input}) cast as xs:{name}?"));
                assert_eq!(constructed, cast, "xs:{name}({input})");
            }
            let empty = eval(&context, &doc, &format!("xs:{name}(())"));
            assert_eq!(empty, Ok(vec![]), "{name}: empty");
            let value = eval(&context, &doc, &format!("xs:{name}('{valid}')")).expect(name);
            assert_eq!(value.len(), 1, "{name}: a valid form");
            let node = eval(&context, &doc, &format!("xs:{name}(/r)"));
            assert_eq!(node, Ok(value), "{name}: a node");
            let two = eval(&context, &doc, &format!("xs:{name}(('{valid}', 1))"));
            assert_eq!(two.expect_err(name).code(), Some("XPTY0004"), "{name}: two");
            if let Some(text) = invalid {
                let bad = eval(&context, &doc, &format!("xs:{name}('{text}')"));
                let code = bad.expect_err(name).code();
                assert_eq!(code, Some("FORG0001"), "{name}: {text}");
            }
        }
    }

    #[test]
    fn constructor_qname_reads_the_in_scope_namespaces() {
        let doc = document("<r/>");
        let context = statics();
        let bound = eval(&context, &doc, "xs:QName('p:x')");
        assert_eq!(bound, eval(&context, &doc, "'p:x' cast as xs:QName"));
        let uri = "namespace-uri-from-QName(xs:QName('p:x'))";
        let uri = eval(&context, &doc, uri).expect(uri);
        assert_eq!(uri, vec![Item::Atomic(Atomic::AnyUri("urn:p".into()))]);
        let unbound = eval(&context, &doc, "xs:QName('q:x')");
        assert_eq!(unbound.expect_err("q").code(), Some("FONS0004"));

        let mut default = statics();
        default.default_element_namespace = Some("urn:d".to_owned());
        let uri = "namespace-uri-from-QName(xs:QName('x'))";
        let uri = eval(&default, &doc, uri).expect(uri);
        assert_eq!(uri, vec![Item::Atomic(Atomic::AnyUri("urn:d".into()))]);
    }

    #[test]
    fn constructor_names_that_are_no_constructor_are_unknown_functions() {
        let context = statics();
        for (text, call) in [
            ("xs:date()", "xs:date"),
            ("xs:date('2024-01-01', 1)", "xs:date"),
            ("xs:string()", "xs:string"),
            ("xs:anyAtomicType(1)", "xs:anyAtomicType"),
            ("xs:NOTATION('a')", "xs:NOTATION"),
            ("xs:anySimpleType(1)", "xs:anySimpleType"),
            ("xs:anyType(1)", "xs:anyType"),
            ("xs:untyped(1)", "xs:untyped"),
            ("xs:foo(1)", "xs:foo"),
        ] {
            let error = refused(&context, text);
            assert_eq!(error.code(), Some("XPST0017"), "{text}");
            let span = error.span();
            assert_eq!(&text[span.start..span.end], call, "{text}");
        }
    }

    #[test]
    fn constructor_of_an_unsupported_type_is_the_cast_error() {
        let context = statics();
        for local in ["float", "int", "gYear", "hexBinary"] {
            let constructed = refused(&context, &format!("xs:{local}(1)"));
            let cast = refused(&context, &format!("1 cast as xs:{local}"));
            assert_eq!(constructed.kind(), cast.kind(), "{local}");
            assert_eq!(constructed.to_string(), cast.to_string(), "{local}");
        }
    }

    #[test]
    fn constructor_listing_has_each_type_once() {
        let listed: Vec<_> = StaticContext::default()
            .functions()
            .filter(|(namespace, _, _)| *namespace == Some(XS))
            .map(|(_, local, arity)| (local.to_owned(), arity))
            .collect();
        for (name, _, _) in TYPES {
            let entry = (name.to_owned(), Arity::Exactly(1));
            assert_eq!(listed.iter().filter(|e| **e == entry).count(), 1, "{name}");
        }
        for (local, _) in &listed {
            assert!(!["anyAtomicType", "NOTATION", "float"].contains(&local.as_str()));
        }
    }
}

mod datetime {
    use super::*;
    use notar_xpath::AtomicType;

    fn value(text: &str, target: AtomicType) -> Atomic {
        Atomic::String(text.into())
            .cast(target, &|_| None)
            .expect(text)
    }

    /// A context with the current dateTime and implicit timezone as given (`None` supplies none).
    fn clock(now: Option<&str>, zone: Option<&str>) -> DynamicContext<'static> {
        let mut context = DynamicContext::default();
        context.current_date_time = now.map(|text| match value(text, AtomicType::DateTime) {
            Atomic::DateTime(now) => now,
            other => panic!("{other:?}"),
        });
        context.implicit_timezone =
            zone.map(|text| match value(text, AtomicType::DayTimeDuration) {
                Atomic::DayTimeDuration(zone) => zone,
                other => panic!("{other:?}"),
            });
        context
    }

    static EMPTY: std::sync::LazyLock<Document> = std::sync::LazyLock::new(|| document("<r/>"));

    fn statics() -> StaticContext {
        let mut context = StaticContext::default();
        context.declare_namespace("xs", XS);
        context
    }

    fn eval<'d>(doc: &'d Document, mut dynamic: DynamicContext<'d>, text: &str) -> Call<'d> {
        let root = dynamic.add_document(doc);
        dynamic.context_item = Some(Item::Node(root));
        statics().compile(text).expect(text).evaluate(&dynamic)
    }

    /// The values of `text` over `doc`, space separated, in their canonical form.
    fn show_in<'d>(doc: &'d Document, dynamic: DynamicContext<'d>, text: &str) -> String {
        let items = eval(doc, dynamic, text).expect(text);
        let shown: Vec<_> = items
            .iter()
            .map(|item| match item {
                Item::Atomic(value) => value.to_string(),
                Item::Node(_) => panic!("{text}: a node"),
            })
            .collect();
        shown.join(" ")
    }

    fn show(dynamic: DynamicContext<'_>, text: &str) -> String {
        show_in(&EMPTY, dynamic, text)
    }

    fn plain(text: &str) -> String {
        show(DynamicContext::default(), text)
    }

    fn error(dynamic: DynamicContext<'_>, text: &str) -> Error {
        eval(&EMPTY, dynamic, text).expect_err(text)
    }

    #[test]
    fn datetime_clock_derives_every_function_from_the_supplied_value() {
        let now = || clock(Some("2024-02-29T23:59:59.5+14:00"), Some("-PT5H"));
        for (text, expected) in [
            ("current-dateTime()", "2024-02-29T23:59:59.5+14:00"),
            ("current-date()", "2024-02-29+14:00"),
            ("current-time()", "23:59:59.5+14:00"),
            ("implicit-timezone()", "-PT5H"),
            ("current-dateTime() eq current-dateTime()", "true"),
            ("current-date() eq xs:date(current-dateTime())", "true"),
            ("current-time() eq xs:time(current-dateTime())", "true"),
            ("current-date() instance of xs:date", "true"),
            ("current-time() instance of xs:time", "true"),
            ("implicit-timezone() instance of xs:dayTimeDuration", "true"),
        ] {
            assert_eq!(show(now(), text), expected, "{text}");
        }
    }

    #[test]
    fn datetime_clock_attaches_the_implicit_timezone_to_an_untimezoned_value() {
        let now = || clock(Some("2024-02-29T23:59:59.5"), Some("-PT5H"));
        for (text, expected) in [
            ("current-dateTime()", "2024-02-29T23:59:59.5-05:00"),
            ("current-date()", "2024-02-29-05:00"),
            ("current-time()", "23:59:59.5-05:00"),
        ] {
            assert_eq!(show(now(), text), expected, "{text}");
        }
        let east = clock(Some("2024-01-01T00:00:00"), Some("PT14H"));
        assert_eq!(
            show(east, "current-dateTime()"),
            "2024-01-01T00:00:00+14:00"
        );
    }

    #[test]
    fn datetime_unsupplied_names_the_function() {
        let none = DynamicContext::default;
        let untimezoned = || clock(Some("2024-01-01T00:00:00"), None);
        for (dynamic, text, name) in [
            (none(), "current-dateTime()", "current-dateTime"),
            (none(), "current-date()", "current-date"),
            (none(), "current-time()", "current-time"),
            (none(), "implicit-timezone()", "implicit-timezone"),
            (untimezoned(), "implicit-timezone()", "implicit-timezone"),
            (untimezoned(), "current-dateTime()", "current-dateTime"),
            (untimezoned(), "current-date()", "current-date"),
            (untimezoned(), "current-time()", "current-time"),
            (
                none(),
                "adjust-date-to-timezone(xs:date('2024-01-01'))",
                "adjust-date-to-timezone",
            ),
            (
                none(),
                "adjust-dateTime-to-timezone(xs:dateTime('2024-01-01T00:00:00'))",
                "adjust-dateTime-to-timezone",
            ),
            (
                none(),
                "adjust-time-to-timezone(xs:time('00:00:00'))",
                "adjust-time-to-timezone",
            ),
        ] {
            let error = error(dynamic, text);
            assert!(
                matches!(error, Error::ClockNotSupplied(named) if named == name),
                "{text}: {error:?}"
            );
            assert!(error.to_string().contains(name), "{text}: {error}");
        }
        // A timezoned supplied dateTime needs no implicit timezone.
        let zoned = clock(Some("2024-01-01T00:00:00Z"), None);
        assert_eq!(show(zoned, "current-date()"), "2024-01-01Z");
    }

    #[test]
    fn datetime_extract_returns_each_component_with_its_type() {
        for (text, expected) in [
            ("year-from-date(xs:date('-0001-12-31'))", "-1"),
            ("month-from-date(xs:date('-0001-12-31'))", "12"),
            ("day-from-date(xs:date('-0001-12-31'))", "31"),
            ("timezone-from-date(xs:date('2024-01-01-14:00'))", "-PT14H"),
            ("timezone-from-date(xs:date('2024-01-01'))", ""),
            (
                "year-from-dateTime(xs:dateTime('1999-12-31T24:00:00'))",
                "2000",
            ),
            (
                "month-from-dateTime(xs:dateTime('1999-12-31T24:00:00'))",
                "1",
            ),
            ("day-from-dateTime(xs:dateTime('1999-12-31T24:00:00'))", "1"),
            (
                "hours-from-dateTime(xs:dateTime('1999-12-31T24:00:00'))",
                "0",
            ),
            (
                "hours-from-dateTime(xs:dateTime('2024-01-01T23:59:59+14:00'))",
                "23",
            ),
            (
                "minutes-from-dateTime(xs:dateTime('2024-01-01T23:59:59+14:00'))",
                "59",
            ),
            (
                "seconds-from-dateTime(xs:dateTime('2024-01-01T00:00:59.5Z'))",
                "59.5",
            ),
            (
                "seconds-from-dateTime(xs:dateTime('2024-01-01T00:00:00'))",
                "0",
            ),
            (
                "timezone-from-dateTime(xs:dateTime('2024-01-01T00:00:00Z'))",
                "PT0S",
            ),
            (
                "timezone-from-dateTime(xs:dateTime('2024-01-01T00:00:00+05:30'))",
                "PT5H30M",
            ),
            (
                "timezone-from-dateTime(xs:dateTime('2024-01-01T00:00:00'))",
                "",
            ),
            ("hours-from-time(xs:time('24:00:00'))", "0"),
            ("hours-from-time(xs:time('13:20:10.5'))", "13"),
            ("minutes-from-time(xs:time('01:23:45+05:30'))", "23"),
            ("seconds-from-time(xs:time('13:20:10.5'))", "10.5"),
            ("timezone-from-time(xs:time('13:20:00-05:00'))", "-PT5H"),
            ("timezone-from-time(xs:time('13:20:00'))", ""),
            ("years-from-duration(xs:duration('-P1Y13M'))", "-2"),
            ("months-from-duration(xs:duration('-P1Y13M'))", "-1"),
            ("days-from-duration(xs:duration('P3DT55H'))", "5"),
            ("hours-from-duration(xs:duration('P3DT55H'))", "7"),
            ("hours-from-duration(xs:duration('-P5DT7H'))", "-7"),
            ("minutes-from-duration(xs:dayTimeDuration('-PT90M'))", "-30"),
            ("hours-from-duration(xs:dayTimeDuration('-PT90M'))", "-1"),
            (
                "seconds-from-duration(xs:dayTimeDuration('-PT1M30.5S'))",
                "-30.5",
            ),
            ("seconds-from-duration(xs:duration('P1Y'))", "0"),
            ("years-from-duration(xs:yearMonthDuration('P26M'))", "2"),
            ("months-from-duration(xs:yearMonthDuration('P26M'))", "2"),
            ("years-from-duration(xs:dayTimeDuration('P5D'))", "0"),
            ("days-from-duration(xs:yearMonthDuration('P5Y'))", "0"),
        ] {
            assert_eq!(plain(text), expected, "{text}");
        }
        for (text, ty) in [
            ("year-from-date(xs:date('2024-01-01'))", "xs:integer"),
            ("hours-from-time(xs:time('01:00:00'))", "xs:integer"),
            ("seconds-from-time(xs:time('01:00:00'))", "xs:decimal"),
            ("seconds-from-duration(xs:duration('PT1S'))", "xs:decimal"),
            ("days-from-duration(xs:duration('PT1S'))", "xs:integer"),
            (
                "timezone-from-dateTime(xs:dateTime('2024-01-01T00:00:00Z'))",
                "xs:dayTimeDuration",
            ),
        ] {
            assert_eq!(plain(&format!("{text} instance of {ty}")), "true", "{text}");
        }
    }

    #[test]
    fn datetime_extract_empty_argument_gives_the_empty_sequence() {
        for name in [
            "year-from-date",
            "month-from-date",
            "day-from-date",
            "timezone-from-date",
            "year-from-dateTime",
            "month-from-dateTime",
            "day-from-dateTime",
            "hours-from-dateTime",
            "minutes-from-dateTime",
            "seconds-from-dateTime",
            "timezone-from-dateTime",
            "hours-from-time",
            "minutes-from-time",
            "seconds-from-time",
            "timezone-from-time",
            "years-from-duration",
            "months-from-duration",
            "days-from-duration",
            "hours-from-duration",
            "minutes-from-duration",
            "seconds-from-duration",
        ] {
            assert_eq!(plain(&format!("count({name}(()))")), "0", "{name}");
        }
    }

    #[test]
    fn datetime_extract_casts_an_untyped_node() {
        let doc = document("<r d='2024-05-06' t='23:15:30.25' p='-P1Y2M'>2024-05-06T01:02:03Z</r>");
        let show = |text| show_in(&doc, DynamicContext::default(), text);
        assert_eq!(show("month-from-date(/r/@d)"), "5");
        assert_eq!(show("seconds-from-time(/r/@t)"), "30.25");
        assert_eq!(show("years-from-duration(/r/@p)"), "-1");
        assert_eq!(show("hours-from-dateTime(/r)"), "1");
        let bad = document("<r d='2024-13-06'/>");
        let refused = eval(&bad, DynamicContext::default(), "month-from-date(/r/@d)");
        assert_eq!(refused.expect_err("a bad date").code(), Some("FORG0001"));
    }

    #[test]
    fn datetime_adjust_adds_changes_and_strips_a_timezone() {
        for (text, expected) in [
            (
                "adjust-dateTime-to-timezone(xs:dateTime('2024-03-01T01:00:00+01:00'), xs:dayTimeDuration('-PT10H'))",
                "2024-02-29T14:00:00-10:00",
            ),
            (
                "adjust-dateTime-to-timezone(xs:dateTime('2024-01-01T10:00:00'), xs:dayTimeDuration('PT5H'))",
                "2024-01-01T10:00:00+05:00",
            ),
            (
                "adjust-dateTime-to-timezone(xs:dateTime('2024-01-01T10:00:00+01:00'), ())",
                "2024-01-01T10:00:00",
            ),
            (
                "adjust-dateTime-to-timezone(xs:dateTime('2024-12-31T23:30:00-05:00'), xs:dayTimeDuration('PT14H'))",
                "2025-01-01T18:30:00+14:00",
            ),
            (
                "adjust-dateTime-to-timezone(xs:dateTime('2024-01-01T00:00:00Z'), xs:dayTimeDuration('PT0S'))",
                "2024-01-01T00:00:00Z",
            ),
            (
                "adjust-date-to-timezone(xs:date('2002-03-07-07:00'), xs:dayTimeDuration('-PT10H'))",
                "2002-03-06-10:00",
            ),
            (
                "adjust-date-to-timezone(xs:date('2002-03-07'), xs:dayTimeDuration('PT10H'))",
                "2002-03-07+10:00",
            ),
            (
                "adjust-date-to-timezone(xs:date('2002-03-07-07:00'), ())",
                "2002-03-07",
            ),
            (
                "adjust-date-to-timezone(xs:date('2024-03-01+14:00'), xs:dayTimeDuration('-PT14H'))",
                "2024-02-28-14:00",
            ),
            (
                "adjust-time-to-timezone(xs:time('10:00:00-05:00'), xs:dayTimeDuration('PT10H'))",
                "01:00:00+10:00",
            ),
            (
                "adjust-time-to-timezone(xs:time('01:30:00+14:00'), xs:dayTimeDuration('-PT14H'))",
                "21:30:00-14:00",
            ),
            (
                "adjust-time-to-timezone(xs:time('10:00:00'), xs:dayTimeDuration('-PT3H30M'))",
                "10:00:00-03:30",
            ),
            (
                "adjust-time-to-timezone(xs:time('10:00:00Z'), ())",
                "10:00:00",
            ),
            (
                "count(adjust-date-to-timezone((), xs:dayTimeDuration('PT1H')))",
                "0",
            ),
            ("count(adjust-dateTime-to-timezone((), ()))", "0"),
            ("count(adjust-time-to-timezone((), ()))", "0"),
            (
                "adjust-time-to-timezone(xs:time('10:00:00Z'), xs:dayTimeDuration('PT1H')) instance of xs:time",
                "true",
            ),
        ] {
            assert_eq!(plain(text), expected, "{text}");
        }
    }

    #[test]
    fn datetime_adjust_one_argument_uses_the_implicit_timezone() {
        let zone = || clock(Some("2024-01-01T00:00:00Z"), Some("-PT5H"));
        for (text, expected) in [
            (
                "adjust-dateTime-to-timezone(xs:dateTime('2024-01-01T10:00:00'))",
                "2024-01-01T10:00:00-05:00",
            ),
            (
                "adjust-dateTime-to-timezone(xs:dateTime('2024-01-01T10:00:00Z'))",
                "2024-01-01T05:00:00-05:00",
            ),
            (
                "adjust-date-to-timezone(xs:date('2024-01-01Z'))",
                "2023-12-31-05:00",
            ),
            (
                "adjust-time-to-timezone(xs:time('01:00:00Z'))",
                "20:00:00-05:00",
            ),
        ] {
            assert_eq!(show(zone(), text), expected, "{text}");
        }
    }

    #[test]
    fn datetime_adjust_refuses_a_timezone_out_of_range() {
        for zone in ["PT14H1M", "-PT15H", "PT1H0.5S", "-PT14H1S"] {
            for call in [
                "adjust-dateTime-to-timezone(xs:dateTime('2024-01-01T00:00:00'),",
                "adjust-date-to-timezone(xs:date('2024-01-01'),",
                "adjust-time-to-timezone(xs:time('00:00:00'),",
            ] {
                let text = format!("{call} xs:dayTimeDuration('{zone}'))");
                let raised = error(DynamicContext::default(), &text);
                assert_eq!(raised.code(), Some("FODT0003"), "{text}");
            }
        }
        for zone in ["PT14H", "-PT14H", "PT0S"] {
            let text = format!(
                "count(adjust-date-to-timezone(xs:date('2024-01-01'), xs:dayTimeDuration('{zone}')))"
            );
            assert_eq!(plain(&text), "1", "{text}");
        }
    }

    #[test]
    fn datetime_adjust_fn_datetime_joins_a_date_and_a_time() {
        for (text, expected) in [
            (
                "dateTime(xs:date('2024-01-01+01:00'), xs:time('12:00:00+01:00'))",
                "2024-01-01T12:00:00+01:00",
            ),
            (
                "dateTime(xs:date('2024-01-01'), xs:time('12:00:00-03:00'))",
                "2024-01-01T12:00:00-03:00",
            ),
            (
                "dateTime(xs:date('2024-01-01Z'), xs:time('12:00:00.25'))",
                "2024-01-01T12:00:00.25Z",
            ),
            (
                "dateTime(xs:date('-0001-12-31'), xs:time('12:00:00'))",
                "-0001-12-31T12:00:00",
            ),
            (
                "dateTime(xs:date('2024-01-01Z'), xs:time('24:00:00'))",
                "2024-01-01T00:00:00Z",
            ),
            ("count(dateTime((), xs:time('12:00:00')))", "0"),
            ("count(dateTime(xs:date('2024-01-01'), ()))", "0"),
            (
                "dateTime(xs:date('2024-01-01'), xs:time('12:00:00')) instance of xs:dateTime",
                "true",
            ),
        ] {
            assert_eq!(plain(text), expected, "{text}");
        }
        for text in [
            "dateTime(xs:date('2024-01-01+01:00'), xs:time('12:00:00Z'))",
            "dateTime(xs:date('2024-01-01-05:00'), xs:time('12:00:00+05:00'))",
        ] {
            let raised = error(DynamicContext::default(), text);
            assert_eq!(raised.code(), Some("FORG0008"), "{text}");
        }
    }
}

mod regex {
    use super::*;

    fn run(text: &str) -> Call<'static> {
        StaticContext::default()
            .compile(text)
            .expect(text)
            .evaluate(&DynamicContext::default())
    }

    /// Each value of `text` in its canonical form, joined by `|`.
    fn show(text: &str) -> String {
        let items = run(text).expect(text);
        let shown: Vec<_> = items
            .iter()
            .map(|item| match item {
                Item::Atomic(value) => value.to_string(),
                Item::Node(_) => panic!("{text}: a node"),
            })
            .collect();
        shown.join("|")
    }

    fn code(text: &str) -> Option<&'static str> {
        run(text).expect_err(text).code()
    }

    #[test]
    fn regex_function_errors() {
        for (text, expected) in [
            ("replace('abc', 'x*', '-')", "FORX0003"),
            ("replace('abc', '^', '-')", "FORX0003"),
            ("tokenize('abc', '')", "FORX0003"),
            ("tokenize('abc', '^')", "FORX0003"),
            ("tokenize('abc', 'x?')", "FORX0003"),
            ("replace('abc', 'b', '$')", "FORX0004"),
            ("replace('abc', 'b', '$x')", "FORX0004"),
            ("replace('abc', 'b', '\\x')", "FORX0004"),
            ("replace('abc', 'b', '\\')", "FORX0004"),
            ("matches('abc', '(')", "FORX0002"),
            ("matches('abc', 'a', 'z')", "FORX0001"),
            ("replace('abc', '(', 'x')", "FORX0002"),
            ("tokenize('abc', 'b', 'z')", "FORX0001"),
        ] {
            assert_eq!(code(text), Some(expected), "{text}");
        }
        assert_eq!(show("matches('abc', '')"), "true");
        assert_eq!(show("matches('', '')"), "true");
        assert_eq!(show("matches('', 'a')"), "false");
        assert_eq!(show("matches((), '')"), "true");
        assert_eq!(show("replace('abc', '(b)', '[$1$10$0]')"), "a[bb0b]c");
        assert_eq!(show("replace('abc', '(x)?b', '[$1]')"), "a[]c");
        assert_eq!(show("replace('abc', 'b', '$2')"), "ac");
        assert_eq!(show("replace('abc', '(b)', '$01')"), "abc");
        assert_eq!(show("replace('a$c', '$', '\\$', 'q')"), "a\\$c");
        assert_eq!(show("replace('abc', 'b', '\\$\\\\')"), "a$\\c");
        assert_eq!(show("replace('abc', 'b', '$$', 'q')"), "a$$c");
    }

    #[test]
    fn regex_function_matches() {
        for (text, expected) in [
            ("matches('abracadabra', 'bra')", "true"),
            ("matches('abracadabra', '^bra')", "false"),
            ("matches('abracadabra', '^a.*a$')", "true"),
            ("matches('Hello', 'hello')", "false"),
            ("matches('Hello', 'hello', 'i')", "true"),
            ("matches('a\nb', '^b$')", "false"),
            ("matches('a\nb', '^b$', 'm')", "true"),
            ("matches('a\nb', 'a.b')", "false"),
            ("matches('a\nb', 'a.b', 's')", "true"),
            ("matches('a b', 'a b', 'x')", "false"),
            ("matches('ab', 'a b', 'x')", "true"),
            ("matches('a.b', 'a.b', 'q')", "true"),
            ("matches('axb', 'a.b', 'q')", "false"),
            ("matches('\u{e9}', '\\p{L}')", "true"),
            ("matches('aa', '(a)\\1')", "true"),
        ] {
            assert_eq!(show(text), expected, "{text}");
        }
    }

    #[test]
    fn regex_function_replace() {
        for (text, expected) in [
            ("replace('abracadabra', 'bra', '*')", "a*cada*"),
            ("replace('abracadabra', 'a.*a', '*')", "*"),
            ("replace('abracadabra', 'a.*?a', '*')", "*c*bra"),
            ("replace('AAAA', 'a{2}', 'x', 'i')", "xx"),
            ("replace('darted', '^(.*?)d(.*)$', '$1c$2')", "carted"),
            ("replace('abc', 'b', '')", "ac"),
            ("replace((), 'b', 'x')", ""),
            ("replace('\u{e9}b\u{e9}', 'b', '-')", "\u{e9}-\u{e9}"),
            ("replace('a1b22', '[0-9]+', '<$0>')", "a<1>b<22>"),
        ] {
            assert_eq!(show(text), expected, "{text}");
        }
    }

    #[test]
    fn regex_function_tokenize() {
        for (text, expected) in [
            ("tokenize('a,b,,c', ',')", "a|b||c"),
            ("tokenize(',a,', ',')", "|a|"),
            ("tokenize('abc', 'b')", "a|c"),
            ("tokenize('a  b', ' +')", "a|b"),
            ("tokenize('', ',')", ""),
            ("tokenize((), ',')", ""),
            ("tokenize('', 'x*')", ""),
            ("tokenize('aXbxc', 'x', 'i')", "a|b|c"),
            ("tokenize('  a \t b\n', ' ')", "||a|\t|b\n"),
            ("tokenize(' a \t b\n')", "a|b"),
            ("tokenize('')", ""),
            ("tokenize('   ')", ""),
            ("count(tokenize('a b'))", "2"),
            ("tokenize('\u{e9}-\u{e9}', '-')", "\u{e9}|\u{e9}"),
        ] {
            assert_eq!(show(text), expected, "{text}");
        }
    }

    /// Runs `text` with `$s` bound to `input` on a thread with a 256 KiB stack.
    fn on_small_stack(text: &'static str, input: String) -> String {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                let mut context = StaticContext::default();
                context.declare_variable(None, "s");
                let mut dynamic = DynamicContext::default();
                dynamic.bind(None, "s", vec![Item::Atomic(Atomic::String(input.into()))]);
                let items = context
                    .compile(text)
                    .expect(text)
                    .evaluate(&dynamic)
                    .expect(text);
                items[0].atomize().to_string()
            })
            .expect("a thread")
            .join()
            .expect("the evaluation does not overflow the stack")
    }

    #[test]
    fn regex_heap_stack() {
        let a = "a".repeat(1_000_000);
        assert_eq!(on_small_stack("matches($s, '^(a)*$')", a.clone()), "true");
        assert_eq!(on_small_stack("matches($s, '^(a|b)*?$')", a), "true");
        let ab = "ab".repeat(500_000);
        assert_eq!(on_small_stack("matches($s, '^(a)*$')", ab.clone()), "false");
        assert_eq!(on_small_stack("matches($s, '^(a|b)*?$')", ab), "true");
    }
}
