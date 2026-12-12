use crate::{Document, NodeId, NodeKind};

/// Writes `doc` as an XML 1.0 document in UTF-8, with an XML declaration and no DOCTYPE.
///
/// Parsing the output gives a tree equal to `doc`, with the same prefixes and namespace
/// declarations, provided the limits admit the output: escaping can make it longer than the
/// input `doc` was parsed from.
pub fn serialize(doc: &Document) -> String {
    let mut out = String::from(r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    // Elements whose end tag is due, innermost last: no recursion, whatever the depth.
    let mut open: Vec<NodeId> = Vec::new();
    let root = doc.root();
    let mut next = match doc.kind(root) {
        NodeKind::Document => doc.children(root).next(),
        _ => Some(root),
    };
    loop {
        let Some(node) = next else {
            let Some(element) = open.pop() else {
                return out;
            };
            out.extend(["</", name(doc, element), ">"]);
            next = doc.next_sibling(element);
            continue;
        };
        match doc.kind(node) {
            NodeKind::Element => {
                out.extend(["<", name(doc, node)]);
                // The declarations as written reproduce the namespaces in scope.
                for declaration in doc.namespace_declarations(node) {
                    let prefix = name(doc, declaration);
                    let colon = if prefix.is_empty() { "" } else { ":" };
                    out.extend([" xmlns", colon, prefix]);
                    quoted(&mut out, value(doc, declaration));
                }
                for attribute in doc.attributes(node) {
                    out.extend([" ", name(doc, attribute)]);
                    quoted(&mut out, value(doc, attribute));
                }
                if let Some(child) = doc.children(node).next() {
                    out.push('>');
                    open.push(node);
                    next = Some(child);
                    continue;
                }
                out.push_str("/>");
            }
            NodeKind::Text => escape(&mut out, value(doc, node), false),
            NodeKind::Comment => out.extend(["<!--", value(doc, node), "-->"]),
            NodeKind::ProcessingInstruction => {
                let data = value(doc, node);
                let space = if data.is_empty() { "" } else { " " };
                out.extend(["<?", name(doc, node), space, data, "?>"]);
            }
            // The top node of a tree without a document node.
            NodeKind::Attribute => {
                out.push_str(name(doc, node));
                quoted(&mut out, value(doc, node));
            }
            NodeKind::Document | NodeKind::NamespaceDeclaration => {
                unreachable!("only elements, text, comments and PIs are children")
            }
        }
        next = doc.next_sibling(node);
    }
}

fn name(doc: &Document, node: NodeId) -> &str {
    doc.name(node).expect("the node has a name")
}

fn value(doc: &Document, node: NodeId) -> &str {
    doc.value(node).expect("the node has a value")
}

/// Appends `="value"`, what follows the name of an attribute or declaration.
fn quoted(out: &mut String, value: &str) {
    out.push_str("=\"");
    escape(out, value, true);
    out.push('"');
}

/// Appends `value` as character data, or with `quoted` as the content of a `"`-delimited
/// attribute value, so that a parser reads back exactly `value`: a raw `\r` would be read as a
/// line end, a raw tab or line end in an attribute value as a space.
fn escape(out: &mut String, value: &str, quoted: bool) {
    for c in value.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '&' => out.push_str("&amp;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            '"' if quoted => out.push_str("&quot;"),
            '\t' if quoted => out.push_str("&#9;"),
            '\n' if quoted => out.push_str("&#10;"),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::serialize;
    use crate::{Document, NodeKind, Options, parse, parse_resource};

    fn parsed(input: &str) -> Document {
        parse(input.as_bytes(), &Options::default()).expect(input)
    }

    /// Checks that the output for each input parses back to the tree of that input.
    fn round_trips(inputs: &[&str]) {
        for input in inputs {
            let doc = parsed(input);
            let out = serialize(&doc);
            assert!(parsed(&out) == doc, "{input:?} became {out:?}");
        }
    }

    #[test]
    fn round_trip_of_every_node_kind() {
        round_trips(&[
            "<a/>",
            "<a></a>",
            "<a k='1' l=''><b/>text<c m='2'>t</c><d></d>tail</a>",
            "<a>x<![CDATA[<b>&amp;]]]>y<![CDATA[]]></a>",
            "<!--c--><?p?><?q data ??><a><!----><!-- in --><?p?><?r some  data ?></a><!--d--><?s?>",
            "<a k='&#65;&lt;'>&#x41;&lt;&gt;&amp;&apos;&quot;</a>",
            "<élément ü='ß'>Straße €<𐐀 𐐀='😀'>😀</𐐀></élément>",
            "<?xml version='1.0'?>\r\n\r\n <!--c-->\n\t<a>\r\n  <b/>\r</a>\n\n<?p?>\n",
        ]);
    }

    #[test]
    fn escaping_restores_every_character() {
        let input = concat!(
            "<a k='&lt;&amp;&gt;&quot;&apos;&#9;&#10;&#13;' xmlns:p='&lt;&amp;&quot;&apos;&#9;&#10;&#13;'>",
            "&lt;&amp;&gt;]]&gt;&#13;&#13;&#10;\"'\t\n<!--<&> ]]>--><?p <&> ]]>?></a>",
        );
        round_trips(&[input]);
        let doc = parsed(&serialize(&parsed(input)));
        let a = doc.children(doc.root()).next().unwrap();
        let values: Vec<_> = doc
            .namespace_declarations(a)
            .chain(doc.attributes(a))
            .chain(doc.children(a))
            .map(|n| doc.value(n).unwrap())
            .collect();
        assert_eq!(
            values,
            [
                "<&\"'\t\n\r",
                "<&>\"'\t\n\r",
                "<&>]]>\r\r\n\"'\t\n",
                "<&> ]]>",
                "<&> ]]>",
            ]
        );
    }

    /// The sorted in-scope namespaces of every element, in document order.
    fn scopes(doc: &Document) -> Vec<Vec<(&str, &str)>> {
        let mut found = Vec::new();
        let mut pending = vec![doc.root()];
        while let Some(node) = pending.pop() {
            if doc.kind(node) == NodeKind::Element {
                let mut scope: Vec<_> = doc.in_scope_namespaces(node).collect();
                scope.sort();
                found.push(scope);
            }
            let mut children: Vec<_> = doc.children(node).collect();
            children.reverse();
            pending.extend(children);
        }
        found
    }

    #[test]
    fn namespaces_keep_prefixes_declarations_and_scopes() {
        let inputs = [
            "<a xmlns='urn:d'><b/></a>",
            "<p:a xmlns:p='urn:p' xmlns:q='urn:q' q:k='1'><q:b p:k='2'/></p:a>",
            "<p:a xmlns:p='urn:1'><p:b xmlns:p='urn:2'/><p:c/></p:a>",
            "<a xmlns='urn:d'><b xmlns=''><c/></b><d/></a>",
            "<a xml:lang='de' xmlns:unused='urn:u'/>",
            "<p:a xmlns:p='urn:n' xmlns:q='urn:n' p:x='1' q:y='2'><q:b/></p:a>",
            "<a xmlns:xml='http://www.w3.org/XML/1998/namespace' xml:space='preserve'/>",
        ];
        round_trips(&inputs);
        for input in inputs {
            let doc = parsed(input);
            let out = serialize(&doc);
            assert_eq!(scopes(&parsed(&out)), scopes(&doc), "{out}");
            assert_eq!(
                out.matches("xmlns:xml=").count(),
                input.matches("xmlns:xml=").count(),
                "{out}"
            );
        }
    }

    #[test]
    fn declaration_leads_and_no_doctype_follows() {
        let input = "<?xml version='1.1' standalone='yes'?>\n<!DOCTYPE a [<!ENTITY e 'v'>]>\n<a/>";
        let doc = parse_resource(input.as_bytes(), &Options::default()).expect(input);
        let out = serialize(&doc);
        assert_eq!(out, r#"<?xml version="1.0" encoding="UTF-8"?><a/>"#);
        assert!(parsed(&out) == doc);
    }

    #[test]
    fn deep_nesting_serializes_on_the_default_stack() {
        let mut options = Options::default();
        for depth in [options.max_depth, 100_000] {
            options.max_depth = depth;
            let input = "<a>".repeat(depth as usize) + &"</a>".repeat(depth as usize);
            let doc = parse(input.as_bytes(), &options).expect("within the depth limit");
            let out = serialize(&doc);
            let again = parse(out.as_bytes(), &options).expect("serialized output");
            assert!(again == doc, "depth {depth}");
        }
    }

    #[test]
    fn structural_equality_sees_one_change() {
        let base = parsed("<p:a xmlns:p='u' k='v'><!--c--><?t d?>x</p:a>");
        for changed in [
            "<p:b xmlns:p='u' k='v'><!--c--><?t d?>x</p:b>",
            "<p:a xmlns:p='w' k='v'><!--c--><?t d?>x</p:a>",
            "<q:a xmlns:q='u' k='v'><!--c--><?t d?>x</q:a>",
            "<p:a xmlns:p='u' k='w'><!--c--><?t d?>x</p:a>",
            "<p:a xmlns:p='u' k='v'><!--c--><?t d?>y</p:a>",
            "<p:a xmlns:p='u' k='v'><!--e--><?t d?>x</p:a>",
            "<p:a xmlns:p='u' k='v'><!--c--><?s d?>x</p:a>",
            "<p:a xmlns:p='u' k='v'><!--c--><?t e?>x</p:a>",
            "<p:a xmlns:p='u' k='v'><!--c--><?t d?>x<e/></p:a>",
        ] {
            assert!(base != parsed(changed), "{changed}");
        }
        // Same nodes, nested differently.
        assert!(parsed("<a><b><c/></b></a>") != parsed("<a><b/><c/></a>"));
    }

    #[test]
    fn structural_equality_ignores_position_and_form() {
        for (one, other) in [
            ("<a/>", "<?xml version='1.0'?>\r\n\n  <a/>\n"),
            ("<a k='v'/>", "<a\n\tk = \"v\" />"),
            ("<a></a >", "<a/>"),
            ("<a><![CDATA[<&]]></a>", "<a>&lt;&amp;</a>"),
        ] {
            assert!(parsed(one) == parsed(other), "{one:?} {other:?}");
        }
    }
}
