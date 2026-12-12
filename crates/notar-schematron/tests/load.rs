use std::sync::{Arc, Mutex};

use notar_schematron::schema::{Let, Part, Rule};
use notar_schematron::{LoadError, LoadErrorKind, Resolver, Schema};
use notar_xml::{Document, Options};
use notar_xpath::{DynamicContext, StaticErrorKind};

const SCH: &str = "http://purl.oclc.org/dsdl/schematron";

fn parse(text: &str, base: &str) -> Document {
    notar_xml::parse(text.as_bytes(), &Options::default())
        .unwrap_or_else(|e| panic!("{e}: {text}"))
        .with_base_uri(base)
}

fn schema(body: &str) -> String {
    format!(r#"<schema xmlns="{SCH}" queryBinding="xslt2">{body}</schema>"#)
}

/// A pattern with one rule on `a` holding `body`.
fn rule(body: &str) -> String {
    format!(r#"<pattern id="p"><rule context="a">{body}</rule></pattern>"#)
}

type Calls = Arc<Mutex<Vec<(String, String)>>>;

/// Serves `files` by base URI, resolving an href against the base it comes with.
fn resolver(files: &[(&str, String)]) -> (Resolver, Calls) {
    let calls = Calls::default();
    let files: Vec<(String, Arc<Document>)> = files
        .iter()
        .map(|(name, text)| ((*name).to_owned(), Arc::new(parse(text, name))))
        .collect();
    let seen = Arc::clone(&calls);
    let resolve: Resolver = Arc::new(move |href: &str, base: Option<&str>| {
        let base = base.unwrap_or_default();
        seen.lock()
            .unwrap()
            .push((href.to_owned(), base.to_owned()));
        let mut parts: Vec<&str> = base.split('/').collect();
        parts.pop();
        for part in href.split('/') {
            if part == ".." {
                parts.pop();
            } else {
                parts.push(part);
            }
        }
        let name = parts.join("/");
        let found = files.iter().find(|(file, _)| *file == name);
        found.map(|(_, document)| Arc::clone(document))
    });
    (resolve, calls)
}

fn load(body: &str) -> Result<Schema, Vec<LoadError>> {
    Schema::load(&parse(&schema(body), "main.sch"), &resolver(&[]).0)
}

fn loaded(body: &str) -> Schema {
    load(body).unwrap_or_else(|errors| panic!("{errors:?}"))
}

fn kinds(errors: Vec<LoadError>) -> Vec<LoadErrorKind> {
    errors.into_iter().map(|error| error.kind).collect()
}

fn refused(body: &str) -> Vec<LoadErrorKind> {
    kinds(load(body).expect_err("refused"))
}

/// The variable an undeclared-variable error names, and the expression it sits in.
fn undeclared(kind: &LoadErrorKind) -> (&str, &str) {
    let LoadErrorKind::Expression {
        expression, error, ..
    } = kind
    else {
        panic!("{kind:?}");
    };
    assert_eq!(*error.kind(), StaticErrorKind::UndeclaredVariable);
    let span = error.span();
    (&expression[span.start..span.end], expression)
}

fn unknown(element: &str, attribute: &str, id: &str) -> LoadErrorKind {
    LoadErrorKind::UnknownReference {
        element: element.into(),
        attribute: attribute.into(),
        id: id.into(),
    }
}

fn value(binding: &Let) -> String {
    let result = binding.value.evaluate(&DynamicContext::default());
    match &result.expect("a value")[..] {
        [notar_xpath::Item::Atomic(atomic)] => atomic.to_string(),
        other => panic!("{} items", other.len()),
    }
}

fn tests(rule: &Rule) -> Vec<&str> {
    rule.assertions.iter().map(|a| &*a.test_text).collect()
}

#[test]
fn load_include() {
    let pattern = |id: &str| format!(r#"<pattern xmlns="{SCH}" id="{id}"/>"#);
    let include = |href: &str| format!(r#"<include xmlns="{SCH}" href="{href}"/>"#);
    let (resolve, calls) = resolver(&[
        ("a/b.sch", include("../x.sch")),
        ("x.sch", include("c/d/y.sch")),
        ("c/d/y.sch", pattern("y")),
        ("z.sch", pattern("z")),
    ]);
    let main = schema(r#"<include href="a/b.sch"/><include href="z.sch"/>"#);
    let found = Schema::load(&parse(&main, "main.sch"), &resolve).expect("loads");
    let ids: Vec<_> = found.patterns.iter().map(|p| p.id.as_deref()).collect();
    assert_eq!(ids, [Some("y"), Some("z")]);
    let calls = calls.lock().unwrap().clone();
    let calls: Vec<_> = calls.iter().map(|(h, b)| (&h[..], &b[..])).collect();
    assert_eq!(
        calls,
        [
            ("a/b.sch", "main.sch"),
            ("../x.sch", "a/b.sch"),
            ("c/d/y.sch", "x.sch"),
            ("z.sch", "main.sch"),
        ]
    );

    // Nothing is read from disk: an href that names an existing file is still unresolved.
    assert_eq!(
        refused(r#"<include href="Cargo.toml"/>"#),
        [LoadErrorKind::UnresolvedInclude("Cargo.toml".into())]
    );

    let cycle = |files: &[(&str, String)], href: &str| {
        let main = schema(&format!(r#"<include href="{href}"/>"#));
        let (resolve, _) = resolver(files);
        kinds(Schema::load(&parse(&main, "main.sch"), &resolve).expect_err("a cycle"))
    };
    assert_eq!(
        cycle(&[("main.sch", pattern("m"))], "main.sch"),
        [LoadErrorKind::IncludeCycle("main.sch".into())]
    );
    assert_eq!(
        cycle(&[("s.sch", include("s.sch"))], "s.sch"),
        [LoadErrorKind::IncludeCycle("s.sch".into())]
    );
    assert_eq!(
        cycle(
            &[("a.sch", include("b.sch")), ("b.sch", include("a.sch"))],
            "a.sch"
        ),
        [LoadErrorKind::IncludeCycle("a.sch".into())]
    );

    // A chain of 16 includes loads, one of 17 does not.
    let chain = |length: usize| {
        let names: Vec<String> = (1..=length).map(|n| format!("{n}.sch")).collect();
        let files: Vec<(&str, String)> = (0..length)
            .map(|n| match names.get(n + 1) {
                Some(next) => (&names[n][..], include(next)),
                None => (&names[n][..], pattern("end")),
            })
            .collect();
        let (resolve, _) = resolver(&files);
        let main = schema(r#"<include href="1.sch"/>"#);
        Schema::load(&parse(&main, "main.sch"), &resolve)
    };
    assert!(chain(16).is_ok());
    assert_eq!(
        kinds(chain(17).expect_err("too deep")),
        [LoadErrorKind::IncludeDepth("17.sch".into())]
    );

    // Documents without a base URI are told apart by identity.
    let own =
        Arc::new(notar_xml::parse(include("own").as_bytes(), &Options::default()).expect("XML"));
    let resolve: Resolver = Arc::new(move |_: &str, _: Option<&str>| Some(Arc::clone(&own)));
    let main = schema(r#"<include href="own"/>"#);
    assert_eq!(
        kinds(Schema::load(&parse(&main, "main.sch"), &resolve).expect_err("a cycle")),
        [LoadErrorKind::IncludeCycle("own".into())]
    );

    // Fan-out is bounded as well as depth.
    let many = r#"<include href="z.sch"/>"#.repeat(1001);
    let (resolve, calls) = resolver(&[("z.sch", format!(r#"<title xmlns="{SCH}"/>"#))]);
    let main = schema(&many);
    let errors = Schema::load(&parse(&main, "main.sch"), &resolve).expect_err("too many");
    assert!(kinds(errors).contains(&LoadErrorKind::IncludeCount("z.sch".into())));
    assert_eq!(calls.lock().unwrap().len(), 1000);
}

#[test]
fn load_abstract_pattern() {
    // The abstract pattern follows one of its instances.
    let body = r#"
        <pattern id="first" is-a="base">
          <param name="p" value="'one'"/>
          <param name="p-1 " value="'two'"/>
          <param name="context" value="a/b"/>
          <param name="unused" value="1"/>
        </pattern>
        <pattern id="base" abstract="true">
          <let name="l" value="$p"/>
          <rule context="$context">
            <let name="m" value="$p-1"/>
            <assert test="$p != $p-1">t</assert>
          </rule>
        </pattern>
        <pattern id="second" is-a="base">
          <param name="p" value="'three'"/>
          <param name="p-1" value="'four'"/>
          <param name="context" value="c"/>
        </pattern>"#;
    let found = loaded(body);
    let [first, second] = &found.patterns[..] else {
        panic!("{:?}", found.patterns);
    };
    assert_eq!(first.id.as_deref(), Some("first"));
    assert_eq!(second.id.as_deref(), Some("second"));
    assert_eq!(first.rules[0].context_text, "a/b");
    assert_eq!(second.rules[0].context_text, "c");
    assert_eq!(tests(&first.rules[0]), ["'one' != 'two'"]);
    assert_eq!(tests(&second.rules[0]), ["'three' != 'four'"]);
    assert_eq!(value(&first.lets[0]), "one");
    assert_eq!(value(&first.rules[0].lets[0]), "two");
    assert_eq!(value(&second.rules[0].lets[0]), "four");

    assert_eq!(
        refused(r#"<pattern is-a="nowhere"/>"#),
        [unknown("pattern", "is-a", "nowhere")]
    );
    // A concrete pattern is no template.
    assert_eq!(
        refused(r#"<pattern id="c"/><pattern is-a="c"/>"#),
        [unknown("pattern", "is-a", "c")]
    );

    let missing = refused(
        r#"<pattern abstract="true" id="b"><rule context="a">
             <assert test="$q-2 = 1">t</assert></rule></pattern>
           <pattern is-a="b"><param name="q" value="1"/></pattern>"#,
    );
    let [missing] = &missing[..] else {
        panic!("{missing:?}");
    };
    assert_eq!(undeclared(missing), ("q-2", "$q-2 = 1"));

    // The CEN CII sources give one parameter two values; the later one counts.
    let twice = loaded(
        r#"<pattern abstract="true" id="b"><rule context="a">
             <assert test="$q">t</assert></rule></pattern>
           <pattern is-a="b"><param name="q" value="1"/><param name=" q" value="2"/></pattern>"#,
    );
    assert_eq!(tests(&twice.patterns[0].rules[0]), ["2"]);
}

#[test]
fn load_let() {
    let found = loaded(
        r#"<ns prefix="n" uri="urn:n"/>
           <let name="s" value="1"/>
           <let name="n:t" value="$s + 1"/>
           <pattern id="p">
             <let name="u" value="$n:t + 1"/>
             <rule context="a[$u]">
               <let name="s" value="$u + 1"/>
               <assert test="$late = $s">t</assert>
               <let name="late" value="$s"/>
             </rule>
           </pattern>"#,
    );
    let names: Vec<_> = found
        .lets
        .iter()
        .map(|l| (l.name.namespace.as_deref(), &l.name.local[..]))
        .collect();
    assert_eq!(names, [(None, "s"), (Some("urn:n"), "t")]);
    let pattern = &found.patterns[0];
    assert_eq!(pattern.lets[0].name.local, "u");
    let names: Vec<_> = pattern.rules[0]
        .lets
        .iter()
        .map(|l| &l.name.local)
        .collect();
    assert_eq!(names, ["s", "late"]);

    let errors = refused(&rule(r#"<assert test="$gone">t</assert>"#));
    assert_eq!(undeclared(&errors[0]), ("gone", "$gone"));
    // A let sees only the earlier ones, and a rule's lets end with the rule.
    let errors = refused(r#"<let name="a" value="$b"/><let name="b" value="1"/>"#);
    assert_eq!(undeclared(&errors[0]), ("b", "$b"));
    let errors = refused(
        r#"<pattern><rule context="a"><let name="own" value="1"/></rule>
           <rule context="b"><assert test="$own">t</assert></rule></pattern>"#,
    );
    assert_eq!(undeclared(&errors[0]), ("own", "$own"));

    let twice = r#"<let name="d" value="1"/><let name="d" value="2"/>"#;
    for body in [
        twice.to_owned(),
        rule(twice),
        format!("<pattern>{twice}</pattern>"),
    ] {
        assert_eq!(refused(&body), [LoadErrorKind::Duplicate("d".into())]);
    }
}

#[test]
fn load_phase() {
    let found = loaded(
        r#"<phase id="one"><active pattern="a"/><active pattern="b"/></phase>
           <phase id="two"><active pattern="b"/></phase>
           <pattern id="a"/><pattern id="b"/>"#,
    );
    let phases: Vec<_> = found
        .phases
        .iter()
        .map(|p| (&p.id[..], p.active.join(" ")))
        .collect();
    assert_eq!(phases, [("one", "a b".into()), ("two", "b".into())]);

    assert_eq!(
        refused(
            r#"<phase id="one"><active pattern="gone"/><active pattern="base"/></phase>
               <pattern abstract="true" id="base"/>"#
        ),
        [
            unknown("active", "pattern", "gone"),
            unknown("active", "pattern", "base")
        ]
    );
    assert_eq!(
        refused(r#"<phase id="x"/><phase id="x"/><pattern id="y"/><pattern id="y"/>"#),
        [
            LoadErrorKind::Duplicate("x".into()),
            LoadErrorKind::Duplicate("y".into())
        ]
    );

    let with_default = |name: &str| {
        let body = r#"<phase id="one"/><pattern id="a"/>"#;
        let text = format!(
            r#"<schema xmlns="{SCH}" queryBinding="xslt2" defaultPhase="{name}">{body}</schema>"#
        );
        Schema::load(&parse(&text, "main.sch"), &resolver(&[]).0)
    };
    assert_eq!(loaded("").default_phase, None);
    assert_eq!(
        with_default("one").unwrap().default_phase.as_deref(),
        Some("one")
    );
    assert_eq!(
        with_default("#ALL").unwrap().default_phase.as_deref(),
        Some("#ALL")
    );
    assert_eq!(
        kinds(with_default("gone").expect_err("unknown phase")),
        [unknown("schema", "defaultPhase", "gone")]
    );
}

#[test]
fn load_extends_and_diagnostics() {
    let found = loaded(
        r#"<pattern id="one">
             <rule abstract="true" id="shared">
               <let name="s" value="1"/>
               <assert test="$s" diagnostics="d1  d2">s <name/> <name path="@x"/></assert>
             </rule>
             <rule context="a">
               <report test="1">before</report>
               <extends rule="shared"/>
               <report test="2">after <value-of select="$s"/></report>
             </rule>
           </pattern>
           <pattern id="two"><rule context="b" flag="warning"><extends rule="shared"/></rule></pattern>
           <diagnostics>
             <diagnostic id="d1">is <value-of select="$s"/></diagnostic>
             <diagnostic id="d2">of <name path=".."/></diagnostic>
           </diagnostics>"#,
    );
    let [one, two] = &found.patterns[..] else {
        panic!("{:?}", found.patterns);
    };
    assert_eq!(one.rules.len(), 1);
    assert_eq!(tests(&one.rules[0]), ["1", "$s", "2"]);
    assert_eq!(tests(&two.rules[0]), ["$s"]);
    assert_eq!(two.rules[0].flag.as_deref(), Some("warning"));
    assert_eq!(two.rules[0].lets[0].name.local, "s");

    let shared = &two.rules[0].assertions[0];
    assert!(!shared.report && one.rules[0].assertions[0].report);
    assert!(matches!(
        &shared.message[..],
        [Part::Text(s), Part::Name(None), Part::Text(space), Part::Name(Some(_))]
            if s == "s " && space == " "
    ));
    let ids: Vec<_> = shared.diagnostics.iter().map(|d| &d.id[..]).collect();
    assert_eq!(ids, ["d1", "d2"]);
    assert!(matches!(
        &shared.diagnostics[0].message[..],
        [Part::Text(_), Part::ValueOf(_)]
    ));

    assert_eq!(
        refused(&rule(r#"<extends rule="gone"/>"#)),
        [unknown("extends", "rule", "gone")]
    );
    assert_eq!(
        refused(&rule(r#"<assert test="1" diagnostics="gone">t</assert>"#)),
        [unknown("assert", "diagnostics", "gone")]
    );
    // A diagnostic compiles where it is referenced.
    let errors = refused(&format!(
        r#"{}<diagnostics><diagnostic id="d"><value-of select="$gone"/></diagnostic></diagnostics>"#,
        rule(r#"<assert test="1" diagnostics="d">t</assert>"#)
    ));
    assert_eq!(undeclared(&errors[0]), ("gone", "$gone"));
    assert_eq!(
        refused(r#"<diagnostics><diagnostic id="d"/><diagnostic id="d"/></diagnostics>"#),
        [LoadErrorKind::Duplicate("d".into())]
    );
    // Abstract rules that extend each other end in an error, not in recursion.
    assert_eq!(
        refused(
            r#"<pattern><rule abstract="true" id="x"><extends rule="y"/></rule>
               <rule abstract="true" id="y"><extends rule="x"/></rule>
               <rule context="a"><extends rule="x"/></rule></pattern>"#
        ),
        [LoadErrorKind::ExtendsRepeated("x".into())]
    );
}

#[test]
fn load_properties_roles_and_subject() {
    let found = loaded(
        r#"<pattern id="one" role="pr">
             <rule context="a" role="rr" subject="b">
               <assert test="1" role="ar" subject="c" properties="p2 p1" diagnostics="d">t</assert>
               <report test="2" properties="p1">r</report>
               <report test="3">s</report>
             </rule>
           </pattern>
           <properties>
             <property id="p1" role="x" scheme="s">v <value-of select="1"/></property>
             <property id="p2">w <name/></property>
           </properties>
           <diagnostics><diagnostic id="d">d</diagnostic></diagnostics>"#,
    );
    let [pattern] = &found.patterns[..] else {
        panic!("{:?}", found.patterns);
    };
    assert_eq!(pattern.role.as_deref(), Some("pr"));
    let first = &pattern.rules[0];
    assert_eq!(first.role.as_deref(), Some("rr"));
    let [assert, report, bare] = &first.assertions[..] else {
        panic!("{:?}", first.assertions);
    };
    assert_eq!(assert.role.as_deref(), Some("ar"));
    assert_eq!((report.role.as_deref(), bare.role.as_deref()), (None, None));
    let properties = |assertion: &notar_schematron::schema::Assertion| {
        let list = assertion.properties.iter();
        list.map(|p| (p.id.clone(), p.role.clone(), p.scheme.clone()))
            .collect::<Vec<_>>()
    };
    let owned = |value: &str| Some(value.to_owned());
    assert_eq!(
        properties(assert),
        [
            ("p2".to_owned(), None, None),
            ("p1".to_owned(), owned("x"), owned("s"))
        ]
    );
    assert_eq!(properties(report).len(), 1);
    assert!(bare.properties.is_empty());
    assert!(matches!(
        &assert.properties[0].message[..],
        [Part::Text(w), Part::Name(None)] if w == "w "
    ));
    assert!(matches!(
        &assert.properties[1].message[..],
        [Part::Text(_), Part::ValueOf(_)]
    ));

    // A property compiles where it is referenced.
    let errors = refused(&format!(
        r#"{}<properties><property id="p"><value-of select="$gone"/></property></properties>"#,
        rule(r#"<assert test="1" properties="p">t</assert>"#)
    ));
    assert_eq!(undeclared(&errors[0]), ("gone", "$gone"));
}

#[test]
fn load_refuses() {
    let element = |name: &str| LoadErrorKind::Element(name.into());
    let attribute = |element: &str, attribute: &str| LoadErrorKind::Attribute {
        element: element.into(),
        attribute: attribute.into(),
    };
    let missing = |element: &str, attribute: &'static str| LoadErrorKind::MissingAttribute {
        element: element.into(),
        attribute,
    };

    let binding = |attributes: &str| {
        let text = format!(r#"<schema xmlns="{SCH}"{attributes}/>"#);
        kinds(Schema::load(&parse(&text, "main.sch"), &resolver(&[]).0).expect_err("refused"))
    };
    assert_eq!(
        binding(r#" queryBinding="xslt3""#),
        [LoadErrorKind::Value {
            element: "schema".into(),
            attribute: "queryBinding".into(),
            value: "xslt3".into()
        }]
    );
    assert_eq!(binding(""), [missing("schema", "queryBinding")]);

    let document =
        |document: Document| kinds(Schema::load(&document, &resolver(&[]).0).expect_err("refused"));
    let foreign = parse(r#"<schema xmlns="urn:other"/>"#, "main.sch");
    assert_eq!(document(foreign), [element("schema")]);
    let empty = notar_xml::TreeBuilder::new(1).finish();
    assert_eq!(document(empty), [LoadErrorKind::NoElement]);
    assert_eq!(
        refused(r#"<pattern abstract="yes"/>"#),
        [LoadErrorKind::Value {
            element: "pattern".into(),
            attribute: "abstract".into(),
            value: "yes".into()
        }]
    );

    for (body, expected) in [
        (
            r#"<pattern documents="x"/>"#.to_owned(),
            attribute("pattern", "documents"),
        ),
        ("<p>text</p>".to_owned(), element("p")),
        (
            rule(r#"<assert test="1"><emph>t</emph></assert>"#),
            element("emph"),
        ),
        (
            "<properties><property/></properties>".to_owned(),
            missing("property", "id"),
        ),
        (
            rule(r#"<assert test="1" properties="gone">t</assert>"#),
            unknown("assert", "properties", "gone"),
        ),
        (
            r#"<properties><property id="p"/><property id="p"/></properties>"#.to_owned(),
            LoadErrorKind::Duplicate("p".into()),
        ),
        (
            r#"<pattern><rule abstract="true" id="r" role="x"/></pattern>"#.to_owned(),
            attribute("rule", "role"),
        ),
        (
            r#"<f:x xmlns:f="urn:f"><y/></f:x>"#.to_owned(),
            element("f:x"),
        ),
        (rule("<title>t</title>"), element("title")),
        ("<title/><title/>".to_owned(), element("title")),
        (
            r#"<pattern><param name="a" value="1"/></pattern>"#.to_owned(),
            element("param"),
        ),
        (
            r#"<pattern abstract="true" id="b"/><pattern is-a="b"><rule context="a"/></pattern>"#
                .to_owned(),
            element("rule"),
        ),
        (
            r#"<pattern><rule context="a" id="r"/></pattern>"#.to_owned(),
            attribute("rule", "id"),
        ),
        (
            r#"<pattern><rule abstract="true" id="r" context="a"/></pattern>"#.to_owned(),
            attribute("rule", "context"),
        ),
        (
            r#"<pattern><rule abstract="true" id="r" flag="f"/></pattern>"#.to_owned(),
            attribute("rule", "flag"),
        ),
        (
            "<pattern><rule/></pattern>".to_owned(),
            missing("rule", "context"),
        ),
        (
            r#"<pattern abstract="true"/>"#.to_owned(),
            missing("pattern", "id"),
        ),
        (rule("<assert>t</assert>"), missing("assert", "test")),
        (
            r#"<pattern xmlns:f="urn:f" f:x="1"/>"#.to_owned(),
            attribute("pattern", "f:x"),
        ),
        (
            "stray".to_owned(),
            LoadErrorKind::Text {
                element: "schema".into(),
            },
        ),
    ] {
        assert_eq!(refused(&body), [expected], "{body}");
    }

    let errors = refused(&rule(r#"<assert test="1 +">t</assert>"#));
    assert!(
        matches!(
            &errors[..],
            [LoadErrorKind::Expression { expression, .. }] if expression == "1 +"
        ),
        "{errors:?}"
    );
    assert_eq!(
        refused(r#"<pattern><rule context="parent::a"/></pattern>"#),
        [LoadErrorKind::Pattern {
            element: "rule".into(),
            attribute: "context".into(),
            pattern: "parent::a".into()
        }]
    );

    // Several faults across an include come in document order, each at its own place. The
    // expression error is found after the structural ones.
    let main = format!(
        "<schema xmlns=\"{SCH}\" queryBinding=\"xslt2\">\n\
         <pattern><rule context=\"a\">\n\
         <assert test=\"$x\">t</assert></rule></pattern>\n\
         <include href=\"in/part.sch\"/>\n\
         <p/>\n\
         </schema>"
    );
    let part = format!("<pattern xmlns=\"{SCH}\">\n<p/>\n</pattern>");
    let (resolve, _) = resolver(&[("in/part.sch", part)]);
    let errors = Schema::load(&parse(&main, "main.sch"), &resolve).expect_err("refused");
    let places: Vec<_> = errors
        .iter()
        .map(|e| (e.base_uri.as_deref(), e.position.map(|p| p.line)))
        .collect();
    assert_eq!(
        places,
        [
            (Some("main.sch"), Some(3)),
            (Some("in/part.sch"), Some(2)),
            (Some("main.sch"), Some(5)),
        ]
    );
    assert_eq!(undeclared(&errors[0].kind), ("x", "$x"));
    assert_eq!(errors[1].kind, element("p"));
    assert_eq!(errors[2].kind, element("p"));
    let shown = errors[1].to_string();
    assert!(shown.starts_with("in/part.sch:2:"), "{shown}");
}

const XSL: &str = "http://www.w3.org/1999/XSL/Transform";

/// A function `u:name` with the parameters `params`, in the namespace `urn:u` the schema binds
/// to `u`, whose body is `body`.
fn function(name: &str, params: &[&str], body: &str) -> String {
    let params: String = params
        .iter()
        .map(|param| format!(r#"<param name="{param}"/>"#))
        .collect();
    format!(r#"<function xmlns="{XSL}" xmlns:u="urn:u" name="u:{name}">{params}{body}</function>"#)
}

#[test]
fn embedded_function_refusals() {
    let namespace = r#"<ns prefix="u" uri="urn:u"/>"#;
    let functions = |declarations: &[String]| format!("{namespace}{}", declarations.concat());

    // A function that uses XSLT outside the subset is refused by the element.
    let analyzing = function("f", &[], r#"<analyze-string select="." regex="a"/>"#);
    assert_eq!(
        refused(&functions(&[analyzing])),
        [LoadErrorKind::Xslt(notar_xslt::ErrorKind::Element(
            "xsl:analyze-string".into()
        ))]
    );

    // A call to a function nobody declares names it.
    let errors = refused(&format!(
        "{namespace}{}",
        rule(r#"<assert test="u:nonesuch(1)">t</assert>"#)
    ));
    let [LoadErrorKind::Expression { error, .. }] = &errors[..] else {
        panic!("{errors:?}");
    };
    let StaticErrorKind::UnknownFunction(call) = error.kind() else {
        panic!("{error:?}");
    };
    assert_eq!(
        (call.namespace.as_deref(), &*call.local, call.arity),
        (Some("urn:u"), "nonesuch", 1)
    );
    assert!(error.to_string().contains("nonesuch"), "{error}");

    // The same name and arity twice; another arity is another function.
    let sum = |name: &str, params: &[&str]| function(name, params, "");
    let twice = functions(&[sum("f", &["a"]), sum("f", &["b"])]);
    let errors = refused(&twice);
    let [LoadErrorKind::Xslt(notar_xslt::ErrorKind::Duplicate { code, .. })] = &errors[..] else {
        panic!("{errors:?}");
    };
    assert_eq!(*code, "XTSE0770");
    loaded(&functions(&[sum("f", &["a"]), sum("f", &["a", "b"])]));

    // The error is placed at the function and worded as the XSLT compiler words it.
    let placed = load(&twice).expect_err("refused");
    assert_eq!(placed[0].base_uri.as_deref(), Some("main.sch"));
    assert!(placed[0].position.is_some());
    assert!(
        placed[0].to_string().contains("declared twice"),
        "{}",
        placed[0]
    );

    // A function an include brings in is not one of the schema's own.
    let part = function("f", &[], "");
    let main = format!(
        "<schema xmlns=\"{SCH}\" queryBinding=\"xslt2\">{namespace}<include href=\"f.sch\"/></schema>"
    );
    let (resolve, _) = resolver(&[("f.sch", part)]);
    let errors = Schema::load(&parse(&main, "main.sch"), &resolve).expect_err("refused");
    assert_eq!(
        kinds(errors),
        [LoadErrorKind::Element("xsl:function".into())]
    );
}

#[test]
fn xslt2_binds_xs_by_default() {
    let test = r#"<assert test="xs:decimal('1.50') = 1.5">t</assert>"#;
    let found = loaded(&rule(test));
    let assertion = &found.patterns[0].rules[0].assertions[0];
    let value = assertion.test.evaluate(&DynamicContext::default());
    assert_eq!(
        value.expect("evaluates"),
        [notar_xpath::Item::Atomic(notar_xpath::Atomic::Boolean(
            true
        ))]
    );

    // A binding of the schema's own stays.
    let errors = refused(&format!(
        r#"<ns prefix="xs" uri="urn:other"/>{}"#,
        rule(test)
    ));
    let [LoadErrorKind::Expression { error, .. }] = &errors[..] else {
        panic!("{errors:?}");
    };
    let StaticErrorKind::UnknownFunction(call) = error.kind() else {
        panic!("{error:?}");
    };
    assert_eq!(call.namespace.as_deref(), Some("urn:other"));
}

#[test]
fn let_literal_folds_regex() {
    // Each pattern is read from a let: a string literal folds, a computation and a path do not.
    let calls = |body: &str| loaded(body).regex_calls();
    let assert_that = |test: &str| format!(r#"<assert test="{test}">t</assert>"#);
    let schema_level = format!(
        r#"<let name="p" value="'^a'"/>{}"#,
        rule(&assert_that("matches(., $p)"))
    );
    assert_eq!(calls(&schema_level), (1, 1));
    let pattern_level = format!(
        r#"<pattern id="p"><let name="p" value="'^a'"/><rule context="a">{}</rule></pattern>"#,
        assert_that("matches(., $p)")
    );
    assert_eq!(calls(&pattern_level), (1, 1));
    let rule_level = rule(&format!(
        r#"<let name="p" value="'^a'"/>{}"#,
        assert_that("replace(., $p, 'x') = 'y'")
    ));
    assert_eq!(calls(&rule_level), (1, 1));

    let computed = rule(&format!(
        r#"<let name="p" value="concat('^', 'a')"/>{}"#,
        assert_that("tokenize(., $p)")
    ));
    assert_eq!(calls(&computed), (1, 0));
    let from_path = rule(&format!(
        r#"<let name="p" value="@pattern"/>{}"#,
        assert_that("matches(., $p)")
    ));
    assert_eq!(calls(&from_path), (1, 0));
    // A computed let hides the literal of an outer scope.
    let hidden = format!(
        r#"<let name="p" value="'^a'"/>{}"#,
        rule(&format!(
            r#"<let name="p" value="string(@x)"/>{}"#,
            assert_that("matches(., $p)")
        ))
    );
    assert_eq!(calls(&hidden), (1, 0));
    // Calls in the test, the message and a literal pattern all count.
    let several = rule(
        r#"<assert test="matches(., 'a')">m <value-of select="replace(., 'b', 'c')"/></assert>"#,
    );
    assert_eq!(calls(&several), (2, 2));
    // A call inside a function body is counted too, and folds under the function's own lets.
    let body = r#"<sequence xmlns="http://www.w3.org/1999/XSL/Transform" select="matches($v, '^[0-9]+$')"/>"#;
    let embedded = format!(
        r#"<ns prefix="u" uri="urn:u"/>{}"#,
        function("digits", &["v"], body)
    );
    assert_eq!(calls(&embedded), (1, 1));
}

#[test]
fn load_accepts_pattern_title_and_xsl_exclude_result_prefixes() {
    let text = format!(
        r#"<schema xmlns="{SCH}" xmlns:xsl="{XSL}" queryBinding="xslt2" xsl:exclude-result-prefixes="a b">
             <pattern id="p"><title>The title</title><rule context="a"><assert test="true()">t</assert></rule></pattern>
             <pattern id="q"><rule context="a"><assert test="true()">t</assert></rule></pattern>
           </schema>"#
    );
    let found = Schema::load(&parse(&text, "main.sch"), &resolver(&[]).0)
        .unwrap_or_else(|errors| panic!("{errors:?}"));
    let titles: Vec<_> = found.patterns.iter().map(|p| p.title.as_deref()).collect();
    assert_eq!(titles, [Some("The title"), None]);

    let attribute = |element: &str, attribute: &str| LoadErrorKind::Attribute {
        element: element.into(),
        attribute: attribute.into(),
    };
    let title = || LoadErrorKind::Element("title".into());
    let rule = r#"<rule context="a"><assert test="true()">t</assert></rule>"#;
    assert_eq!(
        refused(&format!(
            r#"<pattern id="p">{rule}<title>late</title></pattern>"#
        )),
        [title()]
    );
    assert_eq!(
        refused(r#"<pattern id="p"><title>one</title><title>two</title></pattern>"#),
        [title()]
    );
    let refusing = |text: String| {
        kinds(Schema::load(&parse(&text, "main.sch"), &resolver(&[]).0).expect_err("refused"))
    };
    let on_pattern = format!(
        r#"<schema xmlns="{SCH}" xmlns:xsl="{XSL}" queryBinding="xslt2"><pattern id="p" xsl:exclude-result-prefixes="a"/></schema>"#
    );
    assert_eq!(
        refusing(on_pattern),
        [attribute("pattern", "xsl:exclude-result-prefixes")]
    );
    let version = format!(
        r#"<schema xmlns="{SCH}" xmlns:xsl="{XSL}" queryBinding="xslt2" xsl:version="2.0"/>"#
    );
    assert_eq!(refusing(version), [attribute("schema", "xsl:version")]);
}
