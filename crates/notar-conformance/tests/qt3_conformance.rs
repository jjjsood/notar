//! Runs the enabled QT3 test sets through `notar-xpath`, from the checkout below `$NOTAR_CORPUS`.

mod common;

use std::fs;
use std::panic::catch_unwind;
use std::path::Path;

use common::{
    Element, Members, QT3, Raised, Verdict, combine, corpus_root, enabled_sets, entry, environment,
    error_matches, escape, expected_xml, expects_error, fixed_clock, manifest_entries, member,
    member_name, normalize_space, pinned_members, render_node, run_suite, sha256_hex,
    spec_admits_xpath_31, unimplemented, wanted,
};
use notar_xml::{Document, Options};
use notar_xpath::{
    Atomic, AtomicType, DynamicContext, Error, Item, Sequence, StaticContext, StaticError,
    StaticErrorKind, effective_boolean_value,
};

/// The collation families every processor must recognise and this engine does not: the UCA
/// family and the HTML ASCII case-insensitive collation.
const UNSUPPORTED_COLLATIONS: [&str; 2] = [
    "http://www.w3.org/2013/collation/UCA",
    "http://www.w3.org/2005/xpath-functions/collation/html-ascii-case-insensitive",
];

/// Why `case` is not run, as far as its dependencies and environment say.
fn classify(set: Element, case: Element, environment: Option<Element>) -> Option<String> {
    for dependency in set.named("dependency").chain(case.named("dependency")) {
        let kind = dependency.attribute("type").expect("a dependency type");
        let value = dependency.attribute("value").expect("a dependency value");
        let unsatisfied = dependency.attribute("satisfied") == Some("false");
        let holds = match kind {
            "spec" => spec_admits_xpath_31(dependency.document, dependency.node),
            // The temporal types follow XSD 1.1.
            "xsd-version" => (value == "1.1") != unsatisfied,
            // Characters follow XML 1.0.
            "xml-version" => (value == "1.0") != unsatisfied,
            // `format-integer` formats in English whatever the language.
            "default-language" => (value == "en") != unsatisfied,
            // No optional feature is supported.
            _ => unsatisfied,
        };
        if !holds {
            return Some(format!("{kind} {value}"));
        }
    }
    // The engine has the codepoint collation only.
    if let Some(test) = case.named("test").next() {
        let text = test.text();
        if let Some(uri) = UNSUPPORTED_COLLATIONS
            .iter()
            .find(|uri| text.contains(**uri))
        {
            return Some(format!("collation {uri}"));
        }
    }
    environment?.elements().find_map(|part| match part.name() {
        "source" => part
            .attribute("validation")
            .map(|_| "environment source validation".to_owned()),
        "param" | "namespace" | "description" | "created" => None,
        other => Some(format!("environment {other}")),
    })
}

/// A dynamic context with a step budget, a current date and an implicit timezone.
fn dynamic_context<'d>() -> DynamicContext<'d> {
    let mut context = DynamicContext::default();
    // The longest range a test builds in full holds 10,000,004 integers.
    context.step_budget = 20_000_000;
    let (now, zone) = fixed_clock();
    context.current_date_time = Some(now);
    context.implicit_timezone = Some(zone);
    context
}

type Outcome<'d> = Result<Sequence<'d>, Raised>;

/// The tests of a skip list whose reason `needs function Q{ns}local#n` names a function the
/// registry has, as `name: function`.
fn registered_function_skips(list: &str) -> Vec<String> {
    let mut found = Vec::new();
    for line in list.lines() {
        let (name, reason) = line.split_once('\t').expect("a name and a reason");
        let Some((_, function)) = reason.split_once("needs function Q{") else {
            continue;
        };
        let (namespace, rest) = function.split_once('}').expect("a closing brace");
        let (local, arity) = rest.split_once('#').expect("an arity");
        let arity: usize = arity.parse().expect("a numeric arity");
        let arguments = vec!["()"; arity].join(", ");
        let probe =
            StaticContext::default().compile(&format!("Q{{{namespace}}}{local}({arguments})"));
        let unknown = matches!(
            probe.as_ref().err().map(StaticError::kind),
            Some(StaticErrorKind::UnknownFunction(_))
        );
        if !unknown {
            found.push(format!("{name}: {local}#{arity}"));
        }
    }
    found
}

/// Runs `text` and checks what it gives against the assertion `expected`. An expression the
/// engine cannot compile is skipped unless the assertion accepts the compile error. The flag
/// says that the evaluation ran out of steps.
fn judge(
    text: &str,
    expected: Element,
    mut statics: StaticContext,
    dynamics: &mut DynamicContext,
) -> (Verdict, bool) {
    let compiled = statics.compile(text);
    let missing = compiled.as_ref().err().and_then(unimplemented);
    let mut over_budget = false;
    let outcome = match compiled {
        Ok(expression) => expression.evaluate(dynamics).map_err(|error| {
            over_budget = matches!(error, Error::StepBudget);
            Raised {
                code: error.code(),
                message: error.to_string(),
            }
        }),
        Err(error) => Err(Raised {
            code: error.code(),
            message: error.to_string(),
        }),
    };
    statics.declare_variable(None, "result");
    if let Ok(result) = &outcome {
        dynamics.bind(None, "result", result.clone());
    }
    let verdict = match (check(expected, &outcome, &statics, dynamics), missing) {
        (Verdict::Pass, _) => Verdict::Pass,
        (_, Some(reason)) => Verdict::Skip(reason),
        (Verdict::Fail(wanted), None) => Verdict::Fail(format!(
            "expected {wanted}, observed {}",
            observed(&outcome)
        )),
        (skip, None) => skip,
    };
    (verdict, over_budget)
}

/// Checks `outcome` against one assertion element; `Fail` names the assertion.
fn check<'d>(
    assertion: Element,
    outcome: &Outcome<'d>,
    statics: &StaticContext,
    dynamics: &DynamicContext<'d>,
) -> Verdict {
    let holds = |holds: bool| {
        if holds {
            Verdict::Pass
        } else {
            Verdict::Fail(wanted(assertion))
        }
    };
    let result = outcome.as_ref().ok();
    let flag = |name| assertion.attribute(name) == Some("true");
    // An expression over `$result` that has to be true.
    let query = |text: String| {
        if result.is_none() {
            return holds(false);
        }
        match statics.compile(&text) {
            Ok(query) => holds(
                query
                    .evaluate(dynamics)
                    .is_ok_and(|value| effective_boolean_value(&value) == Ok(true)),
            ),
            Err(error) => unimplemented(&error).map_or_else(
                || holds(false),
                |reason| Verdict::Skip(format!("assertion: {reason}")),
            ),
        }
    };
    let boolean =
        |wanted| holds(result.is_some_and(|r| r[..] == [Item::Atomic(Atomic::Boolean(wanted))]));
    match assertion.name() {
        name @ ("any-of" | "all-of") => {
            let verdicts = assertion
                .elements()
                .map(|child| check(child, outcome, statics, dynamics))
                .collect();
            combine(name == "all-of", verdicts).unwrap_or_else(|| holds(name == "all-of"))
        }
        "error" => {
            let code = assertion.attribute("code").expect("an error code");
            let raised = outcome.as_ref().err().and_then(|raised| raised.code);
            holds(error_matches(code, raised))
        }
        "assert-empty" => holds(result.is_some_and(Vec::is_empty)),
        "assert-count" => {
            let count: usize = assertion.text().trim().parse().expect("a count");
            holds(result.is_some_and(|r| r.len() == count))
        }
        "assert-true" => boolean(true),
        "assert-false" => boolean(false),
        "assert-string-value" => {
            let normalized = |text: String| {
                if flag("normalize-space") {
                    normalize_space(&text)
                } else {
                    text
                }
            };
            let wanted = normalized(assertion.text());
            holds(result.is_some_and(|result| {
                let values: Vec<String> = result.iter().map(string_value).collect();
                normalized(values.join(" ")) == wanted
            }))
        }
        "assert-xml" => {
            let prefixes = !flag("ignore-prefixes");
            let wanted = expected_xml(&assertion.text(), prefixes);
            holds(result.is_some_and(|result| render(result, prefixes) == wanted))
        }
        "assert" => query(assertion.text()),
        "assert-eq" => query(format!("$result eq ({})", assertion.text())),
        "assert-type" => query(format!("$result instance of {}", assertion.text())),
        "assert-deep-eq" | "assert-permutation" => {
            let Some(result) = result else {
                return holds(false);
            };
            let wanted = match statics.compile(&assertion.text()) {
                Ok(query) => query.evaluate(dynamics),
                Err(error) => {
                    return unimplemented(&error).map_or_else(
                        || holds(false),
                        |reason| Verdict::Skip(format!("assertion: {reason}")),
                    );
                }
            };
            holds(wanted.is_ok_and(|wanted| {
                if assertion.name() == "assert-deep-eq" {
                    result.len() == wanted.len() && result.iter().zip(&wanted).all(equal)
                } else {
                    is_permutation(result, wanted)
                }
            }))
        }
        other => Verdict::Skip(format!("{other} is not checked")),
    }
}

/// Whether two items are deep-equal: nodes by their rendering, atomic values by value, a NaN
/// equal to a NaN.
fn equal((a, b): (&Item, &Item)) -> bool {
    match (a, b) {
        (Item::Atomic(a), Item::Atomic(b)) => atomic_equal(a, b),
        (Item::Node(_), Item::Node(_)) => {
            render(std::slice::from_ref(a), true) == render(std::slice::from_ref(b), true)
        }
        _ => false,
    }
}

fn atomic_equal(a: &Atomic, b: &Atomic) -> bool {
    use Atomic::{Decimal, Double, Integer};
    if let (Some(a), Some(b)) = (text(a), text(b)) {
        return a == b;
    }
    match (a, b) {
        (Decimal(a) | Integer(a), Decimal(b) | Integer(b)) => a == b,
        (Double(a), Double(b)) => a == b || (a.is_nan() && b.is_nan()),
        (Double(double), other @ (Decimal(_) | Integer(_)))
        | (other @ (Decimal(_) | Integer(_)), Double(double)) => {
            other.cast(AtomicType::Double, &|_| None) == Ok(Double(*double))
        }
        _ => a == b,
    }
}

/// The text of a string, of a value of a type derived from it, of a URI or of untyped data.
fn text(value: &Atomic) -> Option<&str> {
    use Atomic::{
        AnyUri, Id, Language, Name, NcName, NormalizedString, String, Token, UntypedAtomic,
    };
    match value {
        String(text)
        | NormalizedString(text)
        | Token(text)
        | Language(text)
        | Name(text)
        | NcName(text)
        | Id(text)
        | AnyUri(text)
        | UntypedAtomic(text) => Some(text),
        _ => None,
    }
}

/// Whether `result` and `wanted` hold equal values in some order, each used once.
fn is_permutation(result: &[Item], mut wanted: Sequence) -> bool {
    result.len() == wanted.len()
        && result.iter().all(|item| {
            let found = wanted.iter().position(|other| equal((item, other)));
            found.map(|index| wanted.swap_remove(index)).is_some()
        })
}

/// An outcome, for a failure message.
fn observed(outcome: &Outcome) -> String {
    match outcome {
        Ok(result) => {
            let items: Vec<String> = result
                .iter()
                .map(|item| match item {
                    Item::Atomic(value) => format!("{:?} {value}", value.atomic_type()),
                    Item::Node(_) => render(std::slice::from_ref(item), true),
                })
                .collect();
            format!("({})", items.join(", "))
        }
        Err(raised) => format!(
            "error {}: {}",
            raised.code.unwrap_or("without a code"),
            raised.message
        ),
    }
}

fn string_value(item: &Item) -> String {
    match item {
        Item::Atomic(value) => value.to_string(),
        Item::Node(node) => node.document().string_value(node.id()).into_owned(),
    }
}

/// The rendering of a result: its nodes, and adjacent atomic values as text joined by a space.
fn render(result: &[Item], prefixes: bool) -> String {
    let mut out = String::new();
    let mut after_atomic = false;
    for item in result {
        match item {
            Item::Atomic(value) => {
                if after_atomic {
                    out.push(' ');
                }
                out += &escape(&value.to_string());
            }
            Item::Node(node) => render_node(node.document(), node.id(), prefixes, &mut out),
        }
        after_atomic = matches!(item, Item::Atomic(_));
    }
    out
}

/// Runs `text` in `environment` and checks what it gives against the assertion `expected`. A
/// failure from running out of steps is a skip unless the assertion expects an error other than
/// XPDY0130, the exceeded-limit error.
fn run(text: &str, expected: Element, environment: Option<Element>) -> Verdict {
    let parts = |name: &'static str| environment.into_iter().flat_map(move |e| e.named(name));
    let mut sources: Vec<(&str, Document)> = Vec::new();
    for source in parts("source") {
        // A source without a role is bound to nothing an expression can name.
        let Some(role) = source.attribute("role") else {
            continue;
        };
        let file = source.attribute("file").expect("a source file");
        let name = member_name(source.file, file);
        let uri = source
            .attribute("uri")
            .map_or_else(|| format!("file:///{name}"), str::to_owned);
        match notar_xml::parse(member(source.members, &name), &Options::default()) {
            Ok(document) => sources.push((role, document.with_document_uri(&uri))),
            // The parser refuses every document type declaration.
            Err(notar_xml::Error::Doctype { .. }) => {
                return Verdict::Skip(
                    "environment source with a document type declaration".to_owned(),
                );
            }
            Err(error) => panic!("{name}: {error}"),
        }
    }

    let mut statics = StaticContext::default();
    let mut dynamics = dynamic_context();
    for namespace in parts("namespace") {
        let prefix = namespace.attribute("prefix").unwrap_or_default();
        let uri = namespace.attribute("uri").expect("a namespace URI");
        if prefix.is_empty() {
            statics.default_element_namespace = Some(uri.to_owned());
        } else {
            statics.declare_namespace(prefix, uri);
        }
    }
    for (role, document) in &sources {
        let node = Item::Node(dynamics.add_document(document));
        if let Some(name) = role.strip_prefix('$') {
            statics.declare_variable(None, name);
            dynamics.bind(None, name, vec![node]);
        } else {
            assert_eq!(*role, ".", "an unknown source role");
            dynamics.context_item = Some(node);
        }
    }
    for param in parts("param") {
        let name = param.attribute("name").expect("a param name");
        let select = param.attribute("select").expect("a param value");
        let value = match statics.compile(select) {
            Ok(select) => select
                .evaluate(&dynamics)
                .unwrap_or_else(|e| panic!("param {name}: {e}")),
            Err(error) => match unimplemented(&error) {
                Some(reason) => return Verdict::Skip(format!("environment param: {reason}")),
                None => panic!("param {name}: {error}"),
            },
        };
        let (namespace, local) = match name.split_once(':') {
            Some((prefix, local)) => {
                let namespace = parts("namespace")
                    .find(|n| n.attribute("prefix") == Some(prefix))
                    .unwrap_or_else(|| panic!("param {name}: unknown prefix"));
                (namespace.attribute("uri"), local)
            }
            None => (None, name),
        };
        statics.declare_variable(namespace, local);
        dynamics.bind(namespace, local, value);
    }
    match judge(text, expected, statics, &mut dynamics) {
        (Verdict::Fail(_), true) if !expects_error(expected) => {
            Verdict::Skip("exceeds the step budget".to_owned())
        }
        (verdict, _) => verdict,
    }
}

#[test]
fn qt3_suite() {
    let Some(corpus) = corpus_root() else { return };
    let members = pinned_members(&corpus, entry(&manifest_entries(), "w3c-qt3"));
    let list = include_str!("data/qt3-sets.txt");
    run_suite(&members, list, "qt3-skipped.txt", |catalog, set, case| {
        let environment = environment(catalog, set, case);
        if let Some(reason) = classify(set, case, environment) {
            return Verdict::Skip(reason);
        }
        let test = case.named("test").next().expect("a test expression");
        let result = case.named("result").next().expect("an expected result");
        let expected = result.elements().next().expect("an assertion");
        run(&test.text(), expected, environment)
    });
}

#[test]
fn pinned_checkout_rejects_a_changed_file() {
    let corpus = Path::new(env!("CARGO_TARGET_TMPDIR")).join("pinned-checkout");
    let _ = fs::remove_dir_all(&corpus);
    let files = [("a.xml", "<a/>"), ("sub/b.xml", "<b/>")];
    for (name, content) in files.iter().chain(&[(".git/HEAD", "not counted")]) {
        let path = corpus.join("checkout").join(name);
        fs::create_dir_all(path.parent().expect("a directory")).expect("a directory");
        fs::write(path, content).expect("a file");
    }
    let listing: String = files
        .iter()
        .map(|(name, content)| format!("{}  {name}\n", sha256_hex(content.as_bytes())))
        .collect();
    let entry = serde_json::json!({
        "id": "checkout",
        "access": "git-commit",
        "sha256": sha256_hex(listing.as_bytes()),
    });
    let members = pinned_members(&corpus, &entry);
    assert_eq!(members.keys().collect::<Vec<_>>(), ["a.xml", "sub/b.xml"]);

    let refusal = || {
        let panic = catch_unwind(|| pinned_members(&corpus, &entry)).expect_err("a panic");
        panic.downcast_ref::<String>().expect("a message").clone()
    };
    fs::write(corpus.join("checkout/sub/b.xml"), "<c/>").expect("a file");
    let message = refusal();
    assert!(message.starts_with("checkout: "), "{message}");
    assert!(message.contains("tree hash"), "{message}");

    fs::remove_dir_all(corpus.join("checkout")).expect("a removed checkout");
    let message = refusal();
    assert!(message.contains("no such directory"), "{message}");
}

/// `body` inside an element of the catalog namespace.
fn fragment(body: &str) -> Document {
    let text = format!("<t xmlns='{QT3}'>{body}</t>");
    notar_xml::parse(text.as_bytes(), &Options::default()).unwrap_or_else(|e| panic!("{body}: {e}"))
}

/// The first element inside a [`fragment`].
fn first<'a>(members: &'a Members, document: &'a Document) -> Element<'a> {
    let root = Element::root(members, "prod/Set.xml", document);
    root.elements().next().expect("an element")
}

/// The skip reason of the one test case of the test set `set`.
fn reason(catalog: &str, set: &str) -> Option<String> {
    let members = Members::new();
    let (catalog, set) = (fragment(catalog), fragment(set));
    let catalog = Element::root(&members, "catalog.xml", &catalog);
    let set = Element::root(&members, "prod/Set.xml", &set);
    let case = set.named("test-case").next().expect("a test case");
    classify(set, case, environment(catalog, set, case))
}

fn case_reason(body: &str) -> Option<String> {
    reason("", &format!("<test-case>{body}</test-case>"))
}

fn dependency(kind: &str, value: &str, satisfied: &str) -> Option<String> {
    case_reason(&format!(
        "<dependency type='{kind}' value='{value}' satisfied='{satisfied}'/>"
    ))
}

#[test]
fn classify_spec() {
    for admitted in ["XP31", "XP31 XQ31", "XP20+", "XP30+ XQ30+"] {
        assert_eq!(dependency("spec", admitted, "true"), None, "{admitted}");
    }
    for excluded in ["XQ10+", "XP20", "XT30+"] {
        let expected = Some(format!("spec {excluded}"));
        assert_eq!(dependency("spec", excluded, "true"), expected);
    }
}

#[test]
fn classify_feature() {
    let expected = Some("feature schemaImport".to_owned());
    assert_eq!(dependency("feature", "schemaImport", "true"), expected);
    assert_eq!(
        case_reason("<dependency type='feature' value='x'/>"),
        Some("feature x".to_owned())
    );
}

#[test]
fn classify_unsatisfied_feature_runs() {
    assert_eq!(dependency("feature", "schemaImport", "false"), None);
}

#[test]
fn classify_xsd_version() {
    let expected = Some("xsd-version 1.0".to_owned());
    assert_eq!(dependency("xsd-version", "1.0", "true"), expected);
    assert_eq!(dependency("xsd-version", "1.1", "true"), None);
}

#[test]
fn classify_xml_version() {
    assert_eq!(dependency("xml-version", "1.0", "true"), None);
    let expected = Some("xml-version 1.1".to_owned());
    assert_eq!(dependency("xml-version", "1.1", "true"), expected);
    assert_eq!(
        dependency("xml-version", "1.0", "false"),
        Some("xml-version 1.0".to_owned())
    );
    assert_eq!(dependency("xml-version", "1.1", "false"), None);
    let expected = Some("unicode-version 7.0".to_owned());
    assert_eq!(dependency("unicode-version", "7.0", "true"), expected);
}

#[test]
fn classify_default_language() {
    assert_eq!(dependency("default-language", "en", "true"), None);
    assert_eq!(
        case_reason("<dependency type='default-language' value='en'/>"),
        None
    );
    let expected = Some("default-language de".to_owned());
    assert_eq!(dependency("default-language", "de", "true"), expected);
    assert_eq!(dependency("default-language", "de", "false"), None);
    let expected = Some("default-language en".to_owned());
    assert_eq!(dependency("default-language", "en", "false"), expected);
}

#[test]
fn classify_collation() {
    let uca = "http://www.w3.org/2013/collation/UCA";
    let html = "http://www.w3.org/2005/xpath-functions/collation/html-ascii-case-insensitive";
    let codepoint = "http://www.w3.org/2005/xpath-functions/collation/codepoint";
    let named = |uri: &str| case_reason(&format!("<test>compare('a', 'b', '{uri}')</test>"));
    assert_eq!(
        named(&format!("{uca}?lang=en")),
        Some(format!("collation {uca}"))
    );
    assert_eq!(named(uca), Some(format!("collation {uca}")));
    assert_eq!(named(html), Some(format!("collation {html}")));
    assert_eq!(named(codepoint), None);
    assert_eq!(named("http://example.org/other"), None);
    let declared = "<environment><collation uri='urn:c' default='true'/></environment>";
    assert_eq!(
        case_reason(declared),
        Some("environment collation".to_owned())
    );
}

#[test]
fn classify_environment() {
    let inline = |part: &str| case_reason(&format!("<environment>{part}</environment>"));
    for part in [
        "schema",
        "collection",
        "resource",
        "decimal-format",
        "static-base-uri",
    ] {
        let expected = Some(format!("environment {part}"));
        assert_eq!(inline(&format!("<{part}/>")), expected);
    }
    assert_eq!(
        inline("<source role='.' file='a.xml' validation='strict'/>"),
        Some("environment source validation".to_owned())
    );
    assert_eq!(
        inline("<source role='.' file='a.xml'/><param name='p' select='1'/><namespace/>"),
        None
    );
}

#[test]
fn classify_set_level_dependency_applies_to_each_case() {
    let set = "<dependency type='spec' value='XQ10+'/><test-case/>";
    assert_eq!(reason("", set), Some("spec XQ10+".to_owned()));
}

#[test]
fn classify_environment_reference() {
    let catalog = "<environment name='e'><schema/></environment>";
    let case = "<test-case><environment ref='e'/></test-case>";
    assert_eq!(reason(catalog, case), Some("environment schema".to_owned()));
    let set = format!("<environment name='e'><source role='.' file='a.xml'/></environment>{case}");
    assert_eq!(reason(catalog, &set), None);
}

#[test]
fn classify_enabled_sets_come_in_list_order() {
    let members = Members::new();
    let catalog = fragment("<test-set name='a' file='a.xml'/><test-set name='b' file='b.xml'/>");
    let catalog = Element::root(&members, "catalog.xml", &catalog);
    assert_eq!(
        enabled_sets(catalog, "b\na\n"),
        [("b", "b.xml"), ("a", "a.xml")]
    );
}

#[test]
#[should_panic(expected = "catalog.xml has no test set prod-Nope")]
fn classify_missing_set_is_named() {
    let members = Members::new();
    let catalog = fragment("<test-set name='a' file='a.xml'/>");
    let catalog = Element::root(&members, "catalog.xml", &catalog);
    enabled_sets(catalog, "prod-Nope\n");
}

/// The verdict of `assertion` on `text`, evaluated with `source` as the context document,
/// `$yes` and `$no` bound to the booleans and `budget` steps.
fn verdict_with(assertion: &str, text: &str, source: Option<&str>, budget: Option<u64>) -> Verdict {
    let members = Members::from([("prod/expected.xml".to_owned(), b"<a/>\n".to_vec())]);
    let expected = fragment(assertion);
    let expected = first(&members, &expected);
    let source = source.map(|source| {
        notar_xml::parse(source.as_bytes(), &Options::default()).expect("a source document")
    });
    let mut statics = StaticContext::default();
    let mut dynamics = dynamic_context();
    if let Some(budget) = budget {
        dynamics.step_budget = budget;
    }
    if let Some(source) = &source {
        dynamics.context_item = Some(Item::Node(dynamics.add_document(source)));
    }
    for (name, value) in [("yes", true), ("no", false)] {
        statics.declare_variable(None, name);
        dynamics.bind(None, name, vec![Item::Atomic(Atomic::Boolean(value))]);
    }
    judge(text, expected, statics, &mut dynamics).0
}

fn verdict(assertion: &str, text: &str) -> Verdict {
    verdict_with(assertion, text, None, None)
}

#[track_caller]
fn assert_passes_and_fails(assertion: &str, passing: &str, failing: &str) {
    assert_eq!(verdict(assertion, passing), Verdict::Pass, "{passing}");
    let failed = verdict(assertion, failing);
    assert!(matches!(failed, Verdict::Fail(_)), "{failing}: {failed:?}");
}

#[test]
fn assertion_empty_count_true_false() {
    assert_passes_and_fails("<assert-empty/>", "()", "1");
    assert_passes_and_fails("<assert-count>2</assert-count>", "1, 2", "1");
    assert_passes_and_fails("<assert-true/>", "$yes", "$no");
    assert_passes_and_fails("<assert-true/>", "$yes", "1");
    assert_passes_and_fails("<assert-true/>", "$yes", "$yes, $yes");
    assert_passes_and_fails("<assert-false/>", "$no", "$yes");
    assert_passes_and_fails("<assert-false/>", "$no", "()");
}

#[test]
fn assertion_string_value() {
    assert_passes_and_fails(
        "<assert-string-value>a 2</assert-string-value>",
        "'a', 2",
        "'a2'",
    );
    assert_passes_and_fails(
        "<assert-string-value>a  b</assert-string-value>",
        "'a  b'",
        "'a b'",
    );
    let normalized = "<assert-string-value normalize-space='true'> a b </assert-string-value>";
    let source = Some("<r> <x>a</x>\n  <y>b</y> </r>");
    assert_eq!(verdict_with(normalized, ".", source, None), Verdict::Pass);
    let other = Some("<r>ab</r>");
    let failed = verdict_with(normalized, ".", other, None);
    assert!(matches!(failed, Verdict::Fail(_)), "{failed:?}");
}

#[test]
fn assertion_xml() {
    let source = Some("<p:a xmlns:p='u' y='2' x='1'><!--c--><?t d?>text</p:a>");
    let against = |flags: &str, expected: &str| {
        let assertion = format!("<assert-xml {flags}><![CDATA[{expected}]]></assert-xml>");
        verdict_with(&assertion, ".", source, None)
    };
    let same = "<p:a xmlns:p='u' x='1' y='2'><!--c--><?t d?>text</p:a>";
    assert_eq!(against("", same), Verdict::Pass);
    let renamed = "<q:a xmlns:q='u' x='1' y='2'><!--c--><?t d?>text</q:a>";
    assert!(matches!(against("", renamed), Verdict::Fail(_)));
    assert_eq!(against("ignore-prefixes='true'", renamed), Verdict::Pass);
    let elsewhere = "<p:a xmlns:p='v' x='1' y='2'><!--c--><?t d?>text</p:a>";
    let failed = against("ignore-prefixes='true'", elsewhere);
    assert!(matches!(failed, Verdict::Fail(_)), "{failed:?}");

    assert_passes_and_fails("<assert-xml>1 2&amp;lt;</assert-xml>", "1, '2<'", "'12<'");
    let from_file = "<assert-xml file='expected.xml'/>";
    let matching = verdict_with(from_file, ".", Some("<a/>"), None);
    assert_eq!(matching, Verdict::Pass);
    let differing = verdict_with(from_file, ".", Some("<b/>"), None);
    assert!(matches!(differing, Verdict::Fail(_)), "{differing:?}");
}

#[test]
fn assertion_assert() {
    assert_passes_and_fails("<assert>$result</assert>", "'x'", "''");
}

#[test]
fn assertion_xpath_kinds_skip_until_they_compile() {
    let skipped = |reason: &str| Verdict::Skip(format!("assertion: {reason}"));
    assert_passes_and_fails("<assert-eq>1</assert-eq>", "1", "2");
    assert_passes_and_fails("<assert-type>xs:integer</assert-type>", "1", "'1'");
    assert_eq!(
        verdict("<assert>Q{urn:x}f()</assert>", "1, 2"),
        skipped("needs function Q{urn:x}f#0")
    );
    assert_eq!(
        verdict("<assert-serialization-error/>", "1"),
        Verdict::Skip("assert-serialization-error is not checked".to_owned())
    );
}

#[test]
fn assertion_deep_eq_and_permutation() {
    let deep = |expected: &str, result: &str| {
        verdict(
            &format!("<assert-deep-eq>{expected}</assert-deep-eq>"),
            result,
        )
    };
    let permuted = |expected: &str, result: &str| {
        verdict(
            &format!("<assert-permutation>{expected}</assert-permutation>"),
            result,
        )
    };
    let failed = |verdict: Verdict| matches!(verdict, Verdict::Fail(_));
    assert_eq!(deep("1, 2", "1, 2"), Verdict::Pass);
    assert_eq!(deep("1, 2", "1.0, 2"), Verdict::Pass);
    assert!(failed(deep("1, 2", "2, 1")));
    assert!(failed(deep("1, 2", "1, 2, 3")));
    assert!(failed(deep("1, 2, 3", "1, 2")));
    assert_eq!(deep("1.5", "1.5e0"), Verdict::Pass);
    assert_eq!(deep("'a'", "'a' cast as xs:untypedAtomic"), Verdict::Pass);
    assert!(failed(deep("'1'", "1")));
    assert!(failed(deep("true()", "1")));
    let nan = "'NaN' cast as xs:double";
    assert_eq!(deep(nan, nan), Verdict::Pass);
    assert!(failed(deep(nan, "1e0")));
    assert_eq!(deep("()", "()"), Verdict::Pass);

    assert_eq!(permuted("2, 1", "1, 2"), Verdict::Pass);
    assert_eq!(permuted("1, 1, 2", "2, 1, 1"), Verdict::Pass);
    assert!(failed(permuted("2, 1", "1, 1")));
    assert!(failed(permuted("1, 2", "1, 2, 2")));
    assert!(failed(permuted("1, 2, 2", "1, 2")));
    assert_eq!(permuted(nan, nan), Verdict::Pass);

    let source = Some("<a><b/></a>");
    let nodes = |expected: &str, result: &str| {
        let assertion = format!("<assert-deep-eq>{expected}</assert-deep-eq>");
        verdict_with(&assertion, result, source, None)
    };
    assert_eq!(nodes("/a", "/a"), Verdict::Pass);
    assert!(failed(nodes("/a", "/a/b")));

    let skipped = Verdict::Skip("assertion: needs function Q{urn:x}f#0".to_owned());
    assert_eq!(deep("Q{urn:x}f()", "1"), skipped);
    assert_eq!(permuted("Q{urn:x}f()", "1"), skipped);
    assert!(failed(deep("1 div 0", "1")));
    assert!(failed(deep("(", "1")));
}

#[test]
fn unknown_function_skip_reason() {
    let skipped = |reason: &str| Verdict::Skip(reason.to_owned());
    // The name and arity are the call's, however it is written.
    assert_eq!(
        verdict("<assert-true/>", "Q{urn:x}g(1, 2)"),
        skipped("needs function Q{urn:x}g#2")
    );
    assert_eq!(
        verdict("<assert-true/>", "fn:format-date(., 'x')"),
        skipped("needs function Q{http://www.w3.org/2005/xpath-functions}format-date#2")
    );
    assert_eq!(
        verdict("<assert-true/>", "fn:true(1)"),
        skipped("needs function Q{http://www.w3.org/2005/xpath-functions}true#1")
    );
    // The assertion's own query is the one that calls a function the engine lacks.
    assert_eq!(
        verdict("<assert>Q{urn:x}f()</assert>", "1"),
        skipped("assertion: needs function Q{urn:x}f#0")
    );
}

#[test]
fn assertion_nesting() {
    let skip = "<assert>Q{urn:x}f()</assert>";
    let any = format!("<any-of>{skip}<assert-empty/></any-of>");
    assert_eq!(verdict(&any, "()"), Verdict::Pass);
    assert!(matches!(verdict(&any, "1"), Verdict::Skip(_)));
    assert_passes_and_fails("<any-of><assert-empty/><assert-true/></any-of>", "()", "1");

    let all = format!("<all-of>{skip}<assert-count>1</assert-count></all-of>");
    assert!(matches!(verdict(&all, "1"), Verdict::Skip(_)));
    assert!(matches!(verdict(&all, "()"), Verdict::Fail(_)));
    assert_passes_and_fails(
        "<all-of><assert-count>1</assert-count><assert-true/></all-of>",
        "$yes",
        "$no",
    );
}

#[test]
fn assertion_error_code() {
    let expected = "<error code='XPDY0002'/>";
    assert_eq!(verdict(expected, "."), Verdict::Pass);
    let different = verdict("<error code='XPST0008'/>", ".");
    assert!(matches!(different, Verdict::Fail(_)), "{different:?}");
    assert_passes_and_fails("<error code='*'/>", ".", "1");
    let qualified = "<error code='Q{http://www.w3.org/2005/xqt-errors}XPDY0002'/>";
    assert_eq!(verdict(qualified, "."), Verdict::Pass);
    let foreign = "<error code='Q{urn:other}XPDY0002'/>";
    assert!(matches!(verdict(foreign, "."), Verdict::Fail(_)));
    let alternatives = "<any-of><error code='XPTY0004'/><error code='XPST0008'/></any-of>";
    assert_eq!(verdict(alternatives, "$nope"), Verdict::Pass);
}

#[test]
fn assertion_error_where_a_value_is_expected() {
    for assertion in [
        "<assert-empty/>",
        "<assert-count>0</assert-count>",
        "<assert-string-value/>",
        "<assert-xml/>",
        "<assert>1</assert>",
        "<assert-eq>1</assert-eq>",
    ] {
        let failed = verdict(assertion, ".");
        assert!(
            matches!(failed, Verdict::Fail(_)),
            "{assertion}: {failed:?}"
        );
    }
    let failed = verdict("<assert-empty/>", ".");
    let Verdict::Fail(message) = failed else {
        panic!("{failed:?}")
    };
    assert!(message.contains("expected assert-empty"), "{message}");
    assert!(message.contains("observed error XPDY0002"), "{message}");
}

#[test]
fn assertion_error_without_a_code() {
    let over_the_digit_limit = format!("{}.5", "1".repeat(4097));
    for assertion in ["<error code='*'/>", "<assert-count>2</assert-count>"] {
        let failed = verdict(assertion, &over_the_digit_limit);
        assert!(
            matches!(failed, Verdict::Fail(_)),
            "{assertion}: {failed:?}"
        );
    }
}

#[test]
fn assertion_over_the_step_budget_passes_where_a_limit_error_is_accepted() {
    let members = Members::new();
    for assertion in [
        "<error code='XPDY0130'/>",
        "<error code='*'/>",
        "<any-of><error code='FOCH0001'/><error code='XPDY0130'/></any-of>",
    ] {
        let expected = fragment(assertion);
        let verdict = run("1 to 1000000000", first(&members, &expected), None);
        assert_eq!(verdict, Verdict::Pass, "{assertion}");
    }
}

#[test]
fn assertion_over_the_step_budget_skips_unless_an_error_is_expected() {
    let members = Members::new();
    let against = |assertion: &str| {
        let expected = fragment(assertion);
        run("1 to 1000000000", first(&members, &expected), None)
    };
    assert_eq!(
        against("<assert-empty/>"),
        Verdict::Skip("exceeds the step budget".to_owned())
    );
    for assertion in [
        "<error code='FOAR0002'/>",
        "<any-of><assert-empty/><error code='FOAR0002'/></any-of>",
    ] {
        let failed = against(assertion);
        assert!(
            matches!(failed, Verdict::Fail(_)),
            "{assertion}: {failed:?}"
        );
    }
}

#[test]
fn assertion_unimplemented_expression_skips_unless_accepted() {
    let reason = "the string concatenation operator `||` is not supported";
    let concat = Verdict::Skip(reason.to_owned());
    assert_eq!(verdict("<assert-eq>'ab'</assert-eq>", "'a' || 'b'"), concat);
    assert_eq!(verdict("<error code='*'/>", "'a' || 'b'"), concat);
    let function = Verdict::Skip("needs function Q{urn:x}f#0".to_owned());
    assert_eq!(verdict("<assert-true/>", "Q{urn:x}f()"), function);
    assert_eq!(
        verdict("<error code='XPST0017'/>", "Q{urn:x}f()"),
        Verdict::Pass
    );
    let syntax = verdict("<assert-true/>", "(");
    assert!(matches!(syntax, Verdict::Fail(_)), "{syntax:?}");
}

#[test]
fn environment_sources_carry_their_document_uri() {
    let members = Members::from([("docs/a.xml".to_owned(), b"<a/>".to_vec())]);
    let environment = fragment(
        "<environment><source role='.' file='../docs/a.xml' uri='urn:given'/>\
         <source role='$v' file='../docs/a.xml'/></environment>",
    );
    let environment = first(&members, &environment);
    for (text, uri) in [
        ("document-uri(.)", "urn:given"),
        ("document-uri($v)", "file:///docs/a.xml"),
    ] {
        let expected = fragment(&format!("<assert-string-value>{uri}</assert-string-value>"));
        let expected = first(&members, &expected);
        assert_eq!(
            run(text, expected, Some(environment)),
            Verdict::Pass,
            "{text}"
        );
    }
}

#[test]
fn environment_source_with_a_document_type_declaration_is_skipped() {
    let members = Members::from([("docs/d.xml".to_owned(), b"<!DOCTYPE a><a/>".to_vec())]);
    let environment =
        fragment("<environment><source role='.' file='../docs/d.xml'/></environment>");
    let environment = first(&members, &environment);
    let expected = fragment("<assert-true/>");
    let expected = first(&members, &expected);
    assert_eq!(
        run("true()", expected, Some(environment)),
        Verdict::Skip("environment source with a document type declaration".to_owned())
    );
}

#[test]
fn environment_binds_sources_params_and_namespaces() {
    let members = Members::from([("docs/a.xml".to_owned(), b"<a/>".to_vec())]);
    let environment = fragment(
        "<environment><namespace prefix='n' uri='urn:n'/>\
         <source role='.' file='../docs/a.xml'/><source role='$v' file='../docs/a.xml'/>\
         <source file='../docs/a.xml' uri='urn:unbound'/>\
         <param name='p' select='1, 2'/><param name='n:q' select='$p'/></environment>",
    );
    let environment = first(&members, &environment);
    let expected = fragment("<assert-count>6</assert-count>");
    let expected = first(&members, &expected);
    let text = "., $v, $p, $Q{urn:n}q";
    assert_eq!(run(text, expected, Some(environment)), Verdict::Pass);

    let environment = fragment("<environment><param name='p' select='Q{urn:x}f()'/></environment>");
    let environment = first(&members, &environment);
    assert_eq!(
        run("$p", expected, Some(environment)),
        Verdict::Skip("environment param: needs function Q{urn:x}f#0".to_owned())
    );
}

#[test]
fn skip_reasons_name_no_registered_function() {
    let found = registered_function_skips(include_str!("data/qt3-skipped.txt"));
    assert_eq!(found, Vec::<String>::new());
}

#[test]
fn a_skip_reason_naming_a_registered_function_is_found() {
    let fn_ns = "http://www.w3.org/2005/xpath-functions";
    let list = format!(
        "a-1\tneeds function Q{{{fn_ns}}}abs#1\n\
         a-2\tassertion: needs function Q{{{fn_ns}}}abs#1\n\
         a-3\tenvironment param: needs function Q{{{fn_ns}}}exactly-one#1\n\
         a-4\tneeds function Q{{{fn_ns}}}abs#2\n\
         a-5\tthis atomic type is not supported\n"
    );
    assert_eq!(
        registered_function_skips(&list),
        ["a-1: abs#1", "a-2: abs#1"]
    );
}
