//! One schema document into its components, references still by name.

use std::collections::BTreeSet;
use std::sync::Arc;

use notar_xml::{Document, NodeId, NodeKind, Position, is_name_char, is_name_start};

use crate::check::Space;
use crate::model::{
    Builtin, Derivation, Facets, Name, Namespaces, ProcessContents, Use, ValueConstraint, Wildcard,
};
use crate::subset::{
    BOOLEANS, BUILTINS, BadBound, FORMS, PROCESS_CONTENTS, UNREAD_BUILTINS, USES,
    WILDCARD_NAMESPACES, XSD, XSI, attributes_of, listed, occurrence_bound,
};
use crate::{ErrorKind, Limit, Limits, LoadError};

pub(crate) struct Schema {
    pub key: String,
    pub target: Option<String>,
    pub links: Vec<Link>,
    /// The namespaces its imports name, `None` for the import without one.
    pub imports: BTreeSet<Option<String>>,
    pub elements: Vec<RawElement>,
    pub attributes: Vec<RawAttribute>,
    pub types: Vec<(Name, RawType)>,
}

/// An `xs:include` or `xs:import`.
pub(crate) struct Link {
    pub include: bool,
    /// The `namespace` of an import.
    pub namespace: Option<String>,
    /// `schemaLocation` and where it is written.
    pub location: Option<(String, Option<Position>)>,
    pub position: Option<Position>,
}

pub(crate) struct Reference {
    pub name: Name,
    pub position: Option<Position>,
}

pub(crate) enum RawTypeRef {
    Builtin(Builtin, Option<Position>),
    Named(Reference),
    Anonymous(Box<RawType>),
}

pub(crate) enum RawType {
    Simple(RawSimple),
    Complex(RawComplex),
}

impl RawType {
    pub fn position(&self) -> Option<Position> {
        match self {
            Self::Simple(ty) => ty.position,
            Self::Complex(ty) => ty.position,
        }
    }
}

pub(crate) struct RawSimple {
    pub position: Option<Position>,
    pub base: RawTypeRef,
    pub facets: Facets,
}

pub(crate) struct RawComplex {
    pub position: Option<Position>,
    pub is_abstract: bool,
    pub mixed: bool,
    pub base: RawTypeRef,
    pub derivation: Derivation,
    pub content: RawContent,
    pub attributes: Vec<RawAttribute>,
    pub attribute_wildcard: Option<Wildcard>,
}

pub(crate) enum RawContent {
    Simple {
        inline: Option<RawTypeRef>,
        facets: Facets,
    },
    Elements(Option<RawParticle>),
}

pub(crate) struct RawParticle {
    pub min_occurs: u32,
    pub max_occurs: Option<u32>,
    pub term: RawTerm,
}

impl RawParticle {
    /// Two bounds of 0 write no particle.
    fn occurs(&self) -> bool {
        self.max_occurs != Some(0)
    }
}

pub(crate) enum RawTerm {
    Element(RawElement),
    Reference(Reference),
    Sequence(Vec<RawParticle>),
    Choice(Vec<RawParticle>),
    Wildcard(Wildcard),
}

pub(crate) struct RawElement {
    pub name: Name,
    pub position: Option<Position>,
    pub type_ref: RawTypeRef,
}

pub(crate) struct RawAttribute {
    pub name: Name,
    pub position: Option<Position>,
    pub type_ref: RawTypeRef,
    pub usage: Use,
    pub value: Option<ValueConstraint>,
}

/// The attributes and, where it has one, the model group of a complex type or derivation.
#[derive(Default)]
struct Body {
    particle: Option<RawParticle>,
    attributes: Vec<RawAttribute>,
    wildcard: Option<Wildcard>,
}

/// Reads the document at `key`; `components` counts over the whole set.
pub(crate) fn read(
    key: &str,
    bytes: &[u8],
    limits: &Limits,
    components: &mut u32,
) -> Result<Schema, LoadError> {
    let document = notar_xml::parse_resource(bytes, &limits.xml).map_err(|error| {
        let position = match &error {
            notar_xml::Error::WellFormedness { position, .. }
            | notar_xml::Error::Doctype { position } => Some(*position),
            notar_xml::Error::Limit { position, .. } => *position,
            _ => None,
        };
        LoadError {
            kind: ErrorKind::Parse(error),
            document: key.to_owned(),
            position,
        }
    })?;
    Reader {
        doc: &document,
        key,
        limits,
        components,
        target: None,
        qualified_elements: false,
        qualified_attributes: false,
    }
    .schema()
}

struct Reader<'a> {
    doc: &'a Document,
    key: &'a str,
    limits: &'a Limits,
    components: &'a mut u32,
    target: Option<String>,
    qualified_elements: bool,
    qualified_attributes: bool,
}

impl<'a> Reader<'a> {
    fn schema(mut self) -> Result<Schema, LoadError> {
        let doc = self.doc;
        let root = doc
            .children(doc.root())
            .find(|&n| doc.kind(n) == NodeKind::Element)
            .expect("a parsed document has a root element");
        if doc.namespace_uri(root) != Some(XSD) || doc.local_name(root) != Some("schema") {
            return Err(self.fail(root, ErrorKind::Root(self.construct(root))));
        }
        self.check_attributes(root)?;
        if let Some((node, value)) = self.attribute(root, "targetNamespace") {
            if value.is_empty() {
                return Err(self.value_error(root, node));
            }
            self.target = Some(value.to_owned());
        }
        self.qualified_elements = self.choose(root, "elementFormDefault", FORMS, false)?;
        self.qualified_attributes = self.choose(root, "attributeFormDefault", FORMS, false)?;

        let mut schema = Schema {
            key: self.key.to_owned(),
            target: self.target.clone(),
            links: Vec::new(),
            imports: BTreeSet::new(),
            elements: Vec::new(),
            attributes: Vec::new(),
            types: Vec::new(),
        };
        for (child, local) in self.children(root)? {
            match local {
                "include" | "import" => {
                    let link = self.link(child, local == "include")?;
                    if !link.include {
                        schema.imports.insert(link.namespace.clone());
                    }
                    schema.links.push(link);
                }
                "element" => schema.elements.push(self.element(child, true)?),
                "attribute" => schema
                    .attributes
                    .push(self.attribute_declaration(child, true)?),
                "complexType" => {
                    let ty = RawType::Complex(self.complex_type(child, true)?);
                    let name = self.declared_name(child)?;
                    schema.types.push((name, ty));
                }
                "simpleType" => {
                    let ty = RawType::Simple(self.simple_type(child, true)?);
                    let name = self.declared_name(child)?;
                    schema.types.push((name, ty));
                }
                _ => return Err(self.refuse(child)),
            }
        }
        Ok(schema)
    }

    fn link(&mut self, node: NodeId, include: bool) -> Result<Link, LoadError> {
        self.leaf(node)?;
        let namespace = match self.attribute(node, "namespace") {
            Some((attribute, value)) => {
                if value.is_empty() {
                    return Err(self.value_error(node, attribute));
                }
                if Some(value) == self.target.as_deref() {
                    let detail = format!("{value} is the target namespace of the importing schema");
                    return Err(self.constraint(attribute, "src-import.1.1", detail));
                }
                Some(value.to_owned())
            }
            None => None,
        };
        // An import without a namespace needs a target namespace to differ from.
        if !include && namespace.is_none() && self.target.is_none() {
            let detail = "a schema without a target namespace imports only a named one";
            return Err(self.constraint(node, "src-import.1.2", detail));
        }
        if include {
            self.required(node, "schemaLocation")?;
        }
        Ok(Link {
            include,
            namespace,
            location: self
                .attribute(node, "schemaLocation")
                .map(|(a, value)| (value.trim_ascii().to_owned(), self.doc.position(a))),
            position: self.doc.position(node),
        })
    }

    fn element(&mut self, node: NodeId, global: bool) -> Result<RawElement, LoadError> {
        self.component(node)?;
        if global {
            self.forbid(node, &["maxOccurs", "minOccurs", "ref"])?;
        } else if self.attribute(node, "name").is_none() {
            let detail = "an element has a name or a reference";
            return Err(self.constraint(node, "src-element.2.1", detail));
        }
        let mut name = self.declared_name(node)?;
        if !global && !self.qualified_elements {
            name.namespace = None;
        }
        let mut type_ref = match self.attribute(node, "type") {
            Some((a, value)) => Some(self.type_reference(node, a, value)?),
            None => None,
        };
        for (child, local) in self.children(node)? {
            let ty = match local {
                "complexType" | "simpleType" if type_ref.is_some() => {
                    let detail = "an element has one type, named or written inline";
                    return Err(self.constraint(child, "src-element.3", detail));
                }
                "complexType" => RawType::Complex(self.complex_type(child, false)?),
                "simpleType" => RawType::Simple(self.simple_type(child, false)?),
                _ => return Err(self.refuse(child)),
            };
            type_ref = Some(RawTypeRef::Anonymous(Box::new(ty)));
        }
        let position = self.doc.position(node);
        Ok(RawElement {
            name,
            position,
            type_ref: type_ref.unwrap_or(RawTypeRef::Builtin(Builtin::AnyType, position)),
        })
    }

    fn attribute_declaration(
        &mut self,
        node: NodeId,
        global: bool,
    ) -> Result<RawAttribute, LoadError> {
        self.component(node)?;
        if global {
            self.forbid(node, &["use"])?;
        } else if self.attribute(node, "name").is_none() {
            let detail = "an attribute has a name or a reference";
            return Err(self.constraint(node, "src-attribute.3.1", detail));
        }
        let mut name = self.declared_name(node)?;
        if !global && !self.qualified_attributes {
            name.namespace = None;
        }
        if name.local == "xmlns" {
            let (a, _) = self.required(node, "name")?;
            return Err(self.constraint(a, "no-xmlns", "an attribute is not named xmlns"));
        }
        if name.namespace.as_deref() == Some(XSI) {
            let detail = format!("{name} is in the namespace of schema instances");
            return Err(self.constraint(node, "no-xsi", detail));
        }
        let mut type_ref = match self.attribute(node, "type") {
            Some((a, value)) => Some(self.type_reference(node, a, value)?),
            None => None,
        };
        for (child, local) in self.children(node)? {
            if local != "simpleType" {
                return Err(self.refuse(child));
            }
            if type_ref.is_some() {
                let detail = "an attribute has one type, named or written inline";
                return Err(self.constraint(child, "src-attribute.4", detail));
            }
            let ty = RawType::Simple(self.simple_type(child, false)?);
            type_ref = Some(RawTypeRef::Anonymous(Box::new(ty)));
        }
        let value = match (
            self.attribute(node, "default"),
            self.attribute(node, "fixed"),
        ) {
            (Some(_), Some((fixed, _))) => {
                let detail = "an attribute has a default or a fixed value, not both";
                return Err(self.constraint(fixed, "src-attribute.1", detail));
            }
            (Some((_, v)), None) => Some(ValueConstraint::Default(v.to_owned())),
            (None, Some((_, v))) => Some(ValueConstraint::Fixed(v.to_owned())),
            (None, None) => None,
        };
        let usage = self.choose(node, "use", USES, Use::Optional)?;
        if matches!(value, Some(ValueConstraint::Default(_))) && usage != Use::Optional {
            let (a, _) = self.required(node, "use")?;
            let detail = "an attribute with a default value is optional";
            return Err(self.constraint(a, "src-attribute.2", detail));
        }
        let position = self.doc.position(node);
        Ok(RawAttribute {
            name,
            position,
            type_ref: type_ref.unwrap_or(RawTypeRef::Builtin(Builtin::AnySimpleType, position)),
            usage,
            value,
        })
    }

    fn complex_type(&mut self, node: NodeId, global: bool) -> Result<RawComplex, LoadError> {
        self.component(node)?;
        if !global {
            self.forbid(node, &["abstract", "name"])?;
        }
        let is_abstract = self.choose(node, "abstract", BOOLEANS, false)?;
        let mixed = self.choose(node, "mixed", BOOLEANS, false)?;
        let children = self.children(node)?;
        let (base, derivation, content, body) = match children.first() {
            Some(&(wrapper, local @ ("simpleContent" | "complexContent"))) => {
                if let Some(&(extra, _)) = children.get(1) {
                    return Err(self.refuse(extra));
                }
                self.derivation(wrapper, local == "simpleContent")?
            }
            _ => {
                let mut body = self.body(&children, true)?;
                (
                    RawTypeRef::Builtin(Builtin::AnyType, self.doc.position(node)),
                    Derivation::Restriction,
                    RawContent::Elements(body.particle.take()),
                    body,
                )
            }
        };
        Ok(RawComplex {
            position: self.doc.position(node),
            is_abstract,
            mixed,
            base,
            derivation,
            content,
            attributes: body.attributes,
            attribute_wildcard: body.wildcard,
        })
    }

    /// The `xs:extension` or `xs:restriction` of a `xs:simpleContent` or `xs:complexContent`.
    fn derivation(
        &mut self,
        wrapper: NodeId,
        simple: bool,
    ) -> Result<(RawTypeRef, Derivation, RawContent, Body), LoadError> {
        let children = self.children(wrapper)?;
        let Some(&(node, local)) = children.first() else {
            return Err(self.missing_element(wrapper, "xs:extension or xs:restriction"));
        };
        let derivation = match local {
            "extension" => Derivation::Extension,
            "restriction" => Derivation::Restriction,
            _ => return Err(self.refuse(node)),
        };
        if let Some(&(extra, _)) = children.get(1) {
            return Err(self.refuse(extra));
        }
        let (attribute, value) = self.required(node, "base")?;
        let base = self.type_reference(node, attribute, value)?;
        let children = self.children(node)?;
        if !simple {
            let mut body = self.body(&children, true)?;
            let content = RawContent::Elements(body.particle.take());
            return Ok((base, derivation, content, body));
        }
        let (mut inline, mut facets) = (None, Facets::default());
        let mut read = 0;
        if derivation == Derivation::Restriction {
            while let Some(&(child, local)) = children.get(read) {
                if !self.facet(child, local, &mut inline, &mut facets)? {
                    break;
                }
                read += 1;
            }
        }
        let body = self.body(&children[read..], false)?;
        Ok((
            base,
            derivation,
            RawContent::Simple { inline, facets },
            body,
        ))
    }

    fn body(&mut self, children: &[(NodeId, &str)], model_group: bool) -> Result<Body, LoadError> {
        let mut body = Body::default();
        for &(child, local) in children {
            match local {
                _ if body.wildcard.is_some() => return Err(self.refuse(child)),
                "sequence" | "choice"
                    if model_group && body.particle.is_none() && body.attributes.is_empty() =>
                {
                    body.particle = Some(self.particle(child, local)?);
                }
                "attribute" => body
                    .attributes
                    .push(self.attribute_declaration(child, false)?),
                "anyAttribute" => body.wildcard = Some(self.wildcard(child)?),
                _ => return Err(self.refuse(child)),
            }
        }
        body.particle = body.particle.filter(RawParticle::occurs);
        Ok(body)
    }

    fn particle(&mut self, node: NodeId, local: &str) -> Result<RawParticle, LoadError> {
        let min_occurs = self
            .occurs(node, "minOccurs")?
            .expect("only maxOccurs is unbounded");
        let max_occurs = self.occurs(node, "maxOccurs")?;
        if max_occurs.is_some_and(|max| min_occurs > max) {
            let detail = "minOccurs is greater than maxOccurs";
            return Err(self.constraint(node, "p-props-correct.2.1", detail));
        }
        let term = match local {
            "element" => match self.attribute(node, "ref") {
                Some((a, value)) => {
                    self.component(node)?;
                    if let Some((name, _)) = self.attribute(node, "name") {
                        let detail = "an element has a name or a reference, not both";
                        return Err(self.constraint(name, "src-element.2.1", detail));
                    }
                    let detail = "a reference to an element has no type";
                    if let Some((ty, _)) = self.attribute(node, "type") {
                        return Err(self.constraint(ty, "src-element.2.2", detail));
                    }
                    if let Some(&(child, local)) = self.children(node)?.first() {
                        return Err(match local {
                            "complexType" | "simpleType" => {
                                self.constraint(child, "src-element.2.2", detail)
                            }
                            _ => self.refuse(child),
                        });
                    }
                    RawTerm::Reference(Reference {
                        name: self.qname(node, a, value)?,
                        position: self.doc.position(a),
                    })
                }
                None => RawTerm::Element(self.element(node, false)?),
            },
            "any" => RawTerm::Wildcard(self.wildcard(node)?),
            "sequence" | "choice" => {
                self.component(node)?;
                let mut particles = Vec::new();
                for (child, inner) in self.children(node)? {
                    if !matches!(inner, "element" | "sequence" | "choice" | "any") {
                        return Err(self.refuse(child));
                    }
                    particles.push(self.particle(child, inner)?);
                }
                particles.retain(RawParticle::occurs);
                if local == "sequence" {
                    RawTerm::Sequence(particles)
                } else {
                    RawTerm::Choice(particles)
                }
            }
            _ => return Err(self.refuse(node)),
        };
        Ok(RawParticle {
            min_occurs,
            max_occurs,
            term,
        })
    }

    /// `xs:any` or `xs:anyAttribute`.
    fn wildcard(&mut self, node: NodeId) -> Result<Wildcard, LoadError> {
        self.component(node)?;
        self.leaf(node)?;
        let other = self.choose(node, "namespace", WILDCARD_NAMESPACES, false)?;
        Ok(Wildcard {
            namespaces: if other {
                Namespaces::Other(self.target.clone())
            } else {
                Namespaces::Any
            },
            process_contents: self.choose(
                node,
                "processContents",
                PROCESS_CONTENTS,
                ProcessContents::Strict,
            )?,
        })
    }

    fn simple_type(&mut self, node: NodeId, global: bool) -> Result<RawSimple, LoadError> {
        self.component(node)?;
        if !global {
            self.forbid(node, &["name"])?;
        }
        let children = self.children(node)?;
        let Some(&(restriction, local)) = children.first() else {
            return Err(self.missing_element(node, "xs:restriction"));
        };
        if local != "restriction" {
            return Err(self.refuse(restriction));
        }
        if let Some(&(extra, _)) = children.get(1) {
            return Err(self.refuse(extra));
        }
        let base = match self.attribute(restriction, "base") {
            Some((a, value)) => Some(self.type_reference(restriction, a, value)?),
            None => None,
        };
        let (mut inline, mut facets) = (None, Facets::default());
        let one_base = "a restriction names its base or writes it inline";
        for (child, local) in self.children(restriction)? {
            if local == "simpleType" && base.is_some() {
                return Err(self.constraint(child, "src-simple-type.2", one_base));
            }
            if !self.facet(child, local, &mut inline, &mut facets)? {
                return Err(self.refuse(child));
            }
        }
        match base.or(inline) {
            Some(base) => Ok(RawSimple {
                position: self.doc.position(node),
                base,
                facets,
            }),
            None => Err(self.constraint(restriction, "src-simple-type.2", one_base)),
        }
    }

    /// Reads `node` into `inline` or `facets`; `false` if it is neither.
    fn facet(
        &mut self,
        node: NodeId,
        local: &str,
        inline: &mut Option<RawTypeRef>,
        facets: &mut Facets,
    ) -> Result<bool, LoadError> {
        let length = match local {
            "simpleType" if inline.is_none() => {
                let ty = RawType::Simple(self.simple_type(node, false)?);
                *inline = Some(RawTypeRef::Anonymous(Box::new(ty)));
                return Ok(true);
            }
            "enumeration" => None,
            "minLength" => Some(&mut facets.min_length),
            "maxLength" => Some(&mut facets.max_length),
            _ => return Ok(false),
        };
        self.component(node)?;
        self.leaf(node)?;
        let (attribute, value) = self.required(node, "value")?;
        match length {
            None => facets.enumeration.push(value.to_owned()),
            Some(Some(_)) => {
                let detail = format!("{} is given twice", self.construct(node));
                return Err(self.constraint(node, "src-single-facet-value", detail));
            }
            Some(slot) => {
                let length = value.trim_ascii().parse();
                *slot = Some(length.map_err(|_| self.value_error(node, attribute))?);
            }
        }
        Ok(true)
    }

    /// The element children of `node` but its annotations. Each is an element of the subset with
    /// attributes it takes; text other than whitespace is refused. Everywhere but in `xs:schema`
    /// an annotation comes once and before the other children.
    fn children(&mut self, node: NodeId) -> Result<Vec<(NodeId, &'a str)>, LoadError> {
        let doc = self.doc;
        let mut elements = Vec::new();
        let parent = doc.local_name(node);
        let mut first = parent != Some("annotation");
        for child in doc.children(node) {
            match doc.kind(child) {
                NodeKind::Element => {
                    let local = doc.local_name(child).expect("an element has a name");
                    if doc.namespace_uri(child) != Some(XSD) || attributes_of(local).is_none() {
                        return Err(self.refuse(child));
                    }
                    self.check_attributes(child)?;
                    let leading = std::mem::replace(&mut first, false);
                    if local != "annotation" {
                        elements.push((child, local));
                        continue;
                    }
                    if !leading && parent != Some("schema") {
                        return Err(self.refuse(child));
                    }
                    for (inner, local) in self.children(child)? {
                        // The content of a documentation is free and is not read.
                        if local != "documentation" {
                            return Err(self.refuse(inner));
                        }
                        let language = doc.attributes(inner).find(|&a| {
                            doc.namespace_uri(a) == Some("http://www.w3.org/XML/1998/namespace")
                                && doc.local_name(a) == Some("lang")
                        });
                        if let Some(a) = language
                            && Space::of(Builtin::Language)
                                .check(doc.value(a).unwrap_or_default())
                                .is_err()
                        {
                            return Err(self.value_error(inner, a));
                        }
                    }
                }
                NodeKind::Text if !doc.string_value(child).trim_ascii().is_empty() => {
                    let element = self.construct(node);
                    return Err(self.fail(child, ErrorKind::Text { element }));
                }
                _ => {}
            }
        }
        Ok(elements)
    }

    /// Refuses every child of `node` but annotations.
    fn leaf(&mut self, node: NodeId) -> Result<(), LoadError> {
        match self.children(node)?.first() {
            Some(&(child, _)) => Err(self.refuse(child)),
            None => Ok(()),
        }
    }

    /// Attributes in a namespace other than that of the schema language are allowed anywhere.
    fn check_attributes(&self, node: NodeId) -> Result<(), LoadError> {
        let taken = self
            .doc
            .local_name(node)
            .and_then(attributes_of)
            .expect("attributes are checked on elements of the subset only");
        for a in self.doc.attributes(node) {
            let refused = match self.doc.namespace_uri(a) {
                None => !taken.contains(&self.doc.local_name(a).unwrap_or_default()),
                Some(namespace) => namespace == XSD,
            };
            if refused {
                return Err(self.attribute_error(node, a));
            }
        }
        Ok(())
    }

    /// Refuses the attributes `names` where this use of the element does not take them.
    fn forbid(&self, node: NodeId, names: &[&str]) -> Result<(), LoadError> {
        match names.iter().find_map(|name| self.attribute(node, name)) {
            Some((a, _)) => Err(self.attribute_error(node, a)),
            None => Ok(()),
        }
    }

    /// The attribute `name` without a namespace.
    fn attribute(&self, node: NodeId, name: &str) -> Option<(NodeId, &'a str)> {
        let doc = self.doc;
        doc.attributes(node)
            .find(|&a| doc.namespace_uri(a).is_none() && doc.local_name(a) == Some(name))
            .map(|a| (a, doc.value(a).expect("an attribute has a value")))
    }

    fn required(&self, node: NodeId, name: &'static str) -> Result<(NodeId, &'a str), LoadError> {
        self.attribute(node, name)
            .ok_or_else(|| self.missing_attribute(node, name))
    }

    /// The value `table` gives the attribute `name`, `default` without the attribute.
    fn choose<T: Copy>(
        &self,
        node: NodeId,
        name: &str,
        table: &[(&str, T)],
        default: T,
    ) -> Result<T, LoadError> {
        let Some((a, value)) = self.attribute(node, name) else {
            return Ok(default);
        };
        table
            .iter()
            .find(|(written, _)| *written == value.trim_ascii())
            .map(|&(_, chosen)| chosen)
            .ok_or_else(|| self.value_error(node, a))
    }

    /// An occurrence bound, `None` for `unbounded`.
    fn occurs(&self, node: NodeId, name: &str) -> Result<Option<u32>, LoadError> {
        let Some((a, value)) = self.attribute(node, name) else {
            return Ok(Some(1));
        };
        let maximum = self.limits.max_occurs;
        occurrence_bound(name, value.trim_ascii(), maximum).map_err(|bad| match bad {
            BadBound::Lexical => self.value_error(node, a),
            BadBound::TooLarge => self.fail(
                a,
                ErrorKind::Limit {
                    limit: Limit::Occurs,
                    maximum,
                },
            ),
        })
    }

    /// The `name` attribute of `node` in the target namespace.
    fn declared_name(&self, node: NodeId) -> Result<Name, LoadError> {
        let (a, value) = self.required(node, "name")?;
        let local = value.trim_ascii();
        if !is_ncname(local) {
            return Err(self.value_error(node, a));
        }
        Ok(Name {
            namespace: self.target.as_deref().map(Arc::from),
            local: local.to_owned(),
        })
    }

    /// The expanded name of a QName value, by the namespaces in scope at `node`.
    fn qname(&self, node: NodeId, attribute: NodeId, value: &str) -> Result<Name, LoadError> {
        let value = value.trim_ascii();
        let (prefix, local) = match value.split_once(':') {
            Some((prefix, local)) => (Some(prefix), local),
            None => (None, value),
        };
        if !prefix.is_none_or(is_ncname) || !is_ncname(local) {
            return Err(self.value_error(node, attribute));
        }
        let namespace = self
            .doc
            .in_scope_namespaces(node)
            .find(|(bound, _)| *bound == prefix.unwrap_or_default())
            .map(|(_, namespace)| namespace.to_owned());
        if let (Some(prefix), None) = (prefix, &namespace) {
            let detail = format!("the prefix {prefix} of {value} is not bound");
            return Err(self.constraint(attribute, "src-qname", detail));
        }
        Ok(Name {
            namespace: namespace.map(Arc::from),
            local: local.to_owned(),
        })
    }

    fn type_reference(
        &self,
        node: NodeId,
        attribute: NodeId,
        value: &str,
    ) -> Result<RawTypeRef, LoadError> {
        let name = self.qname(node, attribute, value)?;
        let position = self.doc.position(attribute);
        if name.namespace.as_deref() == Some(XSD) {
            if let Some(&(_, builtin)) = BUILTINS.iter().find(|(local, _)| *local == name.local) {
                return Ok(RawTypeRef::Builtin(builtin, position));
            }
            // Any other unlisted name of the namespace is a name nothing declares.
            if listed(UNREAD_BUILTINS, &name.local) {
                // Named `xs:` whatever prefix the schema binds.
                let kind = ErrorKind::Value {
                    element: self.construct(node),
                    attribute: self.doc.name(attribute).unwrap_or_default().to_owned(),
                    value: format!("xs:{}", name.local),
                };
                return Err(self.fail(attribute, kind));
            }
        }
        Ok(RawTypeRef::Named(Reference { name, position }))
    }

    fn component(&mut self, node: NodeId) -> Result<(), LoadError> {
        let maximum = self.limits.max_components;
        if *self.components >= maximum {
            let limit = Limit::Components;
            return Err(self.fail(node, ErrorKind::Limit { limit, maximum }));
        }
        *self.components += 1;
        Ok(())
    }

    fn construct(&self, element: NodeId) -> String {
        match (
            self.doc.namespace_uri(element),
            self.doc.local_name(element),
        ) {
            (Some(XSD), Some(local)) => format!("xs:{local}"),
            _ => self.doc.name(element).unwrap_or_default().to_owned(),
        }
    }

    fn fail(&self, node: NodeId, kind: ErrorKind) -> LoadError {
        LoadError {
            kind,
            document: self.key.to_owned(),
            position: self.doc.position(node),
        }
    }

    fn constraint(
        &self,
        node: NodeId,
        constraint: &'static str,
        detail: impl Into<String>,
    ) -> LoadError {
        let detail = detail.into();
        self.fail(node, ErrorKind::Constraint { constraint, detail })
    }

    fn refuse(&self, element: NodeId) -> LoadError {
        self.fail(element, ErrorKind::Element(self.construct(element)))
    }

    fn attribute_error(&self, element: NodeId, attribute: NodeId) -> LoadError {
        let kind = ErrorKind::Attribute {
            element: self.construct(element),
            attribute: self.doc.name(attribute).unwrap_or_default().to_owned(),
        };
        self.fail(attribute, kind)
    }

    fn value_error(&self, element: NodeId, attribute: NodeId) -> LoadError {
        let kind = ErrorKind::Value {
            element: self.construct(element),
            attribute: self.doc.name(attribute).unwrap_or_default().to_owned(),
            value: self.doc.value(attribute).unwrap_or_default().to_owned(),
        };
        self.fail(attribute, kind)
    }

    fn missing_attribute(&self, element: NodeId, attribute: &'static str) -> LoadError {
        let kind = ErrorKind::MissingAttribute {
            element: self.construct(element),
            attribute,
        };
        self.fail(element, kind)
    }

    fn missing_element(&self, element: NodeId, child: &'static str) -> LoadError {
        let kind = ErrorKind::MissingElement {
            element: self.construct(element),
            child,
        };
        self.fail(element, kind)
    }
}

fn is_ncname(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(is_name_start) && chars.all(is_name_char) && !name.contains(':')
}
