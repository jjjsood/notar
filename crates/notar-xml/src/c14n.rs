use crate::tree::XML_NAMESPACE;
use crate::{Document, NodeId, NodeKind};

/// (namespace name, prefix) pairs, one list per level, innermost last.
type Frames<'a> = Vec<Vec<(&'a str, &'a str)>>;

/// Writes `doc` as W3C Canonical XML 2.0 without comments: UTF-8, no XML declaration.
///
/// `keep` is asked for every child node; a rejected element is left out with its subtree, any
/// other rejected node on its own.
///
/// The bytes are those of Python's `xml.etree.ElementTree.canonicalize`, also where it departs
/// from the specification: attributes sort by their `{namespace}local` form, and a namespace is
/// written with a prefix already in the output before the one the node was written with, even
/// one an earlier sibling declared.
pub fn canonicalize(doc: &Document, mut keep: impl FnMut(&Document, NodeId) -> bool) -> String {
    let mut out = String::new();
    // The declarations written on the open elements.
    let mut declared: Frames = vec![vec![(XML_NAMESPACE, "xml")]];
    // The declarations of the tree. An element's own join its parent's level, a rejected
    // element's too, so that later siblings see them.
    let mut read: Frames = vec![Vec::new()];
    // Elements whose end tag is due, with the name written for it.
    let mut open: Vec<(NodeId, String)> = Vec::new();
    let mut root_seen = false;
    let root = doc.root();
    let mut next = match doc.kind(root) {
        NodeKind::Document => doc.children(root).next(),
        _ => Some(root),
    };
    loop {
        let Some(node) = next else {
            let Some((element, name)) = open.pop() else {
                return out;
            };
            out.extend(["</", &name, ">"]);
            declared.pop();
            read.pop();
            next = doc.next_sibling(element);
            continue;
        };
        if doc.kind(node) == NodeKind::Element {
            let level = read.last_mut().expect("one level stays open");
            level.extend(doc.namespace_declarations(node).map(|declaration| {
                doc.value(declaration)
                    .zip(doc.name(declaration))
                    .expect("a declaration has a prefix and a value")
            }));
        }
        if keep(doc, node) {
            match doc.kind(node) {
                NodeKind::Element => {
                    declared.push(Vec::new());
                    let name = start_tag(&mut out, doc, node, &mut declared, &read);
                    read.push(Vec::new());
                    root_seen = true;
                    open.push((node, name));
                    next = doc.children(node).next();
                    continue;
                }
                NodeKind::Text => {
                    let text = doc.value(node).expect("a text node has a value");
                    escape(&mut out, text, false);
                }
                NodeKind::Comment => {}
                NodeKind::ProcessingInstruction => {
                    // Outside the root element, a line end separates it from the element.
                    let outside = open.is_empty();
                    if outside && root_seen {
                        out.push('\n');
                    }
                    let (target, data) = doc
                        .name(node)
                        .zip(doc.value(node))
                        .expect("a processing instruction has a target and data");
                    out.extend(["<?", target]);
                    if !data.is_empty() {
                        out.push(' ');
                        escape(&mut out, data, false);
                    }
                    out.push_str("?>");
                    if outside && !root_seen {
                        out.push('\n');
                    }
                }
                // The top node of a tree without a document node.
                NodeKind::Attribute => {
                    let (name, value) = doc
                        .name(node)
                        .zip(doc.value(node))
                        .expect("an attribute has a name and a value");
                    out.extend([name, "=\""]);
                    escape(&mut out, value, true);
                    out.push('"');
                }
                NodeKind::Document | NodeKind::NamespaceDeclaration => {
                    unreachable!("only elements, text, comments and PIs are children")
                }
            }
        }
        next = doc.next_sibling(node);
    }
}

/// Appends the start tag of `element` and returns the name written. The declarations it needs
/// join the innermost level of `declared`.
fn start_tag<'a>(
    out: &mut String,
    doc: &'a Document,
    element: NodeId,
    declared: &mut Frames<'a>,
    read: &Frames<'a>,
) -> String {
    let local = |node| {
        doc.local_name(node)
            .expect("elements and attributes have a name")
    };
    let mut names: Vec<(String, NodeId)> = std::iter::once(element)
        .chain(doc.attributes(element))
        .map(|node| match doc.namespace_uri(node) {
            Some(uri) => (format!("{{{uri}}}{}", local(node)), node),
            None => (local(node).to_owned(), node),
        })
        .collect();
    // Prefixes are assigned in the order of this form split at its first `}`.
    fn split(name: &str) -> (&str, Option<&str>) {
        name.split_once('}')
            .map_or((name, None), |(head, tail)| (head, Some(tail)))
    }
    names.sort_by(|a, b| split(&a.0).cmp(&split(&b.0)));

    let mut tag = String::new();
    let mut attributes = Vec::new();
    for (sort_key, node) in names {
        let uri = doc.namespace_uri(node).unwrap_or_default();
        let own = doc.prefix(node).unwrap_or_default();
        // An attribute whose namespace resolves to the default one is written without prefix.
        let written = match resolve(uri, own, declared, read) {
            "" => local(node).to_owned(),
            prefix => format!("{prefix}:{}", local(node)),
        };
        if node == element {
            tag = written;
        } else {
            let value = doc.value(node).expect("an attribute has a value");
            attributes.push((sort_key, written, value));
        }
    }
    attributes.sort();

    let mut declarations: Vec<(String, &str)> = declared
        .last()
        .into_iter()
        .flatten()
        .map(|&(uri, prefix)| match prefix {
            "" => ("xmlns".to_owned(), uri),
            prefix => (format!("xmlns:{prefix}"), uri),
        })
        .collect();
    declarations.sort();

    out.extend(["<", &tag]);
    let attributes = attributes.iter().map(|(_, name, value)| (name, *value));
    for (name, value) in declarations.iter().map(|(n, v)| (n, *v)).chain(attributes) {
        out.extend([" ", name, "=\""]);
        escape(out, value, true);
        out.push('"');
    }
    out.push('>');
    tag
}

/// The prefix to write `uri` with, declaring it on the innermost level of `declared` when no
/// written declaration serves. `own` is the prefix of the node, used where the tree carries no
/// declaration for `uri`.
fn resolve<'a>(
    uri: &'a str,
    own: &'a str,
    declared: &mut Frames<'a>,
    read: &Frames<'a>,
) -> &'a str {
    let mut shadowed = Vec::new();
    for &(namespace, prefix) in declared.iter().rev().flatten() {
        if namespace == uri && !shadowed.contains(&prefix) {
            return prefix;
        }
        shadowed.push(prefix);
    }
    if uri.is_empty() && !shadowed.contains(&"") {
        return "";
    }
    // Linear in the declarations of all preceding siblings.
    let prefix = match read.iter().rev().flatten().find(|&&(n, _)| n == uri) {
        Some(&(_, prefix)) => prefix,
        None if uri.is_empty() => return "",
        None => own,
    };
    let level = declared.last_mut().expect("one level stays open");
    level.push((uri, prefix));
    prefix
}

/// Appends `value` with the escapes of canonical character data, or of an attribute value.
fn escape(out: &mut String, value: &str, attribute: bool) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' if !attribute => out.push_str("&gt;"),
            '"' if attribute => out.push_str("&quot;"),
            '\t' if attribute => out.push_str("&#x9;"),
            '\n' if attribute => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c => out.push(c),
        }
    }
}

// Each expected output is what Python 3.14's `xml.etree.ElementTree.canonicalize` writes for
// the same input.
#[cfg(test)]
mod tests {
    use super::canonicalize;
    use crate::tree::Builder;
    use crate::{Document, Options, Position, parse};

    fn parsed(input: &str) -> Document {
        parse(input.as_bytes(), &Options::default()).expect(input)
    }

    fn check(cases: &[(&str, &str)]) {
        for (input, expected) in cases {
            let out = canonicalize(&parsed(input), |_, _| true);
            assert_eq!(out, *expected, "{input}");
        }
    }

    #[test]
    fn c14n_writes_recorder_bytes() {
        check(&[
            (
                r#"<?p d?><!--c--><a b="x" xmlns:z="urn:z" z:k="&#9;" A="1">&#13;<!--in--><?q a<b?></a><?s?>"#,
                "<?p d?>\n<a xmlns:z=\"urn:z\" A=\"1\" b=\"x\" z:k=\"&#x9;\">&#xD;<?q a&lt;b?></a>\n<?s?>",
            ),
            (
                "<a k='&amp;&lt;&gt;&quot;&apos;&#9;&#10;&#13;'>&amp;&lt;&gt;\"'&#9;&#10;&#13;<![CDATA[<&>]]><b/><c></c><?t?> </a>",
                "<a k=\"&amp;&lt;>&quot;'&#x9;&#xA;&#xD;\">&amp;&lt;&gt;\"'\t\n&#xD;&lt;&amp;&gt;<b></b><c></c><?t?> </a>",
            ),
            // Attributes sort by `{uri}local`, so an unprefixed non-ASCII name follows them.
            (
                r#"<a xmlns:a="urn:z" xmlns:b="urn:a" é="4" a:x="1" xml:lang="de" b:y="2" plain="3" a="0"/>"#,
                r#"<a xmlns:a="urn:z" xmlns:b="urn:a" a="0" plain="3" xml:lang="de" b:y="2" a:x="1" é="4"></a>"#,
            ),
        ]);
    }

    #[test]
    fn c14n_namespaces_choose_the_recorder_prefix() {
        check(&[
            (
                r#"<p:a xmlns:p="u" xmlns:q="u"><q:b q:k="1"/></p:a>"#,
                r#"<p:a xmlns:p="u"><p:b p:k="1"></p:b></p:a>"#,
            ),
            (
                r#"<p:a xmlns:p="u1"><p:b xmlns:p="u2"/><p:c/></p:a>"#,
                r#"<p:a xmlns:p="u1"><p:b xmlns:p="u2"></p:b><p:c></p:c></p:a>"#,
            ),
            (
                r#"<a xmlns="urn:d" k="1"><b xmlns=""><c/></b><d/></a>"#,
                r#"<a xmlns="urn:d" k="1"><b xmlns=""><c></c></b><d></d></a>"#,
            ),
            (
                r#"<a xmlns:xs="urn:x" type="xs:string"><b location="/xs:b"/></a>"#,
                r#"<a type="xs:string"><b location="/xs:b"></b></a>"#,
            ),
            // The declaration of an earlier sibling wins over the one in scope.
            (
                r#"<r><a xmlns:p="u1"><p:x/></a><b xmlns:q="u1"><q:y/></b></r>"#,
                r#"<r><a><p:x xmlns:p="u1"></p:x></a><b><p:y xmlns:p="u1"></p:y></b></r>"#,
            ),
            // An attribute of the default namespace loses its prefix.
            (
                r#"<a xmlns="urn:d" xmlns:p="urn:d" p:k="1"/>"#,
                r#"<a xmlns="urn:d" k="1"></a>"#,
            ),
        ]);
    }

    #[test]
    fn c14n_namespaces_declare_what_a_built_tree_omits() {
        let at = Position { line: 1, column: 1 };
        let mut builder = Builder::new(8);
        let namespace = builder.namespace("u");
        builder
            .start_element("p:a", Some(namespace), &[], at)
            .unwrap();
        builder.attribute("p:k", Some(namespace), "1", at).unwrap();
        builder.end_element();
        let out = canonicalize(&builder.finish(), |_, _| true);
        assert_eq!(out, r#"<p:a xmlns:p="u" p:k="1"></p:a>"#);
    }

    #[test]
    fn c14n_deep_nesting() {
        let options = Options {
            max_depth: 10_000,
            ..Options::default()
        };
        let input = "<a>".repeat(10_000) + &"</a>".repeat(10_000);
        let doc = parse(input.as_bytes(), &options).expect("within the depth limit");
        assert!(canonicalize(&doc, |_, _| true) == input);
    }

    /// Canonicalizes without the elements named `m`.
    fn without_m(input: &str) -> String {
        canonicalize(&parsed(input), |doc, node| {
            doc.local_name(node) != Some("m")
        })
    }

    #[test]
    fn c14n_filter_leaves_out_a_subtree_and_its_declarations() {
        for (input, expected) in [
            (
                r#"<r xmlns:p="u1"><p:m xmlns:d="u2"><d:x/></p:m><p:n/></r>"#,
                r#"<r><p:n xmlns:p="u1"></p:n></r>"#,
            ),
            // What the rejected element itself declares still names a later sibling's
            // namespace; what its descendants declare does not.
            (
                r#"<r><m xmlns:p="u1"/><b xmlns:q="u1"><q:y/></b></r>"#,
                r#"<r><b><p:y xmlns:p="u1"></p:y></b></r>"#,
            ),
            (
                r#"<r><m><i xmlns:p="u1"/></m><b xmlns:q="u1"><q:y/></b></r>"#,
                r#"<r><b><q:y xmlns:q="u1"></q:y></b></r>"#,
            ),
            ("<?a?><m/><?b?>", "<?a?>\n<?b?>\n"),
        ] {
            assert_eq!(without_m(input), expected, "{input}");
        }
    }

    #[test]
    fn c14n_filter_leaves_out_one_text_node() {
        let doc = parsed("<a>x<b>x</b>y</a>");
        let a = doc.children(doc.root()).next().unwrap();
        let first = doc.children(a).next().unwrap();
        let out = canonicalize(&doc, |_, node| node != first);
        assert_eq!(out, "<a><b>x</b>y</a>");
    }
}
