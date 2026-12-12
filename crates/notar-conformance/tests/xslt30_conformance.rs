//! Runs the selected W3C XSLT 3.0 test sets through `notar-xslt`, from the checkout below
//! `$NOTAR_CORPUS`.

mod common;

use std::sync::Arc;

use common::{
    Element, Members, Raised, Verdict, combine, corpus_root, enabled_sets, entry, environment,
    error_matches, expected_xml, expects_error, fixed_clock, manifest_entries, member, member_name,
    normalize_space, pinned_members, read_xml, render_node, run_suite, unimplemented, wanted,
};
use notar_xml::{Document, Options};
use notar_xpath::{DynamicContext, Item, StaticContext, effective_boolean_value};
use notar_xslt::{CompileError, ErrorKind, Name, Resolver, RunError, RunOptions, Stylesheet};

/// The `spec` tokens that admit an XSLT 3.0 processor.
const SPECS: [&str; 4] = ["XSLT10+", "XSLT20+", "XSLT30+", "XSLT30"];

/// The stylesheet elements of `case`, those of its environment first.
fn stylesheets<'a>(case: Element<'a>, environment: Option<Element<'a>>) -> Vec<Element<'a>> {
    environment
        .into_iter()
        .chain(case.named("test"))
        .flat_map(|scope| scope.named("stylesheet"))
        .collect()
}

/// The source of `environment` the stylesheet is applied to.
fn context_source(environment: Element) -> Option<Element> {
    environment
        .named("source")
        .find(|source| source.attribute("role") == Some("."))
}

/// Why `case` is not run, as far as the catalog says: a dependency that does not hold, or an
/// invocation or environment the runner does not provide.
fn classify(set: Element, case: Element, environment: Option<Element>) -> Option<String> {
    let dependencies = set
        .named("dependencies")
        .chain(case.named("dependencies"))
        .flat_map(Element::elements);
    for dependency in dependencies {
        let value = dependency.attribute("value").unwrap_or_default();
        let unsatisfied = dependency.attribute("satisfied") == Some("false");
        let holds = match dependency.name() {
            "spec" => value.split_whitespace().any(|v| SPECS.contains(&v)) != unsatisfied,
            // No optional feature or implementation-defined choice is claimed.
            _ => unsatisfied,
        };
        if !holds {
            return Some(format!("{} {value}", dependency.name()));
        }
    }
    let invocation = case
        .named("test")
        .flat_map(Element::elements)
        .find_map(|part| match part.name() {
            "stylesheet" => None,
            "param" => ["static", "tunnel"]
                .into_iter()
                .find(|flag| part.attribute(flag).is_some())
                .map(|flag| format!("{flag} param")),
            other => Some(other.to_owned()),
        });
    let provided = || {
        environment
            .into_iter()
            .flat_map(Element::elements)
            .find_map(|part| match part.name() {
                "source" => ["select", "validation"]
                    .into_iter()
                    .find(|name| part.attribute(name).is_some())
                    .map(|name| format!("source {name}")),
                "stylesheet" | "description" | "created" => None,
                other => Some(format!("environment {other}")),
            })
    };
    invocation.or_else(provided).or_else(|| {
        let reason = if environment.and_then(context_source).is_none() {
            "no context source"
        } else {
            match stylesheets(case, environment).len() {
                0 => "no stylesheet",
                1 => return None,
                _ => "more than one stylesheet",
            }
        };
        Some(reason.to_owned())
    })
}

/// Parses `bytes` as the document at `uri`; `Err` is the skip reason of a document type
/// declaration, which the parser refuses.
fn parse(bytes: &[u8], uri: &str, what: &str) -> Result<Document, Verdict> {
    match notar_xml::parse(bytes, &Options::default()) {
        Ok(document) => Ok(document.with_document_uri(uri)),
        Err(notar_xml::Error::Doctype { .. }) => Err(Verdict::Skip(format!(
            "{what} with a document type declaration"
        ))),
        Err(error) => panic!("{uri}: {error}"),
    }
}

/// A static context with the prefixes in scope at `element`.
fn statics_at(element: Element) -> StaticContext {
    let mut statics = StaticContext::default();
    for (prefix, uri) in element.document.in_scope_namespaces(element.node) {
        if !prefix.is_empty() {
            statics.declare_namespace(prefix, uri);
        }
    }
    statics
}

/// A dynamic context with the clock of the runs.
fn dynamic_context<'d>() -> DynamicContext<'d> {
    let (now, zone) = fixed_clock();
    let mut context = DynamicContext::default();
    context.current_date_time = Some(now);
    context.implicit_timezone = Some(zone);
    context
}

/// Puts the value of the stylesheet parameter `param` into `options`; `Err` is the verdict of
/// a value that cannot be passed.
fn bind(param: Element, options: &mut RunOptions) -> Result<(), Verdict> {
    let name = param.attribute("name").expect("a param name");
    let select = param.attribute("select").expect("a param value");
    let value = match statics_at(param).compile(select) {
        Ok(select) => select
            .evaluate(&dynamic_context())
            .unwrap_or_else(|e| panic!("param {name}: {e}")),
        Err(error) => match unimplemented(&error) {
            Some(reason) => return Err(Verdict::Skip(format!("param: {reason}"))),
            None => panic!("param {name}: {error}"),
        },
    };
    let values = value
        .into_iter()
        .map(|item| match item {
            Item::Atomic(value) => Ok(value),
            Item::Node(_) => Err(Verdict::Skip("param value holding a node".to_owned())),
        })
        .collect::<Result<_, _>>()?;
    let (namespace, local) = match name.split_once(':') {
        Some((prefix, local)) => {
            let (_, uri) = param
                .document
                .in_scope_namespaces(param.node)
                .find(|(bound, _)| *bound == prefix)
                .unwrap_or_else(|| panic!("param {name}: unknown prefix"));
            (Some(uri.to_owned()), local)
        }
        None => (None, name),
    };
    let name = Name {
        namespace,
        local: local.to_owned(),
    };
    options.parameters.insert(name, values);
    Ok(())
}

/// Serves `document()` from `files`, an href being resolved against the base URI.
fn resolver(files: Arc<Members>) -> Resolver {
    Arc::new(move |href, base| {
        let base = base?.strip_prefix("file:///")?;
        let name = if href.is_empty() {
            base.to_owned()
        } else {
            member_name(base, href)
        };
        let document = notar_xml::parse(files.get(&name)?, &Options::default()).ok()?;
        Some(Arc::new(
            document.with_document_uri(&format!("file:///{name}")),
        ))
    })
}

/// Whether the error says that the stylesheet uses what the subset leaves out.
fn outside_the_subset(error: &CompileError) -> bool {
    matches!(
        error.kind,
        ErrorKind::Element(_)
            | ErrorKind::Attribute { .. }
            | ErrorKind::Value { .. }
            | ErrorKind::Pattern { .. }
    )
}

/// The result tree of a run, or why there is none.
type Outcome = Result<Document, Raised>;

/// Compiles and runs the stylesheet of `case`, and checks what it gives against the assertion
/// `expected`. A stylesheet outside the subset is skipped before any assertion; one with an
/// unimplemented expression, and a run past a limit, unless the assertion accepts the error.
/// `files` is what `document()` reads. `Err` is the skip of a case that cannot be set up.
fn run(
    case: Element,
    environment: Element,
    expected: Element,
    files: &Arc<Members>,
) -> Result<Verdict, Verdict> {
    let stylesheet = stylesheets(case, Some(environment))[0];
    let file = stylesheet.attribute("file").expect("a stylesheet file");
    let name = member_name(stylesheet.file, file);
    let uri = format!("file:///{name}");
    let tree = parse(member(stylesheet.members, &name), &uri, "stylesheet")?;

    // Why a failure is a skip instead, and whether it stays one when an error is expected.
    let mut missing = None;
    let mut limit = None;
    let outcome: Outcome = match Stylesheet::compile(&tree) {
        Ok(mut compiled) => {
            compiled.base_uri = Some(uri);
            let source = context_source(environment).expect("a classified case");
            let (bytes, name) = match source.attribute("file") {
                Some(file) => {
                    let name = member_name(source.file, file);
                    (member(source.members, &name).to_vec(), name)
                }
                None => {
                    let content = source.named("content").next().expect("inline content");
                    (content.text().into_bytes(), source.file.to_owned())
                }
            };
            let uri = source
                .attribute("uri")
                .map_or_else(|| format!("file:///{name}"), str::to_owned);
            let input = parse(&bytes, &uri, "source")?;

            let (now, zone) = fixed_clock();
            let mut options = RunOptions::default();
            options.current_date_time = Some(now);
            options.implicit_timezone = Some(zone);
            options.resolver = Some(resolver(Arc::clone(files)));
            for param in case.named("test").flat_map(|test| test.named("param")) {
                bind(param, &mut options)?;
            }
            compiled.run(&input, &options).map_err(|error| {
                let past_a_limit = matches!(
                    error,
                    RunError::StepBudget { .. } | RunError::CallDepth { .. } | RunError::Tree(_)
                );
                if past_a_limit && !expects_error(expected) {
                    limit = Some(error.to_string());
                }
                Raised {
                    code: error.code(),
                    message: error.to_string(),
                }
            })
        }
        Err(errors) => {
            if let Some(error) = errors.iter().find(|error| outside_the_subset(error)) {
                let mut error = error.clone();
                error.position = None;
                // A pattern or value may hold line breaks, which a list line cannot.
                let text = error.to_string().replace(['\t', '\r', '\n'], " ");
                return Ok(Verdict::Skip(format!("not compiled: {text}")));
            }
            missing = errors.iter().find_map(|error| match &error.kind {
                ErrorKind::Expression { error, .. } => unimplemented(error),
                _ => None,
            });
            let first = errors.first().expect("a refusal names an error");
            Err(Raised {
                code: first.code(),
                message: first.to_string(),
            })
        }
    };
    Ok(match (check(expected, &outcome), missing.or(limit)) {
        (Verdict::Pass, _) => Verdict::Pass,
        (_, Some(reason)) => Verdict::Skip(reason),
        (Verdict::Fail(wanted), None) => Verdict::Fail(format!(
            "expected {wanted}, observed {}",
            observed(&outcome)
        )),
        (skip, None) => skip,
    })
}

/// An outcome, for a failure message.
fn observed(outcome: &Outcome) -> String {
    match outcome {
        Ok(result) => {
            let mut out = String::new();
            render_node(result, result.root(), true, &mut out);
            format!("{out:?}")
        }
        Err(raised) => format!(
            "error {}: {}",
            raised.code.unwrap_or("without a code"),
            raised.message
        ),
    }
}

/// Checks `outcome` against one assertion element; `Fail` names the assertion.
fn check(assertion: Element, outcome: &Outcome) -> Verdict {
    let holds = |holds: bool| {
        if holds {
            Verdict::Pass
        } else {
            Verdict::Fail(wanted(assertion))
        }
    };
    let result = outcome.as_ref().ok();
    let flag = |name| assertion.attribute(name) == Some("true");
    match assertion.name() {
        name @ ("any-of" | "all-of") => {
            let verdicts = assertion
                .elements()
                .map(|child| check(child, outcome))
                .collect();
            combine(name == "all-of", verdicts).unwrap_or_else(|| holds(name == "all-of"))
        }
        "error" => {
            let code = assertion.attribute("code").expect("an error code");
            let raised = outcome.as_ref().err().and_then(|raised| raised.code);
            holds(error_matches(code, raised))
        }
        "assert-xml" => {
            let prefixes = !flag("ignore-prefixes");
            let wanted = expected_xml(&assertion.text(), prefixes);
            holds(result.is_some_and(|result| {
                let mut out = String::new();
                render_node(result, result.root(), prefixes, &mut out);
                out == wanted
            }))
        }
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
                normalized(result.string_value(result.root()).into_owned()) == wanted
            }))
        }
        "assert" => {
            let Some(result) = result else {
                return holds(false);
            };
            match statics_at(assertion).compile(&assertion.text()) {
                Ok(query) => {
                    let mut dynamics = dynamic_context();
                    dynamics.context_item = Some(Item::Node(dynamics.add_document(result)));
                    holds(
                        query
                            .evaluate(&dynamics)
                            .is_ok_and(|value| effective_boolean_value(&value) == Ok(true)),
                    )
                }
                Err(error) => unimplemented(&error).map_or_else(
                    || holds(false),
                    |reason| Verdict::Skip(format!("assertion: {reason}")),
                ),
            }
        }
        other => Verdict::Skip(format!("{other} is not checked")),
    }
}

/// What the test case `case` of the test set `set` gives.
fn verdict_of(catalog: Element, set: Element, case: Element, files: &Arc<Members>) -> Verdict {
    let environment = environment(catalog, set, case);
    if let Some(reason) = classify(set, case, environment) {
        return Verdict::Skip(reason);
    }
    let result = case.named("result").next().expect("an expected result");
    let expected = result.elements().next().expect("an assertion");
    let environment = environment.expect("a classified case has a context source");
    run(case, environment, expected, files).unwrap_or_else(|skip| skip)
}

/// The members in the directory of the member `file`.
fn directory_of(members: &Members, file: &str) -> Members {
    let directory = member_name(file, "");
    members
        .iter()
        .filter(|(name, _)| name.starts_with(&directory))
        .map(|(name, data)| (name.clone(), data.clone()))
        .collect()
}

#[test]
fn xslt30_suite() {
    let Some(corpus) = corpus_root() else { return };
    let members = pinned_members(&corpus, entry(&manifest_entries(), "w3c-xslt30"));
    let list = include_str!("data/xslt30-sets.txt");
    // The files of the set at hand.
    let mut files = (String::new(), Arc::new(Members::new()));
    run_suite(
        &members,
        list,
        "xslt30-skipped.txt",
        |catalog, set, case| {
            if files.0 != set.file {
                let directory = directory_of(&members, set.file);
                files = (set.file.to_owned(), Arc::new(directory));
            }
            verdict_of(catalog, set, case, &files.1)
        },
    );
}

const XSLT: &str = "http://www.w3.org/2012/10/xslt-test-catalog";

/// `body` inside an element of the catalog namespace.
fn fragment(body: &str) -> Document {
    let text = format!("<t xmlns='{XSLT}'>{body}</t>");
    notar_xml::parse(text.as_bytes(), &Options::default()).unwrap_or_else(|e| panic!("{body}: {e}"))
}

#[test]
fn selection_keeps_the_list_order() {
    let members = Members::new();
    let catalog = fragment("<test-set name='a' file='a.xml'/><test-set name='b' file='b.xml'/>");
    let catalog = Element::root(&members, "catalog.xml", &catalog);
    assert_eq!(
        enabled_sets(catalog, "b\na\n"),
        [("b", "b.xml"), ("a", "a.xml")]
    );
}

#[test]
#[should_panic(expected = "catalog.xml has no test set nope")]
fn selection_names_a_missing_set() {
    let members = Members::new();
    let catalog = fragment("<test-set name='a' file='a.xml'/>");
    let catalog = Element::root(&members, "catalog.xml", &catalog);
    enabled_sets(catalog, "nope\n");
}

#[test]
fn selection_is_24_sets_in_catalog_order() {
    let list = include_str!("data/xslt30-sets.txt");
    assert_eq!(list.lines().count(), 24);
    let Some(corpus) = corpus_root() else { return };
    let members = pinned_members(&corpus, entry(&manifest_entries(), "w3c-xslt30"));
    let document = read_xml(&members, "catalog.xml");
    let catalog = Element::root(&members, "catalog.xml", &document);
    let in_catalog: Vec<&str> = catalog
        .named("test-set")
        .filter_map(|set| set.attribute("name"))
        .filter(|name| list.lines().any(|line| line == *name))
        .collect();
    assert_eq!(list.lines().collect::<Vec<_>>(), in_catalog);
}

/// The skip reason of the one test case of the test set `set`.
fn reason(set: &str) -> Option<String> {
    let members = Members::new();
    let (catalog, set) = (fragment(""), fragment(set));
    let catalog = Element::root(&members, "catalog.xml", &catalog);
    let set = Element::root(&members, "s/set.xml", &set);
    let case = set.named("test-case").next().expect("a test case");
    classify(set, case, environment(catalog, set, case))
}

const SOURCE: &str = "<environment><source role='.' file='a.xml'/></environment>";
const SHEET: &str = "<stylesheet file='a.xsl'/>";

/// The skip reason of a runnable case with `dependencies`.
fn dependency(dependencies: &str) -> Option<String> {
    reason(&format!(
        "<test-case><dependencies>{dependencies}</dependencies>{SOURCE}<test>{SHEET}</test></test-case>"
    ))
}

/// The skip reason of a case with `environment` and the content `test`.
fn shape(environment: &str, test: &str) -> Option<String> {
    reason(&format!(
        "<test-case><environment>{environment}</environment><test>{test}</test></test-case>"
    ))
}

#[test]
fn classify_spec() {
    for admitted in ["XSLT10+", "XSLT20+", "XSLT30+", "XSLT30"] {
        let spec = format!("<spec value='{admitted}'/>");
        assert_eq!(dependency(&spec), None, "{admitted}");
    }
    for excluded in ["XSLT20", "XSLT10 XSLT20"] {
        let spec = format!("<spec value='{excluded}'/>");
        assert_eq!(dependency(&spec), Some(format!("spec {excluded}")));
    }
    assert_eq!(dependency("<spec value='XSLT20' satisfied='false'/>"), None);
}

#[test]
fn classify_other_dependency_elements() {
    for (element, value) in [("feature", "streaming"), ("on-multiple-match", "error")] {
        let present = format!("<{element} value='{value}'/>");
        assert_eq!(dependency(&present), Some(format!("{element} {value}")));
        let absent = format!("<{element} value='{value}' satisfied='false'/>");
        assert_eq!(dependency(&absent), None);
    }
}

#[test]
fn classify_set_level_dependency_applies_to_each_case() {
    let set = format!(
        "<dependencies><feature value='dtd'/></dependencies>\
         <test-case>{SOURCE}<test>{SHEET}</test></test-case>"
    );
    assert_eq!(reason(&set), Some("feature dtd".to_owned()));
}

#[test]
fn classify_unprovided_shapes() {
    let source = "<source role='.' file='a.xml'/>";
    assert_eq!(shape(source, SHEET), None);
    let environment_stylesheet = format!("{source}{SHEET}");
    assert_eq!(shape(&environment_stylesheet, ""), None);
    let with = |test: &str| shape(source, &format!("{SHEET}{test}"));
    for (test, expected) in [
        ("<initial-template name='main'/>", "initial-template"),
        ("<initial-mode name='m'/>", "initial-mode"),
        ("<initial-function name='f'/>", "initial-function"),
        ("<param name='p' select='1' static='yes'/>", "static param"),
        ("<param name='p' select='1' tunnel='yes'/>", "tunnel param"),
        (SHEET, "more than one stylesheet"),
        ("<package file='p.xsl'/>", "package"),
        ("<output serialize='yes'/>", "output"),
    ] {
        assert_eq!(with(test), Some(expected.to_owned()), "{test}");
    }
    assert_eq!(with("<param name='p' select='1'/>"), None);
    for (environment, expected) in [
        ("", "no context source"),
        ("<source file='a.xml' uri='a.xml'/>", "no context source"),
        (
            "<source role='.' file='a.xml' select='/a'/>",
            "source select",
        ),
        (
            "<source role='.' file='a.xml' validation='strict'/>",
            "source validation",
        ),
        ("<schema file='a.xsd'/>", "environment schema"),
        ("<package file='p.xsl'/>", "environment package"),
        ("<output serialize='yes'/>", "environment output"),
    ] {
        let expected = Some(expected.to_owned());
        assert_eq!(shape(environment, SHEET), expected, "{environment}");
    }
    assert_eq!(shape(source, ""), Some("no stylesheet".to_owned()));
}

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";

/// A stylesheet with the declarations `body`.
fn sheet(body: &str) -> String {
    format!("<xsl:stylesheet version='3.0' xmlns:xsl='{XSL}'>{body}</xsl:stylesheet>")
}

/// A stylesheet whose rule for the document node constructs `body`.
fn rule(body: &str) -> String {
    sheet(&format!("<xsl:template match='/'>{body}</xsl:template>"))
}

/// The verdict of the case running `stylesheet` with the test content `test` against
/// `assertion`, on the source `<doc><a>1</a></doc>`.
fn case_verdict(assertion: &str, stylesheet: &str, test: &str) -> Verdict {
    let members = Members::from([
        ("s/sheet.xsl".to_owned(), stylesheet.as_bytes().to_vec()),
        ("s/expected.xml".to_owned(), b"<out>1</out>\n".to_vec()),
        ("s/other.xml".to_owned(), b"<other>2</other>".to_vec()),
        ("elsewhere.xml".to_owned(), b"<other/>".to_vec()),
    ]);
    let set = fragment(&format!(
        "<test-case><environment><source role='.'><content>\
         <![CDATA[<doc><a>1</a></doc>]]></content></source></environment>\
         <test><stylesheet file='sheet.xsl'/>{test}</test><result>{assertion}</result></test-case>"
    ));
    let catalog = fragment("");
    let catalog = Element::root(&members, "catalog.xml", &catalog);
    let set = Element::root(&members, "s/set.xml", &set);
    let case = set.named("test-case").next().expect("a test case");
    let files = Arc::new(directory_of(&members, "s/set.xml"));
    verdict_of(catalog, set, case, &files)
}

fn verdict(assertion: &str, stylesheet: &str) -> Verdict {
    case_verdict(assertion, stylesheet, "")
}

#[track_caller]
fn assert_passes(assertion: &str, stylesheet: &str) {
    assert_eq!(verdict(assertion, stylesheet), Verdict::Pass, "{assertion}");
}

#[track_caller]
fn assert_fails(assertion: &str, stylesheet: &str) {
    let failed = verdict(assertion, stylesheet);
    assert!(
        matches!(failed, Verdict::Fail(_)),
        "{assertion}: {failed:?}"
    );
}

#[test]
fn assertion_xml() {
    let result = rule("<p:out xmlns:p='u' y='2' x='1'>t</p:out>");
    let against = |flags: &str, expected: &str| {
        format!("<assert-xml {flags}><![CDATA[{expected}]]></assert-xml>")
    };
    let same = "<p:out xmlns:p='u' x='1' y='2'>t</p:out>";
    assert_passes(&against("", same), &result);
    let renamed = "<q:out xmlns:q='u' x='1' y='2'>t</q:out>";
    assert_fails(&against("", renamed), &result);
    assert_passes(&against("ignore-prefixes='true'", renamed), &result);
    let elsewhere = "<p:out xmlns:p='v' x='1' y='2'>t</p:out>";
    assert_fails(&against("ignore-prefixes='true'", elsewhere), &result);

    let from_file = "<assert-xml file='expected.xml'/>";
    assert_passes(from_file, &rule("<out>1</out>"));
    assert_fails(from_file, &rule("<out>2</out>"));
    // The line break after an XML declaration is no part of the document.
    let declared = "<?xml version=\"1.0\"?>\r\n<out/>";
    assert_passes(&against("", declared), &rule("<out/>"));
}

#[test]
fn assertion_assert() {
    let result = rule("<out>x</out>");
    assert_passes("<assert>/out = 'x'</assert>", &result);
    assert_passes("<assert>. instance of document-node()</assert>", &result);
    assert_fails("<assert>/out = 'y'</assert>", &result);
    // The prefixes in scope at the assertion are the query's.
    let namespaced = rule("<p:out xmlns:p='u'/>");
    assert_passes("<assert xmlns:q='u'>/q:out</assert>", &namespaced);
    assert_eq!(
        verdict("<assert>Q{urn:x}f()</assert>", &result),
        Verdict::Skip("assertion: needs function Q{urn:x}f#0".to_owned())
    );
}

#[test]
fn assertion_string_value() {
    let result = rule("<out><a>a  </a><b> b</b></out>");
    assert_passes("<assert-string-value>a   b</assert-string-value>", &result);
    assert_fails("<assert-string-value>a b</assert-string-value>", &result);
    let normalized = |text: &str| {
        format!("<assert-string-value normalize-space='true'>{text}</assert-string-value>")
    };
    assert_passes(&normalized(" a b "), &result);
    assert_fails(&normalized("ab"), &result);
}

#[test]
fn assertion_nesting() {
    let result = rule("<out/>");
    let (yes, no) = ("<assert>/out</assert>", "<assert>/other</assert>");
    assert_passes(&format!("<any-of>{no}{yes}</any-of>"), &result);
    assert_fails(&format!("<any-of>{no}{no}</any-of>"), &result);
    assert_passes(&format!("<all-of>{yes}{yes}</all-of>"), &result);
    assert_fails(&format!("<all-of>{yes}{no}</all-of>"), &result);
}

#[test]
fn assertion_error_code() {
    let raising = rule("<xsl:value-of select='1 idiv count(missing)'/>");
    assert_passes("<error code='FOAR0001'/>", &raising);
    assert_passes("<error code='*'/>", &raising);
    assert_fails("<error code='FOAR0002'/>", &raising);
    assert_fails("<error code='*'/>", &rule("<out/>"));
    assert_fails("<assert-xml><out/></assert-xml>", &raising);
}

#[test]
fn assertion_unchecked_kinds_skip() {
    for kind in [
        "serialization-matches",
        "assert-serialization",
        "assert-message",
        "assert-result-document",
        "assert-warning",
        "assert-eq",
        "not",
    ] {
        assert_eq!(
            verdict(&format!("<{kind}/>"), &rule("<out/>")),
            Verdict::Skip(format!("{kind} is not checked"))
        );
    }
}

#[test]
fn assertion_sees_the_params_of_the_case() {
    let stylesheet = sheet(
        "<xsl:param name='p' select='0'/><xsl:param name='q:r' xmlns:q='urn:q' select='0'/>\
         <xsl:template match='/' xmlns:q='urn:q'><out><xsl:value-of select='$p, $q:r'/></out>\
         </xsl:template>",
    );
    let test = "<param name='p' select='1, 2'/>\
                <param name='n:r' xmlns:n='urn:q' select=\"'s'\"/>";
    let expected = "<assert>/out = '1 2 s'</assert>";
    assert_eq!(case_verdict(expected, &stylesheet, test), Verdict::Pass);
    let node = "<param name='p' select='parse-xml(\"&lt;a/>\")'/>";
    let skipped = case_verdict(expected, &stylesheet, node);
    assert!(matches!(skipped, Verdict::Skip(_)), "{skipped:?}");
}

#[test]
fn boundary_out_of_subset_constructs_skip_whatever_is_expected() {
    let skipped = |reason: &str| Verdict::Skip(format!("not compiled: {reason}"));
    assert_eq!(
        verdict(
            "<error code='XTSE0010'/>",
            &rule("<xsl:copy-of select='.'/>")
        ),
        skipped("xsl:copy-of is not allowed here")
    );
    let attribute = sheet("").replace("version=", "exclude-result-prefixes='xsl' version=");
    assert_eq!(
        verdict("<error code='XTSE0090'/>", &attribute),
        skipped("xsl:stylesheet takes no attribute exclude-result-prefixes here")
    );
    let version = sheet("").replace("'3.0'", "'1.0'");
    assert_eq!(
        verdict("<error code='XTSE0020'/>", &version),
        skipped("xsl:stylesheet/@version cannot be `1.0`")
    );
    let pattern = sheet("<xsl:template match='key(\"k\",\n\"v\")'/>");
    assert_eq!(
        verdict("<error code='XTSE0340'/>", &pattern),
        skipped("xsl:template/@match: unsupported pattern `key(\"k\", \"v\")`")
    );
}

#[test]
fn boundary_an_invalid_stylesheet_passes_on_its_code_only() {
    let choose = rule("<xsl:choose/>");
    assert_passes("<error code='XTSE0010'/>", &choose);
    assert_fails("<error code='XTSE0020'/>", &choose);
    assert_fails("<assert-xml><out/></assert-xml>", &choose);
}

#[test]
fn boundary_an_unimplemented_expression_skips_unless_accepted() {
    let stylesheet = rule("<xsl:value-of select='Q{urn:x}f()'/>");
    assert_eq!(
        verdict("<assert-string-value/>", &stylesheet),
        Verdict::Skip("needs function Q{urn:x}f#0".to_owned())
    );
    assert_passes("<error code='XPST0017'/>", &stylesheet);
}

#[test]
fn boundary_document_reads_the_files_of_the_set() {
    let reading = |href: &str| rule(&format!("<xsl:sequence select=\"document('{href}')\"/>"));
    assert_passes("<assert>/other = 2</assert>", &reading("other.xml"));
    for href in ["missing.xml", "../elsewhere.xml", "http://example.org/a"] {
        assert_passes("<error code='FODC0002'/>", &reading(href));
        assert_fails("<assert-xml><other/></assert-xml>", &reading(href));
    }
}

#[test]
fn boundary_a_run_past_a_limit_skips_unless_an_error_is_expected() {
    let endless =
        sheet("<xsl:template match='/' name='t'><xsl:call-template name='t'/></xsl:template>");
    let skipped = verdict("<assert-xml><out/></assert-xml>", &endless);
    assert!(
        matches!(&skipped, Verdict::Skip(reason) if reason.contains("call depth")),
        "{skipped:?}"
    );
    // An error without a code matches none.
    assert_fails("<error code='*'/>", &endless);
}

#[test]
fn boundary_a_document_type_declaration_skips() {
    let stylesheet = format!("<!DOCTYPE a>{}", sheet(""));
    assert_eq!(
        verdict("<assert-xml/>", &stylesheet),
        Verdict::Skip("stylesheet with a document type declaration".to_owned())
    );
}
