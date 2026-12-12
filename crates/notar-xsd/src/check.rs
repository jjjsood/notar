//! The schema-component constraints, checked on the finished set: they need every base resolved.
//!
//! Each complex type holds a copy of what its bases give it, quadratic in the length of a chain
//! of extensions, which [`Limits::max_derivation_depth`] bounds, and in the number of types
//! extending one, which [`Limits::max_attribute_uses`] bounds for attributes and
//! [`Limits::max_model_size`] for content models.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use notar_xml::Position;
use notar_xpath::{Atomic, AtomicType, DateTime, Error};

use crate::automaton::{Automaton, Refused};
use crate::model::{
    Attribute, Builtin, ComplexType, Content, Derivation, Element, Facets, Name, Namespaces,
    Particle, ProcessContents, SchemaSet, SimpleType, Term, TypeDefinition, TypeId, TypeRef, Use,
    ValueConstraint, Wildcard,
};
use crate::validate::{AttributeUse, Compiled, ContentType};
use crate::{ErrorKind, Limit, Limits, LoadError};

/// Where a component is written.
pub(crate) struct Origin {
    pub document: Rc<str>,
    pub position: Option<Position>,
}

struct Violation {
    constraint: &'static str,
    detail: String,
}

type Checked<T = ()> = Result<T, Violation>;

fn broken<T>(constraint: &'static str, detail: impl Into<String>) -> Checked<T> {
    Err(Violation {
        constraint,
        detail: detail.into(),
    })
}

impl Origin {
    fn error(&self, violation: Violation) -> LoadError {
        let Violation { constraint, detail } = violation;
        self.refused(ErrorKind::Constraint { constraint, detail })
    }

    fn refused(&self, kind: ErrorKind) -> LoadError {
        LoadError {
            kind,
            document: self.document.to_string(),
            position: self.position,
        }
    }
}

/// The values an enumeration lists.
#[derive(Debug, Default, PartialEq)]
struct Listed {
    /// By canonical text, which is one for each value.
    texts: BTreeSet<String>,
    /// Dates and times, equal across timezones though their texts differ. In [`by_instant`]
    /// order once [`sort`](Self::sort)ed.
    moments: Vec<DateTime>,
}

/// Values without a timezone before those with one, as neither equals the other; then by
/// instant.
fn by_instant(a: &DateTime, b: &DateTime) -> Ordering {
    a.has_timezone().cmp(&b.has_timezone()).then_with(|| {
        a.compare(b, Err(Error::InvalidValue))
            .expect("two values alike in having a timezone compare")
    })
}

impl Listed {
    fn insert(&mut self, value: Atomic) {
        match value {
            Atomic::Date(moment) | Atomic::DateTime(moment) | Atomic::Time(moment) => {
                self.moments.push(moment);
            }
            other => {
                self.texts.insert(other.to_string());
            }
        }
    }

    fn sort(&mut self) {
        self.moments.sort_by(by_instant);
    }

    fn holds_moment(&self, moment: &DateTime) -> bool {
        self.moments
            .binary_search_by(|other| by_instant(other, moment))
            .is_ok()
    }

    fn holds(&self, value: &Atomic) -> bool {
        match value {
            Atomic::Date(moment) | Atomic::DateTime(moment) | Atomic::Time(moment) => {
                self.holds_moment(moment)
            }
            other => self.texts.contains(&other.to_string()),
        }
    }
}

/// The values a simple type allows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Space {
    builtin: Builtin,
    min_length: Option<u32>,
    max_length: Option<u32>,
    enumeration: Option<Arc<Listed>>,
}

impl Space {
    pub(crate) fn of(builtin: Builtin) -> Self {
        Self {
            builtin,
            min_length: None,
            max_length: None,
            enumeration: None,
        }
    }

    pub(crate) fn is_id(&self) -> bool {
        self.builtin == Builtin::Id
    }

    /// The value `text` writes, or the code of the first rule it breaks. `Ok(None)` is a valid
    /// text of a number or a year too large for an [`Atomic`].
    pub(crate) fn check(&self, text: &str) -> Result<Option<Atomic>, &'static str> {
        let value = self.in_bounds(text)?;
        if let Some(listed) = &self.enumeration
            && !value.as_ref().is_some_and(|value| listed.holds(value))
        {
            return Err("cvc-enumeration-valid");
        }
        Ok(value)
    }

    /// The value `text` writes, `None` if [`check`](Self::check) gives none.
    pub(crate) fn value(&self, text: &str) -> Option<Atomic> {
        self.check(text).ok().flatten()
    }

    /// As [`check`](Self::check), the enumeration aside. A length counts the octets of an
    /// `xs:base64Binary` and the characters of anything else.
    fn in_bounds(&self, text: &str) -> Result<Option<Atomic>, &'static str> {
        let value = match self.builtin.atomic() {
            Some(ty) => match Atomic::parse_xsd10(text, ty, &|_| None) {
                Ok(value) => value,
                // No type with a length facet has such a limit.
                Err(Error::DigitLimit) => return Ok(None),
                Err(Error::DateTimeOverflow) if valid_but_for_its_year(text, ty) => {
                    return Ok(None);
                }
                Err(_) if self.builtin == Builtin::Language => return Err("cvc-pattern-valid"),
                Err(_) => return Err("cvc-datatype-valid.1.2.1"),
            },
            None => Atomic::String(text.into()),
        };
        if self.min_length.is_some() || self.max_length.is_some() {
            let length = match &value {
                Atomic::Base64Binary(octets) => octets.len(),
                other => other.to_string().chars().count(),
            };
            if self.max_length.is_some_and(|max| length > max as usize) {
                return Err("cvc-maxLength-valid");
            }
            if self.min_length.is_some_and(|min| length < min as usize) {
                return Err("cvc-minLength-valid");
            }
        }
        Ok(Some(value))
    }

    /// Whether the facets of `self` are at least as narrow as those of `base`.
    fn within(&self, base: &Space) -> bool {
        base.min_length
            .is_none_or(|min| self.min_length.is_some_and(|own| own >= min))
            && base
                .max_length
                .is_none_or(|max| self.max_length.is_some_and(|own| own <= max))
            && base.enumeration.as_ref().is_none_or(|base| {
                self.enumeration.as_ref().is_some_and(|own| {
                    own.texts.is_subset(&base.texts)
                        && own.moments.iter().all(|moment| base.holds_moment(moment))
                })
            })
    }

    /// `self` narrowed by `facets`; `narrowing` names the constraint a wider facet breaks.
    fn restrict(&self, facets: &Facets, narrowing: &'static str) -> Checked<Space> {
        use Builtin::{
            AnySimpleType, AnyType, AnyUri, Base64Binary, Boolean, Id, Language, NormalizedString,
            String, Token,
        };
        let lengths = facets.min_length.is_some() || facets.max_length.is_some();
        let has_length = matches!(
            self.builtin,
            String | NormalizedString | Token | Language | Id | AnyUri | Base64Binary
        );
        let listed = !facets.enumeration.is_empty();
        if (lengths && !has_length)
            || (listed && matches!(self.builtin, Boolean | AnyType | AnySimpleType))
        {
            let detail = format!("the facet does not apply to {:?}", self.builtin);
            return broken("cos-applicable-facets", detail);
        }
        let min_length = facets.min_length.or(self.min_length);
        let max_length = facets.max_length.or(self.max_length);
        if let (Some(min), Some(max)) = (min_length, max_length)
            && min > max
        {
            let detail = format!("minLength {min} is greater than maxLength {max}");
            return broken("minLength-less-than-equal-to-maxLength", detail);
        }
        if facets
            .min_length
            .zip(self.min_length)
            .is_some_and(|(own, base)| own < base)
            || facets
                .max_length
                .zip(self.max_length)
                .is_some_and(|(own, base)| own > base)
        {
            return broken(narrowing, "a length facet is wider than that of the base");
        }
        let enumeration = if listed {
            let mut values = Listed::default();
            for text in &facets.enumeration {
                let Ok(Some(value)) = self.in_bounds(text) else {
                    let detail = format!("\"{text}\" is not a value of the base");
                    return broken("enumeration-valid-restriction", detail);
                };
                if self
                    .enumeration
                    .as_ref()
                    .is_some_and(|base| !base.holds(&value))
                {
                    let detail = format!("\"{text}\" is not in the enumeration of the base");
                    return broken(narrowing, detail);
                }
                values.insert(value);
            }
            values.sort();
            Some(Arc::new(values))
        } else {
            self.enumeration.clone()
        };
        Ok(Space {
            builtin: self.builtin,
            min_length,
            max_length,
            enumeration,
        })
    }
}

/// Whether a date or time whose year is too large for a value reads with the last four digits
/// of that year, which name the same calendar as 400 divides 10,000.
fn valid_but_for_its_year(text: &str, ty: AtomicType) -> bool {
    let text = text.trim_matches([' ', '\t', '\r', '\n']);
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let Some((year, rest)) = unsigned.split_once('-') else {
        return false;
    };
    let year = match year.get(year.len().saturating_sub(4)..) {
        Some("0000") => "2000",
        Some(last) => last,
        None => return false,
    };
    Atomic::parse_xsd10(&format!("{year}-{rest}"), ty, &|_| None).is_ok()
}

/// Equality in the value space: a date or time with a timezone equals none without one.
pub(crate) fn equal(a: &Atomic, b: &Atomic) -> bool {
    match (a, b) {
        (Atomic::Date(a), Atomic::Date(b))
        | (Atomic::DateTime(a), Atomic::DateTime(b))
        | (Atomic::Time(a), Atomic::Time(b)) => {
            matches!(a.compare(b, Err(Error::InvalidValue)), Ok(Ordering::Equal))
        }
        _ => a == b,
    }
}

/// A complex type with everything its bases give it.
struct Complex<'a> {
    content: Effective<'a>,
    attributes: BTreeMap<&'a Name, &'a Attribute>,
    wildcard: Option<Wildcard>,
}

#[derive(Clone)]
enum Effective<'a> {
    /// Text of that simple type, with the values the facets on the way leave.
    Simple(TypeRef, Space),
    /// `parts` follow each other as in a sequence. Neither `mixed` nor parts: empty content.
    Elements {
        mixed: bool,
        parts: Vec<&'a Particle>,
    },
}

fn emptiable(particle: &Particle) -> bool {
    particle.min_occurs == 0
        || match &particle.term {
            Term::Element(_) | Term::Wildcard(_) => false,
            Term::Sequence(particles) => particles.iter().all(emptiable),
            Term::Choice(particles) => particles.iter().any(emptiable),
        }
}

/// The particle of `anyType`.
static ANY: Particle = Particle {
    min_occurs: 0,
    max_occurs: None,
    term: Term::Wildcard(Wildcard {
        namespaces: Namespaces::Any,
        process_contents: ProcessContents::Lax,
    }),
};

struct Checker<'a> {
    set: &'a SchemaSet,
    /// By type, filled for the simple ones.
    spaces: Vec<Option<Space>>,
    /// By type, filled for the complex ones.
    complex: Vec<Option<Rc<Complex<'a>>>>,
    any_type: Rc<Complex<'a>>,
}

/// Every type after its base, or the first one found to derive from itself.
fn base_first(types: &[TypeDefinition]) -> Result<Vec<usize>, usize> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        New,
        OnPath,
        Done,
    }
    let mut state = vec![State::New; types.len()];
    let mut order = Vec::with_capacity(types.len());
    let mut path = Vec::new();
    for start in 0..types.len() {
        let mut next = Some(start);
        while let Some(id) = next {
            match state[id] {
                State::Done => break,
                State::OnPath => return Err(id),
                State::New => {}
            }
            state[id] = State::OnPath;
            path.push(id);
            let base = match &types[id] {
                TypeDefinition::Simple(ty) => ty.base,
                TypeDefinition::Complex(ty) => ty.base,
            };
            next = match base {
                TypeRef::Defined(TypeId(base)) => Some(base),
                TypeRef::Builtin(_) => None,
            };
        }
        while let Some(id) = path.pop() {
            state[id] = State::Done;
            order.push(id);
        }
    }
    Ok(order)
}

/// What validation reads of the types, by type: the values of the simple ones, the content and
/// attributes of the complex ones.
pub(crate) type Checks = (Vec<Option<Space>>, Vec<Option<Compiled>>);

/// Checks `set`; `types` and `attributes` say where its types and global attributes are written.
pub(crate) fn check(
    set: &SchemaSet,
    types: &[Origin],
    attributes: &BTreeMap<Name, Origin>,
    limits: &Limits,
) -> Result<Checks, LoadError> {
    let over = |id: usize, limit, maximum| types[id].refused(ErrorKind::Limit { limit, maximum });
    let order = base_first(&set.types).map_err(|id| {
        let constraint = match set.types[id] {
            TypeDefinition::Simple(_) => "st-props-correct.2",
            TypeDefinition::Complex(_) => "ct-props-correct.3",
        };
        types[id].error(Violation {
            constraint,
            detail: "the type derives from itself".to_owned(),
        })
    })?;
    let mut depths = vec![0; set.types.len()];
    for &id in &order {
        let base = match &set.types[id] {
            TypeDefinition::Simple(ty) => ty.base,
            TypeDefinition::Complex(ty) => ty.base,
        };
        depths[id] = match base {
            TypeRef::Defined(TypeId(base)) => depths[base] + 1,
            TypeRef::Builtin(_) => 1,
        };
        if depths[id] > limits.max_derivation_depth {
            return Err(over(id, Limit::Derivation, limits.max_derivation_depth));
        }
    }
    let mut checker = Checker {
        set,
        spaces: vec![None; set.types.len()],
        complex: vec![None; set.types.len()],
        any_type: Rc::new(Complex {
            content: Effective::Elements {
                mixed: true,
                parts: vec![&ANY],
            },
            attributes: BTreeMap::new(),
            wildcard: Some(Wildcard {
                namespaces: Namespaces::Any,
                process_contents: ProcessContents::Lax,
            }),
        }),
    };
    // Simple types first: attributes and simple content read their values.
    for &id in &order {
        if let TypeDefinition::Simple(ty) = &set.types[id] {
            let space = checker.simple_type(ty).map_err(|v| types[id].error(v))?;
            checker.spaces[id] = Some(space);
        }
    }
    for (name, attribute) in &set.global_attributes {
        checker
            .value_constraint(attribute)
            .map_err(|v| attributes[name].error(v))?;
    }
    let mut compiled: Vec<_> = set.types.iter().map(|_| None).collect();
    let mut uses = 0;
    // What is left of the model size, over all content models.
    let mut room = u64::from(limits.max_model_size);
    for &id in &order {
        if let TypeDefinition::Complex(ty) = &set.types[id] {
            let complex = checker.complex_type(ty).map_err(|v| types[id].error(v))?;
            uses += complex.attributes.len();
            if uses > limits.max_attribute_uses as usize {
                return Err(over(id, Limit::AttributeUses, limits.max_attribute_uses));
            }
            let own = checker
                .compile(&complex, room)
                .map_err(|refused| match refused {
                    Some(violation) => types[id].error(violation),
                    None => over(id, Limit::ModelSize, limits.max_model_size),
                })?;
            if let ContentType::Elements { model, .. } = &own.content {
                room -= model.size();
                if model.counts() > u64::from(limits.max_counters) {
                    return Err(over(id, Limit::Counters, limits.max_counters));
                }
            }
            compiled[id] = Some(own);
            checker.complex[id] = Some(Rc::new(complex));
        }
    }
    Ok((checker.spaces, compiled))
}

impl<'a> Checker<'a> {
    /// The values of a simple type.
    fn space(&self, ty: TypeRef) -> Space {
        match ty {
            TypeRef::Builtin(builtin) => Space::of(builtin),
            TypeRef::Defined(TypeId(id)) => self.spaces[id]
                .clone()
                .expect("a simple type is checked before what uses it"),
        }
    }

    /// Whether `ty` is `base` or derives from it by restriction alone.
    fn derives(&self, mut ty: TypeRef, base: TypeRef) -> bool {
        while ty != base {
            ty = match ty {
                TypeRef::Builtin(builtin) => match builtin.base() {
                    Some(parent) => TypeRef::Builtin(parent),
                    None => return false,
                },
                TypeRef::Defined(id) => match self.set.type_definition(id) {
                    TypeDefinition::Simple(ty) => ty.base,
                    TypeDefinition::Complex(ty) if ty.derivation == Derivation::Restriction => {
                        ty.base
                    }
                    TypeDefinition::Complex(_) => return false,
                },
            };
        }
        true
    }

    fn simple_type(&self, ty: &SimpleType) -> Checked<Space> {
        if ty.base == TypeRef::Builtin(Builtin::AnySimpleType) {
            return broken("cos-st-restricts.1.1", "anySimpleType is not restricted");
        }
        self.space(ty.base).restrict(&ty.facets, "cos-st-restricts")
    }

    /// The `default` or `fixed` value of an attribute.
    fn value_constraint(&self, attribute: &Attribute) -> Checked {
        let Some(ValueConstraint::Default(text) | ValueConstraint::Fixed(text)) = &attribute.value
        else {
            return Ok(());
        };
        let space = self.space(attribute.type_ref);
        if space.value(text).is_none() {
            let detail = format!("\"{text}\" is not a value of {}", attribute.name);
            return broken("a-props-correct.2", detail);
        }
        if space.builtin == Builtin::Id {
            let detail = format!("the ID attribute {} has a value", attribute.name);
            return broken("a-props-correct.3", detail);
        }
        Ok(())
    }

    /// `None` for a simple type.
    fn base(&self, ty: TypeRef) -> Option<Rc<Complex<'a>>> {
        match ty {
            TypeRef::Builtin(Builtin::AnyType) => Some(Rc::clone(&self.any_type)),
            TypeRef::Builtin(_) => None,
            TypeRef::Defined(TypeId(id)) => self.complex[id].clone(),
        }
    }

    fn complex_type(&self, ty: &'a ComplexType) -> Checked<Complex<'a>> {
        let base = self.base(ty.base);
        let content = match &ty.content {
            Content::Simple { inline, facets } => {
                self.simple_content(ty, base.as_deref(), *inline, facets)?
            }
            Content::Elements(particle) => match &base {
                Some(base) => element_content(ty, base, particle.as_ref())?,
                None => return broken("src-ct.1", "complex content needs a complex base type"),
            },
        };
        let (attributes, wildcard) = self.attribute_uses(ty, base.as_deref())?;
        if let Effective::Elements { parts, .. } = &content {
            self.consistent_elements(parts)?;
        }
        // Anything restricts `anyType`.
        if let Some(base) = &base
            && ty.derivation == Derivation::Restriction
            && ty.base != TypeRef::Builtin(Builtin::AnyType)
        {
            self.restricted_attributes(ty, base)?;
            self.restricted_content(&content, &base.content)?;
        }
        Ok(Complex {
            content,
            attributes,
            wildcard,
        })
    }

    fn simple_content(
        &self,
        ty: &ComplexType,
        base: Option<&Complex<'a>>,
        inline: Option<TypeRef>,
        facets: &Facets,
    ) -> Checked<Effective<'a>> {
        let restriction = ty.derivation == Derivation::Restriction;
        let (mut content_type, mut space) = match (base.map(|b| &b.content), inline) {
            (None, _) if !restriction => (ty.base, self.space(ty.base)),
            (Some(Effective::Simple(content_type, space)), _) => (*content_type, space.clone()),
            (Some(Effective::Elements { mixed: true, parts }), Some(inline))
                if restriction && parts.iter().all(|p| emptiable(p)) =>
            {
                (inline, self.space(inline))
            }
            _ => return broken("src-ct.2.1", "the base type gives no simple content"),
        };
        if let Some(inline) = inline {
            let own = self.space(inline);
            if !self.derives(inline, content_type) || !own.within(&space) {
                let detail = "the inline type does not restrict the content of the base";
                return broken("derivation-ok-restriction.5", detail);
            }
            (content_type, space) = (inline, own);
        }
        let space = space.restrict(facets, "derivation-ok-restriction.5")?;
        Ok(Effective::Simple(content_type, space))
    }

    /// The attribute uses and the attribute wildcard of `ty`, those of its base included.
    fn attribute_uses(
        &self,
        ty: &'a ComplexType,
        base: Option<&Complex<'a>>,
    ) -> Checked<(BTreeMap<&'a Name, &'a Attribute>, Option<Wildcard>)> {
        let extension = ty.derivation == Derivation::Extension;
        let mut uses = base.map(|b| b.attributes.clone()).unwrap_or_default();
        let mut own = BTreeSet::new();
        for attribute in &ty.attributes {
            self.value_constraint(attribute)?;
            if attribute.usage == Use::Prohibited {
                if !extension {
                    uses.remove(&attribute.name);
                }
                continue;
            }
            let inherited = uses.insert(&attribute.name, attribute).is_some();
            if !own.insert(&attribute.name) || (inherited && extension) {
                let detail = format!("the attribute {} is used twice", attribute.name);
                return broken("ct-props-correct.4", detail);
            }
        }
        let ids = uses
            .values()
            .filter(|a| self.space(a.type_ref).builtin == Builtin::Id);
        if ids.count() > 1 {
            return broken("ct-props-correct.5", "two attributes are IDs");
        }
        let inherited = base.and_then(|b| b.wildcard.as_ref());
        let wildcard = match &ty.attribute_wildcard {
            Some(own) if extension => Some(Wildcard {
                namespaces: inherited.map_or_else(
                    || own.namespaces.clone(),
                    |inherited| union(&inherited.namespaces, &own.namespaces),
                ),
                process_contents: own.process_contents,
            }),
            None if extension => inherited.cloned(),
            own => own.clone(),
        };
        Ok((uses, wildcard))
    }

    fn restricted_attributes(&self, ty: &ComplexType, base: &Complex<'a>) -> Checked {
        for attribute in &ty.attributes {
            let name = &attribute.name;
            let inherited = base.attributes.get(name);
            if attribute.usage == Use::Prohibited {
                if inherited.is_some_and(|b| b.usage == Use::Required) {
                    let detail = format!("the required attribute {name} is prohibited");
                    return broken("derivation-ok-restriction.3", detail);
                }
                continue;
            }
            let Some(inherited) = inherited else {
                let wildcard = base.wildcard.as_ref();
                if !wildcard.is_some_and(|w| admits(&w.namespaces, name)) {
                    let detail = format!("the base type has no attribute {name}");
                    return broken("derivation-ok-restriction.2.2", detail);
                }
                continue;
            };
            if inherited.usage == Use::Required && attribute.usage != Use::Required {
                let detail = format!("the attribute {name} is no longer required");
                return broken("derivation-ok-restriction.2.1.1", detail);
            }
            if !self.derives(attribute.type_ref, inherited.type_ref) {
                let detail = format!("the type of {name} does not restrict that of the base");
                return broken("derivation-ok-restriction.2.1.2", detail);
            }
            if let Some(fixed) = inherited.fixed() {
                let space = self.space(inherited.type_ref);
                let kept = attribute
                    .fixed()
                    .and_then(|own| space.value(own))
                    .zip(space.value(fixed))
                    .is_some_and(|(own, fixed)| equal(&own, &fixed));
                if !kept {
                    let detail = format!("the attribute {name} is fixed to \"{fixed}\"");
                    return broken("derivation-ok-restriction.2.1.3", detail);
                }
            }
        }
        if let Some(own) = &ty.attribute_wildcard {
            let Some(inherited) = &base.wildcard else {
                let detail = "the base type has no attribute wildcard";
                return broken("derivation-ok-restriction.4.1", detail);
            };
            if !subset(&own.namespaces, &inherited.namespaces) {
                let detail = "the attribute wildcard admits more than that of the base";
                return broken("cos-ns-subset", detail);
            }
        }
        Ok(())
    }

    /// Element and empty content; simple content is checked where it is built.
    fn restricted_content(&self, own: &Effective<'a>, base: &Effective<'a>) -> Checked {
        let Effective::Elements { mixed, parts } = own else {
            return Ok(());
        };
        let Effective::Elements {
            mixed: base_mixed,
            parts: base_parts,
        } = base
        else {
            let detail = "the content of the base type is text";
            return broken("derivation-ok-restriction.5", detail);
        };
        if *mixed && !base_mixed {
            let detail = "the base type is not mixed";
            return broken("derivation-ok-restriction.5.4.1.2", detail);
        }
        match (self.content_model(parts), self.content_model(base_parts)) {
            (Some(own), Some(base)) => self.restricts(&own, &base),
            (Some(_), None) => broken(
                "derivation-ok-restriction.5.4.2",
                "the base type has no elements",
            ),
            (None, Some(base)) if total(&base).0 > 0 => broken(
                "derivation-ok-restriction.5.3",
                "the base type needs content",
            ),
            (None, _) => Ok(()),
        }
    }

    /// What validation reads of a complex type.
    /// `Err(None)` where the content model takes more than `room`.
    fn compile(&self, complex: &Complex<'a>, room: u64) -> Result<Compiled, Option<Violation>> {
        let content = match &complex.content {
            Effective::Simple(_, space) => ContentType::Simple(space.clone()),
            Effective::Elements { mixed, parts } => match self.content_model(parts) {
                None if !mixed => ContentType::Empty,
                node => match Automaton::compile(node.as_ref(), room) {
                    Ok(model) => ContentType::Elements {
                        mixed: *mixed,
                        model,
                    },
                    Err(Refused::Ambiguous(detail)) => {
                        return broken("cos-nonambig", detail).map_err(Some);
                    }
                    Err(Refused::TooLarge) => return Err(None),
                },
            },
        };
        let attributes = complex.attributes.iter();
        Ok(Compiled {
            content,
            attributes: attributes
                .map(|(&name, a)| {
                    let usage = AttributeUse {
                        required: a.usage == Use::Required,
                        type_ref: a.type_ref,
                        fixed: a.fixed().map(str::to_owned),
                    };
                    (name.clone(), usage)
                })
                .collect(),
            wildcard: complex.wildcard.clone(),
        })
    }

    fn content_model(&self, parts: &[&'a Particle]) -> Option<Node<'a>> {
        let members = parts.iter().filter_map(|p| self.node(p)).collect();
        group(1, Some(1), false, members)
    }

    fn node(&self, particle: &'a Particle) -> Option<Node<'a>> {
        let (min, max) = (particle.min_occurs, particle.max_occurs);
        let members =
            |particles: &'a [Particle]| particles.iter().filter_map(|p| self.node(p)).collect();
        let term = match &particle.term {
            Term::Element(id) => NodeTerm::Element(self.set.element(*id)),
            Term::Wildcard(wildcard) => NodeTerm::Any(wildcard),
            Term::Sequence(particles) => return group(min, max, false, members(particles)),
            Term::Choice(particles) => return group(min, max, true, members(particles)),
        };
        Some(Node { min, max, term })
    }

    /// Elements of one name in a content model have one type.
    fn consistent_elements(&self, parts: &[&Particle]) -> Checked {
        let mut types = BTreeMap::new();
        let mut open = parts.to_vec();
        while let Some(particle) = open.pop() {
            match &particle.term {
                Term::Element(id) => {
                    let element = self.set.element(*id);
                    let other = types.insert(&element.name, element.type_ref);
                    if other.is_some_and(|other| other != element.type_ref) {
                        let detail = format!("the element {} has two types", element.name);
                        return broken("cos-element-consistent", detail);
                    }
                }
                Term::Sequence(particles) | Term::Choice(particles) => open.extend(particles),
                Term::Wildcard(_) => {}
            }
        }
        Ok(())
    }
}

fn element_content<'a>(
    ty: &'a ComplexType,
    base: &Complex<'a>,
    particle: Option<&'a Particle>,
) -> Checked<Effective<'a>> {
    // An empty sequence, and an optional empty choice, are no content.
    let parts: Vec<&Particle> = particle
        .into_iter()
        .filter(|p| match &p.term {
            Term::Sequence(particles) => !particles.is_empty(),
            Term::Choice(particles) => !particles.is_empty() || p.min_occurs > 0,
            Term::Element(_) | Term::Wildcard(_) => true,
        })
        .collect();
    let mixed = ty.mixed;
    if ty.derivation == Derivation::Restriction {
        return Ok(Effective::Elements { mixed, parts });
    }
    if !mixed && parts.is_empty() {
        return Ok(base.content.clone());
    }
    match &base.content {
        Effective::Simple(..) => broken("cos-ct-extends.1.4", "simple content takes no elements"),
        Effective::Elements {
            mixed: false,
            parts: inherited,
        } if inherited.is_empty() => Ok(Effective::Elements { mixed, parts }),
        Effective::Elements {
            mixed: inherited, ..
        } if *inherited != mixed => broken(
            "cos-ct-extends.1.4",
            "mixed differs from that of the base type",
        ),
        Effective::Elements {
            parts: inherited, ..
        } => {
            let parts = inherited.iter().copied().chain(parts).collect();
            Ok(Effective::Elements { mixed, parts })
        }
    }
}

/// A particle with the groups that add nothing removed.
pub(crate) struct Node<'a> {
    pub min: u32,
    pub max: Option<u32>,
    pub term: NodeTerm<'a>,
}

pub(crate) enum NodeTerm<'a> {
    Element(&'a Element),
    Any(&'a Wildcard),
    Sequence(Vec<Node<'a>>),
    Choice(Vec<Node<'a>>),
}

/// The group of `members`: `None` if it says nothing, its member if it adds nothing to it, and
/// with the members of an inner group of the same kind that occurs once in place of that group.
fn group<'a>(min: u32, max: Option<u32>, choice: bool, members: Vec<Node<'a>>) -> Option<Node<'a>> {
    let mut kept = Vec::with_capacity(members.len());
    for member in members {
        let once = member.min == 1 && member.max == Some(1);
        match member.term {
            NodeTerm::Sequence(inner) if once && !choice => kept.extend(inner),
            NodeTerm::Choice(inner) if once && choice => kept.extend(inner),
            term => kept.push(Node { term, ..member }),
        }
    }
    if kept.is_empty() && (!choice || min == 0) {
        return None;
    }
    if kept.len() == 1 && min == 1 && max == Some(1) {
        return kept.pop();
    }
    let term = if choice {
        NodeTerm::Choice(kept)
    } else {
        NodeTerm::Sequence(kept)
    };
    Some(Node { min, max, term })
}

/// The effective total range: how few and how many elements `node` takes.
fn total(node: &Node) -> (u64, Option<u64>) {
    let (min, max) = range(node);
    let (inner_min, inner_max) = match &node.term {
        NodeTerm::Element(_) | NodeTerm::Any(_) => return (min, max),
        NodeTerm::Sequence(members) => members.iter().map(total).fold(
            (0, Some(0)),
            |(min, max): (u64, Option<u64>), (other_min, other_max)| {
                let max = max.zip(other_max).map(|(a, b)| a.saturating_add(b));
                (min.saturating_add(other_min), max)
            },
        ),
        NodeTerm::Choice(members) => {
            let least = members.iter().map(|m| total(m).0).min().unwrap_or(0);
            let most = members
                .iter()
                .try_fold(0, |most, m| total(m).1.map(|max| max.max(most)));
            (least, most)
        }
    };
    let max = match (max, inner_max) {
        (Some(0), _) | (_, Some(0)) => Some(0),
        (a, b) => a.zip(b).map(|(a, b)| a.saturating_mul(b)),
    };
    (min.saturating_mul(inner_min), max)
}

/// Occurrence Range OK.
fn within_range(own: (u64, Option<u64>), base: &Node) -> bool {
    own.0 >= u64::from(base.min)
        && base
            .max
            .is_none_or(|base| own.1.is_some_and(|own| own <= u64::from(base)))
}

fn range(node: &Node) -> (u64, Option<u64>) {
    (u64::from(node.min), node.max.map(u64::from))
}

/// Whether the wildcard namespaces take the namespace of `name`.
pub(crate) fn admits(namespaces: &Namespaces, name: &Name) -> bool {
    match namespaces {
        Namespaces::Any => true,
        Namespaces::Other(other) => {
            name.namespace.is_some() && name.namespace.as_deref() != other.as_deref()
        }
    }
}

/// Wildcard Subset.
fn subset(own: &Namespaces, base: &Namespaces) -> bool {
    *base == Namespaces::Any || own == base
}

fn strength(process_contents: ProcessContents) -> u8 {
    match process_contents {
        ProcessContents::Skip => 0,
        ProcessContents::Lax => 1,
        ProcessContents::Strict => 2,
    }
}

impl Checker<'_> {
    /// Particle Valid (Restriction): `own` allows nothing `base` does not.
    fn restricts(&self, own: &Node, base: &Node) -> Checked {
        match (&own.term, &base.term) {
            (NodeTerm::Element(element), NodeTerm::Element(other)) => {
                let name = &element.name;
                if *name != other.name {
                    let detail = format!("{name} stands where the base has {}", other.name);
                    return broken("rcase-NameAndTypeOK.1", detail);
                }
                if !within_range(range(own), base) {
                    let detail = format!("{name} occurs outside the range of the base");
                    return broken("rcase-NameAndTypeOK.3", detail);
                }
                if !self.derives(element.type_ref, other.type_ref) {
                    let detail = format!("the type of {name} does not restrict that of the base");
                    return broken("rcase-NameAndTypeOK.7", detail);
                }
                Ok(())
            }
            (NodeTerm::Element(element), NodeTerm::Any(wildcard)) => {
                let name = &element.name;
                if !admits(&wildcard.namespaces, name) {
                    let detail = format!("the wildcard of the base does not admit {name}");
                    return broken("rcase-NSCompat.1", detail);
                }
                if !within_range(range(own), base) {
                    let detail = format!("{name} occurs outside the range of the wildcard");
                    return broken("rcase-NSCompat.2", detail);
                }
                Ok(())
            }
            // An element stands for a group of the base's kind that holds only it.
            (NodeTerm::Element(_), NodeTerm::Sequence(others)) => {
                self.recurse((1, Some(1)), std::slice::from_ref(own), base, others, false)
            }
            (NodeTerm::Element(_), NodeTerm::Choice(others)) => {
                self.recurse((1, Some(1)), std::slice::from_ref(own), base, others, true)
            }
            (NodeTerm::Any(wildcard), NodeTerm::Any(other)) => {
                if !within_range(range(own), base) {
                    let detail = "a wildcard occurs outside the range of that of the base";
                    return broken("rcase-NSSubset.1", detail);
                }
                if !subset(&wildcard.namespaces, &other.namespaces) {
                    let detail = "a wildcard admits more than that of the base";
                    return broken("rcase-NSSubset.2", detail);
                }
                if strength(wildcard.process_contents) < strength(other.process_contents) {
                    let detail = "a wildcard validates less than that of the base";
                    return broken("rcase-NSSubset.3", detail);
                }
                Ok(())
            }
            (NodeTerm::Sequence(members) | NodeTerm::Choice(members), NodeTerm::Any(wildcard)) => {
                // Only the total of the group is held against the range of the wildcard.
                let any = Node {
                    min: 0,
                    max: None,
                    term: NodeTerm::Any(wildcard),
                };
                for member in members {
                    self.restricts(member, &any)?;
                }
                if !within_range(total(own), base) {
                    let detail = "a group occurs outside the range of the wildcard";
                    return broken("rcase-NSRecurseCheckCardinality.2", detail);
                }
                Ok(())
            }
            (NodeTerm::Sequence(members), NodeTerm::Sequence(others)) => {
                self.recurse(range(own), members, base, others, false)
            }
            (NodeTerm::Choice(members), NodeTerm::Choice(others)) => {
                self.recurse(range(own), members, base, others, true)
            }
            (NodeTerm::Sequence(members), NodeTerm::Choice(others)) => {
                if let Some(member) = members
                    .iter()
                    .find(|m| !others.iter().any(|other| self.restricts(m, other).is_ok()))
                {
                    let detail = match member.term {
                        NodeTerm::Element(element) => {
                            format!("no branch of the base takes {}", element.name)
                        }
                        _ => "no branch of the base takes a member".to_owned(),
                    };
                    return broken("rcase-MapAndSum.1", detail);
                }
                let count = members.len() as u64;
                let summed = (
                    u64::from(own.min).saturating_mul(count),
                    own.max.map(|max| u64::from(max).saturating_mul(count)),
                );
                if !within_range(summed, base) {
                    let detail = "a sequence takes more or less than the choice of the base";
                    return broken("rcase-MapAndSum.2", detail);
                }
                Ok(())
            }
            _ => broken(
                "cos-particle-restrict.2",
                "this kind of particle does not restrict that of the base",
            ),
        }
    }

    /// `rcase-Recurse` and, if `lax`, `rcase-RecurseLax`: the members map in order onto members of
    /// the base. Without `lax` every member of the base left out must be emptiable.
    fn recurse(
        &self,
        own: (u64, Option<u64>),
        members: &[Node],
        base: &Node,
        others: &[Node],
        lax: bool,
    ) -> Checked {
        let (occurrence, mapping) = if lax {
            ("rcase-RecurseLax.1", "rcase-RecurseLax.2")
        } else {
            ("rcase-Recurse.1", "rcase-Recurse.2")
        };
        if !within_range(own, base) {
            return broken(occurrence, "a group occurs outside the range of the base");
        }
        let mut others = others.iter();
        for member in members {
            loop {
                let Some(other) = others.next() else {
                    return broken(mapping, "a member has no counterpart in the base");
                };
                match self.restricts(member, other) {
                    Ok(()) => break,
                    Err(violation) if !lax && total(other).0 > 0 => return Err(violation),
                    Err(_) => {}
                }
            }
        }
        if !lax && others.any(|other| total(other).0 > 0) {
            return broken(mapping, "a required member of the base is left out");
        }
        Ok(())
    }
}

/// The namespaces either wildcard admits.
fn union(a: &Namespaces, b: &Namespaces) -> Namespaces {
    match (a, b) {
        _ if a == b => a.clone(),
        (Namespaces::Any, _) | (_, Namespaces::Any) => Namespaces::Any,
        // Two different `##other` leave out only the names without a namespace.
        _ => Namespaces::Other(None),
    }
}
