//! Path expressions, axes, node tests, predicates and the node-set operators.

use notar_xml::{Document, NodeKind};
use notar_xpath::{
    Atomic, AtomicType, DynamicContext, Error, Item, Node, Sequence, StaticContext, StaticErrorKind,
};

fn document(xml: &str) -> Document {
    notar_xml::parse(xml.as_bytes(), &notar_xml::Options::default()).expect(xml)
}

/// Compiles with the namespaces `p` and `q` and the variables `$a` and `$b`.
fn static_context() -> StaticContext {
    let mut context = StaticContext::default();
    context.declare_namespace("p", "urn:p");
    context.declare_namespace("q", "urn:q");
    context.declare_variable(None, "a");
    context.declare_variable(None, "b");
    context
}

fn evaluate<'d>(text: &str, context: &DynamicContext<'d>) -> Result<Sequence<'d>, Error> {
    static_context()
        .compile(text)
        .expect(text)
        .evaluate(context)
}

/// The nodes and values `text` gives with `item` as context item.
fn at<'d>(context: &mut DynamicContext<'d>, item: Node<'d>, text: &str) -> Vec<String> {
    context.context_item = Some(Item::Node(item));
    labels(&evaluate(text, context).expect(text))
}

/// A node by its name, an attribute with `@`, a processing instruction with `?`, text with `#`,
/// a comment with `!` and the document node as `/`.
fn label(node: Node) -> String {
    let (document, id) = (node.document(), node.id());
    let name = || document.name(id).expect("a name");
    let value = || document.value(id).expect("a value");
    match document.kind(id) {
        NodeKind::Document => "/".to_owned(),
        NodeKind::Element => name().to_owned(),
        NodeKind::Attribute => format!("@{}", name()),
        NodeKind::Text => format!("#{}", value()),
        NodeKind::Comment => format!("!{}", value()),
        NodeKind::ProcessingInstruction => format!("?{}", name()),
        NodeKind::NamespaceDeclaration => panic!("a namespace declaration in a result"),
    }
}

fn labels(items: &[Item]) -> Vec<String> {
    items
        .iter()
        .map(|item| match item {
            Item::Node(node) => label(*node),
            Item::Atomic(value) => value.to_string(),
        })
        .collect()
}

/// `node` and everything below it, attributes included, in document order.
fn all<'d>(node: Node<'d>, nodes: &mut Vec<Node<'d>>) {
    let document = node.document();
    nodes.push(node);
    for id in document
        .attributes(node.id())
        .chain(document.children(node.id()))
    {
        all(node.at(id).expect("a node"), nodes);
    }
}

fn node_labelled<'d>(root: Node<'d>, wanted: &str) -> Node<'d> {
    let mut nodes = Vec::new();
    all(root, &mut nodes);
    nodes
        .into_iter()
        .find(|&node| label(node) == wanted)
        .unwrap_or_else(|| panic!("no node {wanted}"))
}

fn code(text: &str, context: &DynamicContext) -> Option<&'static str> {
    evaluate(text, context).expect_err(text).code()
}

fn refused(text: &str) -> (StaticErrorKind, Option<&'static str>) {
    let error = static_context().compile(text).expect_err(text);
    (error.kind().clone(), error.code())
}

/// Runs `check` on a thread with the 1 MiB stack a wasm module has by default.
fn on_small_stack(check: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(check)
        .expect("a thread")
        .join()
        .expect("the check passes");
}

fn integer(value: &str) -> Atomic {
    Atomic::String(value.into())
        .cast(AtomicType::Integer, &|_| None)
        .expect(value)
}

mod axes {
    use super::*;

    const FIXTURE: &str = "<?first f?><r xmlns:p='urn:p' a='1' b='2'><x c='3'>t1<y d='4'><z/>t2\
                           </y><!--c1--></x><w xmlns:q='urn:q' e='5'><?pi d?>t3</w><v/></r>\
                           <!--last-->";

    /// Every node of the fixture in document order with its depth.
    const NODES: [(&str, usize); 19] = [
        ("/", 0),
        ("?first", 1),
        ("r", 1),
        ("@a", 2),
        ("@b", 2),
        ("x", 2),
        ("@c", 3),
        ("#t1", 3),
        ("y", 3),
        ("@d", 4),
        ("z", 4),
        ("#t2", 4),
        ("!c1", 3),
        ("w", 2),
        ("@e", 3),
        ("?pi", 3),
        ("#t3", 3),
        ("v", 2),
        ("!last", 1),
    ];

    fn parent(node: usize) -> Option<usize> {
        (0..node).rev().find(|&n| NODES[n].1 + 1 == NODES[node].1)
    }

    fn is_ancestor(above: usize, node: usize) -> bool {
        std::iter::successors(parent(node), |&n| parent(n)).any(|n| n == above)
    }

    fn is_attribute(node: usize) -> bool {
        NODES[node].0.starts_with('@')
    }

    /// The definition of each axis: whether `n` is on it, seen from `c`.
    type Axis = (&'static str, fn(usize, usize) -> bool);

    const AXES: [Axis; 12] = [
        ("child", |c, n| parent(n) == Some(c) && !is_attribute(n)),
        ("descendant", |c, n| is_ancestor(c, n) && !is_attribute(n)),
        ("attribute", |c, n| parent(n) == Some(c) && is_attribute(n)),
        ("self", |c, n| n == c),
        ("descendant-or-self", |c, n| {
            n == c || is_ancestor(c, n) && !is_attribute(n)
        }),
        ("following-sibling", |c, n| {
            n > c && parent(n) == parent(c) && !is_attribute(c) && !is_attribute(n)
        }),
        ("following", |c, n| {
            n > c && !is_ancestor(c, n) && !is_attribute(n)
        }),
        ("parent", |c, n| parent(c) == Some(n)),
        ("ancestor", |c, n| is_ancestor(n, c)),
        ("preceding-sibling", |c, n| {
            n < c && parent(n) == parent(c) && !is_attribute(c) && !is_attribute(n)
        }),
        ("preceding", |c, n| {
            n < c && !is_ancestor(n, c) && !is_attribute(n)
        }),
        ("ancestor-or-self", |c, n| n == c || is_ancestor(n, c)),
    ];

    #[test]
    fn every_axis_from_every_node() {
        let fixture = document(FIXTURE);
        let mut context = DynamicContext::default();
        let root = context.add_document(&fixture);
        let mut nodes = Vec::new();
        all(root, &mut nodes);
        let found: Vec<String> = nodes.iter().map(|&node| label(node)).collect();
        assert_eq!(found, NODES.map(|(name, _)| name));

        for (axis, on_axis) in AXES {
            let text = format!("{axis}::node()");
            for (c, &node) in nodes.iter().enumerate() {
                let expected: Vec<&str> = (0..NODES.len())
                    .filter(|&n| on_axis(c, n))
                    .map(|n| NODES[n].0)
                    .collect();
                let found = at(&mut context, node, &text);
                assert_eq!(found, expected, "{text} from {}", NODES[c].0);
            }
        }
    }

    #[test]
    fn an_attribute_is_followed_by_the_content_of_its_element() {
        let fixture = document(FIXTURE);
        let mut context = DynamicContext::default();
        let root = context.add_document(&fixture);
        let d = node_labelled(root, "@d");
        let expected = ["z", "#t2", "!c1", "w", "?pi", "#t3", "v", "!last"];
        assert_eq!(at(&mut context, d, "following::node()"), expected);
        let expected = ["?first", "#t1"];
        assert_eq!(at(&mut context, d, "preceding::node()"), expected);
    }

    #[test]
    fn kind_tests_select_by_kind() {
        let fixture = document(FIXTURE);
        let mut context = DynamicContext::default();
        let root = context.add_document(&fixture);
        for (text, expected) in [
            ("descendant::text()", &["#t1", "#t2", "#t3"][..]),
            ("descendant::comment()", &["!c1", "!last"]),
            ("descendant::processing-instruction()", &["?first", "?pi"]),
            ("descendant::processing-instruction(pi)", &["?pi"]),
            ("descendant::processing-instruction(' first ')", &["?first"]),
            ("descendant::processing-instruction(none)", &[]),
            ("descendant::element()", &["r", "x", "y", "z", "w", "v"]),
            ("descendant::element(*)", &["r", "x", "y", "z", "w", "v"]),
            ("descendant::element(y)", &["y"]),
            ("descendant::attribute()", &[]),
            ("descendant-or-self::document-node()", &["/"]),
            ("self::document-node(element())", &["/"]),
            ("self::document-node(element(r))", &["/"]),
            ("self::document-node(element(x))", &[]),
        ] {
            assert_eq!(at(&mut context, root, text), expected, "{text}");
        }
        let y = node_labelled(root, "y");
        assert_eq!(at(&mut context, y, "attribute::attribute()"), ["@d"]);
        assert_eq!(at(&mut context, y, "attribute::attribute(d)"), ["@d"]);
        assert!(at(&mut context, y, "attribute::attribute(c)").is_empty());
        assert!(at(&mut context, y, "self::document-node()").is_empty());
    }

    #[test]
    fn a_typed_kind_test_matches_only_the_types_of_untyped_nodes() {
        let sample = document("<r a='1'><s/></r>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&sample);
        let r = node_labelled(root, "r");
        for (text, expected) in [
            ("self::element(*, xs:untyped)", &["r"][..]),
            ("self::element(r, xs:anyType)", &["r"]),
            ("self::element(r, xs:anyType?)", &["r"]),
            ("self::element(*, xs:untypedAtomic)", &[]),
            ("self::element(*, xs:string)", &[]),
            ("@attribute(*, xs:untypedAtomic)", &["@a"]),
            ("@attribute(a, xs:anyAtomicType)", &["@a"]),
            ("@attribute(a, xs:anySimpleType)", &["@a"]),
            ("@attribute(a, xs:anyType)", &["@a"]),
            ("@attribute(a, xs:untyped)", &[]),
            ("@attribute(a, xs:integer)", &[]),
        ] {
            let text = text
                .strip_prefix('@')
                .map_or_else(|| text.to_owned(), |rest| format!("attribute::{rest}"));
            assert_eq!(at(&mut context, r, &text), expected, "{text}");
        }
        for text in [
            "element(r, xs:nope)",
            "element(*, nope)",
            "attribute(a, p:t)",
        ] {
            let expected = (StaticErrorKind::UndeclaredSchemaName, Some("XPST0008"));
            assert_eq!(refused(text), expected, "{text}");
        }
    }

    #[test]
    fn a_very_deep_document_fits_the_small_stack() {
        on_small_stack(|| {
            let depth = 20_000;
            let xml = format!("{}<z/>{}", "<d>".repeat(depth), "</d>".repeat(depth));
            let mut options = notar_xml::Options::default();
            options.max_depth = u32::MAX;
            let deep = notar_xml::parse(xml.as_bytes(), &options).expect("a deep document");
            let mut context = DynamicContext::default();
            let root = context.add_document(&deep);
            context.context_item = Some(Item::Node(root));
            for (text, length) in [
                ("descendant::node()", depth + 1),
                ("//z/ancestor::node()", depth + 1),
                ("//z/preceding::node()", 0),
                ("//z/following::node()", 0),
                ("//*", depth + 1),
            ] {
                let result = evaluate(text, &context).expect(text);
                assert_eq!(result.len(), length, "{text}");
            }
        });
    }
}

mod namespace_axis {
    use super::*;

    #[test]
    fn the_axis_is_refused() {
        for text in [
            "namespace::*",
            "namespace::node()",
            "namespace-node()",
            "a/namespace::p",
            "a[namespace::*]",
        ] {
            let expected = (StaticErrorKind::NamespaceAxis, Some("XPST0010"));
            assert_eq!(refused(text), expected, "{text}");
        }
    }

    #[test]
    fn the_kind_test_selects_nothing_on_other_axes() {
        let sample = document("<r xmlns='urn:d' xmlns:p='urn:p' a='1'><s/></r>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&sample);
        context.context_item = Some(Item::Node(root));
        for axis in ["child", "self", "descendant-or-self"] {
            let text = format!("/*/{axis}::namespace-node()");
            assert_eq!(evaluate(&text, &context), Ok(Vec::new()), "{text}");
        }
    }
}

mod name_test {
    use super::*;

    const FIXTURE: &str = "<r xmlns:p='urn:p' xmlns:q='urn:q'><x x='1' p:x='2' q:y='3'/>\
                           <p:x/><q:x/><q:y/></r>";

    #[test]
    fn names_match_by_expanded_name() {
        let fixture = document(FIXTURE);
        let mut context = DynamicContext::default();
        let root = context.add_document(&fixture);
        let r = node_labelled(root, "r");
        for (text, expected) in [
            ("*", &["x", "p:x", "q:x", "q:y"][..]),
            ("x", &["x"]),
            ("Q{}x", &["x"]),
            ("p:x", &["p:x"]),
            ("p:*", &["p:x"]),
            ("*:x", &["x", "p:x", "q:x"]),
            ("*:y", &["q:y"]),
            ("Q{urn:q}y", &["q:y"]),
            ("Q{urn:q}*", &["q:x", "q:y"]),
            ("Q{}*", &["x"]),
            ("element(p:x)", &["p:x"]),
            ("x/attribute::*", &["@x", "@p:x", "@q:y"]),
            ("x/@x", &["@x"]),
            ("x/@p:x", &["@p:x"]),
            ("x/@p:*", &["@p:x"]),
            ("x/@*:x", &["@x", "@p:x"]),
            ("x/@Q{urn:q}*", &["@q:y"]),
            ("x/@Q{urn:q}y", &["@q:y"]),
            ("x/attribute(q:y)", &["@q:y"]),
            // The principal node kind of every other axis is the element.
            ("x/@x/self::x", &[]),
            ("x/@x/self::*", &[]),
            ("x/@x/self::node()", &["@x"]),
            ("x/@x/ancestor-or-self::x", &["x"]),
            ("x/child::attribute(x)", &[]),
        ] {
            assert_eq!(at(&mut context, r, text), expected, "{text}");
        }
    }

    #[test]
    fn an_unprefixed_element_name_takes_the_default_namespace() {
        let fixture = document(FIXTURE);
        let mut context = DynamicContext::default();
        let root = context.add_document(&fixture);
        let r = node_labelled(root, "r");
        context.context_item = Some(Item::Node(r));
        let mut statics = static_context();
        statics.default_element_namespace = Some("urn:p".to_owned());
        for (text, expected) in [
            ("x", &["p:x"][..]),
            ("element(x)", &["p:x"]),
            ("Q{}x", &["x"]),
            ("*", &["x", "p:x", "q:x", "q:y"]),
            ("Q{}x/@x", &["@x"]),
            ("Q{}x/attribute(x)", &["@x"]),
        ] {
            let result = statics.compile(text).expect(text).evaluate(&context);
            assert_eq!(labels(&result.expect(text)), expected, "{text}");
        }
    }

    #[test]
    fn an_unbound_prefix_is_refused() {
        for text in [
            "u:x",
            "u:*",
            "@u:x",
            "element(u:x)",
            "attribute(u:x)",
            "element(x, u:t)",
            "document-node(element(u:x))",
            "schema-element(u:x)",
            "schema-attribute(u:x)",
        ] {
            let expected = (StaticErrorKind::UnboundPrefix, Some("XPST0081"));
            assert_eq!(refused(text), expected, "{text}");
        }
    }

    #[test]
    fn no_schema_declaration_is_in_scope() {
        for text in [
            "schema-element(x)",
            "schema-attribute(p:x)",
            "self::document-node(schema-element(x))",
        ] {
            let expected = (StaticErrorKind::UndeclaredSchemaName, Some("XPST0008"));
            assert_eq!(refused(text), expected, "{text}");
        }
    }
}

mod abbreviated {
    use super::*;

    #[test]
    fn each_form_equals_its_expansion() {
        let fixture = document("<r a='0'><x a='1'><y a='2'><x/></y></x><y/></r>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&fixture);
        let x = node_labelled(root, "x");
        // The first node of this sequence in document order is the root.
        let top = "(ancestor-or-self::node())[1]";
        let forms = [
            ("/".to_owned(), top.to_owned()),
            ("/r".to_owned(), format!("{top}/child::r")),
            (
                "//x".to_owned(),
                format!("{top}/descendant-or-self::node()/child::x"),
            ),
            (
                "y//x".to_owned(),
                "child::y/descendant-or-self::node()/child::x".to_owned(),
            ),
            (
                ".//x".to_owned(),
                "./descendant-or-self::node()/child::x".to_owned(),
            ),
            ("..".to_owned(), "parent::node()".to_owned()),
            ("../y".to_owned(), "parent::node()/child::y".to_owned()),
            ("@a".to_owned(), "attribute::a".to_owned()),
            (
                "attribute()".to_owned(),
                "attribute::attribute()".to_owned(),
            ),
            ("x".to_owned(), "child::x".to_owned()),
            ("y/x".to_owned(), "child::y/child::x".to_owned()),
        ];
        for (short, long) in forms {
            let mut selected = 0;
            for node in [root, node_labelled(root, "r"), x] {
                let found = at(&mut context, node, &short);
                assert_eq!(found, at(&mut context, node, &long), "{short}");
                selected += found.len();
            }
            assert!(selected > 0, "{short} selects nothing anywhere");
        }
    }
}

mod predicate {
    use notar_xpath::MAX_DEPTH;

    use super::*;

    const FIXTURE: &str = "<r><s><a/><b/><c><t>1</t></c><d/></s></r>";

    #[test]
    fn positions_count_along_the_axis_and_through_a_sequence() {
        let fixture = document(FIXTURE);
        let mut context = DynamicContext::default();
        let root = context.add_document(&fixture);
        let c = node_labelled(root, "c");
        for (text, expected) in [
            ("preceding-sibling::*[1]", &["b"][..]),
            ("preceding-sibling::*[2]", &["a"]),
            ("(preceding-sibling::*)[1]", &["a"]),
            ("preceding-sibling::*['all']", &["a", "b"]),
            ("ancestor::*[1]", &["s"]),
            ("(ancestor::*)[1]", &["r"]),
            ("ancestor-or-self::*[1]", &["c"]),
            ("ancestor-or-self::*[3]", &["r"]),
            ("preceding::*[1]", &["b"]),
            ("(preceding::*)[1]", &["a"]),
            ("following-sibling::*[1]", &["d"]),
            ("following::*[1]", &["d"]),
            ("parent::*[1]", &["s"]),
            // Each predicate counts what the one before it kept.
            ("preceding-sibling::*[2][1]", &["a"]),
            ("preceding-sibling::*['all'][2]", &["a"]),
            // Once per context node of the step before.
            ("../*/preceding-sibling::*[1]", &["a", "b", "c"]),
            ("(../*/preceding-sibling::*)[1]", &["a"]),
        ] {
            assert_eq!(at(&mut context, c, text), expected, "{text}");
        }
    }

    #[test]
    fn a_number_selects_by_position_and_anything_else_by_boolean_value() {
        let fixture = document(FIXTURE);
        let mut context = DynamicContext::default();
        let root = context.add_document(&fixture);
        context.bind(None, "a", vec![Item::Atomic(Atomic::Double(f64::NAN))]);
        context.bind(None, "b", vec![Item::Atomic(integer("-1"))]);
        let s = node_labelled(root, "s");
        let all = ["a", "b", "c", "d"];
        for (text, expected) in [
            ("*[2]", &["b"][..]),
            ("*[2.0]", &["b"]),
            ("*[2e0]", &["b"]),
            ("*[1.5]", &[]),
            ("*[1.5e0]", &[]),
            ("*[0]", &[]),
            ("*[5]", &[]),
            ("*[$a]", &[]),
            ("*[$b]", &[]),
            ("*[99999999999999999999999999]", &[]),
            ("*[1e300]", &[]),
            ("*['x']", &all),
            ("*['']", &[]),
            ("*[()]", &[]),
            ("*[t]", &["c"]),
            // One number where there is no `t`, a node first where there is one.
            ("*[(t, 2)]", &["b", "c"]),
        ] {
            assert_eq!(at(&mut context, s, text), expected, "{text}");
        }
        for (text, expected) in [
            ("(10, 20, 30)[2]", &["20"][..]),
            ("(1, 5, 3)[.]", &["1", "3"]),
            ("(1, 2)[3]", &[]),
            ("'x'[1]['']", &[]),
            ("(*)[3]/t", &["t"]),
        ] {
            assert_eq!(at(&mut context, s, text), expected, "{text}");
        }
        context.context_item = Some(Item::Node(s));
        for text in ["*[(1, 2)]", "(1)[('a', 'b')]"] {
            assert_eq!(code(text, &context), Some("FORG0006"), "{text}");
        }
    }

    #[test]
    fn the_deepest_nesting_fits_the_small_stack() {
        on_small_stack(|| {
            let fixture = document("<a/>");
            let mut context = DynamicContext::default();
            let root = context.add_document(&fixture);
            context.context_item = Some(Item::Node(root));
            let depth = MAX_DEPTH as usize;
            // The tallest tree one level of text compiles to, and filters inside filters.
            for (open, close) in [
                ("., . union . except ./self::node()[", "]"),
                (".[", "]"),
                ("(.)[", "]"),
                ("self::node()[", "]"),
                // Every operator that nests, with the predicate reached on each level.
                ("0 or . and . is . union . except ./self::node()[", "]"),
                ("0 or 1 and 1 = 1 to 1 + 1 * -(1)[", "]"),
                ("for $a in 1 return ", ""),
                ("let $a := 1 return ", ""),
                ("some $a in 1 satisfies ", ""),
                ("if (1) then ", " else 0"),
                ("(", " treat as item())"),
                // Every operator over a type, in one level of text.
                (
                    "0 or (",
                    " cast as xs:string castable as xs:string treat as item() instance of item())",
                ),
            ] {
                // The type name in the deepest level is a level of its own.
                let depth = depth - usize::from(close.contains(" as "));
                let text = format!("{}1{}", open.repeat(depth), close.repeat(depth));
                let expression = static_context().compile(&text).expect(&text);
                let result = expression.evaluate(&context).expect(&text);
                assert!(!result.is_empty(), "{open}");
                assert!(!format!("{expression:?}").is_empty());
            }
        });
    }
}

mod set_operators {
    use super::*;

    #[test]
    fn results_are_ordered_and_free_of_duplicates() {
        let first = document("<a><b/><c/><d/></a>");
        let second = document("<e><f/><g/></e>");
        for (early, late) in [(&first, &second), (&second, &first)] {
            let mut context = DynamicContext::default();
            let early_root = context.add_document(early);
            let late_root = context.add_document(late);
            let mut nodes = Vec::new();
            all(early_root, &mut nodes);
            all(late_root, &mut nodes);
            let elements: Vec<Node> = nodes
                .iter()
                .copied()
                .filter(|node| node.document().kind(node.id()) == NodeKind::Element)
                .collect();
            assert_eq!(elements.len(), 7);
            // Subsets of the elements as bit masks, given backwards and with a duplicate.
            let sequence = |mask: u32| -> Sequence {
                let mut items: Sequence = (0..7)
                    .rev()
                    .filter(|bit| mask & (1 << bit) != 0)
                    .map(|bit| Item::Node(elements[bit]))
                    .collect();
                items.extend_from_within(..items.len().min(1));
                items
            };
            let expected = |mask: u32| -> Vec<String> {
                (0..7)
                    .filter(|bit| mask & (1 << bit) != 0)
                    .map(|bit| label(elements[bit]))
                    .collect()
            };
            for (left, right) in [
                (0b000_0000, 0b000_0000),
                (0b101_0101, 0b000_0000),
                (0b000_0000, 0b101_0101),
                (0b001_1011, 0b101_1100),
                (0b000_1111, 0b111_0000),
                (0b111_1111, 0b010_1010),
                (0b100_0001, 0b100_0001),
            ] {
                context.bind(None, "a", sequence(left));
                context.bind(None, "b", sequence(right));
                for (text, mask) in [
                    ("$a union $b", left | right),
                    ("$a | $b", left | right),
                    ("$a intersect $b", left & right),
                    ("$a except $b", left & !right),
                ] {
                    let result = evaluate(text, &context).expect(text);
                    assert_eq!(labels(&result), expected(mask), "{text} {left:b} {right:b}");
                }
            }
            context.bind(None, "a", sequence(0b111_1111));
            context.bind(None, "b", sequence(0b000_0011));
            for (text, mask) in [
                ("$a except $b except $b", 0b111_1100),
                ("$a intersect $b except $b", 0),
                ("$a except $a intersect $b", 0),
                ("$b | $b | $a", 0b111_1111),
            ] {
                let result = evaluate(text, &context).expect(text);
                assert_eq!(labels(&result), expected(mask), "{text}");
            }
        }
    }

    #[test]
    fn an_atomic_operand_is_a_type_error() {
        let sample = document("<a/>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&sample);
        context.context_item = Some(Item::Node(root));
        for operator in ["union", "|", "intersect", "except"] {
            for text in [
                format!("1 {operator} ."),
                format!(". {operator} 1"),
                format!("() {operator} (., 'x')"),
                format!("(., 'x') {operator} ()"),
            ] {
                let error = evaluate(&text, &context).expect_err(&text);
                assert_eq!(error, Error::OperandNotNode, "{text}");
                assert_eq!(error.code(), Some("XPTY0004"));
            }
        }
    }
}

mod path_errors {
    use super::*;

    fn atomic_focus<'d>() -> DynamicContext<'d> {
        let mut context = DynamicContext::default();
        context.context_item = Some(Item::Atomic(integer("1")));
        context
    }

    #[test]
    fn a_step_needs_a_context_node() {
        for text in ["a", "..", "@a", "/", "/a", "//a", "self::node()"] {
            let error = evaluate(text, &atomic_focus()).expect_err(text);
            assert_eq!(error, Error::ContextNotNode, "{text}");
            assert_eq!(error.code(), Some("XPTY0020"));
            let absent = DynamicContext::default();
            assert_eq!(code(text, &absent), Some("XPDY0002"), "{text}");
        }
    }

    #[test]
    fn a_processing_instruction_target_is_an_ncname() {
        for target in ["a b", "p:t", "1t", "", " "] {
            let text = format!("processing-instruction('{target}')");
            assert_eq!(refused(&text).1, Some("XPTY0004"), "{text}");
        }
        let sample = document("<a><?t x?></a>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&sample);
        context.context_item = Some(Item::Node(root));
        for text in [
            "a/processing-instruction(' t ')",
            "a/processing-instruction(t)",
        ] {
            let found = evaluate(text, &context).expect(text);
            assert_eq!(labels(&found), ["?t"], "{text}");
        }
    }

    #[test]
    fn a_step_before_the_last_gives_nodes_only() {
        let sample = document("<a><b/><b/></a>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&sample);
        context.context_item = Some(Item::Node(root));
        for text in ["(1, 2)/a", "a/1/b", "a/(b, 1)/.", "./1/."] {
            let error = evaluate(text, &context).expect_err(text);
            assert_eq!(error, Error::StepNotNode, "{text}");
            assert_eq!(error.code(), Some("XPTY0019"));
        }
        for text in ["a/(1, .)", "a/(., 1)", "a/b/(., 'x')"] {
            let error = evaluate(text, &context).expect_err(text);
            assert_eq!(error, Error::MixedPath, "{text}");
            assert_eq!(error.code(), Some("XPTY0018"));
        }
    }

    #[test]
    fn atomic_values_of_the_last_step_keep_step_order() {
        let sample = document("<a><b>2</b><b>1</b></a>");
        let mut context = DynamicContext::default();
        let root = context.add_document(&sample);
        context.bind(None, "a", vec![Item::Atomic(integer("7"))]);
        for (text, expected) in [
            ("a/b/(2, 1)", &["2", "1", "2", "1"][..]),
            ("a/b/$a", &["7", "7"]),
            ("a/c/1", &[]),
        ] {
            assert_eq!(at(&mut context, root, text), expected, "{text}");
        }
        // A node found from two context nodes is one result.
        assert_eq!(at(&mut context, root, "a/b/.."), ["a"]);
        assert_eq!(at(&mut context, root, "a/b/(.., .)"), ["a", "b", "b"]);
    }

    #[test]
    fn every_node_visited_costs_a_step() {
        let many = format!("<a>{}</a>", "<b/>".repeat(100));
        let attributes: String = (0..100).map(|n| format!(" a{n}=''")).collect();
        let wide = format!("<a{attributes}/>");
        for (xml, text) in [
            (&many, "//node()"),
            (&many, "a/b[100]/preceding-sibling::c"),
            (&many, "a/b[1]/following-sibling::c"),
            (&many, "a/b[100]/preceding::c"),
            (&many, "a/b[1]/following::c"),
            // Attributes passed over on the way to the first child count too.
            (&wide, "a/c"),
        ] {
            let sample = document(xml);
            let mut context = DynamicContext::default();
            let root = context.add_document(&sample);
            context.context_item = Some(Item::Node(root));
            context.step_budget = 60;
            assert_eq!(evaluate(text, &context), Err(Error::StepBudget), "{text}");
            context.step_budget = 10_000;
            evaluate(text, &context).expect(text);
        }
    }

    #[test]
    fn a_variable_costs_a_step_per_item() {
        let mut context = DynamicContext::default();
        context.bind(None, "a", vec![Item::Atomic(integer("1")); 100]);
        context.step_budget = 60;
        assert_eq!(evaluate("$a", &context), Err(Error::StepBudget));
    }
}

/// A path from the root that reads nothing from outside is walked once per tree and run.
mod root_paths {
    use notar_xpath::MAX_DEPTH;

    use super::*;

    fn with_item<'d>(context: &mut DynamicContext<'d>, document: &'d Document) {
        context.context_item = Some(Item::Node(context.add_document(document)));
    }

    fn values(context: &DynamicContext, text: &str) -> Vec<String> {
        labels(&evaluate(text, context).expect(text))
    }

    #[test]
    fn each_tree_has_a_value_of_its_own() {
        let (one, two) = (document("<r><a/></r>"), document("<r><b/><b/></r>"));
        let expression = static_context().compile("/r/*").expect("a path");
        let mut context = DynamicContext::default();
        for (tree, names) in [(&one, &["a"][..]), (&two, &["b", "b"]), (&one, &["a"])] {
            with_item(&mut context, tree);
            for of in [&context, &context.scoped()] {
                let focus = context.context_item.as_ref().map(|item| (item, 1, 1));
                let mut steps = 100;
                let value = expression.evaluate_with(of, focus, &mut steps);
                assert_eq!(labels(&value.expect("nodes")), names);
            }
        }
    }

    #[test]
    fn an_expression_compiled_later_has_a_value_of_its_own() {
        let fixture = document("<r><a/><b/></r>");
        let mut context = DynamicContext::default();
        with_item(&mut context, &fixture);
        for name in ["a", "b", "a", "b"] {
            assert_eq!(values(&context, &format!("/r/{name}")), [name]);
        }
    }

    #[test]
    fn a_variable_in_a_predicate_is_read_each_time() {
        let fixture = document(r#"<r><a k="1">x</a><a k="2">y</a></r>"#);
        let mut context = DynamicContext::default();
        with_item(&mut context, &fixture);
        for (text, expected) in [
            ("for $a in ('1', '2') return string(/r/a[@k = $a])", "x y"),
            ("for $a in (2, 1) return string(//a[$a])", "y x"),
            (
                "for $a in ('1', '2') return string(//a[@k = string($a)])",
                "x y",
            ),
            (
                "for $a in ('1', '2') return string(/r[a/@k = '2']/a[@k = $a])",
                "x y",
            ),
        ] {
            assert_eq!(values(&context, text).join(" "), expected, "{text}");
        }
    }

    #[test]
    fn a_number_as_predicate_counts_along_its_step() {
        let fixture = document("<r><p><a>1</a><a>2</a></p><p><a>3</a></p></r>");
        let mut context = DynamicContext::default();
        with_item(&mut context, &fixture);
        for (text, expected) in [
            ("//a[1]", "1 3"),
            ("(//a)[1]", "1"),
            ("//a[position() = last()]", "2 3"),
            ("/r/p[2]/a", "3"),
        ] {
            let thrice = format!("for $i in 1 to 3 return {text}");
            let values: Vec<_> = evaluate(&thrice, &context)
                .expect(text)
                .iter()
                .map(|item| item.atomize().to_string())
                .collect();
            assert_eq!(values.join(" "), [expected; 3].join(" "), "{text}");
        }
    }

    #[test]
    fn a_repeated_path_is_walked_once_and_pays_for_its_items() {
        let fixture = document(&format!("<r>{}</r>", "<x/>".repeat(200)));
        let mut context = DynamicContext::default();
        with_item(&mut context, &fixture);
        context.step_budget = 3_000;
        for text in [
            "for $x in /r/x return /r/none",
            "for $x in /r/x return //none[@k = 'z']",
        ] {
            assert_eq!(evaluate(text, &context), Ok(Vec::new()), "{text}");
        }
        assert_eq!(
            evaluate("for $i in 1 to 20 return /r/x", &context),
            Err(Error::StepBudget)
        );
    }

    #[test]
    fn root_paths_nested_to_the_limit_fit_the_small_stack() {
        on_small_stack(|| {
            let depth = MAX_DEPTH as usize;
            let text = format!("{}1{}", "/a[".repeat(depth), "]".repeat(depth));
            let fixture = document("<a/>");
            let mut context = DynamicContext::default();
            with_item(&mut context, &fixture);
            assert_eq!(values(&context, &text), ["a"]);
        });
    }
}
