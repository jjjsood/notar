//! The component model and the resolution of the references between components.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use notar_xml::Position;
use notar_xpath::AtomicType;

use crate::check::{self, Origin, Space};
use crate::read::{
    RawAttribute, RawContent, RawElement, RawParticle, RawTerm, RawType, RawTypeRef, Reference,
    Schema,
};
use crate::subset::XSD;
use crate::validate::Compiled;
use crate::{ErrorKind, Limits, LoadError};

/// An expanded name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Name {
    pub namespace: Option<Arc<str>>,
    pub local: String,
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(namespace) = &self.namespace {
            write!(f, "{{{namespace}}}")?;
        }
        f.write_str(&self.local)
    }
}

/// A built-in type of the schema language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Builtin {
    AnyType,
    AnySimpleType,
    String,
    NormalizedString,
    Token,
    Language,
    Id,
    Boolean,
    Decimal,
    Integer,
    Date,
    DateTime,
    Time,
    AnyUri,
    Base64Binary,
}

impl Builtin {
    /// The XPath type holding the values, `None` for `anyType` and `anySimpleType`.
    pub(crate) fn atomic(self) -> Option<AtomicType> {
        Some(match self {
            Self::AnyType | Self::AnySimpleType => return None,
            Self::String => AtomicType::String,
            Self::NormalizedString => AtomicType::NormalizedString,
            Self::Token => AtomicType::Token,
            Self::Language => AtomicType::Language,
            Self::Id => AtomicType::Id,
            Self::Boolean => AtomicType::Boolean,
            Self::Decimal => AtomicType::Decimal,
            Self::Integer => AtomicType::Integer,
            Self::Date => AtomicType::Date,
            Self::DateTime => AtomicType::DateTime,
            Self::Time => AtomicType::Time,
            Self::AnyUri => AtomicType::AnyUri,
            Self::Base64Binary => AtomicType::Base64Binary,
        })
    }

    /// The nearest built-in of this list it derives from.
    pub(crate) fn base(self) -> Option<Self> {
        Some(match self {
            Self::AnyType => return None,
            Self::AnySimpleType => Self::AnyType,
            Self::NormalizedString => Self::String,
            Self::Token => Self::NormalizedString,
            Self::Language | Self::Id => Self::Token,
            Self::Integer => Self::Decimal,
            _ => Self::AnySimpleType,
        })
    }
}

/// A type definition of one [`SchemaSet`], read with [`SchemaSet::type_definition`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeId(pub(crate) usize);

/// An element declaration of one [`SchemaSet`], read with [`SchemaSet::element`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElementId(usize);

/// The type something has or derives from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeRef {
    Builtin(Builtin),
    Defined(TypeId),
}

/// A simple or complex type.
#[derive(Debug, PartialEq, Eq)]
pub enum TypeDefinition {
    Simple(SimpleType),
    Complex(ComplexType),
}

impl TypeDefinition {
    /// `None` for an anonymous type.
    pub fn name(&self) -> Option<&Name> {
        match self {
            Self::Simple(ty) => ty.name.as_ref(),
            Self::Complex(ty) => ty.name.as_ref(),
        }
    }
}

/// The facets a restriction adds, as written.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Facets {
    pub enumeration: Vec<String>,
    pub min_length: Option<u32>,
    pub max_length: Option<u32>,
}

/// A restriction of a simple type.
#[derive(Debug, PartialEq, Eq)]
pub struct SimpleType {
    pub name: Option<Name>,
    pub base: TypeRef,
    pub facets: Facets,
}

/// How a type derives from its base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Derivation {
    Extension,
    Restriction,
}

/// A complex type as its definition writes it: what the base contributes is on the base. A type
/// written without a derivation restricts `anyType`.
#[derive(Debug, PartialEq, Eq)]
pub struct ComplexType {
    pub name: Option<Name>,
    pub is_abstract: bool,
    pub mixed: bool,
    pub base: TypeRef,
    pub derivation: Derivation,
    pub content: Content,
    pub attributes: Vec<Attribute>,
    pub attribute_wildcard: Option<Wildcard>,
}

/// What a complex type allows inside an element.
#[derive(Debug, PartialEq, Eq)]
pub enum Content {
    /// `xs:simpleContent`: text of the base's simple type, narrowed by a restriction's inline
    /// type and facets.
    Simple {
        inline: Option<TypeRef>,
        facets: Facets,
    },
    /// Child elements by the model group, none without one.
    Elements(Option<Particle>),
}

/// A term of a content model with its occurrence bounds.
#[derive(Debug, PartialEq, Eq)]
pub struct Particle {
    pub min_occurs: u32,
    /// `None` for `unbounded`.
    pub max_occurs: Option<u32>,
    pub term: Term,
}

/// What a particle repeats.
#[derive(Debug, PartialEq, Eq)]
pub enum Term {
    Element(ElementId),
    Sequence(Vec<Particle>),
    Choice(Vec<Particle>),
    Wildcard(Wildcard),
}

/// `xs:any` or `xs:anyAttribute`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wildcard {
    pub namespaces: Namespaces,
    pub process_contents: ProcessContents,
}

/// The namespaces a wildcard admits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Namespaces {
    /// `##any`.
    Any,
    /// `##other`: not the given target namespace of the document declaring the wildcard.
    Other(Option<String>),
}

/// How what a wildcard admits is validated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessContents {
    Strict,
    Lax,
    Skip,
}

/// An element declaration.
#[derive(Debug, PartialEq, Eq)]
pub struct Element {
    pub name: Name,
    pub type_ref: TypeRef,
}

/// An attribute declaration with its use; a global one is [`Use::Optional`].
#[derive(Debug, PartialEq, Eq)]
pub struct Attribute {
    pub name: Name,
    pub type_ref: TypeRef,
    pub usage: Use,
    pub value: Option<ValueConstraint>,
}

impl Attribute {
    /// The text of the `fixed` value.
    pub(crate) fn fixed(&self) -> Option<&str> {
        match &self.value {
            Some(ValueConstraint::Fixed(text)) => Some(text),
            _ => None,
        }
    }
}

/// Whether an element must, may or must not carry an attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    Optional,
    Required,
    Prohibited,
}

/// The `default` or `fixed` value of an attribute, as written.
#[derive(Debug, PartialEq, Eq)]
pub enum ValueConstraint {
    Default(String),
    Fixed(String),
}

/// A loaded schema set. Global components are listed in the order of their names.
#[derive(Debug, PartialEq)]
pub struct SchemaSet {
    pub(crate) types: Vec<TypeDefinition>,
    elements: Vec<Element>,
    global_types: BTreeMap<Name, TypeId>,
    global_elements: BTreeMap<Name, ElementId>,
    pub(crate) global_attributes: BTreeMap<Name, Attribute>,
    /// By type, filled for the simple ones.
    spaces: Vec<Option<Space>>,
    /// By type, filled for the complex ones.
    pub(crate) complex: Vec<Option<Compiled>>,
}

impl SchemaSet {
    /// The values of the simple type `ty`.
    pub(crate) fn space(&self, ty: TypeRef) -> Space {
        match ty {
            TypeRef::Builtin(builtin) => Space::of(builtin),
            TypeRef::Defined(TypeId(id)) => self.spaces[id]
                .clone()
                .expect("every simple type of a loaded set has its values"),
        }
    }

    /// The global element declaration of that name.
    pub fn global_element(&self, name: &Name) -> Option<&Element> {
        self.global_elements.get(name).map(|&id| self.element(id))
    }

    /// The global simple or complex type of that name.
    pub fn global_type(&self, name: &Name) -> Option<&TypeDefinition> {
        self.global_types
            .get(name)
            .map(|&id| self.type_definition(id))
    }

    pub(crate) fn global_type_ref(&self, name: &Name) -> Option<TypeRef> {
        self.global_types.get(name).map(|&id| TypeRef::Defined(id))
    }

    /// The global attribute declaration of that name.
    pub fn global_attribute(&self, name: &Name) -> Option<&Attribute> {
        self.global_attributes.get(name)
    }

    /// Every global element declaration.
    pub fn global_elements(&self) -> impl Iterator<Item = &Element> {
        self.global_elements.values().map(|&id| self.element(id))
    }

    /// Every global type.
    pub fn global_types(&self) -> impl Iterator<Item = &TypeDefinition> {
        self.global_types
            .values()
            .map(|&id| self.type_definition(id))
    }

    /// Every global attribute declaration.
    pub fn global_attributes(&self) -> impl Iterator<Item = &Attribute> {
        self.global_attributes.values()
    }

    /// The declaration `id` names. Panics on an identifier of another set that is out of range.
    pub fn element(&self, id: ElementId) -> &Element {
        &self.elements[id.0]
    }

    /// The definition `id` names. Panics on an identifier of another set that is out of range.
    pub fn type_definition(&self, id: TypeId) -> &TypeDefinition {
        &self.types[id.0]
    }
}

/// Resolves the references of all documents: first every global component takes its place under
/// its name, then each is built, so that neither declaration order nor import cycles matter.
/// The finished set is then checked against the schema-component constraints.
pub(crate) fn build(schemas: Vec<Schema>, limits: &Limits) -> Result<SchemaSet, LoadError> {
    let mut builder = Builder::default();
    for schema in &schemas {
        builder.document = schema.key.as_str().into();
        for (name, ty) in &schema.types {
            let id = TypeId(builder.types.len());
            builder.types.push(None);
            let position = ty.position();
            builder.origins.push(builder.origin(position));
            if matches!(ty, RawType::Simple(_)) {
                builder.simple.insert(id.0);
            }
            if builder.global_types.insert(name.clone(), id).is_some() {
                return Err(builder.duplicate("type", name, position));
            }
        }
        for element in &schema.elements {
            let id = ElementId(builder.elements.len());
            builder.elements.push(None);
            let name = element.name.clone();
            if builder.global_elements.insert(name, id).is_some() {
                let position = element.position;
                return Err(builder.duplicate("element", &element.name, position));
            }
        }
        let mut attributes = schema.attributes.iter();
        if let Some(twice) = attributes.find(|a| !builder.attribute_names.insert(a.name.clone())) {
            return Err(builder.duplicate("attribute", &twice.name, twice.position));
        }
    }

    let mut global_attributes = BTreeMap::new();
    for schema in schemas {
        builder.document = schema.key.into();
        builder.namespaces = schema.imports;
        builder.namespaces.insert(schema.target);
        builder.namespaces.insert(Some(XSD.to_owned()));
        for (name, ty) in schema.types {
            let id = builder.global_types[&name];
            let definition = builder.definition(Some(name), ty)?;
            builder.types[id.0] = Some(definition);
        }
        for element in schema.elements {
            let id = builder.global_elements[&element.name];
            let element = builder.element(element)?;
            builder.elements[id.0] = Some(element);
        }
        for attribute in schema.attributes {
            let origin = builder.origin(attribute.position);
            builder
                .attribute_origins
                .insert(attribute.name.clone(), origin);
            let attribute = builder.attribute(attribute)?;
            global_attributes.insert(attribute.name.clone(), attribute);
        }
    }
    let filled = "the second pass fills every place the first one takes";
    let mut set = SchemaSet {
        types: builder
            .types
            .into_iter()
            .map(|t| t.expect(filled))
            .collect(),
        elements: builder
            .elements
            .into_iter()
            .map(|e| e.expect(filled))
            .collect(),
        global_types: builder.global_types,
        global_elements: builder.global_elements,
        global_attributes,
        spaces: Vec::new(),
        complex: Vec::new(),
    };
    (set.spaces, set.complex) =
        check::check(&set, &builder.origins, &builder.attribute_origins, limits)?;
    Ok(set)
}

#[derive(Default)]
struct Builder {
    /// The document whose components are being resolved.
    document: Rc<str>,
    /// The namespaces that document may name.
    namespaces: BTreeSet<Option<String>>,
    /// Where each of `types` is written.
    origins: Vec<Origin>,
    attribute_origins: BTreeMap<Name, Origin>,
    types: Vec<Option<TypeDefinition>>,
    elements: Vec<Option<Element>>,
    global_types: BTreeMap<Name, TypeId>,
    global_elements: BTreeMap<Name, ElementId>,
    attribute_names: BTreeSet<Name>,
    /// The places in `types` of the global simple types.
    simple: BTreeSet<usize>,
}

impl Builder {
    fn definition(&mut self, name: Option<Name>, ty: RawType) -> Result<TypeDefinition, LoadError> {
        Ok(match ty {
            RawType::Simple(ty) => TypeDefinition::Simple(SimpleType {
                name,
                base: self.type_ref(ty.base, true)?,
                facets: ty.facets,
            }),
            RawType::Complex(ty) => {
                let base = self.type_ref(ty.base, false)?;
                let content = match ty.content {
                    RawContent::Simple { inline, facets } => Content::Simple {
                        inline: inline.map(|t| self.type_ref(t, true)).transpose()?,
                        facets,
                    },
                    RawContent::Elements(particle) => {
                        Content::Elements(particle.map(|p| self.particle(p)).transpose()?)
                    }
                };
                TypeDefinition::Complex(ComplexType {
                    name,
                    is_abstract: ty.is_abstract,
                    mixed: ty.mixed,
                    base,
                    derivation: ty.derivation,
                    content,
                    attributes: ty
                        .attributes
                        .into_iter()
                        .map(|a| self.attribute(a))
                        .collect::<Result<_, _>>()?,
                    attribute_wildcard: ty.attribute_wildcard,
                })
            }
        })
    }

    /// `simple`: only a simple type may stand here.
    fn type_ref(&mut self, ty: RawTypeRef, simple: bool) -> Result<TypeRef, LoadError> {
        let component = if simple { "simple type" } else { "type" };
        match ty {
            RawTypeRef::Builtin(Builtin::AnyType, position) if simple => {
                let name = Name {
                    namespace: Some(XSD.into()),
                    local: "anyType".to_owned(),
                };
                Err(self.unresolved(component, &name, position))
            }
            RawTypeRef::Builtin(builtin, _) => Ok(TypeRef::Builtin(builtin)),
            RawTypeRef::Named(reference) => {
                self.visible(&reference)?;
                match self.global_types.get(&reference.name) {
                    Some(&id) if !simple || self.simple.contains(&id.0) => Ok(TypeRef::Defined(id)),
                    _ => Err(self.unresolved(component, &reference.name, reference.position)),
                }
            }
            RawTypeRef::Anonymous(ty) => {
                let origin = self.origin(ty.position());
                let definition = self.definition(None, *ty)?;
                self.types.push(Some(definition));
                self.origins.push(origin);
                Ok(TypeRef::Defined(TypeId(self.types.len() - 1)))
            }
        }
    }

    fn particle(&mut self, particle: RawParticle) -> Result<Particle, LoadError> {
        let term = match particle.term {
            RawTerm::Element(element) => {
                let element = self.element(element)?;
                self.elements.push(Some(element));
                Term::Element(ElementId(self.elements.len() - 1))
            }
            RawTerm::Reference(reference) => {
                self.visible(&reference)?;
                match self.global_elements.get(&reference.name) {
                    Some(&id) => Term::Element(id),
                    None => {
                        let position = reference.position;
                        return Err(self.unresolved("element", &reference.name, position));
                    }
                }
            }
            RawTerm::Sequence(particles) => Term::Sequence(self.particles(particles)?),
            RawTerm::Choice(particles) => Term::Choice(self.particles(particles)?),
            RawTerm::Wildcard(wildcard) => Term::Wildcard(wildcard),
        };
        Ok(Particle {
            min_occurs: particle.min_occurs,
            max_occurs: particle.max_occurs,
            term,
        })
    }

    fn particles(&mut self, particles: Vec<RawParticle>) -> Result<Vec<Particle>, LoadError> {
        particles.into_iter().map(|p| self.particle(p)).collect()
    }

    fn element(&mut self, element: RawElement) -> Result<Element, LoadError> {
        Ok(Element {
            name: element.name,
            type_ref: self.type_ref(element.type_ref, false)?,
        })
    }

    fn attribute(&mut self, attribute: RawAttribute) -> Result<Attribute, LoadError> {
        Ok(Attribute {
            name: attribute.name,
            type_ref: self.type_ref(attribute.type_ref, true)?,
            usage: attribute.usage,
            value: attribute.value,
        })
    }

    /// A document names only components of its target namespace and of those it imports.
    fn visible(&self, reference: &Reference) -> Result<(), LoadError> {
        let namespace = reference.name.namespace.as_deref().map(str::to_owned);
        if self.namespaces.contains(&namespace) {
            return Ok(());
        }
        let detail = format!("the namespace of {} is not imported", reference.name);
        Err(self.constraint("src-resolve", detail, reference.position))
    }

    fn origin(&self, position: Option<Position>) -> Origin {
        Origin {
            document: Rc::clone(&self.document),
            position,
        }
    }

    fn constraint(
        &self,
        constraint: &'static str,
        detail: String,
        position: Option<Position>,
    ) -> LoadError {
        LoadError {
            kind: ErrorKind::Constraint { constraint, detail },
            document: self.document.to_string(),
            position,
        }
    }

    fn unresolved(&self, component: &str, name: &Name, position: Option<Position>) -> LoadError {
        self.constraint("src-resolve", format!("no {component} {name}"), position)
    }

    fn duplicate(&self, component: &str, name: &Name, position: Option<Position>) -> LoadError {
        let detail = format!("{component} {name} is declared twice");
        self.constraint("sch-props-correct.2", detail, position)
    }
}
