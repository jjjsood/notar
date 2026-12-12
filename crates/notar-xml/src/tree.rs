use crate::{Error, Limit, Position};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// The namespace name the prefix `xml` is bound to.
pub(crate) const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

/// The kind of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Document,
    Element,
    Attribute,
    /// An `xmlns` or `xmlns:*` of an element, which is not one of its attributes.
    NamespaceDeclaration,
    Text,
    Comment,
    ProcessingInstruction,
}

/// A node of one [`Document`]. Identifiers of one document compare in document order: an
/// element, then its namespace declarations, then its attributes, then its children.
///
/// Passing it to another document is a caller error: the accessors then answer for an unrelated
/// node or panic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(u32);

/// 0 names the document node, which is nobody's sibling.
const NO_SIBLING: u32 = 0;

#[derive(Debug)]
struct Record {
    kind: NodeKind,
    parent: u32,
    next_sibling: u32,
    /// Last node of the subtree, the node itself when nothing follows it inside.
    subtree_end: u32,
    /// Index into `names`; meaningful for elements, attributes, namespace declarations (the
    /// declared prefix) and processing instructions.
    name: u32,
    /// Range of `text`; empty for the document and elements.
    value: Range<u32>,
    /// Index into `scopes`; meaningful for elements.
    scope: u32,
}

#[derive(Debug)]
struct Name {
    qualified: Box<str>,
    /// Byte offset of the local part in `qualified`.
    local: u32,
    /// Index into `namespaces`.
    namespace: Option<u32>,
}

/// The declarations of one element on top of those of the enclosing scope. Scope 0 is that of
/// the document node and is its own parent.
#[derive(Debug)]
struct Scope {
    parent: u32,
    element: u32,
}

/// An immutable XML tree.
#[derive(Debug)]
pub struct Document {
    nodes: Vec<Record>,
    names: Vec<Name>,
    namespaces: Vec<Box<str>>,
    scopes: Vec<Scope>,
    text: String,
    /// Indexed by node; `None` for a tree without source text.
    positions: Option<Vec<Position>>,
    /// Of each parsed element, in document order: where its start tag and the element end.
    tag_ends: Vec<(u32, Position, Position)>,
    document_uri: Option<Box<str>>,
    base_uri: Option<Box<str>>,
    /// The tree's top node is record 1, and record 0 is no node of it.
    parentless: bool,
}

/// Equality of the trees: node kinds, nesting, names as written, namespace names and values, in
/// document order. Positions and the URIs a host gives are not compared.
impl PartialEq for Document {
    fn eq(&self, other: &Self) -> bool {
        self.parentless == other.parentless
            && self.nodes.len() == other.nodes.len()
            && (0..self.nodes.len() as u32).map(NodeId).all(|n| {
                self.kind(n) == other.kind(n)
                    && self.parent(n) == other.parent(n)
                    && self.name(n) == other.name(n)
                    && self.namespace_uri(n) == other.namespace_uri(n)
                    && self.value(n) == other.value(n)
            })
    }
}

impl Eq for Document {}

impl Document {
    /// The document node, or the top node of a tree built without one
    /// ([`TreeBuilder::parentless`]).
    pub fn root(&self) -> NodeId {
        NodeId(u32::from(self.parentless))
    }

    /// This tree with `uri` as its document URI: the URI the host gives the document. The
    /// engine never resolves or fetches it.
    #[must_use]
    pub fn with_document_uri(mut self, uri: &str) -> Self {
        self.document_uri = Some(uri.into());
        self
    }

    /// The URI the host gave the document, `None` where it gave none.
    pub fn document_uri(&self) -> Option<&str> {
        self.document_uri.as_deref()
    }

    /// This tree with `uri` as the base URI of its document node, without giving it a document
    /// URI. The engine never resolves or fetches it.
    #[must_use]
    pub fn with_base_uri(mut self, uri: &str) -> Self {
        self.base_uri = Some(uri.into());
        self
    }

    /// The base URI of the document node: the one the host gave, else the document URI.
    pub fn base_uri(&self) -> Option<&str> {
        self.base_uri.as_deref().or(self.document_uri())
    }

    /// What `node` is.
    pub fn kind(&self, node: NodeId) -> NodeKind {
        self.record(node).kind
    }

    /// The name as written, prefix included, of an element or attribute, the declared prefix of
    /// a namespace declaration (empty for the default namespace), or the target of a processing
    /// instruction.
    pub fn name(&self, node: NodeId) -> Option<&str> {
        Some(&self.entry(node)?.qualified)
    }

    /// The prefix an element or attribute is written with.
    pub fn prefix(&self, node: NodeId) -> Option<&str> {
        let name = self.entry(node)?;
        let colon = name.local.checked_sub(1)?;
        Some(&name.qualified[..colon as usize])
    }

    /// The name of an element or attribute without its prefix, or the target of a processing
    /// instruction.
    pub fn local_name(&self, node: NodeId) -> Option<&str> {
        if self.kind(node) == NodeKind::NamespaceDeclaration {
            return None;
        }
        let name = self.entry(node)?;
        Some(&name.qualified[name.local as usize..])
    }

    /// The namespace name of an element or attribute that is in a namespace.
    pub fn namespace_uri(&self, node: NodeId) -> Option<&str> {
        let namespace = self.entry(node)?.namespace?;
        Some(&self.namespaces[namespace as usize])
    }

    /// The content of an attribute, text or comment node, the namespace name of a namespace
    /// declaration (empty where it undeclares the default), or the data of a processing
    /// instruction.
    pub fn value(&self, node: NodeId) -> Option<&str> {
        let record = self.record(node);
        match record.kind {
            NodeKind::Document | NodeKind::Element => None,
            _ => Some(&self.text[record.value.start as usize..record.value.end as usize]),
        }
    }

    /// [`value`](Self::value), or for the document and elements the text of all descendant text
    /// nodes in document order.
    pub fn string_value(&self, node: NodeId) -> Cow<'_, str> {
        if let Some(value) = self.value(node) {
            return Cow::Borrowed(value);
        }
        (node.0 + 1..=self.record(node).subtree_end)
            .map(NodeId)
            .filter(|&n| self.kind(n) == NodeKind::Text)
            .filter_map(|n| self.value(n))
            .collect::<String>()
            .into()
    }

    /// The element or document holding `node`; the element, for an attribute.
    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        (node.0 > u32::from(self.parentless)).then(|| NodeId(self.record(node).parent))
    }

    /// The following child of the same parent. Attributes have no siblings.
    pub fn next_sibling(&self, node: NodeId) -> Option<NodeId> {
        let next = self.record(node).next_sibling;
        (next != NO_SIBLING).then_some(NodeId(next))
    }

    /// The last node of the subtree of `node`, `node` itself when it has no namespace
    /// declarations, attributes or children. These and all descendants of `node` are exactly the
    /// identities after it up to and including this one.
    pub fn subtree_end(&self, node: NodeId) -> NodeId {
        NodeId(self.record(node).subtree_end)
    }

    /// The child nodes in document order. Attributes and namespace declarations are not children.
    pub fn children(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let first = (node.0 + 1..=self.record(node).subtree_end)
            .map(NodeId)
            .find(|&n| {
                !matches!(
                    self.kind(n),
                    NodeKind::Attribute | NodeKind::NamespaceDeclaration
                )
            });
        std::iter::successors(first, |&n| self.next_sibling(n))
    }

    /// The attributes of an element in document order.
    pub fn attributes(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        (node.0 + 1..=self.record(node).subtree_end)
            .map(NodeId)
            .skip_while(|&n| self.kind(n) == NodeKind::NamespaceDeclaration)
            .take_while(|&n| self.kind(n) == NodeKind::Attribute)
    }

    /// The namespace declarations of an element in the order they are written.
    pub fn namespace_declarations(&self, element: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        (element.0 + 1..=self.record(element).subtree_end)
            .map(NodeId)
            .take_while(|&n| self.kind(n) == NodeKind::NamespaceDeclaration)
    }

    /// The (prefix, namespace name) pairs in scope at an element, innermost declarations first,
    /// each prefix once. The default namespace has the empty prefix and is absent where none is
    /// declared; `xml` is always present.
    pub fn in_scope_namespaces(&self, element: NodeId) -> impl Iterator<Item = (&str, &str)> {
        let mut seen = BTreeSet::new();
        self.bindings(self.record(element).scope)
            .filter(move |&(prefix, _)| seen.insert(prefix))
            .filter(|(_, namespace)| !namespace.is_empty())
    }

    /// Where a parsed node starts: an element, comment or processing instruction at its `<`,
    /// an attribute or namespace declaration at its name, a text node at its first character or
    /// at the CDATA section or reference that yields it. The document node is at line 1,
    /// column 1.
    pub fn position(&self, node: NodeId) -> Option<Position> {
        self.positions.as_ref()?.get(node.0 as usize).copied()
    }

    /// Where the start tag of a parsed element ends: after its `>` or `/>`.
    pub fn start_tag_end(&self, node: NodeId) -> Option<Position> {
        self.tag_ends(node).map(|(start, _)| start)
    }

    /// Where a parsed element ends: after the `>` of its end tag, or of its empty-element tag.
    pub fn end_tag_end(&self, node: NodeId) -> Option<Position> {
        self.tag_ends(node).map(|(_, end)| end)
    }

    fn tag_ends(&self, node: NodeId) -> Option<(Position, Position)> {
        let ends = &self.tag_ends;
        let at = ends
            .binary_search_by_key(&node.0, |&(node, ..)| node)
            .ok()?;
        Some((ends[at].1, ends[at].2))
    }

    fn record(&self, node: NodeId) -> &Record {
        self.nodes
            .get(node.0 as usize)
            .expect("a NodeId is only used with the document that issued it")
    }

    fn entry(&self, node: NodeId) -> Option<&Name> {
        let record = self.record(node);
        match record.kind {
            NodeKind::Element
            | NodeKind::Attribute
            | NodeKind::NamespaceDeclaration
            | NodeKind::ProcessingInstruction => Some(&self.names[record.name as usize]),
            _ => None,
        }
    }

    /// Every (prefix, namespace name) declared along the chain of `scope`, innermost first and
    /// shadowed ones included, ending with the implicit `xml` binding.
    fn bindings(&self, scope: u32) -> impl Iterator<Item = (&str, &str)> {
        std::iter::successors(Some(scope), |&scope| {
            (scope != 0).then(|| self.scopes[scope as usize].parent)
        })
        .flat_map(|scope| self.namespace_declarations(NodeId(self.scopes[scope as usize].element)))
        .map(|declaration| {
            self.name(declaration)
                .zip(self.value(declaration))
                .expect("a declaration has a prefix and a value")
        })
        .chain([("xml", XML_NAMESPACE)])
    }
}

struct Open {
    node: u32,
    last_child: u32,
}

/// Fills a [`Document`] in document order. The caller keeps `start_element` and `end_element`
/// balanced and adds an element's attributes before its content.
///
/// Indices and text offsets are `u32`. A parsed tree keeps them below `u32::MAX` because records
/// and text bytes never outnumber decoded text bytes, which the size limit holds under it; the
/// text of a built tree is checked against it.
pub(crate) struct Builder {
    doc: Document,
    /// Indices into `names`, by namespace and then by qualified name.
    name_ids: BTreeMap<Option<u32>, BTreeMap<Box<str>, u32>>,
    namespace_ids: BTreeMap<Box<str>, u32>,
    /// What each prefix is bound to by the open elements, innermost last: indices into
    /// `namespaces`, `None` where the default namespace is undeclared.
    bindings: BTreeMap<Box<str>, Vec<Option<u32>>>,
    open: Vec<Open>,
    /// Records allowed besides the document node.
    max_nodes: u32,
}

impl Builder {
    pub(crate) fn new(max_nodes: u32) -> Self {
        let document = Record {
            kind: NodeKind::Document,
            parent: 0,
            next_sibling: NO_SIBLING,
            subtree_end: 0,
            name: 0,
            value: 0..0,
            scope: 0,
        };
        let mut builder = Self {
            doc: Document {
                nodes: vec![document],
                names: Vec::new(),
                namespaces: Vec::new(),
                scopes: vec![Scope {
                    parent: 0,
                    element: 0,
                }],
                text: String::new(),
                positions: Some(vec![Position { line: 1, column: 1 }]),
                tag_ends: Vec::new(),
                document_uri: None,
                base_uri: None,
                parentless: false,
            },
            name_ids: BTreeMap::new(),
            namespace_ids: BTreeMap::new(),
            bindings: BTreeMap::new(),
            open: vec![Open {
                node: 0,
                last_child: NO_SIBLING,
            }],
            max_nodes,
        };
        let xml = builder.namespace(XML_NAMESPACE);
        builder.bindings.insert("xml".into(), vec![Some(xml)]);
        builder
    }

    /// `declarations` holds the element's (prefix, namespace name, position), the prefix empty
    /// for the default namespace.
    pub(crate) fn start_element(
        &mut self,
        name: &str,
        namespace: Option<u32>,
        declarations: &[(&str, &str, Position)],
        at: Position,
    ) -> Result<(), Error> {
        let name = self.intern(name, namespace);
        let node = self.child(NodeKind::Element, name, "", at)?;
        self.open.push(Open {
            node,
            last_child: NO_SIBLING,
        });
        if declarations.is_empty() {
            return Ok(());
        }
        for &(prefix, namespace, at) in declarations {
            let id = (!namespace.is_empty()).then(|| self.namespace(namespace));
            self.bindings.entry(prefix.into()).or_default().push(id);
            let prefix = self.intern(prefix, None);
            self.push(NodeKind::NamespaceDeclaration, prefix, namespace, at)?;
        }
        let scope = self.doc.scopes.len() as u32;
        self.doc.scopes.push(Scope {
            parent: self.doc.nodes[node as usize].scope,
            element: node,
        });
        self.doc.nodes[node as usize].scope = scope;
        Ok(())
    }

    pub(crate) fn attribute(
        &mut self,
        name: &str,
        namespace: Option<u32>,
        value: &str,
        at: Position,
    ) -> Result<(), Error> {
        let name = self.intern(name, namespace);
        self.push(NodeKind::Attribute, name, value, at)?;
        Ok(())
    }

    /// The namespace `prefix` is bound to inside the innermost open element, the empty prefix
    /// standing for the default namespace.
    pub(crate) fn lookup(&self, prefix: &str) -> Option<u32> {
        *self.bindings.get(prefix)?.last()?
    }

    /// The identifier of a namespace name: equal names have equal identifiers.
    pub(crate) fn namespace(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.namespace_ids.get(name) {
            return id;
        }
        let id = self.doc.namespaces.len() as u32;
        self.doc.namespaces.push(name.into());
        self.namespace_ids.insert(name.into(), id);
        id
    }

    /// Adjacent pieces form one text node; an empty piece adds nothing.
    pub(crate) fn text(&mut self, piece: &str, at: Position) -> Result<(), Error> {
        if piece.is_empty() {
            return Ok(());
        }
        let open = self.open_node();
        match self.doc.nodes.last_mut() {
            Some(last) if last.kind == NodeKind::Text && last.parent == open => {
                last.value.end = text_end(self.doc.text.len(), piece.len())?;
                self.doc.text.push_str(piece);
            }
            _ => {
                self.child(NodeKind::Text, 0, piece, at)?;
            }
        }
        Ok(())
    }

    pub(crate) fn comment(&mut self, data: &str, at: Position) -> Result<(), Error> {
        self.child(NodeKind::Comment, 0, data, at)?;
        Ok(())
    }

    pub(crate) fn processing_instruction(
        &mut self,
        target: &str,
        data: &str,
        at: Position,
    ) -> Result<(), Error> {
        let target = self.intern(target, None);
        self.child(NodeKind::ProcessingInstruction, target, data, at)?;
        Ok(())
    }

    /// The open element's start tag ends at `at`.
    pub(crate) fn start_tag_ends(&mut self, at: Position) {
        let node = self.open_node();
        self.doc.tag_ends.push((node, at, at));
    }

    /// The open element ends at `at`.
    pub(crate) fn end_tag_ends(&mut self, at: Position) {
        let node = self.open_node();
        let ends = &mut self.doc.tag_ends;
        let found = ends.binary_search_by_key(&node, |&(node, ..)| node);
        ends[found.expect("a parsed element's start tag is recorded")].2 = at;
    }

    pub(crate) fn end_element(&mut self) {
        let element = self.open.pop().expect("end_element follows start_element");
        self.close(element.node);
        for declaration in self.doc.namespace_declarations(NodeId(element.node)) {
            self.doc
                .name(declaration)
                .and_then(|prefix| self.bindings.get_mut(prefix)?.pop())
                .expect("every declaration of an open element is bound");
        }
    }

    pub(crate) fn finish(mut self) -> Document {
        assert_eq!(self.open.len(), 1, "every started element is ended");
        self.close(0);
        self.doc
    }

    fn close(&mut self, node: u32) {
        self.doc.nodes[node as usize].subtree_end = self.doc.nodes.len() as u32 - 1;
    }

    fn open_node(&self) -> u32 {
        self.open.last().expect("the document stays open").node
    }

    fn child(
        &mut self,
        kind: NodeKind,
        name: u32,
        value: &str,
        at: Position,
    ) -> Result<u32, Error> {
        let node = self.push(kind, name, value, at)?;
        let parent = self.open.last_mut().expect("the document stays open");
        let previous = std::mem::replace(&mut parent.last_child, node);
        if previous != NO_SIBLING {
            self.doc.nodes[previous as usize].next_sibling = node;
        }
        Ok(node)
    }

    fn push(&mut self, kind: NodeKind, name: u32, value: &str, at: Position) -> Result<u32, Error> {
        // The document node is a record that does not count.
        if self.doc.nodes.len() > self.max_nodes as usize {
            return Err(Error::Limit {
                limit: Limit::Nodes,
                maximum: self.max_nodes,
                position: self.doc.positions.is_some().then_some(at),
            });
        }
        let node = self.doc.nodes.len() as u32;
        let parent = self.open_node();
        let start = self.doc.text.len() as u32;
        let end = text_end(self.doc.text.len(), value.len())?;
        self.doc.text.push_str(value);
        self.doc.nodes.push(Record {
            kind,
            parent,
            next_sibling: NO_SIBLING,
            subtree_end: node,
            name,
            value: start..end,
            scope: self.doc.nodes[parent as usize].scope,
        });
        if let Some(positions) = &mut self.doc.positions {
            positions.push(at);
        }
        Ok(node)
    }

    /// `name` is a QName: its local part follows the colon, if there is one.
    fn intern(&mut self, name: &str, namespace: Option<u32>) -> u32 {
        let ids = self.name_ids.entry(namespace).or_default();
        if let Some(&id) = ids.get(name) {
            return id;
        }
        let id = self.doc.names.len() as u32;
        self.doc.names.push(Name {
            qualified: name.into(),
            local: name.find(':').map_or(0, |colon| colon as u32 + 1),
            namespace,
        });
        ids.insert(name.into(), id);
        id
    }
}

/// The offset behind `added` bytes appended to a tree's text of `length` bytes.
fn text_end(length: usize, added: usize) -> Result<u32, Error> {
    length
        .checked_add(added)
        .and_then(|end| u32::try_from(end).ok())
        .ok_or(Error::Limit {
            limit: Limit::InputBytes,
            maximum: u32::MAX,
            position: None,
        })
}

/// Stands in for the position a constructed node does not have.
const NOWHERE: Position = Position { line: 0, column: 0 };

/// Builds a [`Document`] without source positions from calls in document order, declaring what
/// the names need and inventing a prefix `ns0`, `ns1`, … where a name's own cannot be declared.
///
/// Text and values hold XML characters only. More than `max_nodes` nodes or 4 GiB of text yield
/// [`Error::Limit`], after which the builder is of no further use.
pub struct TreeBuilder {
    builder: Builder,
    /// The element last started, until its first content or its end.
    pending: Option<StartTag>,
}

/// A start tag not yet written, with its namespaces fixed up.
#[derive(Default)]
struct StartTag {
    name: String,
    namespace: Option<u32>,
    /// (prefix, namespace name)
    declarations: Vec<(String, String)>,
    /// Indices into `declarations`, by prefix.
    prefixes: BTreeMap<String, usize>,
    /// (name as written, namespace, value)
    attributes: Vec<(String, Option<u32>, String)>,
    /// Indices into `attributes`, by expanded name.
    expanded: BTreeMap<(Option<u32>, String), usize>,
    /// Bytes of the namespace names and values.
    bytes: usize,
    /// The number the next invented prefix is tried with.
    invented: u32,
}

impl StartTag {
    fn declare(&mut self, prefix: &str, namespace: &str) {
        self.prefixes
            .insert(prefix.to_owned(), self.declarations.len());
        self.declarations
            .push((prefix.to_owned(), namespace.to_owned()));
        self.bytes = self.bytes.saturating_add(namespace.len());
    }
}

/// The prefix, empty if there is none, and the local part of a QName.
fn split(name: &str) -> (&str, &str) {
    name.split_once(':').unwrap_or(("", name))
}

fn qualified(prefix: &str, local: &str) -> String {
    match prefix {
        "" => local.to_owned(),
        _ => format!("{prefix}:{local}"),
    }
}

impl TreeBuilder {
    /// A builder of an empty document.
    pub fn new(max_nodes: u32) -> Self {
        let mut builder = Builder::new(max_nodes);
        builder.doc.positions = None;
        Self {
            builder,
            pending: None,
        }
    }

    /// A builder of a tree without a document node. It takes exactly one top node of any kind, an
    /// attribute included, which is the tree's [`root`](Document::root). An empty
    /// [`text`](Self::text) at the top is a node.
    pub fn parentless(max_nodes: u32) -> Self {
        let mut tree = Self::new(max_nodes);
        tree.builder.doc.parentless = true;
        tree
    }

    /// Opens an element as the next child of the open one. `declarations` holds its (prefix,
    /// namespace name) pairs, the prefix empty for the default namespace.
    pub fn start_element(
        &mut self,
        name: &str,
        namespace: Option<&str>,
        declarations: &[(&str, &str)],
    ) -> Result<(), Error> {
        self.flush();
        self.assert_room();
        let namespace = namespace.filter(|name| !name.is_empty());
        let mut tag = StartTag::default();
        for &(prefix, uri) in declarations {
            let wanted = Some(uri).filter(|uri| !uri.is_empty());
            if prefix != "xml"
                && !tag.prefixes.contains_key(prefix)
                && self.in_scope(&tag, prefix) != wanted
            {
                tag.declare(prefix, uri);
            }
        }
        let (written, local) = split(name);
        let mut prefix = match namespace {
            None => "",
            Some(XML_NAMESPACE) => "xml",
            Some(_) => written,
        }
        .to_owned();
        if self.in_scope(&tag, &prefix) != namespace {
            match tag.prefixes.get(&prefix).copied() {
                // The element's own name outranks a default namespace declared beside it.
                Some(at) if namespace.is_none() => tag.declarations[at].1.clear(),
                None if prefix != "xml" => tag.declare(&prefix, namespace.unwrap_or_default()),
                _ => {
                    prefix = self.invent(&mut tag);
                    tag.declare(&prefix, namespace.unwrap_or_default());
                }
            }
        }
        tag.name = qualified(&prefix, local);
        tag.namespace = namespace.map(|name| self.builder.namespace(name));
        self.admit(&tag)?;
        self.pending = Some(tag);
        Ok(())
    }

    /// Adds an attribute to the element last started, replacing one of the same expanded name.
    ///
    /// # Panics
    ///
    /// If [`in_start_tag`](Self::in_start_tag) is false, other than for the top node of a
    /// parentless tree.
    pub fn attribute(
        &mut self,
        name: &str,
        namespace: Option<&str>,
        value: &str,
    ) -> Result<(), Error> {
        let namespace = namespace.filter(|name| !name.is_empty());
        let id = namespace.map(|name| self.builder.namespace(name));
        let (prefix, local) = split(name);
        let Some(mut tag) = self.pending.take() else {
            assert!(
                self.builder.doc.parentless && self.builder.doc.nodes.len() == 1,
                "attributes of an element precede its content"
            );
            // No element carries a declaration, but a namespaced attribute has a prefix.
            let prefix = match namespace {
                None => "",
                Some(XML_NAMESPACE) => "xml",
                Some(_) if prefix.is_empty() => "ns0",
                Some(_) => prefix,
            };
            let name = qualified(prefix, local);
            return self.builder.attribute(&name, id, value, NOWHERE);
        };
        let key = (id, local.to_owned());
        let replaced = tag.expanded.get(&key).copied();
        let usable = !prefix.is_empty() && prefix != "xml";
        let written = match namespace {
            None => local.to_owned(),
            Some(XML_NAMESPACE) => qualified("xml", local),
            Some(uri) if usable && self.in_scope(&tag, prefix) == Some(uri) => name.to_owned(),
            Some(uri) if usable && self.in_scope(&tag, prefix).is_none() => {
                tag.declare(prefix, uri);
                name.to_owned()
            }
            Some(uri) => match replaced {
                Some(at) => tag.attributes[at].0.clone(),
                None => {
                    let prefix = self.invent(&mut tag);
                    tag.declare(&prefix, uri);
                    qualified(&prefix, local)
                }
            },
        };
        tag.bytes = tag.bytes.saturating_add(value.len());
        let attribute = (written, id, value.to_owned());
        match replaced {
            Some(at) => {
                tag.bytes -= tag.attributes[at].2.len();
                tag.attributes[at] = attribute;
            }
            None => {
                tag.expanded.insert(key, tag.attributes.len());
                tag.attributes.push(attribute);
            }
        }
        self.admit(&tag)?;
        self.pending = Some(tag);
        Ok(())
    }

    /// Whether an element has been started and has no content yet, so that it takes attributes.
    pub fn in_start_tag(&self) -> bool {
        self.pending.is_some()
    }

    /// Adds text. Adjacent pieces form one text node; an empty piece adds nothing, except as the
    /// top node of a parentless tree.
    pub fn text(&mut self, piece: &str) -> Result<(), Error> {
        let top =
            self.builder.doc.parentless && self.pending.is_none() && self.builder.open.len() == 1;
        if top && self.builder.doc.nodes.len() == 1 {
            return self
                .builder
                .child(NodeKind::Text, 0, piece, NOWHERE)
                .map(drop);
        }
        if piece.is_empty() {
            return Ok(());
        }
        self.flush();
        if !matches!(self.builder.doc.nodes.last(), Some(last) if last.kind == NodeKind::Text) {
            self.assert_room();
        }
        self.builder.text(piece, NOWHERE)
    }

    /// Adds a comment. `data` holds no `--` and does not end in `-`.
    pub fn comment(&mut self, data: &str) -> Result<(), Error> {
        self.flush();
        self.assert_room();
        self.builder.comment(data, NOWHERE)
    }

    /// Adds a processing instruction. `data` holds no `?>`.
    pub fn processing_instruction(&mut self, target: &str, data: &str) -> Result<(), Error> {
        self.flush();
        self.assert_room();
        self.builder.processing_instruction(target, data, NOWHERE)
    }

    /// Closes the open element.
    ///
    /// # Panics
    ///
    /// If no element is open.
    pub fn end_element(&mut self) {
        self.flush();
        assert!(
            self.builder.open.len() > 1,
            "end_element follows start_element"
        );
        self.builder.end_element();
    }

    /// The tree built.
    ///
    /// # Panics
    ///
    /// If an element is still open, or a parentless tree has no node.
    pub fn finish(self) -> Document {
        assert!(self.pending.is_none(), "every started element is ended");
        assert!(
            !self.builder.doc.parentless || self.builder.doc.nodes.len() > 1,
            "a parentless tree has a top node"
        );
        self.builder.finish()
    }

    fn assert_room(&self) {
        assert!(
            !self.builder.doc.parentless
                || self.builder.open.len() > 1
                || self.builder.doc.nodes.len() == 1,
            "a parentless tree has one top node"
        );
    }

    /// The namespace `prefix` is bound to inside `tag`.
    fn in_scope<'a>(&'a self, tag: &'a StartTag, prefix: &str) -> Option<&'a str> {
        match tag.prefixes.get(prefix) {
            Some(&at) => Some(&*tag.declarations[at].1).filter(|uri| !uri.is_empty()),
            None => self
                .builder
                .lookup(prefix)
                .map(|id| &*self.builder.doc.namespaces[id as usize]),
        }
    }

    /// A prefix bound to nothing inside `tag`.
    fn invent(&self, tag: &mut StartTag) -> String {
        loop {
            let prefix = format!("ns{}", tag.invented);
            tag.invented += 1;
            if self.in_scope(tag, &prefix).is_none() {
                return prefix;
            }
        }
    }

    /// Checks the limits for `tag` ahead of writing it, so that writing it cannot fail.
    fn admit(&self, tag: &StartTag) -> Result<(), Error> {
        let doc = &self.builder.doc;
        // The element takes the place of the document node, which does not count.
        let records = doc.nodes.len() + tag.declarations.len() + tag.attributes.len();
        if records > self.builder.max_nodes as usize {
            return Err(Error::Limit {
                limit: Limit::Nodes,
                maximum: self.builder.max_nodes,
                position: None,
            });
        }
        text_end(doc.text.len(), tag.bytes).map(drop)
    }

    /// Writes the pending start tag.
    fn flush(&mut self) {
        let Some(tag) = self.pending.take() else {
            return;
        };
        let declarations: Vec<_> = tag
            .declarations
            .iter()
            .map(|(prefix, namespace)| (&**prefix, &**namespace, NOWHERE))
            .collect();
        let builder = &mut self.builder;
        builder
            .start_element(&tag.name, tag.namespace, &declarations, NOWHERE)
            .and_then(|()| {
                tag.attributes
                    .iter()
                    .try_for_each(|(name, namespace, value)| {
                        builder.attribute(name, *namespace, value, NOWHERE)
                    })
            })
            .expect("a start tag is checked against the limits as it is filled");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructed_tree_text_past_four_gibibytes_is_a_limit() {
        let most = u32::MAX as usize;
        assert_eq!(text_end(most - 1, 1), Ok(u32::MAX));
        for (length, added) in [(most, 1), (1, usize::MAX)] {
            assert_eq!(
                text_end(length, added),
                Err(Error::Limit {
                    limit: Limit::InputBytes,
                    maximum: u32::MAX,
                    position: None,
                })
            );
        }
    }
}
