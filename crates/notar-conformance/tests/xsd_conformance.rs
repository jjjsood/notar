//! Runs `notar-xsd` over the selected test sets of the pinned W3C XML Schema suite below
//! `$NOTAR_CORPUS`.

mod common;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

use common::{
    Element, Members, Verdict, assert_skip_list, corpus_root, entry, manifest_entries, member,
    member_name, pinned_members, read_xml,
};
use notar_xml::{Document, Options};
use notar_xsd::{Construct, ErrorKind, Limits, LoadError, SchemaSet, supports};

const XSD: &str = "http://www.w3.org/2001/XMLSchema";
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";
const XLINK: &str = "http://www.w3.org/1999/xlink";

const INVENTORY: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tools/construct-inventory/inventory.txt"
));

/// One test of a set.
#[derive(Debug)]
struct Outcome {
    /// `<set>/<group>/<test>`.
    id: String,
    verdict: Verdict,
    /// Whether the test is skipped because its group has no schema to validate against.
    inherited: bool,
}

/// How many executed tests use each element and built-in type of the schema language.
type Covered = BTreeMap<String, u32>;

fn href(element: Element<'_>) -> &str {
    let document = element.document;
    document
        .attributes(element.node)
        .find(|&a| {
            document.namespace_uri(a) == Some(XLINK) && document.local_name(a) == Some("href")
        })
        .and_then(|a| document.value(a))
        .unwrap_or_else(|| panic!("{}: {} without xlink:href", element.file, element.name()))
}

fn excludes_1_0(element: Element) -> bool {
    element
        .attribute("version")
        .is_some_and(|versions| !versions.split_whitespace().any(|v| v == "1.0"))
}

/// Whether XSD 1.0 expects `test` to be valid, or why the suite metadata rules the test out.
fn expectation(set: Element, group: Element, test: Element) -> Result<bool, String> {
    if [set, group, test].into_iter().any(excludes_1_0) {
        return Err("XSD 1.1".to_owned());
    }
    let status = test
        .named("current")
        .next()
        .and_then(|current| current.attribute("status"))
        .unwrap_or("none");
    if !matches!(status, "accepted" | "stable") {
        return Err(format!("status {status}"));
    }
    let Some(expected) = test.named("expected").find(|&e| !excludes_1_0(e)) else {
        let other_version = test.named("expected").next().is_some();
        return Err(if other_version {
            "XSD 1.1".to_owned()
        } else {
            "expected none".to_owned()
        });
    };
    match expected.attribute("validity") {
        Some("valid") => Ok(true),
        Some("invalid") => Ok(false),
        other => Err(format!("expected {}", other.unwrap_or("none"))),
    }
}

/// Why a refused schema cannot be judged: it needs something outside what the loader reads.
/// `None` for a schema error.
fn skip_reason(kind: &ErrorKind) -> Option<String> {
    let construct = match kind {
        ErrorKind::Element(element) => Construct::Element(element),
        ErrorKind::Attribute { element, attribute } => Construct::Attribute { element, attribute },
        ErrorKind::Value {
            element,
            attribute,
            value,
        } => match attribute.as_str() {
            "type" | "base" if value.starts_with("xs:") => Construct::Builtin(value),
            _ => Construct::Value {
                element,
                attribute,
                value,
            },
        },
        ErrorKind::Chameleon(_)
        | ErrorKind::Location(_)
        | ErrorKind::Limit { .. }
        | ErrorKind::Parse(notar_xml::Error::Doctype { .. } | notar_xml::Error::Limit { .. }) => {
            return Some(kind.to_string());
        }
        _ => return None,
    };
    (!supports(&construct)).then(|| kind.to_string())
}

/// Loads the set starting at the member `entry_key`, with the members the loader asked for.
fn load(members: &Members, entry_key: &str) -> (Result<SchemaSet, LoadError>, BTreeSet<String>) {
    let reached = RefCell::new(BTreeSet::new());
    let resolver = |key: &str| {
        let bytes = members.get(key)?;
        reached.borrow_mut().insert(key.to_owned());
        Some(bytes.clone())
    };
    let result = SchemaSet::load(entry_key, &resolver, &Limits::default());
    (result, reached.into_inner())
}

/// The `xs:` name `written` stands for at `node`, if it is in the schema language's namespace.
fn xs_name(document: &Document, node: notar_xml::NodeId, written: &str) -> Option<String> {
    let written = written.trim();
    let (prefix, local) = written.split_once(':').unwrap_or(("", written));
    document
        .in_scope_namespaces(node)
        .any(|(bound, namespace)| bound == prefix && namespace == XSD)
        .then(|| format!("xs:{local}"))
}

fn nodes(document: &Document) -> impl Iterator<Item = notar_xml::NodeId> + '_ {
    let mut open = vec![document.root()];
    std::iter::from_fn(move || {
        let node = open.pop()?;
        open.extend(document.children(node));
        Some(node)
    })
}

/// The schema elements of the documents `keys`, and the built-in types they name.
fn constructs(members: &Members, keys: &BTreeSet<String>) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for key in keys {
        let Ok(document) = notar_xml::parse_resource(member(members, key), &Options::default())
        else {
            continue;
        };
        for node in nodes(&document) {
            if document.namespace_uri(node) != Some(XSD) {
                continue;
            }
            found.extend(document.local_name(node).map(|local| format!("xs:{local}")));
            for attribute in document.attributes(node) {
                if document.namespace_uri(attribute).is_none()
                    && matches!(document.local_name(attribute), Some("type" | "base"))
                {
                    let written = document.value(attribute).unwrap_or_default();
                    found.extend(xs_name(&document, node, written));
                }
            }
        }
    }
    found
}

/// The first `xsi:type` of `document` naming a built-in type the loader does not read.
fn unread_xsi_type(document: &Document) -> Option<String> {
    nodes(document).find_map(|node| {
        let attribute = document.attributes(node).find(|&a| {
            document.namespace_uri(a) == Some(XSI) && document.local_name(a) == Some("type")
        })?;
        let name = xs_name(document, node, document.value(attribute)?)?;
        (!supports(&Construct::Builtin(&name))).then_some(name)
    })
}

/// What validating `bytes` finds first, or why the instance cannot be judged.
fn validate(schema: &SchemaSet, bytes: &[u8]) -> Result<Option<String>, String> {
    let document = notar_xml::parse(bytes, &Options::default()).map_err(|e| {
        let why = match e {
            notar_xml::Error::Doctype { .. } => "DOCTYPE",
            notar_xml::Error::Limit { .. } => "parse limit",
            notar_xml::Error::WellFormedness { .. } => "not well-formed",
            other => panic!("an unknown parse error: {other}"),
        };
        format!("instance: {why}")
    })?;
    if let Some(name) = unread_xsi_type(&document) {
        return Err(format!("xsi:type {name} outside the subset"));
    }
    let findings = schema.validate(&document);
    Ok(findings
        .first()
        .map(|f| format!("{} {}", f.code, f.message)))
}

/// The verdict on a test expecting `valid`, given what the engine held against its input.
fn judge(expects_valid: bool, refusal: Option<String>) -> Verdict {
    match (expects_valid, refusal) {
        (true, None) | (false, Some(_)) => Verdict::Pass,
        (true, Some(why)) => Verdict::Fail(format!("expected valid: {why}")),
        (false, None) => Verdict::Fail("expected invalid, found valid".to_owned()),
    }
}

/// Every test of the set in the member `file`, in document order.
fn run_set(members: &Members, file: &str, covered: &mut Covered) -> Vec<Outcome> {
    let document = read_xml(members, file);
    let set = Element::root(members, file, &document);
    let set_name = set.attribute("name").expect("a set name");
    let mut seen = BTreeSet::new();
    let mut outcomes = Vec::new();
    for group in set.named("testGroup") {
        let group_name = group.attribute("name").expect("a group name");
        let mut push = |test: Element, verdict, inherited| {
            let name = test.attribute("name").expect("a test name");
            let id = format!("{set_name}/{group_name}/{name}");
            assert!(seen.insert(id.clone()), "{id}: twice");
            outcomes.push(Outcome {
                id,
                verdict,
                inherited,
            });
        };
        let mut count = |uses: &BTreeSet<String>| {
            for name in uses {
                *covered.entry(name.clone()).or_default() += 1;
            }
        };
        let mut schema_tests = group.named("schemaTest");
        let schema_test = schema_tests.next();
        assert!(
            schema_tests.next().is_none(),
            "{set_name}/{group_name}: two schema tests"
        );
        let mut uses = BTreeSet::new();
        let schema = match schema_test {
            None => Err("no schema test in the group".to_owned()),
            Some(test) => {
                let outcome = expectation(set, group, test).and_then(|expects_valid| {
                    let keys: Vec<String> = test
                        .named("schemaDocument")
                        .map(|d| member_name(file, href(d)))
                        .collect();
                    let (first, others) = keys.split_first().expect("a schema document");
                    let (result, reached) = load(members, first);
                    if let Some(reason) = result.as_ref().err().and_then(|e| skip_reason(&e.kind)) {
                        return Err(reason);
                    }
                    if result.is_ok() && !others.iter().all(|key| reached.contains(key)) {
                        return Err("schema documents not reached from the first".to_owned());
                    }
                    uses = constructs(members, &reached);
                    Ok((expects_valid, result))
                });
                match outcome {
                    Err(reason) => {
                        push(test, Verdict::Skip(reason.clone()), false);
                        Err(reason)
                    }
                    Ok((expects_valid, result)) => {
                        let refusal = result.as_ref().err().map(ToString::to_string);
                        push(test, judge(expects_valid, refusal), false);
                        count(&uses);
                        result.map_err(|_| "the schema did not load".to_owned())
                    }
                }
            }
        };
        for test in group.named("instanceTest") {
            let expects_valid = match expectation(set, group, test) {
                Ok(expects_valid) => expects_valid,
                Err(reason) => {
                    push(test, Verdict::Skip(reason), false);
                    continue;
                }
            };
            let schema = match &schema {
                Ok(schema) => schema,
                Err(reason) => {
                    push(test, Verdict::Skip(reason.clone()), true);
                    continue;
                }
            };
            let mut documents = test.named("instanceDocument");
            let instance = documents.next().expect("an instance document");
            let name = member_name(file, href(instance));
            match validate(schema, member(members, &name)) {
                Ok(refusal) => {
                    push(test, judge(expects_valid, refusal), false);
                    count(&uses);
                }
                Err(reason) => push(test, Verdict::Skip(reason), false),
            }
        }
    }
    outcomes
}

/// The tests of the sets `selection` names, one name a line, as (name, tests). The names must be
/// those of the suite and in its order; a name several sets carry stands for all of them.
fn run_selected(
    members: &Members,
    selection: &str,
    covered: &mut Covered,
) -> Vec<(String, Vec<Outcome>)> {
    let document = read_xml(members, "suite.xml");
    // The names in the order of their first set, each with the files of its sets.
    let mut suite: Vec<(String, Vec<String>)> = Vec::new();
    for reference in Element::root(members, "suite.xml", &document).named("testSetRef") {
        let file = member_name("suite.xml", href(reference));
        let set = read_xml(members, &file);
        let name = Element::root(members, &file, &set)
            .attribute("name")
            .expect("a set name");
        match suite.iter_mut().find(|(known, _)| known == name) {
            Some((_, files)) => files.push(file),
            None => suite.push((name.to_owned(), vec![file])),
        }
    }
    let mut previous = None;
    let mut ids = BTreeSet::new();
    selection
        .lines()
        .map(|wanted| {
            let at = suite
                .iter()
                .position(|(name, _)| name == wanted)
                .unwrap_or_else(|| panic!("{wanted}: no such test set"));
            assert!(previous < Some(at), "{wanted}: out of suite order");
            previous = Some(at);
            let outcomes: Vec<Outcome> = suite[at]
                .1
                .iter()
                .flat_map(|file| run_set(members, file, covered))
                .collect();
            for outcome in &outcomes {
                assert!(ids.insert(outcome.id.clone()), "{}: twice", outcome.id);
            }
            (wanted.to_owned(), outcomes)
        })
        .collect()
}

/// Panics naming the sets none of whose tests ran.
fn assert_each_set_ran(sets: &[(String, Vec<Outcome>)]) {
    let idle: Vec<&str> = sets
        .iter()
        .filter(|(_, outcomes)| {
            outcomes
                .iter()
                .all(|o| matches!(o.verdict, Verdict::Skip(_)))
        })
        .map(|(name, _)| name.as_str())
        .collect();
    assert!(idle.is_empty(), "sets with no executed test: {idle:?}");
}

/// Prints how many executed tests use each element and built-in type `inventory` lists, and
/// panics naming those no test uses.
fn assert_coverage(inventory: &str, covered: &Covered) {
    let listed: BTreeSet<&str> = inventory
        .lines()
        .filter_map(|line| {
            let (kind, rest) = line.split_once('\t')?;
            matches!(kind, "xsd-element" | "xsd-builtin-type")
                .then(|| rest.split('\t').next())
                .flatten()
        })
        .collect();
    let mut unused = Vec::new();
    for name in listed {
        let tests = covered.get(name).copied().unwrap_or_default();
        eprintln!("coverage {name} {tests}");
        if tests == 0 {
            unused.push(name);
        }
    }
    assert!(unused.is_empty(), "no executed test uses {unused:?}");
}

/// Panics unless the tests that fail are those `exceptions` lists, one `<id><TAB><reason>` line
/// each.
fn assert_exceptions(exceptions: &str, failing: &BTreeSet<&str>) {
    let listed: BTreeSet<&str> = exceptions
        .lines()
        .map(|line| match line.split_once('\t') {
            Some((id, reason)) if !reason.trim().is_empty() => id,
            _ => panic!("{line}: no reason"),
        })
        .collect();
    let unlisted: Vec<_> = failing.difference(&listed).collect();
    let passing: Vec<_> = listed.difference(failing).collect();
    assert!(
        unlisted.is_empty() && passing.is_empty(),
        "failures not listed: {unlisted:?}; listed tests that do not fail: {passing:?}"
    );
}

/// One `<id><TAB><reason>` line per skipped test, the inherited skips of a group as one
/// `<set>/<group>/*` line.
fn skip_list(sets: &[(String, Vec<Outcome>)]) -> String {
    let mut lines = String::new();
    let mut groups = BTreeSet::new();
    for outcome in sets.iter().flat_map(|(_, outcomes)| outcomes) {
        let Verdict::Skip(reason) = &outcome.verdict else {
            continue;
        };
        let mut id = outcome.id.clone();
        if outcome.inherited {
            let (group, _) = id.rsplit_once('/').expect("a group in the id");
            id = format!("{group}/*");
            if !groups.insert(id.clone()) {
                continue;
            }
        }
        let reason = reason.replace(['\t', '\n', '\r'], " ");
        lines += &format!("{id}\t{reason}\n");
    }
    lines
}

#[test]
fn xsd_suite() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let members = pinned_members(&corpus, entry(&manifest_entries(), "w3c-xsd"));
    let mut covered = Covered::new();
    let sets = run_selected(&members, include_str!("data/xsd-sets.txt"), &mut covered);

    let mut reasons = BTreeMap::<&str, u32>::new();
    let mut failures = Vec::new();
    let mut total = [0u32; 3];
    for (name, outcomes) in &sets {
        let (mut run, mut pass, mut skip) = (0, 0, 0);
        for outcome in outcomes {
            match &outcome.verdict {
                Verdict::Pass => (run, pass) = (run + 1, pass + 1),
                Verdict::Fail(why) => {
                    run += 1;
                    failures.push((outcome.id.as_str(), why));
                }
                Verdict::Skip(reason) => {
                    skip += 1;
                    *reasons.entry(reason).or_default() += 1;
                }
            }
        }
        eprintln!("{name}: run {run} pass {pass} skip {skip}");
        total = [total[0] + run, total[1] + pass, total[2] + skip];
    }
    for (reason, count) in &reasons {
        eprintln!("skip {count}\t{reason}");
    }
    let [run, pass, skip] = total;
    eprintln!(
        "total: run {run} pass {pass} skip {skip}, failures {}",
        failures.len()
    );
    for (id, why) in &failures {
        eprintln!("FAIL {id}: {why}");
    }
    let failing = failures.iter().map(|&(id, _)| id).collect();
    assert_exceptions(include_str!("data/xsd-exceptions.txt"), &failing);
    assert_each_set_ran(&sets);
    assert_coverage(INVENTORY, &covered);
    assert_skip_list("xsd-skipped.txt", &skip_list(&sets));
}

const SET: &str = "set.testSet";

/// Members holding the set `s` with these groups, and the files beside it.
fn inline(attributes: &str, groups: &str, files: &[(&str, &str)]) -> Members {
    let set = format!(
        "<testSet name=\"s\" {attributes} xmlns=\"urn:suite\" xmlns:xlink=\"{XLINK}\">{groups}</testSet>"
    );
    std::iter::once((SET, set.as_str()))
        .chain(files.iter().copied())
        .map(|(name, text)| (name.to_owned(), text.as_bytes().to_vec()))
        .collect()
}

fn expected(validity: &str) -> String {
    format!("<expected validity=\"{validity}\"/><current status=\"accepted\"/>")
}

fn schema_test(documents: &[&str], validity: &str) -> String {
    let documents: String = documents
        .iter()
        .map(|d| format!("<schemaDocument xlink:href=\"{d}\"/>"))
        .collect();
    format!(
        "<schemaTest name=\"x\">{documents}{}</schemaTest>",
        expected(validity)
    )
}

fn instance_test(name: &str, document: &str, validity: &str) -> String {
    format!(
        "<instanceTest name=\"{name}\"><instanceDocument xlink:href=\"{document}\"/>{}</instanceTest>",
        expected(validity)
    )
}

fn group(name: &str, tests: &str) -> String {
    format!("<testGroup name=\"{name}\">{tests}</testGroup>")
}

fn schema(body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"{XSD}\">{body}</xs:schema>")
}

/// The verdicts of one group over these files, the schema entry being the first `*.xsd` named.
fn verdicts(tests: &str, files: &[(&str, &str)]) -> Vec<Verdict> {
    let members = inline("", &group("g", tests), files);
    run_set(&members, SET, &mut Covered::new())
        .into_iter()
        .map(|o| o.verdict)
        .collect()
}

fn skip(reason: &str) -> Verdict {
    Verdict::Skip(reason.to_owned())
}

fn failed(verdict: &Verdict) -> bool {
    matches!(verdict, Verdict::Fail(_))
}

/// A suite of the sets `zeta` and `alpha`, in that order; `alpha` runs nothing.
fn two_sets() -> Members {
    let suite = format!(
        "<testSuite xmlns=\"urn:suite\" xmlns:xlink=\"{XLINK}\">\
         <testSetRef xlink:href=\"m/z.testSet\"/><testSetRef xlink:href=\"m/a.testSet\"/></testSuite>"
    );
    let set = |name: &str, tests: &str| {
        format!(
            "<testSet name=\"{name}\" xmlns=\"urn:suite\" xmlns:xlink=\"{XLINK}\">{}</testSet>",
            group("g", tests)
        )
    };
    let ran = set("zeta", &schema_test(&["../d/s.xsd"], "valid"));
    let idle = set("alpha", &instance_test("i", "../d/i.xml", "valid"));
    [
        ("suite.xml", suite),
        ("m/z.testSet", ran),
        ("m/a.testSet", idle),
        ("d/s.xsd", schema("")),
    ]
    .into_iter()
    .map(|(name, text)| (name.to_owned(), text.into_bytes()))
    .collect()
}

fn selected(list: &str) -> Vec<(String, Vec<Outcome>)> {
    run_selected(&two_sets(), list, &mut Covered::new())
}

#[test]
fn selection_keeps_the_list_order() {
    let names: Vec<String> = selected("zeta\nalpha\n")
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(names, ["zeta", "alpha"]);
    assert_each_set_ran(&selected("zeta\n"));
}

#[test]
fn selection_runs_every_set_of_a_name() {
    let mut members = two_sets();
    let second = String::from_utf8(members["m/a.testSet"].clone()).expect("UTF-8");
    let second = second
        .replace("name=\"alpha\"", "name=\"zeta\"")
        .replace("name=\"g\"", "name=\"h\"");
    members.insert("m/a.testSet".to_owned(), second.into_bytes());
    let sets = run_selected(&members, "zeta\n", &mut Covered::new());
    let ids: Vec<&str> = sets[0].1.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, ["zeta/g/x", "zeta/h/i"]);
}

#[test]
#[should_panic(expected = "beta: no such test set")]
fn selection_rejects_a_missing_name() {
    selected("beta\n");
}

#[test]
#[should_panic(expected = "zeta: out of suite order")]
fn selection_rejects_a_list_out_of_suite_order() {
    selected("alpha\nzeta\n");
}

#[test]
#[should_panic(expected = "sets with no executed test: [\"alpha\"]")]
fn selection_rejects_a_set_that_runs_nothing() {
    assert_each_set_ran(&selected("zeta\nalpha\n"));
}

#[test]
fn classify_by_version() {
    let one = |set: &str, group_version: &str, test: &str, expectations: &str| {
        let tests = format!(
            "<testGroup name=\"g\" {group_version}><schemaTest name=\"x\" {test}>\
             <schemaDocument xlink:href=\"s.xsd\"/>{expectations}\
             <current status=\"accepted\"/></schemaTest></testGroup>"
        );
        let text = schema("");
        let members = inline(set, &tests, &[("s.xsd", &text)]);
        run_set(&members, SET, &mut Covered::new())
            .remove(0)
            .verdict
    };
    let valid = "<expected validity=\"valid\"/>";
    let v11 = "version=\"1.1\"";
    assert_eq!(one(v11, "", "", valid), skip("XSD 1.1"));
    assert_eq!(one("", v11, "", valid), skip("XSD 1.1"));
    assert_eq!(one("", "", v11, valid), skip("XSD 1.1"));
    let only = "<expected validity=\"valid\" version=\"1.1\"/>";
    assert_eq!(one("", "", "", only), skip("XSD 1.1"));
    let both = "version=\"1.0 1.1\"";
    assert_eq!(one(both, both, both, valid), Verdict::Pass);
    let split = "<expected validity=\"invalid\" version=\"1.1\"/>\
                 <expected validity=\"valid\" version=\"1.0\"/>";
    assert_eq!(one("", "", "", split), Verdict::Pass);
    assert_eq!(one("", "", "", ""), skip("expected none"));
    let open = "<expected validity=\"indeterminate\"/>";
    assert_eq!(one("", "", "", open), skip("expected indeterminate"));
}

#[test]
fn classify_by_status() {
    let text = schema("");
    for status in ["queried", "disputed-spec", "disputed-test", "submitted"] {
        let test = schema_test(&["s.xsd"], "valid").replace("accepted", status);
        let found = verdicts(&test, &[("s.xsd", &text)]);
        assert_eq!(found, [skip(&format!("status {status}"))]);
    }
    let stable = schema_test(&["s.xsd"], "valid").replace("accepted", "stable");
    assert_eq!(verdicts(&stable, &[("s.xsd", &text)]), [Verdict::Pass]);
}

#[test]
fn classify_instances_without_a_schema() {
    let alone = instance_test("a", "i.xml", "valid") + &instance_test("b", "i.xml", "valid");
    let tests = group("g", &alone);
    let sets = [(
        "s".to_owned(),
        run_set(&inline("", &tests, &[]), SET, &mut Covered::new()),
    )];
    let ids: Vec<&str> = sets[0].1.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, ["s/g/a", "s/g/b"]);
    assert_eq!(skip_list(&sets), "s/g/*\tno schema test in the group\n");
}

#[test]
#[should_panic(expected = "s/g/a: twice")]
fn classify_rejects_a_duplicate_id() {
    let twice = instance_test("a", "i.xml", "valid").repeat(2);
    verdicts(&twice, &[]);
}

#[test]
fn judge_schema_tests() {
    let good = schema("<xs:element name=\"e\" type=\"xs:string\"/>");
    let broken = schema("<xs:element name=\"e\" type=\"missing\"/>");
    let one = |text: &str, validity| {
        verdicts(&schema_test(&["s.xsd"], validity), &[("s.xsd", text)]).remove(0)
    };
    assert_eq!(one(&good, "valid"), Verdict::Pass);
    assert!(failed(&one(&broken, "valid")));
    assert_eq!(one(&broken, "invalid"), Verdict::Pass);
    assert!(failed(&one(&good, "invalid")));
}

#[test]
fn judge_instance_tests() {
    let text = format!(
        "<xs:schema xmlns:xs=\"{XSD}\" targetNamespace=\"urn:t\">\
         <xs:element name=\"e\" type=\"xs:boolean\"/></xs:schema>"
    );
    let tests = schema_test(&["s.xsd"], "valid")
        + &instance_test("a", "good.xml", "valid")
        + &instance_test("b", "bad.xml", "valid")
        + &instance_test("c", "bad.xml", "invalid")
        + &instance_test("d", "good.xml", "invalid");
    let found = verdicts(
        &tests,
        &[
            ("s.xsd", &text),
            ("good.xml", "<e xmlns=\"urn:t\">true</e>"),
            ("bad.xml", "<e xmlns=\"urn:t\">perhaps</e>"),
        ],
    );
    assert_eq!(found[1], Verdict::Pass);
    assert!(failed(&found[2]), "{found:?}");
    assert_eq!(found[3], Verdict::Pass);
    assert!(failed(&found[4]), "{found:?}");
}

#[test]
fn boundary_of_the_schema_subset() {
    let one = |text: &str, validity| {
        verdicts(&schema_test(&["s.xsd"], validity), &[("s.xsd", text)]).remove(0)
    };
    let pattern = schema(
        "<xs:simpleType name=\"t\"><xs:restriction base=\"xs:string\">\
         <xs:pattern value=\"a\"/></xs:restriction></xs:simpleType>",
    );
    let refused = skip("element xs:pattern is not supported here");
    assert_eq!(one(&pattern, "invalid"), refused);
    let float = format!(
        "<xsd:schema xmlns:xsd=\"{XSD}\"><xsd:element name=\"e\" type=\"xsd:float\"/></xsd:schema>"
    );
    let refused = skip("xs:element/@type=\"xs:float\" is not supported");
    assert_eq!(one(&float, "valid"), refused);
    let misplaced = schema("<xs:sequence/>");
    assert!(failed(&one(&misplaced, "valid")));
    assert_eq!(one(&misplaced, "invalid"), Verdict::Pass);
    let missing = schema("<xs:include schemaLocation=\"absent.xsd\"/>");
    assert!(failed(&one(&missing, "valid")));
    assert_eq!(one(&missing, "invalid"), Verdict::Pass);

    let empty = schema("");
    let two = schema_test(&["s.xsd", "t.xsd"], "valid") + &instance_test("a", "i.xml", "valid");
    let found = verdicts(&two, &[("s.xsd", &empty), ("t.xsd", &empty)]);
    let unreached = "schema documents not reached from the first";
    assert_eq!(found, [skip(unreached), skip(unreached)]);
}

#[test]
fn boundary_of_the_instances() {
    let text = schema("<xs:element name=\"e\"/>");
    let tests = schema_test(&["s.xsd"], "valid")
        + &instance_test("a", "dtd.xml", "valid")
        + &instance_test("b", "int.xml", "valid")
        + &instance_test("c", "broken.xml", "invalid");
    let int = format!("<e xmlns:xs=\"{XSD}\" xmlns:xsi=\"{XSI}\" xsi:type=\"xs:int\">1</e>");
    let found = verdicts(
        &tests,
        &[
            ("s.xsd", &text),
            ("dtd.xml", "<!DOCTYPE e><e/>"),
            ("int.xml", &int),
            ("broken.xml", "<e>"),
        ],
    );
    assert_eq!(
        found[1..],
        [
            skip("instance: DOCTYPE"),
            skip("xsi:type xs:int outside the subset"),
            skip("instance: not well-formed"),
        ]
    );
}

#[test]
fn coverage_counts_each_executed_test_once() {
    let choice = schema(
        "<xs:element name=\"e\"><xs:complexType><xs:choice>\
         <xs:element name=\"a\" type=\"xs:date\"/><xs:element name=\"b\" type=\"xs:date\"/>\
         </xs:choice></xs:complexType></xs:element>",
    );
    let tests = group(
        "g",
        &(schema_test(&["s.xsd"], "valid") + &instance_test("a", "i.xml", "invalid")),
    ) + &group(
        "h",
        &schema_test(&["s.xsd"], "valid").replace("accepted", "queried"),
    );
    let members = inline("", &tests, &[("s.xsd", &choice), ("i.xml", "<e/>")]);
    let mut covered = Covered::new();
    run_set(&members, SET, &mut covered);
    assert_eq!(covered.get("xs:choice"), Some(&2));
    assert_eq!(covered.get("xs:date"), Some(&2));
    assert_coverage(
        "xsd-element\txs:choice\ta\t1\nxsd-builtin-type\txs:date\ta\t1\n",
        &covered,
    );
}

#[test]
#[should_panic(expected = "no executed test uses [\"xs:time\"]")]
fn coverage_rejects_a_row_without_a_test() {
    assert_coverage("xsd-builtin-type\txs:time\ta\t1\n", &Covered::new());
}

#[test]
fn exceptions_match_the_failures() {
    assert_exceptions("s/g/a\twhy\ns/g/b\twhy\n", &["s/g/b", "s/g/a"].into());
}

#[test]
#[should_panic(expected = "failures not listed: [\"s/g/b\"]")]
fn exceptions_reject_an_unlisted_failure() {
    assert_exceptions("s/g/a\twhy\n", &["s/g/a", "s/g/b"].into());
}

#[test]
#[should_panic(expected = "listed tests that do not fail: [\"s/g/a\"]")]
fn exceptions_reject_a_listed_test_that_passes() {
    assert_exceptions("s/g/a\twhy\n", &BTreeSet::new());
}

#[test]
#[should_panic(expected = "s/g/a: no reason")]
fn exceptions_need_a_reason() {
    assert_exceptions("s/g/a\n", &["s/g/a"].into());
}
