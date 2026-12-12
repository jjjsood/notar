use notar_xml::{
    Document, Error, Limit, NodeId, NodeKind, Options, Position, TreeBuilder, canonicalize, parse,
    parse_resource, serialize,
};

fn parsed(input: &str) -> Document {
    parse(input.as_bytes(), &Options::default()).expect("well-formed input")
}

fn outline(doc: &Document, node: NodeId, depth: usize, out: &mut Vec<String>) {
    let pad = "  ".repeat(depth);
    let name = doc.name(node).unwrap_or_default();
    let value = doc.value(node).unwrap_or_default();
    match doc.kind(node) {
        NodeKind::Document => {}
        NodeKind::Element => out.push(format!("{pad}element {name}")),
        NodeKind::Attribute => out.push(format!("{pad}@{name}={value:?}")),
        NodeKind::NamespaceDeclaration => out.push(format!("{pad}xmlns {name}={value:?}")),
        NodeKind::Text => out.push(format!("{pad}text {value:?}")),
        NodeKind::Comment => out.push(format!("{pad}comment {value:?}")),
        NodeKind::ProcessingInstruction => out.push(format!("{pad}pi {name} {value:?}")),
    }
    let depth = depth + usize::from(doc.kind(node) != NodeKind::Document);
    let declarations = doc.namespace_declarations(node);
    for child in declarations
        .chain(doc.attributes(node))
        .chain(doc.children(node))
    {
        assert_eq!(doc.parent(child), Some(node));
        outline(doc, child, depth, out);
    }
}

const EVERY_CONSTRUCT: &str = concat!(
    "<?xml version=\"1.1\" encoding=\"utf-8\" standalone='yes' ?>\r\n",
    "<!--before-->\r",
    "<?pre  some data ?>\n",
    "<p:root a=\"x\ty&#9;z\r\nw\rv\" b = '&lt;&gt;&amp;&apos;&quot;\"' xmlns:p='urn:p'>",
    "<élément>t1<![CDATA[<c>&amp;]]]>&#x1F600;&#38;&#13;t2</élément>\r\n",
    "<ws> \t </ws>\r",
    "<empty /><![CDATA[]]>",
    "</p:root >\n",
    "<!----><?xml-post?>\n",
);

#[test]
fn tree_holds_the_information_of_every_construct() {
    let doc = parsed(EVERY_CONSTRUCT);
    let mut out = Vec::new();
    outline(&doc, doc.root(), 0, &mut out);
    assert_eq!(
        out,
        [
            r#"comment "before""#,
            r#"pi pre "some data ""#,
            r#"element p:root"#,
            r#"  xmlns p="urn:p""#,
            r#"  @a="x y\tz w v""#,
            r#"  @b="<>&'\"\"""#,
            r#"  element élément"#,
            r#"    text "t1<c>&amp;]😀&\rt2""#,
            r#"  text "\n""#,
            r#"  element ws"#,
            r#"    text " \t ""#,
            r#"  text "\n""#,
            r#"  element empty"#,
            r#"comment """#,
            r#"pi xml-post """#,
        ]
    );
}

#[test]
fn tree_keeps_the_document_uri() {
    let plain = parsed("<a/>");
    assert_eq!(plain.document_uri(), None);
    let named = parsed("<a/>").with_document_uri("file:///a/b.xml");
    assert_eq!(named.document_uri(), Some("file:///a/b.xml"));
    let renamed = named.with_document_uri("");
    assert_eq!(renamed.document_uri(), Some(""));
    let other = parsed("<a/>").with_document_uri("urn:other");
    assert_eq!(other, plain);
    assert_ne!(other, parsed("<b/>").with_document_uri("urn:other"));
}

#[test]
fn tree_string_value_concatenates_descendant_text() {
    let doc = parsed("<a x='no'>1<b>2<!--no--><c>3</c></b><?p no?>4</a>");
    assert_eq!(doc.string_value(doc.root()), "1234");
    let a = doc.children(doc.root()).next().unwrap();
    assert_eq!(doc.string_value(a), "1234");
    assert_eq!(doc.value(a), None);
    assert_eq!(doc.name(doc.root()), None);
    assert_eq!(doc.parent(doc.root()), None);
    let x = doc.attributes(a).next().unwrap();
    assert_eq!(doc.string_value(x), "no");
}

#[test]
fn position_of_every_node_counts_utf16_columns_after_line_end_normalization() {
    let doc = parsed(concat!(
        "<?xml version='1.0'?>\r\n",
        "<r>\r",
        "\t<a k='😀' l='2'>x</a><!--c--><?p?>\n",
        "<b><![CDATA[y]]>z</b><c>&amp;w</c><d>m<!--n-->&#65;</d>\r\n",
        "</r>\r",
        "<!--after-->",
    ));
    let mut nodes = Vec::new();
    walk(&doc, doc.root(), &mut nodes);
    let found: Vec<_> = nodes
        .iter()
        .map(|&n| {
            let label = doc.name(n).or_else(|| doc.value(n)).unwrap_or_default();
            let at = doc.position(n).expect("parsed nodes have a position");
            (label, at.line, at.column)
        })
        .collect();
    assert_eq!(
        found,
        [
            ("", 1, 1),
            ("r", 2, 1),
            ("\n\t", 2, 4),
            ("a", 3, 2),
            ("k", 3, 5),
            ("l", 3, 12),
            ("x", 3, 18),
            ("c", 3, 23),
            ("p", 3, 31),
            ("\n", 3, 36),
            ("b", 4, 1),
            ("yz", 4, 4),
            ("c", 4, 22),
            ("&w", 4, 25),
            ("d", 4, 35),
            ("m", 4, 38),
            ("n", 4, 39),
            ("A", 4, 47),
            ("\n", 4, 56),
            ("after", 6, 1),
        ]
    );
}

/// Input, expected line and column, and a part of the expected message.
type Refusal = (&'static [u8], u32, u32, &'static str);

type Parse = fn(&[u8], &Options) -> Result<Document, Error>;

fn refused(cases: &[Refusal]) {
    refused_by(parse, cases);
}

fn refused_by(parse: Parse, cases: &[Refusal]) {
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|&(input, line, column, part)| {
            let found = parse(input, &Options::default()).map(|_| "a tree");
            match &found {
                Err(Error::WellFormedness { position, message })
                    if *position == (Position { line, column }) && message.contains(part) =>
                {
                    None
                }
                _ => Some(format!(
                    "{}: wanted {line}:{column} {part:?}, got {found:?}",
                    input.escape_ascii()
                )),
            }
        })
        .collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn wellformed_violations_of_document_structure_are_located() {
    refused(&[
        (b"", 1, 1, "no root element"),
        (b"<!--c-->\n", 2, 1, "no root element"),
        (b"<a><b>text", 1, 11, "unexpected end of input"),
        (b"<a b=", 1, 6, "unexpected end of input"),
        (b"<a><![CDATA[x</a>", 1, 18, "unexpected end of input"),
        (b"<a><!-- x</a>", 1, 14, "unexpected end of input"),
        (b"<a>\n</b>", 2, 4, "does not match"),
        (b"<a></a", 1, 7, "unexpected end of input"),
        (b"<a/></a>", 1, 5, "end tag"),
        (b"<a/><b/>", 1, 5, "second root element"),
        (b"<a/>\nx", 2, 1, "outside the root element"),
        (b"&#32;<a/>", 1, 1, "outside the root element"),
        (b"<![CDATA[]]><a/>", 1, 1, "`<!`"),
        (b"<!doctype a><a/>", 1, 1, "`<!`"),
        (b"<a><!ELEMENT a></a>", 1, 4, "`<!`"),
    ]);
}

#[test]
fn wellformed_violations_in_tags_and_markup_are_located() {
    refused(&[
        (b"<1/>", 1, 2, "expected a name"),
        (b"<a x='1' x='2'/>", 1, 11, "duplicate attribute `x`"),
        (b"<a x='1'y='2'/>", 1, 9, "whitespace"),
        (b"<a x='<'/>", 1, 7, "`<` in an attribute value"),
        (b"<a x=1/>", 1, 6, "quoted"),
        (b"<a><!-- a -- b --></a>", 1, 11, "`--` in a comment"),
        (b"<a><!-- a ---></a>", 1, 11, "`--` in a comment"),
        (b"<a>x]]></a>", 1, 5, "`]]>`"),
        (b"<a><?xml?></a>", 1, 9, "reserved"),
        (b"<?XmL d?><a/>", 1, 6, "reserved"),
        (b" <?xml version='1.0'?><a/>", 1, 7, "reserved"),
        (b"<?p,?><a/>", 1, 4, "`?>`"),
    ]);
}

#[test]
fn wellformed_violations_of_characters_and_references_are_located() {
    refused(&[
        (b"<a>\x01</a>", 1, 4, "illegal character U+0001"),
        (
            "<a x='\u{FFFE}'/>".as_bytes(),
            1,
            7,
            "illegal character U+FFFE",
        ),
        (b"<!--\x00--><a/>", 1, 5, "illegal character U+0000"),
        (b"<a>&#0;</a>", 1, 8, "illegal character"),
        (b"<a>&#x1;</a>", 1, 9, "illegal character"),
        (b"<a>&#xD800;</a>", 1, 12, "illegal character"),
        (b"<a>&#x110000000;</a>", 1, 17, "illegal character"),
        (b"<a>&#;</a>", 1, 6, "digit"),
        (b"<a>\r\n\xC3\xA9\xFF</a>", 2, 2, "UTF-8"),
        (b"<a>&nbsp;</a>", 1, 10, "`nbsp`"),
    ]);
}

#[test]
fn wellformed_violations_in_the_xml_declaration_are_located() {
    refused(&[
        (
            b"<?xml version='1.0' encoding='windows-1252'?><a/>",
            1,
            44,
            "windows-1252",
        ),
        (b"<?xml version='2.0'?><a/>", 1, 20, "2.0"),
        (b"<?xml version='1.'?><a/>", 1, 19, "version"),
        (
            b"<?xml version='1.0' standalone='maybe'?><a/>",
            1,
            39,
            "maybe",
        ),
        (b"<?xml encoding='UTF-8'?><a/>", 1, 7, "`version`"),
    ]);
}

#[test]
fn wellformed_error_displays_where_and_what() {
    let error = parse(b"", &Options::default()).unwrap_err();
    assert!(error.to_string().starts_with("1:1: "), "{error}");
}

#[test]
fn wellformed_check_survives_truncated_altered_and_deeply_nested_input() {
    let options = Options::default();
    let document = EVERY_CONSTRUCT.as_bytes();
    for at in 0..document.len() {
        let _ = parse(&document[..at], &options);
        for byte in *b"<>&;#x!?/-[]='\" \r:a\x00\x80\xFF" {
            let mut altered = document.to_vec();
            altered[at] = byte;
            let _ = parse(&altered, &options);
        }
    }
    let mut options = Options::default();
    options.max_depth = 100_000;
    let deep = "<a>".repeat(100_000);
    assert!(parse(deep.as_bytes(), &options).is_err());
    let closed = deep + &"</a>".repeat(100_000);
    assert!(parse(closed.as_bytes(), &options).is_ok());
}

#[test]
fn send_sync_holds_for_the_tree() {
    fn check<T: Send + Sync>() {}
    check::<Document>();
}

/// Collects the subtree of `node` as a recursion over `namespace_declarations`, `attributes` and
/// `children` visits it, checking the links of every node on the way.
fn walk(doc: &Document, node: NodeId, out: &mut Vec<NodeId>) {
    out.push(node);
    for leaf in doc.namespace_declarations(node).chain(doc.attributes(node)) {
        assert_eq!(doc.parent(leaf), Some(node));
        assert_eq!(doc.next_sibling(leaf), None);
        assert_eq!(doc.subtree_end(leaf), leaf);
        out.push(leaf);
    }
    let children: Vec<_> = doc.children(node).collect();
    for (i, &child) in children.iter().enumerate() {
        assert_eq!(doc.parent(child), Some(node));
        assert_eq!(doc.next_sibling(child), children.get(i + 1).copied());
        walk(doc, child, out);
    }
    assert_eq!(Some(&doc.subtree_end(node)), out.last());
}

/// Checks the identities of one tree and returns its names and values in identity order.
fn in_identity_order(input: &str) -> String {
    let doc = parsed(input);
    let mut nodes = Vec::new();
    walk(&doc, doc.root(), &mut nodes);
    assert!(nodes.is_sorted_by(|a, b| a < b), "{nodes:?}");
    assert_eq!(doc.next_sibling(doc.root()), None);
    nodes
        .iter()
        .filter_map(|&n| doc.name(n).or_else(|| doc.value(n)))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn order_of_identities_is_document_order_in_a_deep_tree() {
    assert_eq!(
        in_identity_order("<a><b i='1'><c><d><e j='2' k='3'>t</e></d></c></b><f/></a>"),
        "a b i c d e j k t f"
    );
}

#[test]
fn namespace_resolution_follows_the_binding_at_each_depth() {
    let doc = parsed(concat!(
        "<r xmlns='urn:d' xmlns:a='urn:a1' u='1'>",
        "<a:b a:x='2' x='3'/>",
        "<c xmlns='urn:d2' xmlns:a='urn:a2'><a:b a:x='4'/><d/></c>",
        "<a:e/>",
        "<f xmlns=''><g x='5'/><h xmlns='urn:h'/></f>",
        "<i/>",
        "<q:j q:k='6' k='7' xmlns:q='urn:q'/>",
        "<s t='8' xmlns='urn:s'/>",
        "<?pi d?>",
        "</r>",
    ));
    let mut nodes = Vec::new();
    walk(&doc, doc.root(), &mut nodes);
    let found: Vec<_> = nodes
        .iter()
        .filter(|&&n| matches!(doc.kind(n), NodeKind::Element | NodeKind::Attribute))
        .map(|&n| {
            let name = doc.name(n).unwrap();
            let local = doc.local_name(n).unwrap();
            (name, doc.prefix(n), local, doc.namespace_uri(n))
        })
        .collect();
    let (d, a1, a2) = (Some("urn:d"), Some("urn:a1"), Some("urn:a2"));
    let (a, q) = (Some("a"), Some("q"));
    assert_eq!(
        found,
        [
            ("r", None, "r", d),
            ("u", None, "u", None),
            ("a:b", a, "b", a1),
            ("a:x", a, "x", a1),
            ("x", None, "x", None),
            ("c", None, "c", Some("urn:d2")),
            ("a:b", a, "b", a2),
            ("a:x", a, "x", a2),
            ("d", None, "d", Some("urn:d2")),
            ("a:e", a, "e", a1),
            ("f", None, "f", None),
            ("g", None, "g", None),
            ("x", None, "x", None),
            ("h", None, "h", Some("urn:h")),
            ("i", None, "i", d),
            ("q:j", q, "j", Some("urn:q")),
            ("q:k", q, "k", Some("urn:q")),
            ("k", None, "k", None),
            ("s", None, "s", Some("urn:s")),
            ("t", None, "t", None),
        ]
    );
    let pi = *nodes.last().unwrap();
    assert_eq!(doc.local_name(pi), Some("pi"));
    assert_eq!((doc.prefix(pi), doc.namespace_uri(pi)), (None, None));
    assert_eq!(doc.local_name(doc.root()), None);
}

#[test]
fn namespace_in_scope_sets_and_declarations_of_every_element() {
    let doc = parsed(concat!(
        "<a xmlns='urn:d' xmlns:p='urn:p1' k='1'>",
        "<b k='2' xmlns:p='urn:p2' xmlns:q='urn:q'>",
        "<c xmlns='' k='3'>t</c>",
        "<p:e/>",
        "</b>",
        "<f/>",
        "<g xmlns:z='urn:z'/>",
        "</a>",
    ));
    let xml = ("xml", "http://www.w3.org/XML/1998/namespace");
    type Bindings = &'static [(&'static str, &'static str)];
    let expected: [(&str, Bindings, Bindings); 6] = [
        (
            "a",
            &[("", "urn:d"), ("p", "urn:p1")],
            &[("", "urn:d"), ("p", "urn:p1")],
        ),
        (
            "b",
            &[("", "urn:d"), ("p", "urn:p2"), ("q", "urn:q")],
            &[("p", "urn:p2"), ("q", "urn:q")],
        ),
        ("c", &[("p", "urn:p2"), ("q", "urn:q")], &[("", "")]),
        (
            "p:e",
            &[("", "urn:d"), ("p", "urn:p2"), ("q", "urn:q")],
            &[],
        ),
        ("f", &[("", "urn:d"), ("p", "urn:p1")], &[]),
        (
            "g",
            &[("", "urn:d"), ("p", "urn:p1"), ("z", "urn:z")],
            &[("z", "urn:z")],
        ),
    ];
    let mut nodes = Vec::new();
    walk(&doc, doc.root(), &mut nodes);
    nodes.retain(|&n| doc.kind(n) == NodeKind::Element);
    assert_eq!(nodes.len(), expected.len());
    for (&element, (name, in_scope, declared)) in nodes.iter().zip(expected) {
        assert_eq!(doc.name(element), Some(name));
        let mut found: Vec<_> = doc.in_scope_namespaces(element).collect();
        found.sort();
        let mut wanted = in_scope.to_vec();
        wanted.push(xml);
        wanted.sort();
        assert_eq!(found, wanted, "in scope of {name}");

        let declarations: Vec<_> = doc.namespace_declarations(element).collect();
        let found: Vec<_> = declarations
            .iter()
            .map(|&n| (doc.name(n).unwrap(), doc.value(n).unwrap()))
            .collect();
        assert_eq!(found, declared, "declared on {name}");
        for &declaration in &declarations {
            assert_eq!(doc.kind(declaration), NodeKind::NamespaceDeclaration);
            assert_eq!(doc.parent(declaration), Some(element));
            assert!(element < declaration);
            assert!(doc.attributes(element).all(|a| declaration < a));
            assert_eq!(doc.local_name(declaration), None);
            assert_eq!(doc.prefix(declaration), None);
            assert_eq!(doc.namespace_uri(declaration), None);
        }
        for other in doc.attributes(element).chain(doc.children(element)) {
            assert_ne!(doc.kind(other), NodeKind::NamespaceDeclaration);
        }
    }
    let attributes: Vec<_> = nodes[..3]
        .iter()
        .flat_map(|&n| doc.attributes(n))
        .map(|n| doc.value(n).unwrap())
        .collect();
    assert_eq!(attributes, ["1", "2", "3"]);
    assert_eq!(doc.children(nodes[5]).next(), None);
    let first = doc.namespace_declarations(nodes[0]).next().unwrap();
    assert_eq!(doc.position(first), Some(Position { line: 1, column: 4 }));
}

#[test]
fn namespace_attribute_uniqueness_is_by_expanded_name() {
    refused(&[
        (
            b"<r xmlns:a='urn:n' xmlns:b='urn:n' a:x='1' b:x='2'/>",
            1,
            53,
            "duplicate attribute `b:x`",
        ),
        (
            b"<r xmlns:a='urn:n'>\n<e a:x='1' b:x='2' xmlns:b='urn:n'></e></r>",
            2,
            36,
            "duplicate attribute `b:x`",
        ),
    ]);
    for input in [
        "<r xmlns='urn:n' xmlns:a='urn:n' a:x='1' x='2'/>",
        "<r a:x='1' b:x='2' x='3' xmlns:a='urn:a' xmlns:b='urn:b'/>",
        "<r xmlns:a='urn:n' a:x='1' a:y='2'><e a:x='3' xmlns:a='urn:n'/></r>",
    ] {
        parsed(input);
    }
}

#[test]
fn duplicate_attribute_far_apart() {
    let fillers: String = (0..998).map(|i| format!(" f{i}=''")).collect();
    let written = format!("<r x=''{fillers} x");
    let expanded = format!("<r xmlns:a='urn:n' xmlns:b='urn:n' a:x=''{fillers} b:x=''/>");
    for (input, at, wanted) in [
        (
            format!("{written}=''/>"),
            written,
            "duplicate attribute `x`",
        ),
        (
            expanded.clone(),
            expanded,
            "duplicate attribute `b:x`: same namespace and local name",
        ),
    ] {
        let position = Position {
            line: 1,
            column: at.len() as u32 + 1,
        };
        assert_eq!(
            parse(input.as_bytes(), &Options::default()).map(|_| "a tree"),
            Err(Error::WellFormedness {
                position,
                message: wanted.into()
            })
        );
    }
}

#[test]
fn namespace_boundary_permitted_oddities_parse() {
    let doc = parsed(concat!(
        "<r xmlns='../relative' xmlns:u='urn:&#xE9;t&#233;' xmlns:ï='http://example.org/ü#f' ",
        "xmlns:xmlfoo='urn:f' xmlns:XML='urn:g' xml:lang='de' u:a='1' ï:a='2' xmlfoo:a='3' ",
        "XML:a='4' x='xs:string'>",
        "<e xml:space='preserve' xmlns:xml='http://www.w3.org/XML/1998/namespace'>xs:t</e>",
        "<xml:e/>",
        "</r>",
    ));
    let mut nodes = Vec::new();
    walk(&doc, doc.root(), &mut nodes);
    let found: Vec<_> = nodes
        .iter()
        .filter(|&&n| matches!(doc.kind(n), NodeKind::Element | NodeKind::Attribute))
        .map(|&n| (doc.name(n).unwrap(), doc.namespace_uri(n)))
        .collect();
    let xml = Some("http://www.w3.org/XML/1998/namespace");
    assert_eq!(
        found,
        [
            ("r", Some("../relative")),
            ("xml:lang", xml),
            ("u:a", Some("urn:été")),
            ("ï:a", Some("http://example.org/ü#f")),
            ("xmlfoo:a", Some("urn:f")),
            ("XML:a", Some("urn:g")),
            ("x", None),
            ("e", Some("../relative")),
            ("xml:space", xml),
            ("xml:e", xml),
        ]
    );
}

#[test]
fn namespace_boundary_reserved_names_behind_references_are_refused() {
    refused(&[
        (
            b"<r xmlns:p='http://www.w3.org/XML/1998/namespac&#x65;'/>",
            1,
            55,
            "`xmlns:p`",
        ),
        (
            b"<r xmlns='http://www.w3.org/2000/xmln&#115;/'/>",
            1,
            46,
            "`xmlns`",
        ),
    ]);
}

#[test]
fn namespace_boundary_survives_truncated_and_altered_input() {
    let document = "<p:a xmlns:p='u&#38;' xmlns='' p:x='1' xml:y='2'><p:b xmlns:p='ü'/></p:a>";
    parsed(document);
    let document = document.as_bytes();
    for at in 0..document.len() {
        let _ = parse(&document[..at], &Options::default());
        for byte in *b"<>&;#='\"/ :px\x00\xFF" {
            let mut altered = document.to_vec();
            altered[at] = byte;
            let _ = parse(&altered, &Options::default());
        }
    }
}

#[test]
fn namespace_wf_error_unbound_prefix_is_located_after_the_start_tag() {
    refused(&[
        (b"<r>\n<p:e/></r>", 2, 7, "`p`"),
        (b"<r>\n <p:e></p:e></r>", 2, 7, "`p`"),
        (b"<r>\n<a xmlns:p='urn:p'/><p:b/></r>", 2, 27, "`p`"),
        (b"<r>\n<e\np:x='1'\n  y='2'></e></r>", 4, 9, "`p`"),
        (b"<r xmlns:q='urn:q'>\n<q:e p:x='1'/></r>", 2, 15, "`p`"),
    ]);
}

#[test]
fn namespace_wf_error_in_declarations_is_located_after_the_value() {
    refused(&[
        (b"<r>\n<e xmlns:xml='urn:x'/></r>", 2, 21, "`xmlns:xml`"),
        (b"<r>\n<e xmlns:xml=''/></r>", 2, 16, "`xmlns:xml`"),
        (b"<r>\n<e xmlns:xmlns='urn:x'/></r>", 2, 23, "`xmlns:xmlns`"),
        (
            b"<r>\n<e xmlns:p='http://www.w3.org/XML/1998/namespace'/></r>",
            2,
            50,
            "`xmlns:p`",
        ),
        (
            b"<r>\n<e xmlns='http://www.w3.org/XML/1998/namespace'/></r>",
            2,
            48,
            "`xmlns`",
        ),
        (
            b"<r>\n<e xmlns:p='http://www.w3.org/2000/xmlns/'/></r>",
            2,
            43,
            "`xmlns:p`",
        ),
        (
            b"<r>\n<e xmlns='http://www.w3.org/2000/xmlns/'/></r>",
            2,
            41,
            "`xmlns`",
        ),
        (b"<r>\n<e xmlns:p=\"\"/></r>", 2, 14, "`xmlns:p`"),
        (b"<r>\n<e\nxmlns:p=''\n/></r>", 3, 11, "`xmlns:p`"),
    ]);
}

#[test]
fn namespace_wf_error_in_names_is_located_after_the_name() {
    refused(&[
        (b"<r>\n<xmlns:e/></r>", 2, 9, "`xmlns:e`"),
        (b"<r>\n<a:b:c/></r>", 2, 7, "`a:b:c`"),
        (b"<r>\n<e a:b:c='1'/></r>", 2, 9, "`a:b:c`"),
        (b"<r>\n<:a/></r>", 2, 4, "`:a`"),
        (b"<r>\n<e :a='1'/></r>", 2, 6, "`:a`"),
        (b"<r>\n<a:/></r>", 2, 4, "`a:`"),
        (b"<r>\n<e xmlns:='u'/></r>", 2, 10, "`xmlns:`"),
        (b"<r>\n<e a:1='1'/></r>", 2, 7, "`a:1`"),
        (b"<r>\n<?a:b d?></r>", 2, 6, "`a:b`"),
        (b"\n<?a:b?><r/>", 2, 6, "`a:b`"),
    ]);
}

#[test]
fn undeclared_entity_is_located_and_named() {
    refused(&[
        (b"<a>&nbsp;</a>", 1, 10, "`nbsp`"),
        (b"<a>\n  x&ent;</a>", 2, 9, "`ent`"),
        (b"<r><e>\r\n\r\n&a.b-c;</e></r>", 3, 8, "`a.b-c`"),
        (b"<a x='&nbsp;'/>", 1, 13, "`nbsp`"),
        (b"<a\n y='1' x='ab&ent;'/>", 2, 18, "`ent`"),
        (b"<a x=\"\n\n &a.b-c;\"/>", 3, 9, "`a.b-c`"),
    ]);
    let doc = parsed(concat!(
        "<a x='&lt;&gt;&amp;&apos;&quot;&#38;&#x26;'>",
        "&lt;&gt;&amp;&apos;&quot;&#38;&#x26;</a>",
    ));
    let a = doc.children(doc.root()).next().unwrap();
    let x = doc.attributes(a).next().unwrap();
    assert_eq!(doc.value(x), Some("<>&'\"&&"));
    assert_eq!(doc.string_value(a), "<>&'\"&&");
}

#[test]
fn doctype_text_in_data_is_not_refused() {
    // An attribute value cannot hold a raw `<`.
    let doc = parsed(concat!(
        "<!--<!DOCTYPE a>--><?p <!DOCTYPE a>?>",
        "<a x='&lt;!DOCTYPE a>'><!--<!DOCTYPE a>--><?p <!DOCTYPE a>?><![CDATA[<!DOCTYPE a>]]></a>",
        "<!--<!DOCTYPE a>--><?p <!DOCTYPE a>?>",
    ));
    assert_eq!(doc.string_value(doc.root()), "<!DOCTYPE a>");
}

/// Where `parse` refuses the document type declaration of `input`.
fn doctype_position(input: &str) -> Position {
    match parse(input.as_bytes(), &Options::default()) {
        Err(Error::Doctype { position }) => position,
        other => panic!(
            "wanted a DOCTYPE refusal, got {:?}",
            other.map(|_| "a tree")
        ),
    }
}

#[test]
fn doctype_is_refused() {
    for before in ["", "<?xml version='1.0'?>", "<!--c-->", "<?p d?>\n"] {
        for doctype in [
            "<!DOCTYPE ubl:Invoice>",
            "<!DOCTYPE a [<!ENTITY e 'v'>]>",
            "<!DOCTYPE a SYSTEM 'file:///etc/passwd'>",
            "<!DOCTYPE a PUBLIC '-//x//y' 'http://example.org/a.dtd'>",
        ] {
            doctype_position(&format!("{before}{doctype}<a>&e;</a>"));
        }
    }
}

#[test]
fn doctype_subset_is_not_read() {
    let mut laughs = String::from("<!DOCTYPE a [<!ENTITY l0 'lol'>");
    for level in 1..=10 {
        let tenfold = format!("&l{};", level - 1).repeat(10);
        laughs += &format!("<!ENTITY l{level} '{tenfold}'>");
    }
    laughs += "]><a>&l10;</a>";
    let huge = format!(
        "<!DOCTYPE a [{}]><a/>",
        "<!ENTITY e 'value'>\n".repeat(200_000)
    );
    let bare = doctype_position("<!DOCTYPE a><a/>");
    for input in [
        "<!DOCTYPE a [ <!ENTITY e '",
        "<!DOCTYPE",
        "<!DOCTYPEx\u{1}",
        &laughs,
        &huge,
    ] {
        assert_eq!(doctype_position(input), bare);
    }
}

#[test]
fn doctype_refusal_location() {
    for (input, line, column) in [
        ("<!DOCTYPE a><a/>", 1, 1),
        ("<?xml version='1.0'?>\n<!--c-->\n  <!DOCTYPE a><a/>", 3, 3),
        ("<?p 😀?> <!DOCTYPE a>", 1, 10),
        ("\r\n\r\t<!DOCTYPE a>", 3, 2),
    ] {
        assert_eq!(
            doctype_position(input),
            Position { line, column },
            "{input:?}"
        );
    }
    refused(&[
        (b"<a/><!DOCTYPE a>", 1, 5, "`<!`"),
        (b"<a/>\n<!DOCTYPE a>", 2, 1, "`<!`"),
        (b"<a><!DOCTYPE a></a>", 1, 4, "`<!`"),
    ]);
}

#[test]
fn doctype_refusal_message() {
    let message = parse(b"\n<!DOCTYPE a><a/>", &Options::default())
        .unwrap_err()
        .to_string();
    assert!(message.starts_with("2:1: "), "{message}");
    assert!(message.contains("document type declaration"), "{message}");
    assert!(message.contains("disallow-doctype-decl"), "{message}");
    assert!(!message.contains("SXXP0003"), "{message}");
    assert!(!message.contains("is disallowed when"), "{message}");
}

/// The internal subset of the OASIS `UBL-xmldsig-core-schema-2.1.xsd`.
const XMLDSIG_DOCTYPE: &str = r#"<!DOCTYPE schema
 [
   <!ATTLIST schema
     xmlns:ds CDATA #FIXED "http://www.w3.org/2000/09/xmldsig#">
   <!ENTITY dsig 'http://www.w3.org/2000/09/xmldsig#'>
   <!ENTITY % p ''>
   <!ENTITY % s ''>
  ]>"#;

#[test]
fn pack_resource_skips_an_internal_subset() {
    let outlined = |input: &str| {
        let doc = parse_resource(input.as_bytes(), &Options::default()).expect(input);
        let mut out = Vec::new();
        outline(&doc, doc.root(), 0, &mut out);
        out
    };
    let before = "<?xml version='1.0'?>\n<!--c-->\n";
    let after = "\n<schema xmlns='urn:x' v='&amp;'><e>t</e></schema>";
    let without = outlined(&format!("{before}{after}"));
    for doctype in [
        XMLDSIG_DOCTYPE,
        "<!DOCTYPE schema>",
        "<!DOCTYPE p:schema >",
        "<!DOCTYPE schema[]>",
        "<!DOCTYPE schema [ <!ENTITY a ']>\"'> <!ENTITY b \"]>'%q;\"> \
         <!-- ]> %q; ' --> <?pi ]> %q; \"?> ] >",
    ] {
        let input = format!("{before}{doctype}{after}");
        assert_eq!(outlined(&input), without, "{doctype}");
    }
    let whole = format!("{XMLDSIG_DOCTYPE}<a/>");
    for at in 0..whole.len() {
        assert!(parse_resource(&whole.as_bytes()[..at], &Options::default()).is_err());
    }
}

#[test]
fn pack_resource_refuses_what_it_cannot_skip() {
    refused_by(
        parse_resource,
        &[
            (
                b"<!DOCTYPE a SYSTEM 'a.dtd'><a/>",
                1,
                13,
                "external identifier",
            ),
            (
                b"<!DOCTYPE a PUBLIC 'p' 's' []><a/>",
                1,
                13,
                "external identifier",
            ),
            (b"<!DOCTYPE a [%p;]><a/>", 1, 16, "`%p`"),
            (b"<!DOCTYPE a [\n<!ELEMENT a %p;>]><a/>", 2, 15, "`%p`"),
            (b"<!DOCTYPE a", 1, 12, "unexpected end of input"),
            (b"<!DOCTYPE a [", 1, 14, "unexpected end of input"),
            (
                b"<!DOCTYPE a [<!ENTITY e '>]><a/>",
                1,
                33,
                "unexpected end of input",
            ),
            (b"<!DOCTYPE a [<!--]><a/>", 1, 24, "unexpected end of input"),
            (
                b"<!DOCTYPE a>\n<!DOCTYPE a><a/>",
                2,
                1,
                "second document type",
            ),
            (b"<!DOCTYPE a [<!ENTITY e 'v'>]>\n<a>&e;</a>", 2, 7, "`e`"),
            (b"<!DOCTYPE a [<!ENTITY e 'v'>]><a x='&e;'/>", 1, 40, "`e`"),
            (b"<!DOCTYPEa><a/>", 1, 10, "whitespace"),
            (b"<!DOCTYPE a [x]><a/>", 1, 14, "markup declaration"),
            (b"<!DOCTYPE a [<!--\x01-->]><a/>", 1, 18, "U+0001"),
            (b"<!DOCTYPE a [<!ENTITY e '\x01'>]><a/>", 1, 26, "U+0001"),
            (b"<a/><!DOCTYPE a>", 1, 5, "`<!`"),
        ],
    );
}

#[test]
fn order_of_identities_is_document_order_among_wide_siblings() {
    assert_eq!(
        in_identity_order(
            "<!--c0--><r x='1' y='2'>t1<a p='3'/><!--c1-->t2<?pi d?><b>t3<c/></b><d q='4' s='5'>t4</d></r><?end?>"
        ),
        "c0 r x y t1 a p c1 t2 pi b t3 c d q s t4 end"
    );
}

#[test]
fn constructed_tree_equals_parsed() {
    let mut tree = TreeBuilder::new(100);
    tree.start_element("p:a", Some("urn:p"), &[("p", "urn:p")])
        .unwrap();
    tree.attribute("p:x", Some("urn:p"), "1").unwrap();
    tree.attribute("y", None, "<&\r\n").unwrap();
    for piece in ["<&", "", "\r\n"] {
        tree.text(piece).unwrap();
    }
    tree.start_element("p:b", Some("urn:q"), &[("p", "urn:q")])
        .unwrap();
    tree.end_element();
    tree.end_element();
    assert_eq!(
        tree.finish(),
        parsed(
            "<p:a xmlns:p='urn:p' p:x='1' y='&lt;&amp;&#13;&#10;'>&lt;&amp;&#13;\n\
             <p:b xmlns:p='urn:q'/></p:a>"
        )
    );

    let mut tree = TreeBuilder::new(100);
    tree.start_element("a", Some("urn:d"), &[("", "urn:d")])
        .unwrap();
    tree.start_element("b", Some("urn:e"), &[("", "urn:e")])
        .unwrap();
    tree.end_element();
    tree.start_element("c", Some(""), &[("", "")]).unwrap();
    tree.text("t").unwrap();
    tree.end_element();
    tree.end_element();
    assert_eq!(
        tree.finish(),
        parsed("<a xmlns='urn:d'><b xmlns='urn:e'/><c xmlns=''>t</c></a>")
    );
}

#[test]
fn constructed_tree_has_no_positions() {
    let mut tree = TreeBuilder::new(100);
    tree.start_element("a", None, &[("p", "urn:p")]).unwrap();
    tree.attribute("x", None, "1").unwrap();
    tree.text("t").unwrap();
    tree.end_element();
    let doc = tree.finish();
    let mut nodes = Vec::new();
    walk(&doc, doc.root(), &mut nodes);
    assert_eq!(nodes.len(), 5);
    assert!(nodes.into_iter().all(|node| doc.position(node).is_none()));
}

#[test]
fn constructed_tree_node_limit() {
    let build = |max_nodes| {
        let mut tree = TreeBuilder::new(max_nodes);
        tree.start_element("a", None, &[("p", "urn:p")])?;
        tree.attribute("x", None, "1")?;
        tree.text("t")?;
        tree.end_element();
        Ok::<_, Error>(tree.finish())
    };
    let error = build(3).unwrap_err();
    assert_eq!(
        error,
        Error::Limit {
            limit: Limit::Nodes,
            maximum: 3,
            position: None
        }
    );
    assert!(build(4).is_ok());
}

#[test]
#[should_panic(expected = "attributes of an element precede its content")]
fn constructed_tree_refuses_an_attribute_after_content() {
    let mut tree = TreeBuilder::new(100);
    tree.start_element("a", None, &[]).unwrap();
    tree.start_element("b", None, &[]).unwrap();
    tree.end_element();
    let _ = tree.attribute("x", None, "1");
}

#[test]
#[should_panic(expected = "end_element follows start_element")]
fn constructed_tree_refuses_an_unmatched_end() {
    TreeBuilder::new(100).end_element();
}

#[test]
fn constructed_tree_declares_missing_and_rebound_prefixes() {
    let mut tree = TreeBuilder::new(100);
    tree.start_element("p:a", Some("urn:p"), &[]).unwrap();
    tree.start_element("p:b", Some("urn:q"), &[]).unwrap();
    // `p` is `urn:q` here, `y` has no prefix to carry its namespace, `ns1` is taken.
    tree.attribute("p:x", Some("urn:p"), "1").unwrap();
    tree.attribute("ns1:w", Some("urn:w"), "0").unwrap();
    tree.attribute("y", Some("urn:r"), "2").unwrap();
    tree.attribute("q:z", Some("urn:p"), "3").unwrap();
    tree.attribute(
        "xml:lang",
        Some("http://www.w3.org/XML/1998/namespace"),
        "de",
    )
    .unwrap();
    tree.end_element();
    let xml = ("xml", "http://www.w3.org/XML/1998/namespace");
    tree.start_element("c", None, &[("p", "urn:p"), xml, ("", "")])
        .unwrap();
    tree.start_element("d", Some("urn:d"), &[]).unwrap();
    tree.start_element("e", None, &[]).unwrap();
    tree.end_element();
    tree.end_element();
    tree.end_element();
    tree.start_element("s:f", Some("urn:s"), &[("s", "urn:other")])
        .unwrap();
    tree.end_element();
    tree.end_element();
    assert_eq!(
        tree.finish(),
        parsed(
            "<p:a xmlns:p='urn:p'><p:b xmlns:p='urn:q' xmlns:ns0='urn:p' xmlns:ns1='urn:w' \
             xmlns:ns2='urn:r' xmlns:q='urn:p' ns0:x='1' ns1:w='0' ns2:y='2' q:z='3' \
             xml:lang='de'/><c><d xmlns='urn:d'><e xmlns=''/></d></c>\
             <ns0:f xmlns:s='urn:other' xmlns:ns0='urn:s'/></p:a>"
        )
    );
}

#[test]
fn constructed_tree_replaces_a_repeated_attribute() {
    let mut tree = TreeBuilder::new(5);
    tree.start_element("a", None, &[("p", "urn:p"), ("q", "urn:p")])
        .unwrap();
    for (name, namespace, value) in [
        ("p:x", Some("urn:p"), "1"),
        ("x", None, "2"),
        ("q:x", Some("urn:p"), "3"),
        ("x", None, "4"),
    ] {
        tree.attribute(name, namespace, value).unwrap();
    }
    tree.end_element();
    assert_eq!(
        tree.finish(),
        parsed("<a xmlns:p='urn:p' xmlns:q='urn:p' q:x='3' x='4'/>")
    );
}

#[test]
fn constructed_tree_takes_comments_and_tells_of_an_open_start_tag() {
    let mut tree = TreeBuilder::new(100);
    assert!(!tree.in_start_tag());
    tree.start_element("a", None, &[]).unwrap();
    assert!(tree.in_start_tag());
    tree.attribute("x", None, "1").unwrap();
    tree.text("").unwrap();
    assert!(tree.in_start_tag());
    tree.comment("c").unwrap();
    assert!(!tree.in_start_tag());
    tree.text("t").unwrap();
    tree.end_element();
    tree.comment("d").unwrap();
    tree.processing_instruction("pi", "e").unwrap();
    assert_eq!(
        tree.finish(),
        parsed("<a x='1'><!--c-->t</a><!--d--><?pi e?>")
    );
}

#[test]
fn constructed_tree_counts_an_open_start_tag_against_the_limit() {
    let over = |maximum| Error::Limit {
        limit: Limit::Nodes,
        maximum,
        position: None,
    };
    let mut tree = TreeBuilder::new(2);
    tree.start_element("p:a", Some("urn:p"), &[]).unwrap();
    assert_eq!(tree.attribute("x", None, "1"), Err(over(2)));
    let mut tree = TreeBuilder::new(1);
    assert_eq!(tree.start_element("p:a", Some("urn:p"), &[]), Err(over(1)));
    let mut tree = TreeBuilder::new(1);
    tree.start_element("a", None, &[]).unwrap();
    assert_eq!(tree.comment("c"), Err(over(1)));
}

#[test]
fn constructed_tree_without_a_parent() {
    let declaration = r#"<?xml version="1.0" encoding="UTF-8"?>"#;
    let mut tree = TreeBuilder::parentless(100);
    tree.start_element("p:a", Some("urn:p"), &[]).unwrap();
    tree.attribute("x", None, "1").unwrap();
    tree.start_element("b", None, &[]).unwrap();
    tree.end_element();
    tree.end_element();
    let element = tree.finish();
    let top = element.root();
    assert_eq!(element.kind(top), NodeKind::Element);
    assert_eq!(element.parent(top), None);
    let child = element.children(top).next().unwrap();
    assert_eq!(element.parent(child), Some(top));
    assert_eq!(
        serialize(&element),
        format!(r#"{declaration}<p:a xmlns:p="urn:p" x="1"><b/></p:a>"#)
    );
    assert_eq!(
        canonicalize(&element, |_, _| true),
        r#"<p:a xmlns:p="urn:p" x="1"><b></b></p:a>"#
    );
    assert_ne!(element, parsed("<p:a xmlns:p='urn:p' x='1'><b/></p:a>"));

    let mut tree = TreeBuilder::parentless(100);
    tree.attribute("y", Some("urn:y"), "<2").unwrap();
    let attribute = tree.finish();
    let top = attribute.root();
    assert_eq!(attribute.kind(top), NodeKind::Attribute);
    assert_eq!(attribute.parent(top), None);
    assert_eq!(attribute.name(top), Some("ns0:y"));
    assert_eq!(attribute.namespace_uri(top), Some("urn:y"));
    assert_eq!(
        serialize(&attribute),
        format!(r#"{declaration}ns0:y="&lt;2""#)
    );

    let one = |add: fn(&mut TreeBuilder) -> Result<(), Error>| {
        let mut tree = TreeBuilder::parentless(100);
        add(&mut tree).unwrap();
        tree.finish()
    };
    // An empty text node is a node of its own.
    let empty = one(|tree| tree.text(""));
    assert_eq!(empty.kind(empty.root()), NodeKind::Text);
    assert_eq!(empty.value(empty.root()), Some(""));
    let text = one(|tree| tree.text("a").and_then(|()| tree.text("<")));
    assert_eq!(serialize(&text), format!("{declaration}a&lt;"));
    assert_eq!(canonicalize(&text, |_, _| true), "a&lt;");
    let comment = one(|tree| tree.comment("c"));
    assert_eq!(comment.kind(comment.root()), NodeKind::Comment);
    assert_eq!(serialize(&comment), format!("{declaration}<!--c-->"));
}

#[test]
#[should_panic(expected = "a parentless tree has one top node")]
fn constructed_tree_without_a_parent_refuses_a_second_node() {
    let mut tree = TreeBuilder::parentless(100);
    tree.comment("a").unwrap();
    let _ = tree.comment("b");
}

/// The positions after the two tags of the element named `name`.
fn tag_ends(document: &notar_xml::Document, name: &str) -> [Option<(u32, u32)>; 2] {
    let mut open = vec![document.root()];
    while let Some(node) = open.pop() {
        if document.name(node) == Some(name) {
            return [document.start_tag_end(node), document.end_tag_end(node)]
                .map(|at| at.map(|at| (at.line, at.column)));
        }
        open.extend(document.children(node));
    }
    panic!("no element {name}");
}

#[test]
fn tag_end_follows_each_closing_bracket() {
    let parsed = |text: &str| notar_xml::parse(text.as_bytes(), &Default::default()).unwrap();
    let document = parsed("<a x=\"1\">t</a>");
    assert_eq!(tag_ends(&document, "a"), [Some((1, 10)), Some((1, 15))]);

    // U+1F600 is two UTF-16 units.
    let document = parsed("<a\n  x=\"\u{1F600}\"><b/><c y='2' /></a \n >");
    assert_eq!(tag_ends(&document, "a"), [Some((2, 10)), Some((3, 3))]);
    assert_eq!(tag_ends(&document, "b"), [Some((2, 14)), Some((2, 14))]);
    assert_eq!(tag_ends(&document, "c"), [Some((2, 25)), Some((2, 25))]);

    let element = document.children(document.root()).next().unwrap();
    let attribute = document.attributes(element).next().unwrap();
    for node in [attribute, document.root()] {
        assert_eq!(document.start_tag_end(node), None);
        assert_eq!(document.end_tag_end(node), None);
    }

    let mut tree = TreeBuilder::new(100);
    tree.start_element("a", None, &[]).unwrap();
    tree.end_element();
    assert_eq!(tag_ends(&tree.finish(), "a"), [None, None]);
}
