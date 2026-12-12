//! Running compiled stylesheets over input trees.

use std::sync::{Arc, Mutex};

use notar_xml::{Document, NodeId, canonicalize, serialize};
use notar_xpath::Atomic;
use notar_xslt::{Name, RunError, RunOptions, Stylesheet};

fn parsed(xml: &str) -> Document {
    notar_xml::parse(xml.as_bytes(), &notar_xml::Options::default()).expect(xml)
}

/// The stylesheet of the declarations `body`, with the prefixes `xsl`, `xs` and `p`.
fn compiled(body: &str) -> Stylesheet {
    let text = format!(
        r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p">{body}</xsl:stylesheet>"#
    );
    Stylesheet::compile(&parsed(&text)).unwrap_or_else(|errors| panic!("{body}\n{errors:?}"))
}

fn run(body: &str, input: &str) -> Result<Document, RunError> {
    compiled(body).run(&parsed(input), &RunOptions::default())
}

fn canonical(document: &Document) -> String {
    canonicalize(document, |_, _| true)
}

#[track_caller]
fn output(body: &str, input: &str) -> String {
    canonical(&run(body, input).unwrap_or_else(|error| panic!("{body}\n{error}")))
}

/// The error code a run of `body` over `input` ends with.
#[track_caller]
fn code(body: &str, input: &str) -> &'static str {
    let error = run(body, input).expect_err(body);
    error.code().unwrap_or_else(|| panic!("{body}\n{error}"))
}

/// A stylesheet whose only rule, for the document node, holds `content`.
fn main(content: &str) -> String {
    format!(r#"<xsl:template match="/">{content}</xsl:template>"#)
}

#[test]
fn execute_template_selection() {
    let rules = r##"
        <xsl:template match="/">
          <out><xsl:apply-templates/><m><xsl:apply-templates select="r/*" mode="m"/></m></out>
        </xsl:template>
        <xsl:template match="r"><xsl:apply-templates/></xsl:template>
        <xsl:template match="a" priority="2"><high/></xsl:template>
        <xsl:template match="a" priority="1"><low/></xsl:template>
        <xsl:template match="b[1]"><first/></xsl:template>
        <xsl:template match="b"><other/></xsl:template>
        <xsl:template match="c" mode="#default m"><earlier/></xsl:template>
        <xsl:template match="c"><later/></xsl:template>
        <xsl:template match="d" mode="#all"><all/></xsl:template>
        <xsl:template match="e" mode="m"><e><xsl:apply-templates mode="#current"/></e></xsl:template>
        <xsl:template match="f"><f-default/></xsl:template>
        <xsl:template match="f" mode="m"><f-m/></xsl:template>
        <xsl:template match="g[1 div 0]" priority="9"><never/></xsl:template>
        <xsl:template match="g[number(2)]" priority="8"><never/></xsl:template>
        <xsl:template match="g[number(1)][2.5]" priority="7"><never/></xsl:template>
        <xsl:template match="g"><fallback/></xsl:template>
    "##;
    assert_eq!(
        output(rules, "<r><a/><b/><b/><c/><d/><e><f/></e><g/></r>"),
        "<out><high></high><first></first><other></other><later></later><all></all>\
         <f-default></f-default><fallback></fallback>\
         <m><earlier></earlier><all></all><e><f-m></f-m></e></m></out>"
    );
}

#[test]
fn ties_are_counted_only_among_equal_priorities() {
    let counted = |templates: &str| {
        let body = main("<o><xsl:apply-templates select=\"r/a\"/></o>") + templates;
        let (result, ties) = compiled(&body)
            .run_counting_ties(&parsed("<r><a/></r>"), &RunOptions::default())
            .expect(templates);
        (canonical(&result), ties)
    };
    let template = |pattern: &str, name: &str| {
        format!(r#"<xsl:template match="{pattern}"><{name}/></xsl:template>"#)
    };
    let tied = ["x", "y", "z"].map(|name| template("a", name)).concat();
    assert_eq!(counted(&tied), ("<o><z></z></o>".into(), 1));
    let ranked = template("a", "x") + &template("r/a", "y") + &template("*", "z");
    assert_eq!(counted(&ranked), ("<o><y></y></o>".into(), 0));
    let union = template("a[1] | a[true()]", "x");
    assert_eq!(counted(&union), ("<o><x></x></o>".into(), 0));
    // The second of the equal priority does not match the node.
    let one = template("a[@n]", "x") + &template("a[true()]", "y");
    assert_eq!(counted(&one), ("<o><y></y></o>".into(), 0));
}

#[test]
fn execute_template_selection_by_pattern_form() {
    let rules = r#"
        <xsl:variable name="chosen" select="//k[2]"/>
        <xsl:template match="/"><o><xsl:apply-templates select="//k | //@n"/></o></xsl:template>
        <xsl:template match="k"><k/></xsl:template>
        <xsl:template match="/r/k"><top/></xsl:template>
        <xsl:template match="r//x/k"><deep/></xsl:template>
        <xsl:template match="(k | z)[4]/k" priority="2"><group/></xsl:template>
        <xsl:template match="$chosen" priority="3"><variable/></xsl:template>
        <xsl:template match="k[@n][last()]" priority="1"><last/></xsl:template>
        <xsl:template match="root()//@n"><at/></xsl:template>
    "#;
    assert_eq!(
        output(
            rules,
            "<r><k/><k/><x><y><k/></y><k/></x><z/><k><k/></k><k n='1'/></r>"
        ),
        "<o><top></top><variable></variable><k></k><deep></deep><top></top><group></group>\
         <last></last><at></at></o>"
    );
}

#[test]
fn execute_builtin_and_next_match() {
    let input = "<r a='1'>x<!--c--><?p d?><s>y</s></r>";
    assert_eq!(output("", input), "xy");
    assert_eq!(
        output(&main(r#"<xsl:apply-templates select="r/@a"/>"#), input),
        "1"
    );
    // A built-in rule hands the parameters on, in the mode it was reached in.
    let passed = r#"
        <xsl:template match="/">
          <xsl:apply-templates mode="m"><xsl:with-param name="v" select="'given'"/></xsl:apply-templates>
        </xsl:template>
        <xsl:template match="s" mode="m">
          <xsl:param name="v" select="'default'"/><got v="{$v}"/>
        </xsl:template>
    "#;
    assert_eq!(output(passed, input), r#"x<got v="given"></got>"#);
    let chain = r##"
        <xsl:template match="/"><o><xsl:apply-templates select="r/s" mode="k"/></o></xsl:template>
        <xsl:template match="s" mode="k" priority="1">
          <xsl:param name="seen" as="xs:string*"/>
          <seen><xsl:value-of select="$seen" separator="/"/></seen>
          <xsl:next-match/>
        </xsl:template>
        <xsl:template match="s" mode="k" priority="3">
          <xsl:next-match><xsl:with-param name="seen" as="xs:string*" select="'three'"/></xsl:next-match>
        </xsl:template>
        <xsl:template match="s" mode="k" priority="2">
          <xsl:param name="seen" as="xs:string*"/>
          <xsl:next-match>
            <xsl:with-param name="seen" as="xs:string*" select="$seen, 'two'"/>
          </xsl:next-match>
        </xsl:template>
        <xsl:template match="text()" mode="#all" priority="-10"><t/></xsl:template>
    "##;
    assert_eq!(output(chain, input), "<o><seen>three/two</seen><t></t></o>");
    // One rule for a union with a priority of its own is not its own next match.
    let union = r#"
        <xsl:template match="s | *[1]" priority="1"><u/><xsl:next-match/></xsl:template>
        <xsl:template match="r"><xsl:apply-templates select="s"/></xsl:template>
    "#;
    assert_eq!(output(union, "<r><s/></r>"), "<u></u><u></u>");
    let inside = r#"<xsl:template match="/">
        <xsl:for-each select="*"><xsl:next-match/></xsl:for-each>
    </xsl:template>"#;
    assert_eq!(code(inside, input), "XTDE0560");
}

#[test]
fn execute_params_and_variables() {
    let sheet = r#"
        <xsl:param name="supplied" select="'default'"/>
        <xsl:param name="kept" select="concat($later, '!')"/>
        <xsl:variable name="g" select="'global'"/>
        <xsl:variable name="later" select="'late'"/>
        <xsl:variable name="tree"><x/></xsl:variable>
        <xsl:template name="show">
          <xsl:param name="a" select="'A'"/>
          <xsl:param name="b"><x>B</x></xsl:param>
          <xsl:param name="n" as="xs:integer" select="7"/>
          <xsl:param name="e"/>
          <show a="{$a}" b="{$b}" e="{$e}" g="{$g}" n="{$n instance of xs:integer} {$n}"/>
        </xsl:template>
        <xsl:template match="/">
          <o s="{$supplied}" k="{$kept}" once="{$tree/x is $tree/x}">
            <xsl:variable name="g" select="'local'"/>
            <xsl:call-template name="show"/>
            <xsl:call-template name="show">
              <xsl:with-param name="a" select="$g"/>
              <xsl:with-param name="n" select="r/@n"/>
            </xsl:call-template>
            <xsl:if test="true()"><xsl:variable name="g" select="'inner'"/><in g="{$g}"/></xsl:if>
            <after g="{$g}"/>
            <xsl:apply-templates select="r"/>
          </o>
        </xsl:template>
        <xsl:template match="r[$g = 'global']"><matched g="{$g}"/></xsl:template>
    "#;
    let mut options = RunOptions::default();
    let supplied = Name {
        namespace: None,
        local: "supplied".to_owned(),
    };
    options
        .parameters
        .insert(supplied, vec![Atomic::String("given".into())]);
    let result = compiled(sheet).run(&parsed("<r n='12'/>"), &options);
    assert_eq!(
        canonical(&result.expect("a result")),
        r#"<o k="late!" once="true" s="given"><show a="A" b="B" e="" g="global" n="true 7"></show><show a="local" b="B" e="" g="global" n="true 12"></show><in g="inner"></in><after g="local"></after><matched g="global"></matched></o>"#
    );

    let typed =
        r#"<xsl:template name="t"><xsl:param name="n" as="xs:integer" select="1"/></xsl:template>"#;
    for argument in ["'x'", "r/@n", "(1, 2)"] {
        let call = format!(
            r#"<xsl:call-template name="t"><xsl:with-param name="n" select="{argument}"/></xsl:call-template>"#
        );
        let sheet = format!("{typed}{}", main(&call));
        assert_eq!(code(&sheet, "<r n='x'/>"), "XTTE0590", "{argument}");
    }
    for declaration in [
        r#"<xsl:variable name="v" as="xs:integer" select="'x'"/>"#,
        r#"<xsl:variable name="v" as="element()">text</xsl:variable>"#,
    ] {
        assert_eq!(code(&main(declaration), "<r/>"), "XTTE0570");
        assert_eq!(code(declaration, "<r/>"), "XTTE0570");
    }
    let default = r#"<xsl:template match="/"><xsl:param name="n" as="xs:integer" select="'x'"/></xsl:template>"#;
    assert_eq!(code(default, "<r/>"), "XTTE0570");
    let circle = r#"<xsl:variable name="a" select="$b"/><xsl:variable name="b" select="$a"/>"#;
    assert_eq!(code(circle, "<r/>"), "XTDE0640");
    // A global whose content needs a later one is retried from a clean state.
    let through = r#"
        <xsl:variable name="first">
          <xsl:variable name="late" select="'local'"/>
          <xsl:call-template name="read"/>
        </xsl:variable>
        <xsl:template name="read"><xsl:value-of select="$late"/></xsl:template>
        <xsl:variable name="late" select="'global'"/>
        <xsl:template match="/"><o v="{$first}"/></xsl:template>
    "#;
    assert_eq!(output(through, "<r/>"), r#"<o v="global"></o>"#);
}

#[test]
fn execute_temporary_trees() {
    let sheet = r#"
        <xsl:variable name="doc"><a><b>1</b><xsl:comment>made</xsl:comment></a><d/></xsl:variable>
        <xsl:variable name="el" as="element()?"><e><f/></e></xsl:variable>
        <xsl:variable name="str" as="xs:string"><xsl:value-of select="'s'"/></xsl:variable>
        <xsl:variable name="blank" as="xs:string"><xsl:value-of select="''"/></xsl:variable>
        <xsl:variable name="none"/>
        <xsl:template match="/">
          <xsl:variable name="src" select="r"/>
          <xsl:variable name="v" as="node()*">
            <xsl:for-each select="r"><xsl:sequence select="node()"/></xsl:for-each>
          </xsl:variable>
          <xsl:variable name="again"><xsl:sequence select="$doc, $v"/></xsl:variable>
          <o>
            <doc b="{$doc/a/b}" kind="{$doc instance of document-node()}" n="{count($doc/*)}"/>
            <el parent="{count($el/..)}" root="{root($el/f) is $el}"/>
            <str e="{string-length($blank)}" none="{$none instance of xs:string}" v="{$str}"/>
            <ref same="{$v[1] is $src/x[1]}"/>
            <order first="{($el | $doc)[1] is $doc}"/>
            <copied comments="{count($again//comment())}" same="{$again/x is $src/x}"/>
            <copy><xsl:sequence select="$doc, $el, $v"/></copy>
          </o>
        </xsl:template>
    "#;
    let result = run(
        sheet,
        "<r><x>1</x><!--k--><?pi d?><y p:a='2' xmlns:p='urn:y'/></r>",
    )
    .expect("a result");
    assert_eq!(
        canonical(&result),
        "<o><doc b=\"1\" kind=\"true\" n=\"2\"></doc><el parent=\"0\" root=\"true\"></el>\
         <str e=\"0\" none=\"true\" v=\"s\"></str><ref same=\"true\"></ref>\
         <order first=\"true\"></order><copied comments=\"2\" same=\"false\"></copied>\
         <copy><a><b>1</b></a><d></d><e><f></f></e><x>1</x><?pi d?>\
         <y xmlns:p=\"urn:y\" p:a=\"2\"></y></copy></o>"
    );
    let written = serialize(&result);
    assert!(written.contains("<!--made-->"), "{written}");
    assert!(written.contains("<!--k-->"), "{written}");

    let slash = r#"
        <xsl:variable name="el" as="element()"><e><f/></e></xsl:variable>
        <xsl:template match="/">
          <xsl:for-each select="$el/f"><xsl:value-of select="/"/></xsl:for-each>
        </xsl:template>
    "#;
    assert_eq!(code(slash, "<r/>"), "XPDY0050");
}

#[test]
fn execute_instructions() {
    let content = r#"
        <o>
          <xsl:for-each select="r/i">
            <xsl:choose>
              <xsl:when test="position() = 1"><first of="{last()}"/></xsl:when>
              <xsl:when test="position() = last()"><last/></xsl:when>
              <xsl:otherwise><mid at="{position()}"/></xsl:otherwise>
            </xsl:choose>
            <xsl:if test=". = 'b'"><b/></xsl:if>
          </xsl:for-each>
          <v all="{r/i}-{()}" text="{r/i/text()}"><xsl:value-of select="r/i"/></v>
          <w><xsl:value-of select="r/i" separator="{'/'}"/></w>
          <c><xsl:value-of><xsl:sequence select="1, 2"/>x</xsl:value-of></c>
          <t><xsl:sequence select="1, 2"/><xsl:sequence select="3"/><xsl:text/><xsl:sequence select="4"/><xsl:text> </xsl:text></t>
          <e>
            <xsl:attribute name="p:a" select="1, 2"/>
            <xsl:attribute name="b"><xsl:value-of select="'x'"/><xsl:sequence select="'y', 'z'"/></xsl:attribute>
            <xsl:attribute name="{concat('c', 'd')}">  v </xsl:attribute>
          </e>
          <xsl:sequence select="r/i[1]"/>
        </o>
    "#;
    let input = "<r><i>a</i><i>b</i><i>c</i><i>d</i></r>";
    assert_eq!(
        output(&main(content), input),
        "<o><first of=\"4\"></first><mid at=\"2\"></mid><b></b><mid at=\"3\"></mid><last></last>\
         <v all=\"a b c d-\" text=\"abcd\">a b c d</v><w>a/b/c/d</w><c>12x</c><t>1 2 34 </t>\
         <e xmlns:p=\"urn:p\" b=\"xyz\" cd=\"  v \" p:a=\"1 2\"></e><i>a</i></o>"
    );
    let comment = main(r#"<k><xsl:comment>a--<xsl:value-of select="'b-'"/></xsl:comment></k>"#);
    let written = serialize(&run(&comment, "<r/>").expect("a result"));
    assert!(written.ends_with("<!--a- -b- --></k>"), "{written}");
}

/// The number of namespace declarations of each element, in document order.
fn declarations(document: &Document) -> Vec<usize> {
    let mut found = Vec::new();
    let mut pending: Vec<NodeId> = vec![document.root()];
    while let Some(node) = pending.pop() {
        if document.name(node).is_some() {
            found.push(document.namespace_declarations(node).count());
        }
        let children: Vec<NodeId> = document.children(node).collect();
        pending.extend(children.into_iter().rev());
    }
    found
}

#[test]
fn execute_literal_result_elements() {
    let content = r#"
        <svrl:schematron-output xmlns:svrl="urn:svrl" title="t">
          <svrl:failed-assert id="{r/@id}-{1 + 1}" test="{{x}}"><svrl:text>no</svrl:text></svrl:failed-assert>
          <e>
            <xsl:attribute name="q:b" xmlns:q="urn:q" select="1"/>
            <xsl:attribute name="z:b" xmlns:z="urn:q" select="2"/>
            <xsl:attribute name="xml:lang">de</xsl:attribute>
          </e>
        </svrl:schematron-output>
    "#;
    let result = run(&main(content), "<r id='i'/>").expect("a result");
    assert_eq!(
        canonical(&result),
        "<svrl:schematron-output xmlns:svrl=\"urn:svrl\" title=\"t\">\
         <svrl:failed-assert id=\"i-2\" test=\"{x}\"><svrl:text>no</svrl:text></svrl:failed-assert>\
         <e xmlns:q=\"urn:q\" xml:lang=\"de\" q:b=\"2\"></e></svrl:schematron-output>"
    );
    // `p`, `svrl` and `xs` on the document element; `q` and `z` on the one element using them.
    assert_eq!(declarations(&result), [3, 0, 0, 2]);

    let add = r#"<xsl:attribute name="a" select="1"/>"#;
    for content in [
        format!("<e><c/>{add}</e>"),
        format!("<e>text{add}</e>"),
        format!(r#"<e><xsl:sequence select="1"/>{add}</e>"#),
    ] {
        assert_eq!(code(&main(&content), "<r/>"), "XTDE0410", "{content}");
    }
    assert_eq!(code(&main(add), "<r/>"), "XTDE0420");
    let variable = format!(r#"<xsl:variable name="v">{add}</xsl:variable>"#);
    assert_eq!(code(&main(&variable), "<r/>"), "XTDE0420");
    for (name, expected) in [
        ("{'a b'}", "XTDE0850"),
        ("{''}", "XTDE0850"),
        ("{'1a'}", "XTDE0850"),
        ("{'a:b:c'}", "XTDE0850"),
        ("xmlns", "XTDE0855"),
        ("zz:a", "XTDE0860"),
    ] {
        let content = format!(r#"<e><xsl:attribute name="{name}"/></e>"#);
        assert_eq!(code(&main(&content), "<r/>"), expected, "{name}");
    }
}

#[test]
fn execute_number() {
    let sheet = r##"
        <xsl:template match="/"><o><xsl:apply-templates select="//node() | //@*" mode="n"/></o></xsl:template>
        <xsl:template match="node() | @*" mode="n">
          <n><xsl:number/>|<xsl:number count="node()"/>|<xsl:number count="*" level="multiple"/>|<xsl:number count="b"/></n>
        </xsl:template>
    "##;
    let numbers = [
        "1|1|1|",      // r
        "1|1|1.1|",    // a
        "1|1|1.1|",    // its attribute
        "1|2|1|",      // text
        "1|3|1|",      // comment
        "1|4|1.2|1",   // b
        "2|5|1.3|",    // a
        "2|6|1.4|2",   // b
        "1|1|1.4.1|2", // a in b
        "2|2|1.4.2|2", // a in b
    ];
    let expected: String = numbers.iter().map(|n| format!("<n>{n}</n>")).collect();
    assert_eq!(
        output(sheet, "<r><a x='1'/>t<!--c--><b/><a/><b><a/><a/></b></r>"),
        format!("<o>{expected}</o>")
    );
    let atomic = main(r#"<xsl:for-each select="1"><xsl:number/></xsl:for-each>"#);
    assert_eq!(code(&atomic, "<r/>"), "XTTE0990");
}

fn nested(depth: usize) -> String {
    format!("{}t{}", "<a>".repeat(depth), "</a>".repeat(depth))
}

/// Runs `check` on a thread with the 2 MiB stack a test thread has by default.
fn on_test_stack(check: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(check)
        .expect("a thread")
        .join()
        .expect("the check passes");
}

#[test]
fn execute_limits_bound_the_call_depth() {
    on_test_stack(|| {
        let maximum = RunOptions::default().max_call_depth;
        // One call level with the deepest instructions the compiler takes around the next.
        let deep = |open: &str, close: &str| {
            format!(
                r#"<xsl:template name="f">{}<xsl:call-template name="f"/>{}</xsl:template>
                   <xsl:template match="/"><xsl:call-template name="f"/></xsl:template>"#,
                open.repeat(90),
                close.repeat(90)
            )
        };
        let endless = [
            r#"<xsl:template name="f"><xsl:call-template name="f"/></xsl:template>
               <xsl:template match="/"><xsl:call-template name="f"/></xsl:template>"#
                .to_owned(),
            r#"<xsl:template match="/"><xsl:apply-templates select="."/></xsl:template>"#.to_owned(),
            r#"<xsl:template name="f"><e><xsl:if test="true()"><xsl:variable name="v">
                 <xsl:for-each select="."><xsl:call-template name="f"/></xsl:for-each>
               </xsl:variable></xsl:if></e></xsl:template>
               <xsl:template match="/"><xsl:call-template name="f"/></xsl:template>"#
                .to_owned(),
            r#"<xsl:template match="/">
                 <e><xsl:attribute name="a"><xsl:apply-templates select="."/></xsl:attribute></e>
               </xsl:template>"#
                .to_owned(),
            deep("<e>", "</e>"),
            deep(r#"<xsl:if test="1">"#, "</xsl:if>"),
            deep(r#"<xsl:for-each select=".">"#, "</xsl:for-each>"),
            deep(r#"<xsl:variable name="v">"#, "</xsl:variable>"),
            r#"<xsl:variable name="g"><xsl:call-template name="f"/></xsl:variable>
               <xsl:template name="f"><xsl:value-of><xsl:call-template name="f"/></xsl:value-of></xsl:template>"#
                .to_owned(),
        ];
        for sheet in endless {
            let error = run(&sheet, "<r/>").expect_err(&sheet);
            assert!(
                matches!(error, RunError::CallDepth { maximum: m } if m == maximum),
                "{sheet}\n{error}"
            );
        }
        // Built-in rules take one level per level of the input.
        assert_eq!(output("", &nested(50)), "t");
        let deeper = run("", &nested(maximum as usize));
        assert!(matches!(deeper, Err(RunError::CallDepth { .. })));
    });
}

#[test]
fn execute_limits_share_one_step_budget() {
    let items = format!("<r>{}</r>", "<i/>".repeat(1000));
    let input = parsed(&items);
    let constant = compiled(&main(r#"<xsl:for-each select="r/i"><x/></xsl:for-each>"#));
    let counted = compiled(&main(
        r#"<xsl:for-each select="r/i"><x n="{count(1 to 20)}"/></xsl:for-each>"#,
    ));
    let run = |sheet: &Stylesheet, budget| {
        let mut options = RunOptions::default();
        options.step_budget = budget;
        match sheet.run(&input, &options) {
            Ok(_) => true,
            Err(RunError::StepBudget { maximum }) => {
                assert_eq!(maximum, budget);
                false
            }
            Err(error) => panic!("{error}"),
        }
    };
    // The smallest budget a run succeeds with.
    let needed = |sheet: &Stylesheet| {
        let (mut low, mut high) = (0, 1_000_000);
        while low < high {
            let middle = (low + high) / 2;
            if run(sheet, middle) {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        low
    };
    assert!(!run(&constant, 100));
    let (without, with) = (needed(&constant), needed(&counted));
    assert!(without >= 2000, "{without}");
    assert!(with >= without + 20_000, "{with} after {without}");
    for _ in 0..2 {
        assert!(run(&counted, with));
        assert!(!run(&counted, with - 1));
    }
}

#[test]
fn run_within_leaves_the_unspent_budget() {
    let input = parsed("<r/>");
    let body = main(r#"<o n="{count(1 to 20)}"/>"#);
    let (sheet, needed) = (compiled(&body), steps_needed(&body));
    let options = RunOptions::default();

    let mut steps = 2 * needed + 5;
    sheet.run_within(&input, &options, &mut steps).expect("one");
    assert_eq!(steps, needed + 5);
    sheet.run_within(&input, &options, &mut steps).expect("two");
    assert_eq!(steps, 5);

    let mut steps = 2 * needed - 1;
    sheet.run_within(&input, &options, &mut steps).expect("one");
    assert_eq!(
        sheet.run_within(&input, &options, &mut steps).err(),
        Some(RunError::StepBudget {
            maximum: needed - 1
        })
    );

    // A failed run has spent its steps too.
    let failing = compiled(&main(r#"<o n="{count(1 to 20)}" e="{1 idiv 0}"/>"#));
    let mut steps = 1000;
    let error = failing.run_within(&input, &options, &mut steps);
    assert_eq!(error.err().and_then(|e| e.code()), Some("FOAR0001"));
    assert!(steps <= 980, "{steps}");
}

#[test]
fn execute_limits_report_errors_by_code() {
    for (content, expected) in [
        (
            r#"<xsl:for-each select="1"><xsl:value-of select="a"/></xsl:for-each>"#,
            "XPTY0020",
        ),
        (
            r#"<xsl:for-each select="1"><xsl:apply-templates/></xsl:for-each>"#,
            "XTTE0510",
        ),
        (r#"<xsl:apply-templates select="1"/>"#, "XTTE0520"),
        (r#"<xsl:value-of select="1 div 0"/>"#, "FOAR0001"),
    ] {
        assert_eq!(code(&main(content), "<r/>"), expected, "{content}");
    }
    let mut options = RunOptions::default();
    options.max_nodes = 10;
    let sheet = compiled(&main(
        r#"<xsl:for-each select="1 to 20"><x/></xsl:for-each>"#,
    ));
    let error = sheet.run(&parsed("<r/>"), &options);
    assert!(matches!(error, Err(RunError::Tree(_))), "{error:?}");
}

#[test]
fn execute_shared_stylesheet() {
    let sheet = compiled(
        r#"<xsl:variable name="count" select="count(//i)"/>
           <xsl:template match="/">
             <o n="{$count}"><xsl:variable name="t"><xsl:apply-templates/></xsl:variable>
               <xsl:sequence select="$t"/></o>
           </xsl:template>
           <xsl:template match="i"><v><xsl:value-of select="."/></v></xsl:template>"#,
    );
    let inputs = [
        parsed(&format!("<r>{}</r>", "<i>a</i>".repeat(200))),
        parsed("<r><i>b</i><i>c</i></r>"),
    ];
    let run =
        |input: &Document| canonical(&sheet.run(input, &RunOptions::default()).expect("a result"));
    let sequential = inputs.each_ref().map(run);
    assert_ne!(sequential[0], sequential[1]);
    for _ in 0..20 {
        let concurrent = std::thread::scope(|scope| {
            inputs
                .each_ref()
                .map(|input| scope.spawn(move || run(input)))
                .map(|thread| thread.join().expect("a run"))
        });
        assert_eq!(concurrent, sequential);
    }
}

/// The smallest step budget a run of `body` succeeds with.
fn steps_needed(body: &str) -> u64 {
    let stylesheet = compiled(body);
    let input = parsed("<r/>");
    let mut options = RunOptions::default();
    (0..10_000)
        .find(|&budget| {
            options.step_budget = budget;
            stylesheet.run(&input, &options).is_ok()
        })
        .expect("a budget under 10000")
}

#[test]
fn stylesheet_function_is_called_from_every_place() {
    let body = r#"
        <xsl:variable name="g" select="p:double(2)"/>
        <xsl:function name="p:double" as="xs:integer">
          <xsl:param name="n" as="xs:integer"/><xsl:sequence select="$n * 2"/>
        </xsl:function>
        <xsl:template match="/">
          <o g="{$g}" t="{p:double(5)}" m="{p:even(4)}" r="{p:sum(4)}"><xsl:apply-templates select="r/i"/></o>
        </xsl:template>
        <xsl:function name="p:even" as="xs:boolean">
          <xsl:param name="n" as="xs:integer"/>
          <xsl:sequence select="if ($n = 0) then true() else p:odd($n - 1)"/>
        </xsl:function>
        <xsl:function name="p:odd" as="xs:boolean">
          <xsl:param name="n" as="xs:integer"/>
          <xsl:sequence select="if ($n = 0) then false() else p:even($n - 1)"/>
        </xsl:function>
        <xsl:function name="p:sum" as="xs:integer">
          <xsl:param name="n" as="xs:integer"/>
          <xsl:choose>
            <xsl:when test="$n = 0"><xsl:sequence select="0"/></xsl:when>
            <xsl:otherwise><xsl:sequence select="$n + p:sum($n - 1)"/></xsl:otherwise>
          </xsl:choose>
        </xsl:function>
        <xsl:template match="i[p:double(@n) = 4]"><two/></xsl:template>
        <xsl:template match="i"/>
    "#;
    assert_eq!(
        output(body, r#"<r><i n="1"/><i n="2"/></r>"#),
        r#"<o g="4" m="true" r="10" t="10"><two></two></o>"#
    );
}

#[test]
fn stylesheet_function_converts_arguments_and_result() {
    let functions = r#"
        <xsl:function name="p:pair" as="xs:string">
          <xsl:param name="a" as="xs:double"/><xsl:param name="b" as="xs:string*"/>
          <xsl:sequence select="concat($a div 2, '|', string-join($b, '+'))"/>
        </xsl:function>
        <xsl:function name="p:wrong" as="xs:integer"><xsl:sequence select="'a'"/></xsl:function>
    "#;
    let sheet = |call: &str| format!("{functions}{}", main(&format!(r#"<o v="{{{call}}}"/>"#)));
    let input = r#"<r><i n="1"/><i n="2"/></r>"#;
    for (call, value) in [
        ("p:pair(3, 'x')", "1.5|x"),
        ("p:pair(r/i[1]/@n, r/i/@n)", "0.5|1+2"),
        ("p:pair(2.5, ())", "1.25|"),
        ("p:pair(xs:decimal(1), ('y', 'z'))", "0.5|y+z"),
    ] {
        assert_eq!(
            output(&sheet(call), input),
            format!(r#"<o v="{value}"></o>"#)
        );
    }
    for call in ["p:pair('3', 'x')", "p:pair(1, 2)", "p:pair((), 'x')"] {
        assert_eq!(code(&sheet(call), input), "XPTY0004", "{call}");
    }
    assert_eq!(code(&sheet("p:wrong()"), input), "XTTE0780");
}

#[test]
fn stylesheet_function_sees_globals_and_not_the_locals_of_its_caller() {
    let body = format!(
        r#"<xsl:variable name="v" select="'global'"/>
        <xsl:function name="p:read"><xsl:sequence select="$v"/></xsl:function>
        {}"#,
        main(r#"<xsl:variable name="v" select="'local'"/><o a="{p:read()}" b="{$v}"/>"#)
    );
    assert_eq!(output(&body, "<r/>"), r#"<o a="global" b="local"></o>"#);
}

#[test]
fn stylesheet_function_trees_keep_their_identity() {
    let body = format!(
        r#"<xsl:function name="p:tree" as="element()">
          <xsl:param name="n"/><e n="{{$n}}"/>
        </xsl:function>{}"#,
        main(
            r#"<xsl:variable name="a" select="p:tree(1)"/>
            <xsl:variable name="b"><x/></xsl:variable>
            <xsl:variable name="c" select="p:tree(3)"/>
            <o same="{$a is $a}" ab="{$a is $b/x}" ac="{$a is $c}" n="{$a/@n}{$c/@n}"/>"#
        )
    );
    assert_eq!(
        output(&body, "<r/>"),
        r#"<o ab="false" ac="false" n="13" same="true"></o>"#
    );
}

#[test]
fn stylesheet_function_instructions_take_steps_of_the_run() {
    let body = |instructions: usize| {
        format!(
            r#"<xsl:function name="p:f">{}</xsl:function>{}"#,
            "<xsl:text/>".repeat(instructions),
            main(
                r#"<xsl:variable name="a" select="p:f()"/><xsl:variable name="b" select="p:f()"/>"#
            )
        )
    };
    assert_eq!(steps_needed(&body(11)), steps_needed(&body(1)) + 20);
}

#[test]
fn stylesheet_function_recursion_ends_at_the_call_depth() {
    on_test_stack(|| {
        let sheets = [
            format!(
                r#"<xsl:function name="p:f"><xsl:param name="n"/>
                  <xsl:sequence select="p:f($n + 1)"/></xsl:function>{}"#,
                main(r#"<xsl:sequence select="p:f(0)"/>"#)
            ),
            format!(
                r#"<xsl:function name="p:f"><xsl:param name="n"/>
                  <e><xsl:for-each select="1"><xsl:if test="true()">
                    <xsl:value-of select="count((1, if (. = 1) then sum(for $i in 1 return p:f($n + $i)) else 0))"/>
                  </xsl:if></xsl:for-each></e></xsl:function>{}"#,
                main(r#"<xsl:sequence select="p:f(0)"/>"#)
            ),
            format!(
                r#"<xsl:function name="p:m"><xsl:param name="n"/>
                  <xsl:apply-templates select="$n"/></xsl:function>
                <xsl:template match="r[p:m(.)]"/>{}"#,
                main("<xsl:apply-templates/>")
            ),
            // Each level of recursion keeps the whole nesting of its expression on the stack.
            format!(
                r#"<xsl:function name="p:f"><xsl:sequence select="{}p:f(){}"/></xsl:function>{}"#,
                "count(".repeat(60),
                ")".repeat(60),
                main(r#"<xsl:sequence select="p:f()"/>"#)
            ),
        ];
        for sheet in sheets {
            assert_eq!(
                run(&sheet, "<r/>").expect_err(&sheet),
                RunError::CallDepth { maximum: 100 },
                "{sheet}"
            );
        }
    });
}

/// The codes and texts a stylesheet of the declarations `body` is refused with, with the
/// prefixes `xsl`, `xs` and `p`.
#[track_caller]
fn refusals(body: &str) -> Vec<(&'static str, String)> {
    let text = format!(
        r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:p="urn:p">{body}</xsl:stylesheet>"#
    );
    let errors = Stylesheet::compile(&parsed(&text)).expect_err(body);
    errors
        .into_iter()
        .map(|mut error| {
            error.position = None;
            (error.code().expect("a spec code"), error.to_string())
        })
        .collect()
}

/// The codes of `refusals`.
#[track_caller]
fn compile_codes(body: &str) -> Vec<&'static str> {
    refusals(body).into_iter().map(|(code, _)| code).collect()
}

#[test]
fn stylesheet_function_compile_error_names_the_declaration_or_call() {
    for (body, code) in [
        (r#"<xsl:function name="f"/>"#, "XTSE0020"),
        (r#"<xsl:function name="xs:f"/>"#, "XTSE0080"),
        (r#"<xsl:function name="xsl:f"/>"#, "XTSE0080"),
        (
            r#"<xsl:function name="fn:f" xmlns:fn="http://www.w3.org/2005/xpath-functions"/>"#,
            "XTSE0080",
        ),
        (
            r#"<xsl:function name="p:f"/><xsl:function name="p:f"/>"#,
            "XTSE0770",
        ),
        (r#"<xsl:function name="p:f" as="p:none"/>"#, "XPST0051"),
        (r#"<xsl:variable name="v" select="p:f()"/>"#, "XPST0017"),
        (
            r#"<xsl:function name="p:f"/><xsl:variable name="v" select="p:f(1)"/>"#,
            "XPST0017",
        ),
    ] {
        assert_eq!(compile_codes(body), [code], "{body}");
    }
    // A refused declaration leaves the calls of the ones after it in place.
    assert_eq!(
        compile_codes(
            r#"<xsl:function name="xs:f"/><xsl:function name="p:g"/>
            <xsl:variable name="v" select="p:g()"/>"#
        ),
        ["XTSE0080"]
    );
}

#[test]
fn current_function_is_the_current_item() {
    let body = format!(
        r#"<xsl:variable name="d" select="current()"/>{}"#,
        main(
            r#"<o global="{$d is /}"><xsl:for-each select="r/x"><i a="{current()/@id}"/></xsl:for-each><xsl:for-each select="r"><p><xsl:value-of select="x[@id = current()/@ref]"/></p></xsl:for-each></o>"#
        )
    );
    assert_eq!(
        output(&body, r#"<r ref="b"><x id="a">1</x><x id="b">2</x></r>"#),
        r#"<o global="true"><i a="a"></i><i a="b"></i><p>2</p></o>"#
    );
}

#[test]
fn current_function_in_a_pattern_is_the_node_being_matched() {
    let body = r#"
        <xsl:template match="/"><o><xsl:apply-templates select="a/*"/></o></xsl:template>
        <xsl:template match="a[@k = current()/@k]/b"><earlier k="{@k}"/></xsl:template>
        <xsl:template match="b"><other k="{@k}"/></xsl:template>
        <xsl:template match="c[current()/@k = '1']"><last/></xsl:template>
        <xsl:template match="c"><none/></xsl:template>
    "#;
    assert_eq!(
        output(
            body,
            r#"<a k="1"><b k="1"/><b k="2"/><c k="1"/><c k="2"/></a>"#
        ),
        r#"<o><earlier k="1"></earlier><other k="2"></other><last></last><none></none></o>"#
    );
}

#[test]
fn current_function_is_undefined_in_a_function_body() {
    let read = format!(
        r#"<xsl:function name="p:f"><xsl:sequence select="current()"/></xsl:function>{}"#,
        main(r#"<xsl:sequence select="p:f()"/>"#)
    );
    assert_eq!(code(&read, "<r/>"), "XTDE1360");
    let after = format!(
        r#"<xsl:function name="p:f">
          <xsl:for-each select="9"><xsl:sequence select="current()"/></xsl:for-each>
        </xsl:function>{}"#,
        main(r#"<xsl:for-each select="7"><o v="{p:f(), current()}"/></xsl:for-each>"#)
    );
    assert_eq!(output(&after, "<r/>"), r#"<o v="9 7"></o>"#);
}

#[test]
fn system_property_answers_from_the_constant_table() {
    let expected = [
        ("version", "2.0"),
        ("vendor", "Notar"),
        ("vendor-url", ""),
        ("product-name", "Notar"),
        ("product-version", env!("CARGO_PKG_VERSION")),
        ("supports-serialization", ""),
    ];
    for prefix in ["xsl", "t"] {
        let mut cases: Vec<(String, &str)> = expected
            .iter()
            .map(|(name, value)| (format!("{prefix}:{name}"), *value))
            .collect();
        cases.extend([("p:version".to_owned(), ""), ("version".to_owned(), "")]);
        for (name, value) in cases {
            let text = format!(
                r#"<{prefix}:stylesheet version="2.0" xmlns:p="urn:p"
                    xmlns:{prefix}="http://www.w3.org/1999/XSL/Transform">
                  <{prefix}:template match="/"><o v="{{system-property('{name}')}}"/></{prefix}:template>
                </{prefix}:stylesheet>"#
            );
            let stylesheet = Stylesheet::compile(&parsed(&text)).expect(&text);
            let result = stylesheet.run(&parsed("<r/>"), &RunOptions::default());
            let found = canonical(&result.expect(&text));
            assert!(
                found.contains(&format!(r#"v="{value}""#)),
                "{name}: {found}"
            );
        }
    }
}

#[test]
fn system_property_refuses_what_is_no_qname() {
    for name in ["a b", "q:version", "", ":a", "xsl:", "1"] {
        let body = main(&format!(
            r#"<xsl:value-of select="system-property('{name}')"/>"#
        ));
        assert_eq!(code(&body, "<r/>"), "XTDE1390", "{name}");
    }
}

fn resolving(
    resolve: impl Fn(&str, Option<&str>) -> Option<Arc<Document>> + Send + Sync + 'static,
) -> RunOptions {
    let mut options = RunOptions::default();
    options.resolver = Some(Arc::new(resolve));
    options
}

#[test]
fn document_resolver_serves_one_node_per_href() {
    let mut stylesheet = compiled(&main(
        r#"<o c="{document('codes.xml')/codes/c}" same="{document('codes.xml') is document('codes.xml')}"
          root="{document('codes.xml')/codes/root() is document('codes.xml')}"
          both="{count(document(('codes.xml', 'codes.xml')))}" none="{count(document(()))}"/>"#,
    ));
    stylesheet.base_uri = Some("urn:rules/sheet.xsl".into());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&asked);
    let options = resolving(move |href, base| {
        let mut log = log.lock().expect("no test panics while logging");
        log.push((href.to_owned(), base.map(str::to_owned)));
        Some(Arc::new(parsed("<codes><c>A</c></codes>")))
    });
    let result = stylesheet.run(&parsed("<r/>"), &options).expect("runs");
    assert_eq!(
        canonical(&result),
        r#"<o both="1" c="A" none="0" root="true" same="true"></o>"#
    );
    let base = Some("urn:rules/sheet.xsl".to_owned());
    assert_eq!(
        *asked.lock().expect("no test panics while logging"),
        [("codes.xml".to_owned(), base)]
    );
}

#[test]
fn document_resolver_that_gives_no_tree_is_an_error_naming_the_href() {
    for body in [
        main(r#"<xsl:value-of select="document('codes.xml')"/>"#),
        r#"<xsl:template match="r[document('codes.xml')]"/>"#.to_owned(),
    ] {
        let stylesheet = compiled(&body);
        for options in [RunOptions::default(), resolving(|_, _| None)] {
            let error = stylesheet.run(&parsed("<r/>"), &options).expect_err(&body);
            assert_eq!(error.code(), Some("FODC0002"), "{body}");
            assert!(error.to_string().contains("codes.xml"), "{error}");
        }
    }
}

#[test]
fn document_resolver_is_asked_only_by_the_branch_taken() {
    let body = format!(
        r#"<xsl:param name="uri" select="''"/>{}"#,
        main(
            r#"<o><xsl:if test="$uri != ''"><xsl:sequence select="document($uri)"/></xsl:if></o>"#
        )
    );
    assert_eq!(output(&body, "<r/>"), "<o></o>");
}

#[test]
fn document_resolver_may_answer_with_the_input() {
    let stylesheet = compiled(&main(r#"<o same="{document('urn:input') is /}"/>"#));
    let input = Arc::new(parsed("<r/>"));
    let answer = Arc::clone(&input);
    let options = resolving(move |_, _| Some(Arc::clone(&answer)));
    let result = stylesheet.run(&input, &options).expect("runs");
    assert_eq!(canonical(&result), r#"<o same="true"></o>"#);
}

#[test]
fn a_root_path_reads_the_tree_of_the_context_node() {
    let stylesheet = compiled(&main(
        r#"<o><xsl:for-each select="/, document('other.xml'), /">
          <i own="{string-join(//c, '')}"/></xsl:for-each></o>"#,
    ));
    let options = resolving(|_, _| Some(Arc::new(parsed("<r><c>B</c><c>C</c></r>"))));
    let result = stylesheet
        .run(&parsed("<r><c>A</c></r>"), &options)
        .expect("runs");
    assert_eq!(
        canonical(&result),
        r#"<o><i own="A"></i><i own="BC"></i><i own="A"></i></o>"#
    );
}

#[test]
fn reads_clock_looks_into_function_bodies() {
    let sheet = |value: &str| {
        compiled(&format!(
            r#"<xsl:function name="p:now"><xsl:sequence select="{value}"/></xsl:function>{}"#,
            main(r#"<o d="{p:now()}"/>"#)
        ))
    };
    assert!(sheet("current-date()").reads_clock());
    assert!(!sheet("1").reads_clock());
}

#[test]
fn compile_refuses_a_parameter_the_called_template_lacks() {
    let call = |name: &str| {
        format!(
            r#"<xsl:template match="/"><xsl:call-template name="t">
                 <xsl:with-param name="{name}" select="1"/>
               </xsl:call-template></xsl:template>
               <xsl:template name="t"><xsl:param name="a"/><o a="{{$a}}"/></xsl:template>"#
        )
    };
    assert_eq!(output(&call("a"), "<r/>"), r#"<o a="1"></o>"#);
    assert_eq!(
        refusals(&call("b")),
        [(
            "XTSE0680",
            "the called template has no parameter b".to_owned()
        )]
    );
}

#[test]
fn execute_whitespace_under_xml_space_preserve() {
    // Kept below the attribute, but never between the branches of `xsl:choose` or before a
    // parameter.
    let body = main(
        r#"<o><xsl:choose xml:space="preserve"> <xsl:when test="true()"> <xsl:text>a</xsl:text> </xsl:when> </xsl:choose><xsl:call-template name="t"/></o>"#,
    ) + r#"<xsl:template name="t" xml:space="preserve"> <xsl:param name="p"/>b<i xml:space="default"> </i></xsl:template>"#;
    assert_eq!(
        output(&body, "<r/>"),
        r#"<o> a b<i xml:space="default"></i></o>"#
    );
    let both = r#"<xsl:variable name="v" select="1" xml:space="preserve"> </xsl:variable>"#;
    assert_eq!(refusals(both)[0].0, "XTSE0620");
}

#[test]
fn compile_names_a_fallback_below_sequence_as_the_refused_element() {
    let sheet = |content: &str| {
        main(&format!(
            r#"<xsl:sequence select="1">{content}</xsl:sequence>"#
        ))
    };
    let refused = ("XTSE0010", "xsl:fallback is not allowed here".to_owned());
    assert_eq!(refusals(&sheet("<xsl:fallback/>")), [refused]);
    assert_eq!(refusals(&sheet("<o/>"))[0].0, "XTSE3185");
}

#[test]
fn functions_under_a_foreign_root() {
    let source = parsed(
        r#"<root xmlns:x="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p"
                 xmlns:xs="http://www.w3.org/2001/XMLSchema">
          <other name="p:f"/>
          <x:function name="p:even" as="xs:boolean"><x:param name="n" as="xs:integer"/>
            <x:sequence select="if ($n = 0) then true() else p:odd($n - 1)"/></x:function>
          <x:function name="p:odd" as="xs:boolean"><x:param name="n" as="xs:integer"/>
            <x:sequence select="if ($n = 0) then false() else p:even($n - 1)"/></x:function>
          <x:function name="p:forever"><x:param name="n"/>
            <x:sequence select="p:forever($n)"/></x:function>
        </root>"#,
    );
    let root = source.children(source.root()).next().expect("root");
    let mut base = notar_xslt::language();
    base.declare_namespace("p", "urn:p");
    let (context, functions) = Stylesheet::compile_functions(&source, root, &base);
    let functions = functions.expect("the functions compile");
    assert_eq!(functions.functions.len(), 3);

    let input = parsed("<r/>");
    let evaluate = |text: &str, budget: u64| {
        let call = context.compile(text).expect(text);
        let mut steps = budget;
        let options = RunOptions::default();
        functions.with_functions(&input, &options, &mut steps, |cx, node, steps| {
            let item = notar_xpath::Item::Node(node);
            let value = call.evaluate_with(cx, Some((&item, 1, 1)), steps)?;
            Ok(value
                .iter()
                .map(|v| v.atomize().to_string())
                .collect::<Vec<_>>())
        })
    };
    assert_eq!(evaluate("p:even(10)", 100_000).expect("runs"), ["true"]);
    assert_eq!(evaluate("p:even(7)", 100_000).expect("runs"), ["false"]);
    // A value that does not match the declared type is a type error of the call.
    let error = evaluate("p:even('x')", 100_000).expect_err("type error");
    assert_eq!(error.code(), Some("XPTY0004"), "{error}");
    assert!(matches!(
        evaluate("p:forever(1)", 100_000),
        Err(RunError::CallDepth { .. })
    ));
    assert!(matches!(
        evaluate("p:even(90)", 50),
        Err(RunError::StepBudget { .. })
    ));
    // The same expression outside `with_functions` has no host to answer it.
    let call = context.compile("p:even(2)").expect("compiles");
    let dynamic = notar_xpath::DynamicContext::default();
    assert!(call.evaluate_with(&dynamic, None, &mut 1000).is_err());

    // Outside the subset: the error is the compiler's, and the context still knows the calls.
    let bad = parsed(
        r#"<root xmlns:x="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:p">
          <x:function name="p:f"><x:analyze-string select="." regex="a"/></x:function></root>"#,
    );
    let root = bad.children(bad.root()).next().expect("root");
    let (context, result) = Stylesheet::compile_functions(&bad, root, &base);
    let errors = result.expect_err("refused");
    assert!(
        matches!(&errors[0].kind, notar_xslt::ErrorKind::Element(name) if name == "xsl:analyze-string"),
        "{errors:?}"
    );
    context.compile("p:f()").expect("the registration stays");
}

/// A stylesheet that doubles a text over and over ends on the step budget, before the text takes
/// the memory of the process.
#[test]
fn execute_limits_bound_the_text_a_run_builds() {
    let mut body = String::from(r#"<xsl:variable name="v0" select="'0123456789abcdef'"/>"#);
    for i in 1..40 {
        let v = format!("$v{}", i - 1);
        body.push_str(&format!(
            r#"<xsl:variable name="v{i}"><xsl:value-of select="{v}"/><xsl:value-of select="{v}"/></xsl:variable>"#
        ));
    }
    body.push_str(r#"<n><xsl:value-of select="string-length($v39)"/></n>"#);
    let mut options = RunOptions::default();
    options.step_budget = 100_000;
    let error = compiled(&main(&body)).run(&parsed("<r/>"), &options).err();
    assert!(
        matches!(error, Some(RunError::StepBudget { .. })),
        "{error:?}"
    );
}
