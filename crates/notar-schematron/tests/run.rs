use std::sync::{Arc, Mutex};

use notar_schematron::{
    ActivePattern, Assertion, DiagnosticReference, Entry, PropertyReference, Resolver, Rule,
    RunError, RunOptions, Schema, SchematronOutput,
};
use notar_xml::{Document, Options};
use notar_xpath::{Atomic, AtomicType, Error};

const SCH: &str = "http://purl.oclc.org/dsdl/schematron";
const PLENTY: u64 = 1_000_000;

fn parse(text: &str) -> Document {
    notar_xml::parse(text.as_bytes(), &Options::default()).unwrap_or_else(|e| panic!("{e}: {text}"))
}

fn schema_with(attributes: &str, body: &str) -> Schema {
    let text =
        format!(r#"<schema xmlns="{SCH}" queryBinding="xslt2" {attributes}>{body}</schema>"#);
    let none: Resolver = Arc::new(|_: &str, _: Option<&str>| None);
    Schema::load(&parse(&text), &none).unwrap_or_else(|errors| panic!("{errors:?}"))
}

/// A schema document with base URI `base` and `body` as its content.
fn schema_at(base: &str, body: &str) -> Schema {
    let text =
        format!(r#"<schema xmlns="{SCH}" queryBinding="xslt2" xmlns:u="urn:u">{body}</schema>"#);
    let none: Resolver = Arc::new(|_: &str, _: Option<&str>| None);
    let document = parse(&text).with_base_uri(base);
    Schema::load(&document, &none).unwrap_or_else(|errors| panic!("{errors:?}"))
}

fn schema(body: &str) -> Schema {
    schema_with("", body)
}

fn run_with(
    schema: &Schema,
    document: &str,
    options: &RunOptions,
) -> Result<SchematronOutput, RunError> {
    let mut steps = PLENTY;
    schema.run_within(&parse(document), options, &mut steps)
}

fn run(schema: &Schema, document: &str) -> SchematronOutput {
    run_with(schema, document, &RunOptions::default()).expect("runs")
}

/// One line per entry: its kind and the attributes the tests look at.
fn lines(output: &SchematronOutput) -> Vec<String> {
    output
        .entries
        .iter()
        .map(|entry| match entry {
            Entry::ActivePattern(p) => format!("pattern {}", p.id.as_deref().unwrap_or("-")),
            Entry::FiredRule(rule) => format!("rule {}", rule.context),
            Entry::FailedAssert(a) => format!("fail {} {}", a.location, a.text),
            Entry::SuccessfulReport(a) => format!("report {} {}", a.location, a.text),
            Entry::SuppressedRule(_) => panic!("the run writes no suppressed-rule"),
        })
        .collect()
}

fn pattern_ids(output: &SchematronOutput) -> Vec<String> {
    output
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::ActivePattern(p) => p.id.clone(),
            _ => None,
        })
        .collect()
}

fn clock() -> RunOptions {
    let value = |text: &str, target| {
        Atomic::String(text.into())
            .cast(target, &|_| None)
            .expect("a literal of its type")
    };
    let Atomic::DateTime(now) = value("2026-03-15T10:30:00-05:00", AtomicType::DateTime) else {
        unreachable!("a cast gives its target type")
    };
    let Atomic::DayTimeDuration(zone) = value("-PT5H", AtomicType::DayTimeDuration) else {
        unreachable!("a cast gives its target type")
    };
    RunOptions {
        current_date_time: Some(now),
        implicit_timezone: Some(zone),
        ..RunOptions::default()
    }
}

#[test]
fn run_first_matching_rule_fires_per_pattern() {
    let found = schema(
        r#"<pattern id="p1">
             <rule context="*"><assert test="false()">p1-any</assert><report test="true()">p1-rep</report></rule>
             <rule context="a"><assert test="false()">p1-a</assert></rule>
           </pattern>
           <pattern id="p2">
             <rule context="a"><assert test="false()">p2-a</assert></rule>
             <rule context="*"><assert test="false()">p2-any</assert></rule>
           </pattern>"#,
    );
    let output = run(&found, "<r><a/><b/></r>");
    assert_eq!(
        lines(&output),
        [
            "pattern p1",
            "rule *",
            "fail /r[1] p1-any",
            "report /r[1] p1-rep",
            "rule *",
            "fail /r[1]/a[1] p1-any",
            "report /r[1]/a[1] p1-rep",
            "rule *",
            "fail /r[1]/b[1] p1-any",
            "report /r[1]/b[1] p1-rep",
            "pattern p2",
            "rule *",
            "fail /r[1] p2-any",
            "rule a",
            "fail /r[1]/a[1] p2-a",
            "rule *",
            "fail /r[1]/b[1] p2-any",
        ]
    );
}

#[test]
fn run_visits_document_elements_and_attributes() {
    let one = |context: &str, text: &str| {
        format!(
            r#"<pattern id="p"><rule context="{context}"><assert test="false()">{text}</assert></rule></pattern>"#
        )
    };
    let document =
        r#"<r x="1"><a currencyID="EUR" id="2"><!--c-->text<?pi d?></a><b currencyID="USD"/></r>"#;

    let found = run(&schema(&one("/", "doc")), document);
    assert_eq!(lines(&found), ["pattern p", "rule /", "fail /r[1] doc"]);

    let found = run(&schema(&one("@currencyID", "attr")), document);
    assert_eq!(
        lines(&found),
        [
            "pattern p",
            "rule @currencyID",
            "fail EUR attr",
            "rule @currencyID",
            "fail USD attr"
        ]
    );

    // Each element is followed by its attributes, then by its children.
    let found = run(&schema(&one("@* | *", "<name/>")), document);
    let names: Vec<_> = found
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::FailedAssert(a) => Some(&a.text[..]),
            _ => None,
        })
        .collect();
    assert_eq!(
        names,
        ["r", "x", "a", "currencyID", "id", "b", "currencyID"]
    );

    for context in ["text()", "comment()", "processing-instruction()"] {
        let found = run(&schema(&one(context, "never")), document);
        assert_eq!(lines(&found), ["pattern p"], "{context}");
    }
}

#[test]
fn run_phase_selection() {
    let body = r#"<phase id="one"><active pattern="p2"/><active pattern="p1"/></phase>
                  <phase id="two"><active pattern="p3"/></phase>
                  <pattern id="p1"/><pattern id="p2"/><pattern id="p3"/>"#;
    let phase = |name: Option<&str>| RunOptions {
        phase: name.map(str::to_owned),
        ..RunOptions::default()
    };
    let ids = |attributes: &str, name: Option<&str>| {
        let found = schema_with(attributes, body);
        pattern_ids(&run_with(&found, "<r/>", &phase(name)).expect("runs"))
    };

    // A phase activates its patterns, which still run in the order the schema declares them.
    assert_eq!(ids("", Some("one")), ["p1", "p2"]);
    assert_eq!(ids("", Some("two")), ["p3"]);
    assert_eq!(ids("", Some("#ALL")), ["p1", "p2", "p3"]);
    assert_eq!(ids("", None), ["p1", "p2", "p3"]);
    assert_eq!(ids(r#"defaultPhase="two""#, None), ["p3"]);
    assert_eq!(ids(r##"defaultPhase="#ALL""##, None), ["p1", "p2", "p3"]);
    assert_eq!(ids(r#"defaultPhase="two""#, Some("one")), ["p1", "p2"]);
    assert_eq!(
        ids(r#"defaultPhase="two""#, Some("#ALL")),
        ["p1", "p2", "p3"]
    );

    let found = schema(body);
    let error = run_with(&found, "<r/>", &phase(Some("three"))).expect_err("unknown phase");
    assert_eq!(error, RunError::UnknownPhase("three".into()));
    assert!(error.to_string().contains("three"), "{error}");
}

#[test]
fn run_let_scoping() {
    let found = schema(
        r#"<let name="s" value="1"/>
           <pattern id="a">
             <let name="p" value="$s + 1"/>
             <rule context="item">
               <let name="v" value="number(.) * $p"/>
               <let name="w" value="$v + $s"/>
               <report test="true()"><value-of select="$v"/>,<value-of select="$w"/></report>
             </rule>
           </pattern>
           <pattern id="b">
             <let name="s" value="100"/>
             <rule context="item">
               <let name="s" value="$s + 1"/>
               <report test="true()"><value-of select="$s"/></report>
             </rule>
           </pattern>
           <pattern id="c">
             <rule context="r"><report test="true()"><value-of select="$s"/></report></rule>
           </pattern>"#,
    );
    let output = run(&found, "<r><item>1</item><item>2</item></r>");
    assert_eq!(
        lines(&output),
        [
            "pattern a",
            "rule item",
            "report /r[1]/item[1] 2,3",
            "rule item",
            "report /r[1]/item[2] 4,5",
            "pattern b",
            "rule item",
            "report /r[1]/item[1] 101",
            "rule item",
            "report /r[1]/item[2] 101",
            "pattern c",
            "rule r",
            "report /r[1] 1",
        ]
    );
}

#[test]
fn run_context_is_trimmed_and_test_collapsed() {
    let found = schema(
        "<pattern id=\"a\"><rule context=\" r\n   [@id = 'x'] \">\
         <assert test=\"\n  false()\t or\n  false() \">t  a</assert></rule></pattern>",
    );
    let output = run(&found, r#"<r id="x"/>"#);
    let [_, Entry::FiredRule(fired), Entry::FailedAssert(failed)] = &output.entries[..] else {
        panic!("{:?}", lines(&output));
    };
    // The context loses its outer white space only: a line break inside it is one space of four.
    assert_eq!(fired.context, "r    [@id = 'x']");
    assert_eq!(failed.test, "false() or false()");
    // Message text is written as it is.
    assert_eq!(failed.text, "t  a");
}

#[test]
fn run_schema_version_defaults_to_empty() {
    let version = |attributes: &str| {
        let found = schema_with(attributes, r#"<pattern id="a"/>"#);
        run(&found, "<r/>").schema_version
    };
    assert_eq!(version(""), Some(String::new()));
    assert_eq!(version(r#"schemaVersion="2.1""#), Some("2.1".into()));
}

#[test]
fn run_schema_title_defaults_to_empty() {
    let title = |body: &str| run(&schema(body), "<r/>").title;
    assert_eq!(
        title(r#"<title>T</title><pattern id="a"/>"#),
        Some("T".into())
    );
    assert_eq!(title(r#"<pattern id="a"/>"#), Some(String::new()));
}

#[test]
fn run_active_pattern_writes_documents_only() {
    let found = schema(
        r#"<pattern id="a"/><pattern/><pattern id="t"><title>The  title</title></pattern>
           <pattern><title>Alone</title></pattern>"#,
    );
    for (document, address) in [
        (parse("<r/>"), ""),
        (parse("<r/>").with_document_uri("urn:doc"), "urn:doc"),
    ] {
        let mut steps = PLENTY;
        let output = found
            .run_within(&document, &RunOptions::default(), &mut steps)
            .expect("runs");
        let patterns: Vec<_> = output
            .entries
            .iter()
            .map(|entry| match entry {
                Entry::ActivePattern(p) => (
                    p.id.clone(),
                    p.name.clone(),
                    p.document.clone(),
                    p.documents.clone(),
                ),
                other => panic!("{other:?}"),
            })
            .collect();
        let documents = Some(address.to_owned());
        assert_eq!(
            patterns,
            [
                (Some("a".into()), Some("a".into()), None, documents.clone()),
                (None, None, None, documents.clone()),
                (
                    Some("t".into()),
                    Some("The  title".into()),
                    None,
                    documents.clone()
                ),
                (None, Some("Alone".into()), None, documents),
            ]
        );
    }
}

#[test]
fn run_assertion_text_and_location() {
    let document = r#"<r xmlns="urn:d" xmlns:c="urn:c" id="top"><c:l>1</c:l><c:l>2</c:l><l>3</l><n xmlns=""><k/><k/></n></r>"#;
    let at = "/*:r[namespace-uri()='urn:d'][1]";
    let found = schema(
        r#"<ns prefix="c" uri="urn:c"/><ns prefix="d" uri="urn:d"/>
           <pattern id="a">
             <rule context="d:r" flag="rf">
               <assert test="false()" id="a1" flag="fatal">v=<value-of select="c:l"/> n=<name/> p=<name path="c:l[1]"/> e=<name path="d:x"/></assert>
               <report test="count(*) = 4" id="r1">four</report>
               <assert test="true()">holds</assert>
               <report test="false()">silent</report>
             </rule>
           </pattern>
           <pattern id="b"><rule context="c:l"><report test="true()"><name/></report></rule></pattern>
           <pattern id="c"><rule context="d:l"><report test="true()"><name/></report></rule></pattern>
           <pattern id="d"><rule context="k"><report test="true()"><name/></report></rule></pattern>
           <pattern id="e"><rule context="@id"><report test="true()">attr</report></rule></pattern>
           <pattern id="f"><rule context="/"><report test="true()">doc</report></rule></pattern>"#,
    );
    let output = run(&found, document);

    let [
        _,
        Entry::FiredRule(fired),
        Entry::FailedAssert(failed),
        Entry::SuccessfulReport(report),
        ..,
    ] = &output.entries[..]
    else {
        panic!("{:?}", lines(&output));
    };
    // The rule's flag is not written to its `fired-rule`.
    assert_eq!(
        *fired,
        Rule {
            context: "d:r".into(),
            ..Rule::default()
        }
    );
    assert_eq!(
        *failed,
        Assertion {
            id: Some("a1".into()),
            flag: Some("fatal".into()),
            location: at.into(),
            test: "false()".into(),
            text: "v=1 2 n=r p=c:l e=".into(),
            ..Assertion::default()
        }
    );
    assert_eq!(
        *report,
        Assertion {
            id: Some("r1".into()),
            flag: None,
            location: at.into(),
            test: "count(*) = 4".into(),
            text: "four".into(),
            ..Assertion::default()
        }
    );

    let l = |ns: &str, n: usize| format!("{at}/*:l[namespace-uri()='{ns}'][{n}]");
    let k = |n: usize| format!("{at}/n[1]/k[{n}]");
    assert_eq!(
        lines(&output)[4..],
        [
            "pattern b".to_owned(),
            "rule c:l".into(),
            format!("report {} c:l", l("urn:c", 1)),
            "rule c:l".into(),
            format!("report {} c:l", l("urn:c", 2)),
            "pattern c".into(),
            "rule d:l".into(),
            format!("report {} l", l("urn:d", 1)),
            "pattern d".into(),
            "rule k".into(),
            format!("report {} k", k(1)),
            "rule k".into(),
            format!("report {} k", k(2)),
            "pattern e".into(),
            "rule @id".into(),
            "report top attr".into(),
            "pattern f".into(),
            "rule /".into(),
            format!("report {at} doc"),
        ]
    );

    let several = schema(
        r#"<ns prefix="c" uri="urn:c"/>
           <pattern id="a"><rule context="/*"><report test="true()"><name path="c:l"/></report></rule></pattern>"#,
    );
    let error = run_with(&several, document, &RunOptions::default()).expect_err("two nodes");
    assert_eq!(error, RunError::XPath(Error::ArgumentType));
}

/// A schema with two phases and a pattern, rule and assertions that carry a `role`, diagnostics
/// and properties.
fn referencing(attributes: &str) -> Schema {
    schema_with(
        attributes,
        r#"<phase id="one"><active pattern="a"/></phase>
           <phase id="two"><active pattern="a"/><active pattern="b"/></phase>
           <pattern id="a" role="pat">
             <rule context="item" role="rul" subject="..">
               <assert test="number(.) &lt; 10" role="asr" subject="." diagnostics="d2 d1"
                       properties="p1 p2">too big: <value-of select="."/></assert>
               <report test="number(.) &gt; 25" diagnostics="d1">big</report>
             </rule>
           </pattern>
           <pattern id="b"><rule context="none"><assert test="false()">x</assert></rule></pattern>
           <diagnostics>
             <diagnostic id="d1">first <value-of select="."/></diagnostic>
             <diagnostic id="d2">second <name/></diagnostic>
           </diagnostics>
           <properties>
             <property id="p1" role="pr" scheme="sc">twice <value-of select=". * 2"/></property>
             <property id="p2">plain</property>
           </properties>"#,
    )
}

#[test]
fn run_writes_roles_references_and_phase() {
    let document = "<r><item>20</item><item>30</item></r>";
    let pattern = |id: &str, role: Option<&str>| {
        Entry::ActivePattern(ActivePattern {
            id: Some(id.into()),
            name: Some(id.into()),
            documents: Some(String::new()),
            role: role.map(Into::into),
            ..ActivePattern::default()
        })
    };
    let diagnostic = |diagnostic: &str, text: &str| DiagnosticReference {
        diagnostic: diagnostic.into(),
        text: text.into(),
    };
    let fired = Entry::FiredRule(Rule {
        context: "item".into(),
        role: Some("rul".into()),
        ..Rule::default()
    });
    let failed = |n: u8, at: u8| {
        Entry::FailedAssert(Assertion {
            location: format!("/r[1]/item[{at}]"),
            test: "number(.) < 10".into(),
            role: Some("asr".into()),
            diagnostic_references: vec![
                diagnostic("d2", "second item"),
                diagnostic("d1", &format!("first {n}")),
            ],
            property_references: vec![
                PropertyReference {
                    property: "p1".into(),
                    role: Some("pr".into()),
                    scheme: Some("sc".into()),
                    text: format!("twice {}", n * 2),
                },
                PropertyReference {
                    property: "p2".into(),
                    role: None,
                    scheme: None,
                    text: "plain".into(),
                },
            ],
            text: format!("too big: {n}"),
            ..Assertion::default()
        })
    };
    let reported = Entry::SuccessfulReport(Assertion {
        location: "/r[1]/item[2]".into(),
        test: "number(.) > 25".into(),
        diagnostic_references: vec![diagnostic("d1", "first 30")],
        text: "big".into(),
        ..Assertion::default()
    });

    let phased = |attributes: &str, phase: Option<&str>| {
        run_with(
            &referencing(attributes),
            document,
            &RunOptions {
                phase: phase.map(Into::into),
                ..RunOptions::default()
            },
        )
        .expect("runs")
    };
    let one = phased("", Some("one"));
    assert_eq!(one.phase.as_deref(), Some("one"));
    assert_eq!(
        one.entries,
        [
            pattern("a", Some("pat")),
            fired.clone(),
            failed(20, 1),
            fired,
            failed(30, 2),
            reported,
        ]
    );

    // No phase writes none, whether all patterns ran by default or by name.
    assert_eq!(phased("", None).phase, None);
    assert_eq!(phased("", Some("#ALL")).phase, None);
    assert_eq!(phased(r##"defaultPhase="#ALL""##, None).phase, None);
    // The default phase names the run, and a requested phase overrides it.
    let two = phased(r#"defaultPhase="two""#, None);
    assert_eq!(two.phase.as_deref(), Some("two"));
    assert_eq!(pattern_ids(&two), ["a", "b"]);
    assert_eq!(two.entries[0], pattern("a", Some("pat")));
    assert_eq!(two.entries.last(), Some(&pattern("b", None)));
    assert_eq!(
        phased(r#"defaultPhase="two""#, Some("one"))
            .phase
            .as_deref(),
        Some("one")
    );
}

#[test]
fn run_limits_and_clock() {
    let found = schema(
        r#"<let name="s" value="2"/>
           <pattern id="a">
             <rule context="item">
               <let name="v" value="number(.) * $s"/>
               <assert test="$v &gt; 100"><value-of select="$v"/></assert>
             </rule>
           </pattern>"#,
    );
    let document = parse("<r><item>1</item><item>2</item></r>");
    let options = RunOptions::default();
    let spent = |budget: u64| {
        let mut steps = budget;
        let result = found.run_within(&document, &options, &mut steps);
        (result, steps)
    };

    let (result, left) = spent(PLENTY);
    let needed = PLENTY - left;
    let output = result.expect("runs");
    assert!(needed > 0);
    let (exact, left) = spent(needed);
    assert_eq!(exact.expect("exactly enough"), output);
    assert_eq!(left, 0);
    let (short, _) = spent(needed - 1);
    assert_eq!(
        short.expect_err("one short"),
        RunError::XPath(Error::StepBudget)
    );

    let mut shared = 2 * needed;
    for _ in 0..2 {
        found
            .run_within(&document, &options, &mut shared)
            .expect("runs");
    }
    assert_eq!(shared, 0);

    // The clock: read by a test, a let, a message or a rule context, and then required.
    let clocked = [
        r#"<pattern id="a"><rule context="item"><assert test="current-date() = current-date()">t</assert></rule></pattern>"#,
        r#"<let name="d" value="current-dateTime()"/><pattern id="a"/>"#,
        r#"<pattern id="a"><let name="d" value="implicit-timezone()"/></pattern>"#,
        r#"<pattern id="a"><rule context="item"><let name="d" value="current-time()"/></rule></pattern>"#,
        r#"<pattern id="a"><rule context="item[year-from-date(current-date()) &gt; 2000]"/></pattern>"#,
        r#"<pattern id="a"><rule context="item"><report test="true()"><value-of select="current-date()"/></report></rule></pattern>"#,
        r#"<pattern id="a"><rule context="item"><report test="true()"><name path=".[string(current-date())]"/></report></rule></pattern>"#,
    ];
    for body in clocked {
        let found = schema(body);
        assert!(found.reads_clock(), "{body}");
        let error = run_with(&found, "<r><item/></r>", &RunOptions::default())
            .expect_err("no clock supplied");
        assert!(
            matches!(error, RunError::XPath(Error::ClockNotSupplied(_))),
            "{body}: {error}"
        );
        run_with(&found, "<r><item/></r>", &clock()).unwrap_or_else(|e| panic!("{body}: {e}"));
    }
    assert!(!found.reads_clock());
    // A diagnostic is evaluated only for a finding, but its text counts for the flag.
    assert!(schema(
        r#"<pattern id="a"><rule context="item"><assert test="true()" diagnostics="d">t</assert></rule></pattern>
           <diagnostics><diagnostic id="d"><value-of select="current-date()"/></diagnostic></diagnostics>"#
    )
    .reads_clock());
    assert!(schema(
        r#"<pattern id="a"><rule context="item"><assert test="true()" properties="p">t</assert></rule></pattern>
           <properties><property id="p"><value-of select="current-date()"/></property></properties>"#
    )
    .reads_clock());

    let dated = schema(
        r#"<pattern id="a"><rule context="r"><report test="true()"><value-of select="year-from-date(current-date())"/></report></rule></pattern>"#,
    );
    assert_eq!(
        lines(&run_with(&dated, "<r/>", &clock()).expect("runs")),
        ["pattern a", "rule r", "report /r[1] 2026"]
    );
    let missing = run_with(&dated, "<r/>", &RunOptions::default()).expect_err("no date");
    assert_eq!(
        missing,
        RunError::XPath(Error::ClockNotSupplied("current-date"))
    );
    assert!(missing.to_string().contains("current-date"), "{missing}");

    // A dynamic error in a test is the run's error, not a missing finding.
    let failing = schema(
        r#"<pattern id="a"><rule context="r"><assert test="1 idiv 0 = 1">t</assert></rule></pattern>"#,
    );
    let error = run_with(&failing, "<r/>", &RunOptions::default()).expect_err("division by zero");
    assert_eq!(error, RunError::XPath(Error::DivisionByZero));
}

/// `u:gln` and `u:mod11` as the Peppol rules declare them.
const CHECK_DIGITS: &str = r#"
    <function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:gln" as="xs:boolean">
      <param name="val" />
      <variable name="length" select="string-length($val) - 1" />
      <variable name="digits"
        select="reverse(for $i in string-to-codepoints(substring($val, 0, $length + 1)) return $i - 48)" />
      <variable name="weightedSum"
        select="sum(for $i in (0 to $length - 1) return $digits[$i + 1] * (1 + ((($i + 1) mod 2) * 2)))" />
      <sequence select="(10 - ($weightedSum mod 10)) mod 10 = number(substring($val, $length + 1, 1))" />
    </function>
    <function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:mod11" as="xs:boolean">
      <param name="val" />
      <variable name="length" select="string-length($val) - 1" />
      <variable name="digits"
        select="reverse(for $i in string-to-codepoints(substring($val, 0, $length + 1)) return $i - 48)" />
      <variable name="weightedSum"
        select="sum(for $i in (0 to $length - 1) return $digits[$i + 1] * (($i mod 6) + 2))" />
      <sequence
        select="number($val) &gt; 0 and (11 - ($weightedSum mod 11)) mod 11 = number(substring($val, $length + 1, 1))" />
    </function>"#;

/// A schema that binds `prefix` to `urn:u` as `sch:ns` and `u` as `xmlns:u`, with `functions`
/// and `rules` as its content.
fn with_functions(prefix: &str, functions: &str, rules: &str) -> Schema {
    let body = format!(r#"<ns prefix="{prefix}" uri="urn:u"/>{functions}{rules}"#);
    schema_with(
        r#"xmlns:u="urn:u" xmlns:xs="http://www.w3.org/2001/XMLSchema""#,
        &body,
    )
}

/// The messages of the assertions that fail on a document holding the `n` elements `numbers`.
fn failing(schema: &Schema, numbers: &[&str]) -> Vec<String> {
    let items: String = numbers.iter().map(|n| format!("<n>{n}</n>")).collect();
    let output = run(schema, &format!("<r>{items}</r>"));
    let failed = output.entries.iter().filter_map(|entry| match entry {
        Entry::FailedAssert(found) => Some(found.text.clone()),
        _ => None,
    });
    failed.collect()
}

#[test]
fn embedded_function_runs_from_an_assert() {
    let rules = |prefix: &str| {
        format!(
            r#"<pattern id="p"><rule context="n">
                 <assert test="starts-with(., 'g') or {prefix}:gln(.)"><value-of select="."/></assert>
                 <assert test="not(starts-with(., 'g')) or {prefix}:mod11(substring(., 2))"><value-of select="."/></assert>
               </rule></pattern>"#
        )
    };
    // GLNs whose check digit holds and does not; mod-11 numbers (marked `g`) likewise.
    let numbers = ["5790000435944", "5790000435945", "g123455", "g123456", "g0"];
    for prefix in ["u", "w"] {
        let found = with_functions(prefix, CHECK_DIGITS, &rules(prefix));
        let by_function = failing(&found, &numbers);
        // The first assert is true for `g` numbers and the second for GLNs.
        assert_eq!(by_function, ["5790000435945", "g123456", "g0"], "{prefix}");
    }
    // A call finds its function by namespace, not by the prefix the declaration wrote.
    let renamed = CHECK_DIGITS.replace(
        r#"<function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:gln""#,
        r#"<function xmlns="http://www.w3.org/1999/XSL/Transform" xmlns:z="urn:u" name="z:gln""#,
    );
    let found = with_functions("w", &renamed, &rules("w"));
    assert_eq!(failing(&found, &["5790000435944"]), Vec::<String>::new());

    // A clock read inside a function body is the schema's.
    let today = r#"<function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:today" as="xs:integer">
          <sequence select="year-from-date(current-date())"/></function>"#;
    let rule = r#"<pattern id="p"><rule context="r"><report test="u:today() gt 2000">t</report></rule></pattern>"#;
    let clocked = with_functions("u", today, rule);
    assert!(clocked.reads_clock());
    assert!(!with_functions("u", CHECK_DIGITS, &rules("u")).reads_clock());
    let error = run_with(&clocked, "<r/>", &RunOptions::default()).expect_err("no clock");
    assert!(
        matches!(error, RunError::XPath(Error::ClockNotSupplied(_))),
        "{error}"
    );
    run_with(&clocked, "<r/>", &clock()).expect("runs with a clock");
}

/// `u:checkPIVAseIT` with `u:checkPIVA` and `u:addPIVA` as the Peppol rules declare them.
const ITALIAN_VAT: &str = r#"
    <function name="u:checkPIVAseIT" as="xs:boolean" xmlns="http://www.w3.org/1999/XSL/Transform">
      <param name="arg" as="xs:string" />
      <variable name="paese" select="substring($arg,1,2)" />
      <variable name="codice" select="substring($arg,3)" />
      <sequence select="if ( $paese = 'IT' or $paese = 'it' ) then
          ( if ( ( string-length($codice) = 11 ) and ( if (u:checkPIVA($codice)!=0) then false() else true() )) then true() else false() )
          else true()" />
    </function>
    <function name="u:checkPIVA" as="xs:integer" xmlns="http://www.w3.org/1999/XSL/Transform">
      <param name="arg" as="xs:string?" />
      <sequence select="if (not($arg castable as xs:integer)) then 1 else ( u:addPIVA($arg,xs:integer(0)) mod 10 )" />
    </function>
    <function name="u:addPIVA" as="xs:integer" xmlns="http://www.w3.org/1999/XSL/Transform">
      <param name="arg" as="xs:string" />
      <param name="pari" as="xs:integer" />
      <variable name="tappo" select="if (not($arg castable as xs:integer)) then 0 else 1" />
      <variable name="mapper"
        select="if ($tappo = 0) then 0 else ( if ($pari = 1)
          then ( xs:integer(substring('0246813579', ( xs:integer(substring($arg,1,1)) +1 ) ,1)) )
          else ( xs:integer(substring($arg,1,1) ) ) )" />
      <sequence select="if ($tappo = 0) then $mapper else ( xs:integer($mapper) + u:addPIVA(substring(xs:string($arg),2), (if($pari=0) then 1 else 0) ) )" />
    </function>"#;

#[test]
fn embedded_functions_call_each_other() {
    let rule = |argument: &str| {
        format!(
            r#"<pattern id="p"><rule context="n"><assert test="u:checkPIVAseIT({argument})"><value-of select="."/></assert></rule></pattern>"#
        )
    };
    let found = with_functions("u", ITALIAN_VAT, &rule("string(.)"));
    // The check digit holds, is changed, and a number of another country is not checked.
    let numbers = ["IT00743110157", "IT00743110158", "DE00743110158", "ITabc"];
    assert_eq!(failing(&found, &numbers), ["IT00743110158", "ITabc"]);

    // An integer is not a string under the declared parameter type.
    let mistyped = with_functions("u", ITALIAN_VAT, &rule("1"));
    let error = run_with(&mistyped, "<r><n/></r>", &RunOptions::default()).expect_err("mistyped");
    assert!(
        matches!(&error, RunError::Function(inner) if inner.code() == Some("XPTY0004")),
        "{error}"
    );
}

#[test]
fn embedded_function_refusals_at_run() {
    let rules = r#"<pattern id="p"><rule context="r"><assert test="u:{name}(1)">t</assert></rule></pattern>"#;
    let functions = r#"
        <function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:forever">
          <param name="n"/><sequence select="u:forever($n)"/></function>
        <function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:sum">
          <param name="n"/>
          <sequence select="if ($n = 0) then 0 else $n + u:sum($n - 1)"/></function>"#;
    let endless = with_functions("u", functions, &rules.replace("{name}", "forever"));
    let error = run_with(&endless, "<r/>", &RunOptions::default()).expect_err("endless");
    assert!(
        matches!(
            &error,
            RunError::Function(notar_xslt::RunError::CallDepth { .. })
        ),
        "{error}"
    );

    // A call that needs more steps than are left ends the run on the step budget.
    let counting = with_functions(
        "u",
        functions,
        &rules.replace("{name}", "sum").replace("(1)", "(50)"),
    );
    let document = parse("<r/>");
    let mut plenty = PLENTY;
    counting
        .run_within(&document, &RunOptions::default(), &mut plenty)
        .expect("runs");
    let needed = PLENTY - plenty;
    let mut short = needed - 1;
    let error = counting
        .run_within(&document, &RunOptions::default(), &mut short)
        .expect_err("one step short");
    assert_eq!(error, RunError::XPath(Error::StepBudget));
}

#[test]
fn call_depth_and_tree_limits_come_from_the_options() {
    let rules =
        r#"<pattern id="p"><rule context="r"><assert test="u:{name}">t</assert></rule></pattern>"#;
    let functions = r#"
        <function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:sum">
          <param name="n"/>
          <sequence select="if ($n = 0) then 0 else $n + u:sum($n - 1)"/></function>
        <function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:tree">
          <variable name="t"><a xmlns=""/><a xmlns=""/><a xmlns=""/><a xmlns=""/><a xmlns=""/><a xmlns=""/></variable>
          <sequence select="count($t/a) = 6"/></function>"#;

    let deep = with_functions("u", functions, &rules.replace("{name}", "sum(50) gt 0"));
    run_with(&deep, "<r/>", &RunOptions::default()).expect("runs at the default depth");
    let shallow = RunOptions {
        max_call_depth: Some(3),
        ..RunOptions::default()
    };
    let error = run_with(&deep, "<r/>", &shallow).expect_err("deeper than 3");
    assert!(
        matches!(
            &error,
            RunError::Function(notar_xslt::RunError::CallDepth { maximum: 3 })
        ),
        "{error}"
    );

    let building = with_functions("u", functions, &rules.replace("{name}", "tree()"));
    run_with(&building, "<r/>", &RunOptions::default()).expect("runs at the default limit");
    let small = RunOptions {
        max_nodes: Some(4),
        ..RunOptions::default()
    };
    let error = run_with(&building, "<r/>", &small).expect_err("more than 4 nodes");
    assert!(
        matches!(
            &error,
            RunError::Function(notar_xslt::RunError::Tree(notar_xml::Error::Limit { .. }))
        ),
        "{error}"
    );
}

type Calls = Arc<Mutex<Vec<(String, Option<String>)>>>;

/// Serves `files` by name, joining an href to the directory of the base it comes with, and
/// records every (href, base) it is asked.
fn file_set(files: &[(&str, &str)]) -> (Resolver, Calls) {
    let calls = Calls::default();
    let files: Vec<(String, Arc<Document>)> = files
        .iter()
        .map(|(name, text)| ((*name).to_owned(), Arc::new(parse(text))))
        .collect();
    let seen = Arc::clone(&calls);
    let resolver: Resolver = Arc::new(move |href: &str, base: Option<&str>| {
        seen.lock()
            .unwrap()
            .push((href.to_owned(), base.map(str::to_owned)));
        let mut parts: Vec<&str> = base.unwrap_or_default().split('/').collect();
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
    (resolver, calls)
}

fn with_resolver(resolver: &Resolver) -> RunOptions {
    RunOptions {
        resolver: Some(Arc::clone(resolver)),
        ..RunOptions::default()
    }
}

/// Three rules and a function look codes up in `codes.xml`.
fn code_lookups() -> Schema {
    schema_at(
        "rules/main.sch",
        r#"<ns prefix="u" uri="urn:u"/>
           <function xmlns="http://www.w3.org/1999/XSL/Transform" name="u:listed">
             <param name="c"/><sequence select="document('codes.xml')//c = $c"/></function>
           <pattern id="p">
             <rule context="a"><assert test="document('codes.xml')//c = string(.)">a</assert></rule>
             <rule context="b"><assert test="document('codes.xml')//c = string(.)">b</assert></rule>
             <rule context="d"><assert test="u:listed(string(.))">d</assert></rule>
           </pattern>"#,
    )
}

fn failed_texts(output: &SchematronOutput) -> Vec<&str> {
    output
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::FailedAssert(found) => Some(found.text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn document_call_reads_from_the_resolver() {
    let found = code_lookups();
    let document = "<r><a>X</a><b>X</b><d>X</d></r>";
    let (listing_x, calls) = file_set(&[("rules/codes.xml", "<l><c>X</c></l>")]);
    let output =
        run_with(&found, document, &with_resolver(&listing_x)).expect("runs with a resolver");
    assert_eq!(failed_texts(&output), Vec::<&str>::new());
    // Once per href, with the href as written and the base of the schema document.
    assert_eq!(
        *calls.lock().unwrap(),
        [("codes.xml".to_owned(), Some("rules/main.sch".to_owned()))]
    );

    let (listing_y, _) = file_set(&[("rules/codes.xml", "<l><c>Y</c></l>")]);
    let output = run_with(&found, document, &with_resolver(&listing_y)).expect("runs");
    assert_eq!(failed_texts(&output), ["a", "b", "d"]);
}

#[test]
fn document_call_outside_the_file_set_fails() {
    let rule = |name: &str| {
        let test = format!("document({name})//c = 'X'");
        schema_at(
            "rules/main.sch",
            &format!(
                r#"<pattern id="p"><rule context="a"><assert test="{test}">a</assert></rule></pattern>"#
            ),
        )
    };
    let names = [
        "'other.xml'",
        "'../codes.xml'",
        "'/etc/passwd'",
        "'http://example.org/codes.xml'",
        "concat('oth', 'er.xml')",
    ];
    for name in names {
        let (resolver, calls) = file_set(&[("rules/codes.xml", "<l><c>X</c></l>")]);
        let error = run_with(&rule(name), "<r><a/></r>", &with_resolver(&resolver))
            .expect_err("no such document");
        assert!(
            matches!(&error, RunError::Function(inner) if inner.code() == Some("FODC0002")),
            "{name}: {error}"
        );
        let asked: Vec<String> = calls
            .lock()
            .unwrap()
            .iter()
            .map(|(href, _)| href.clone())
            .collect();
        assert_eq!(asked.len(), 1, "{name}");
    }
    let (resolver, calls) = file_set(&[]);
    let error = run_with(
        &rule("'../codes.xml'"),
        "<r><a/></r>",
        &with_resolver(&resolver),
    )
    .expect_err("not found");
    assert!(matches!(&error, RunError::Function(_)), "{error}");
    assert_eq!(calls.lock().unwrap()[0].0, "../codes.xml");

    // Without a resolver every call fails.
    let error = run_with(&rule("'codes.xml'"), "<r><a/></r>", &RunOptions::default())
        .expect_err("no resolver");
    assert!(
        matches!(&error, RunError::Function(inner) if inner.code() == Some("FODC0002")),
        "{error}"
    );
}
