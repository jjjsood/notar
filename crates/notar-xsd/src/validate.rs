//! One walk over a document in document order, with the state of each open element's content
//! model. The codes and the positions are those Xerces reports.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use notar_xml::{Document, NodeId, NodeKind, Position};
use notar_xpath::Atomic;

use crate::automaton::{Automaton, State, Term};
use crate::check::{Space, admits, equal};
use crate::model::{
    Builtin, Name, ProcessContents, SchemaSet, TypeDefinition, TypeId, TypeRef, Wildcard,
};
use crate::subset::{BUILTINS, UNREAD_BUILTINS, XSD, XSI};

/// The code of the finding that ends a list of findings that was cut.
const TRUNCATED: &str = "XSD-TRUNCATED";

/// A hostile document can break a rule in every element, each time with a long name.
const MAX_FINDINGS: usize = 10_000;
const MAX_MESSAGE_BYTES: usize = 4 << 20;

/// One way a document does not conform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The `cvc-*` name of the rule that is broken, as Xerces writes it, or `XSD-TRUNCATED`.
    pub code: &'static str,
    /// What is wrong, in words for a person to read.
    pub message: String,
    /// The element at fault.
    pub node: NodeId,
    /// After the element's start tag for what the tag shows, after its end for what its content
    /// shows. `None` for a document without source positions.
    pub position: Option<Position>,
}

/// What a complex type allows, everything its bases give it included.
#[derive(Debug, PartialEq)]
pub(crate) struct Compiled {
    pub content: ContentType,
    pub attributes: BTreeMap<Name, AttributeUse>,
    pub wildcard: Option<Wildcard>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct AttributeUse {
    pub required: bool,
    pub type_ref: TypeRef,
    pub fixed: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum ContentType {
    Empty,
    /// Text only, of these values.
    Simple(Space),
    Elements {
        mixed: bool,
        model: Automaton,
    },
}

/// What governs an element.
#[derive(Clone, Copy)]
enum Governing<'a> {
    /// Nothing: `anyType`, whose children are assessed where they are declared.
    Lax,
    Simple(TypeRef),
    Complex(&'a Compiled),
}

struct Open<'a> {
    node: NodeId,
    governing: Governing<'a>,
    state: State,
    /// The content model has refused a child and says no more.
    refused: bool,
    has_element: bool,
    has_text: bool,
    /// Text other than white space.
    has_characters: bool,
    /// The text children joined, where they are a value.
    text: Option<String>,
}

/// How a child is to be assessed.
enum Child {
    Skip,
    /// By the type of the particle that takes it.
    Declared(TypeRef),
    /// By its global declaration, if it has one; `strict` where it must.
    Global {
        strict: bool,
    },
}

struct Walk<'a> {
    set: &'a SchemaSet,
    document: &'a Document,
    findings: Vec<Finding>,
    message_bytes: usize,
    /// The list is full and ends with [`TRUNCATED`].
    cut: bool,
    /// The namespace names of the document met so far, by address and length.
    namespaces: BTreeMap<(usize, usize), Arc<str>>,
    /// The `xs:ID` values met so far.
    ids: BTreeSet<Arc<str>>,
}

impl SchemaSet {
    /// The ways `document` breaks the structure and the simple values this set declares, in
    /// document order. After 10,000 findings, or once their messages hold 4 MiB, the walk stops
    /// at the next one and lists `XSD-TRUNCATED` in its place.
    pub fn validate(&self, document: &Document) -> Vec<Finding> {
        let mut walk = Walk {
            set: self,
            document,
            findings: Vec::new(),
            message_bytes: 0,
            cut: false,
            namespaces: BTreeMap::new(),
            ids: BTreeSet::new(),
        };
        let mut open = Vec::new();
        let root = document
            .children(document.root())
            .find(|&n| document.kind(n) == NodeKind::Element);
        if let Some(root) = root {
            let child = Child::Global { strict: false };
            let frame = walk.start(root, child, true);
            open.extend(frame.map(|frame| (frame, document.children(root))));
        }
        while !walk.cut
            && let Some((parent, children)) = open.last_mut()
        {
            let Some(node) = children.next() else {
                walk.end(parent);
                open.pop();
                continue;
            };
            match document.kind(node) {
                NodeKind::Element => {
                    let child = walk.child(parent, node);
                    let frame = walk.start(node, child, false);
                    open.extend(frame.map(|frame| (frame, document.children(node))));
                }
                NodeKind::Text => {
                    let text = document.value(node).unwrap_or_default();
                    parent.has_text |= !text.is_empty();
                    parent.has_characters |= !text.chars().all(is_space);
                    if let Some(value) = &mut parent.text {
                        value.push_str(text);
                    }
                }
                _ => {}
            }
        }
        walk.findings
    }
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

impl<'a> Walk<'a> {
    /// `namespace`, copied once however often it is asked for: a hostile document can put a
    /// long one on every element.
    fn interned(&mut self, namespace: Option<&'a str>) -> Option<Arc<str>> {
        let namespace = namespace?;
        let key = (namespace.as_ptr() as usize, namespace.len());
        let held = self.namespaces.entry(key);
        Some(Arc::clone(held.or_insert_with(|| namespace.into())))
    }

    fn name(&mut self, node: NodeId) -> Name {
        Name {
            namespace: self.interned(self.document.namespace_uri(node)),
            local: self
                .document
                .local_name(node)
                .unwrap_or_default()
                .to_owned(),
        }
    }

    fn at_start(&mut self, node: NodeId, code: &'static str, message: String) {
        let position = self.document.start_tag_end(node);
        self.push(Finding {
            code,
            message,
            node,
            position,
        });
    }

    fn at_end(&mut self, node: NodeId, code: &'static str, message: String) {
        let position = self.document.end_tag_end(node);
        self.push(Finding {
            code,
            message,
            node,
            position,
        });
    }

    fn push(&mut self, mut finding: Finding) {
        if self.cut {
            return;
        }
        self.cut = self.findings.len() == MAX_FINDINGS || self.message_bytes >= MAX_MESSAGE_BYTES;
        if self.cut {
            finding.code = TRUNCATED;
            finding.message = "further schema findings are not listed".to_owned();
        }
        self.message_bytes += finding.message.len();
        self.findings.push(finding);
    }

    /// Holds the element `node` against the content of its parent.
    fn child(&mut self, parent: &mut Open<'a>, node: NodeId) -> Child {
        parent.has_element = true;
        let assess = Child::Global { strict: false };
        let Governing::Complex(complex) = parent.governing else {
            return assess;
        };
        let ContentType::Elements { model, .. } = &complex.content else {
            return assess;
        };
        if parent.refused {
            return assess;
        }
        let name = self.name(node);
        if let Some(term) = model.take(&mut parent.state, &name) {
            return match term {
                Term::Element(_, ty) => Child::Declared(*ty),
                Term::Any(wildcard) => match wildcard.process_contents {
                    ProcessContents::Skip => Child::Skip,
                    process => Child::Global {
                        strict: process == ProcessContents::Strict,
                    },
                },
            };
        }
        parent.refused = true;
        let more = model.may_continue(&parent.state);
        let (code, why) = match model.occurrence(&parent.state) {
            Some((count, min, _)) if more && count < min => (
                if min - count > 1 {
                    "cvc-complex-type.2.4.h"
                } else {
                    "cvc-complex-type.2.4.g"
                },
                "comes before an element has occurred often enough",
            ),
            Some((count, _, Some(max))) if count >= max => (
                if more {
                    "cvc-complex-type.2.4.e"
                } else {
                    "cvc-complex-type.2.4.f"
                },
                "comes after an element has occurred as often as it may",
            ),
            _ if more => ("cvc-complex-type.2.4.a", "is not expected here"),
            _ => ("cvc-complex-type.2.4.d", "follows where no element may"),
        };
        self.at_start(node, code, format!("the element {name} {why}"));
        assess
    }

    /// Assesses the start tag of `node`; `None` where its subtree is not validated.
    fn start(&mut self, node: NodeId, child: Child, root: bool) -> Option<Open<'a>> {
        let (declared, strict) = match child {
            Child::Skip => return None,
            Child::Declared(ty) => (Some(ty), false),
            Child::Global { strict } => {
                let name = self.name(node);
                let global = self.set.global_element(&name);
                (global.map(|element| element.type_ref), strict)
            }
        };
        let (mut type_name, mut nil) = (None, false);
        for attribute in self.document.attributes(node) {
            if self.document.namespace_uri(attribute) == Some(XSI) {
                match self.document.local_name(attribute) {
                    Some("type") => type_name = self.document.value(attribute),
                    Some("nil") => nil = true,
                    _ => {}
                }
            }
        }
        if nil && declared.is_some() {
            let message = "xsi:nil on an element that cannot be nil".to_owned();
            self.at_start(node, "cvc-elt.3.1", message);
        }
        let mut governing = declared;
        if let Some(written) = type_name {
            let unresolved = |walk: &mut Self, code| {
                let message = format!("xsi:type {written} names no type");
                walk.at_start(node, code, message);
            };
            match self.named_type(node, written) {
                Ok((ty, read)) if declared.is_none_or(|base| self.derives(ty, base)) => {
                    // A value of a type that is not read cannot be checked.
                    if read {
                        governing = Some(ty);
                    } else {
                        unresolved(self, "cvc-elt.4.2");
                    }
                }
                Ok(_) => {
                    let message =
                        format!("the type {written} does not derive from the declared type");
                    self.at_start(node, "cvc-elt.4.3", message);
                }
                Err(code) => unresolved(self, code),
            }
        } else if governing.is_none() && (root || strict) {
            let code = if root {
                "cvc-elt.1.a"
            } else {
                "cvc-complex-type.2.4.c"
            };
            let message = format!("the element {} is not declared", self.name(node));
            self.at_start(node, code, message);
        }
        let governing = match governing {
            None | Some(TypeRef::Builtin(Builtin::AnyType)) => Governing::Lax,
            Some(ty @ TypeRef::Builtin(_)) => Governing::Simple(ty),
            Some(TypeRef::Defined(id)) => self.defined(node, id),
        };
        self.attributes(node, governing);
        let is_value = match governing {
            Governing::Lax => false,
            Governing::Simple(_) => true,
            Governing::Complex(complex) => matches!(complex.content, ContentType::Simple(_)),
        };
        Some(Open {
            node,
            governing,
            state: State::default(),
            refused: false,
            has_element: false,
            has_text: false,
            has_characters: false,
            text: is_value.then(String::new),
        })
    }

    fn defined(&mut self, node: NodeId, id: TypeId) -> Governing<'a> {
        let set = self.set;
        let TypeDefinition::Complex(ty) = set.type_definition(id) else {
            return Governing::Simple(TypeRef::Defined(id));
        };
        if ty.is_abstract {
            let message = format!("the type of {} is abstract", self.name(node));
            self.at_start(node, "cvc-type.2", message);
        }
        let compiled = set.complex[id.0].as_ref();
        Governing::Complex(compiled.expect("every complex type of a loaded set is compiled"))
    }

    /// The type the QName `written` on `node` names, or the code of what is wrong with it.
    /// `false` marks a built-in that is not read, given as its nearest ancestor that is.
    fn named_type(&mut self, node: NodeId, written: &str) -> Result<(TypeRef, bool), &'static str> {
        let written = written.trim_matches(is_space);
        let (prefix, local) = written.split_once(':').unwrap_or(("", written));
        let namespace = self
            .document
            .in_scope_namespaces(node)
            .find(|&(own, _)| own == prefix)
            .map(|(_, namespace)| namespace);
        if local.is_empty() || local.contains(':') || (namespace.is_none() && !prefix.is_empty()) {
            return Err("cvc-elt.4.1");
        }
        if namespace == Some(XSD) {
            for (builtins, read) in [(BUILTINS, true), (UNREAD_BUILTINS, false)] {
                if let Some(&(_, builtin)) = builtins.iter().find(|(own, _)| *own == local) {
                    return Ok((TypeRef::Builtin(builtin), read));
                }
            }
        }
        let name = Name {
            namespace: self.interned(namespace),
            local: local.to_owned(),
        };
        let ty = self.set.global_type_ref(&name).ok_or("cvc-elt.4.2")?;
        Ok((ty, true))
    }

    /// Whether `ty` is `base` or derives from it, by either method.
    fn derives(&self, mut ty: TypeRef, base: TypeRef) -> bool {
        while ty != base {
            ty = match ty {
                TypeRef::Builtin(builtin) => match builtin.base() {
                    Some(parent) => TypeRef::Builtin(parent),
                    None => return false,
                },
                TypeRef::Defined(id) => match self.set.type_definition(id) {
                    TypeDefinition::Simple(ty) => ty.base,
                    TypeDefinition::Complex(ty) => ty.base,
                },
            };
        }
        true
    }

    /// The value `text` writes in `space`, an `xs:ID` being new to the document.
    fn value(&mut self, space: &Space, text: &str) -> Result<Option<Atomic>, &'static str> {
        let value = space.check(text)?;
        if let Some(Atomic::Id(id)) = &value
            && !self.ids.insert(Arc::clone(id))
        {
            return Err("cvc-id.2");
        }
        Ok(value)
    }

    /// Holds the attribute value `text` against its type and `fixed` value; `mismatch` is the
    /// code of a value that is not the fixed one.
    fn attribute_value(
        &mut self,
        node: NodeId,
        name: &Name,
        text: &str,
        (type_ref, fixed): (TypeRef, Option<&str>),
        mismatch: &'static str,
    ) {
        let space = self.set.space(type_ref);
        match self.value(&space, text) {
            Err(code) => {
                let message = format!("the value of the attribute {name} is not valid");
                self.at_start(node, code, message.clone());
                self.at_start(node, "cvc-attribute.3", message);
            }
            Ok(value) => {
                let Some(fixed) = fixed else { return };
                let same = value.zip(space.value(fixed));
                if !same.is_some_and(|(value, fixed)| equal(&value, &fixed)) {
                    let message = format!("the attribute {name} is fixed to \"{fixed}\"");
                    self.at_start(node, mismatch, message);
                }
            }
        }
    }

    /// Holds an attribute a wildcard admits against its global declaration. An element takes one
    /// such `xs:ID`, and none where its type declares an `xs:ID` attribute.
    fn admitted(
        &mut self,
        node: NodeId,
        name: &Name,
        text: &str,
        declared: (TypeRef, Option<&str>),
        wild_id: &mut bool,
        declares_id: &dyn Fn() -> bool,
    ) {
        if self.set.space(declared.0).is_id() {
            let broken = if std::mem::replace(wild_id, true) {
                Some("cvc-complex-type.5.1")
            } else {
                declares_id().then_some("cvc-complex-type.5.2")
            };
            if let Some(code) = broken {
                let message = format!("the attribute {name} is one xs:ID too many");
                self.at_start(node, code, message);
            }
        }
        self.attribute_value(node, name, text, declared, "cvc-attribute.4");
    }

    fn attributes(&mut self, node: NodeId, governing: Governing<'a>) {
        let (set, document) = (self.set, self.document);
        let mut present = Vec::new();
        // Whether a wildcard has admitted an `xs:ID` attribute on this element.
        let mut wild_id = false;
        for attribute in document.attributes(node) {
            let name = self.name(attribute);
            if name.namespace.as_deref() == Some(XSI)
                && matches!(
                    name.local.as_str(),
                    "type" | "nil" | "schemaLocation" | "noNamespaceSchemaLocation"
                )
            {
                continue;
            }
            let text = document.value(attribute).unwrap_or_default();
            // What a wildcard admits is held against its global declaration; `anyType` has a
            // lax one.
            let global = || set.global_attribute(&name).map(|a| (a.type_ref, a.fixed()));
            let complex = match governing {
                Governing::Lax => {
                    if let Some(declared) = global() {
                        self.admitted(node, &name, text, declared, &mut wild_id, &|| false);
                    }
                    continue;
                }
                Governing::Simple(_) => {
                    let message = format!("the attribute {name} on an element of a simple type");
                    self.at_start(node, "cvc-type.3.1.1", message);
                    continue;
                }
                Governing::Complex(complex) => complex,
            };
            if let Some(used) = complex.attributes.get(&name) {
                let declared = (used.type_ref, used.fixed.as_deref());
                self.attribute_value(node, &name, text, declared, "cvc-complex-type.3.1");
            } else {
                let wildcard = complex.wildcard.as_ref();
                let wildcard = wildcard.filter(|w| admits(&w.namespaces, &name));
                match wildcard.map(|w| (w.process_contents, global())) {
                    Some((ProcessContents::Skip, _) | (ProcessContents::Lax, None)) => {}
                    Some((_, Some(declared))) => {
                        let declares_id = || {
                            let mut uses = complex.attributes.values();
                            uses.any(|used| set.space(used.type_ref).is_id())
                        };
                        self.admitted(node, &name, text, declared, &mut wild_id, &declares_id);
                    }
                    Some((ProcessContents::Strict, None)) | None => {
                        let message = format!("the attribute {name} is not allowed");
                        self.at_start(node, "cvc-complex-type.3.2.2", message);
                    }
                }
            }
            present.push(name);
        }
        if let Governing::Complex(complex) = governing {
            present.sort();
            for (name, used) in &complex.attributes {
                if used.required && present.binary_search(name).is_err() {
                    let message = format!("the required attribute {name} is missing");
                    self.at_start(node, "cvc-complex-type.4", message);
                }
            }
        }
    }

    /// Holds the text of `open` against `space`; `wrapper` is the code of the place.
    fn element_value(&mut self, open: &Open, space: &Space, wrapper: &'static str) {
        let text = open.text.as_deref();
        let text = text.expect("the text of an element with a value is collected");
        if let Err(code) = self.value(space, text) {
            let message = format!("the value of {} is not valid", self.name(open.node));
            self.at_end(open.node, code, message.clone());
            self.at_end(open.node, wrapper, message);
        }
    }

    fn end(&mut self, open: &Open) {
        let node = open.node;
        match open.governing {
            Governing::Lax => {}
            Governing::Simple(ty) => {
                if open.has_element {
                    let message = "an element of a simple type has a child element".to_owned();
                    self.at_end(node, "cvc-type.3.1.2", message);
                }
                let space = self.set.space(ty);
                self.element_value(open, &space, "cvc-type.3.1.3");
            }
            Governing::Complex(complex) => match &complex.content {
                ContentType::Empty => {
                    if open.has_element || open.has_text {
                        let message = "content in an element that must be empty".to_owned();
                        self.at_end(node, "cvc-complex-type.2.1", message);
                    }
                }
                ContentType::Simple(space) => {
                    if open.has_element {
                        let message = "a child element where only text may be".to_owned();
                        self.at_end(node, "cvc-complex-type.2.2", message);
                    }
                    self.element_value(open, space, "cvc-complex-type.2.2");
                }
                ContentType::Elements { mixed, model } => {
                    if !mixed && open.has_characters {
                        let message = "text where only elements may be".to_owned();
                        self.at_end(node, "cvc-complex-type.2.3", message);
                    }
                    if open.refused || model.may_end(&open.state) {
                        return;
                    }
                    let code = match model.occurrence(&open.state) {
                        Some((count, min, _)) if count < min => {
                            if min - count > 1 {
                                "cvc-complex-type.2.4.j"
                            } else {
                                "cvc-complex-type.2.4.i"
                            }
                        }
                        _ => "cvc-complex-type.2.4.b",
                    };
                    let message = format!("the element {} is incomplete", self.name(node));
                    self.at_end(node, code, message);
                }
            },
        }
    }
}
