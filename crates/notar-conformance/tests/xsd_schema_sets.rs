//! The UBL, CII and Factur-X schema sets of the corpus load into `notar-xsd` from their original
//! bytes.

mod common;
mod schema_load;

use common::{corpus_root, entry, manifest_entries, pinned_members};
use notar_xsd::{Content, Name, SchemaSet, Term, TypeDefinition, TypeRef};
use schema_load::load;

/// The name and `minOccurs` of the first particle in the sequence of a global element's type.
fn first_particle<'a>(set: &'a SchemaSet, namespace: &str, local: &str) -> (&'a str, u32) {
    let name = Name {
        namespace: Some(namespace.into()),
        local: local.to_owned(),
    };
    let element = set.global_element(&name).expect("the root element");
    let TypeRef::Defined(id) = element.type_ref else {
        panic!("{name}: {:?}", element.type_ref);
    };
    let TypeDefinition::Complex(ty) = set.type_definition(id) else {
        panic!("{name}: not a complex type");
    };
    let Content::Elements(Some(particle)) = &ty.content else {
        panic!("{name}: no content model");
    };
    let Term::Sequence(particles) = &particle.term else {
        panic!("{name}: not a sequence");
    };
    let first = particles.first().expect("a particle");
    let Term::Element(id) = first.term else {
        panic!("{name}: the sequence does not start with an element");
    };
    (&set.element(id).name.local, first.min_occurs)
}

fn assert_cross_industry_invoice(set: &SchemaSet) {
    let namespace = "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100";
    let (first, _) = first_particle(set, namespace, "CrossIndustryInvoice");
    assert_eq!(first, "ExchangedDocumentContext");
}

#[test]
fn corpus_schema_sets_load() {
    let Some(corpus) = corpus_root() else { return };
    let entries = manifest_entries();
    let kosit = pinned_members(&corpus, entry(&entries, "xrechnung-config-2026-08-31"));
    let facturx = pinned_members(&corpus, entry(&entries, "facturx-zugferd-2.5.2"));

    let ubl = "resources/ubl/2.1/xsd/";
    let schemas: Vec<&str> = kosit
        .keys()
        .filter_map(|member| member.strip_prefix(ubl))
        .filter(|schema| schema.starts_with("maindoc/") && schema.ends_with(".xsd"))
        .collect();
    assert_eq!(schemas.len(), 65);
    let invoice = "maindoc/UBL-Invoice-2.1.xsd";
    assert!(schemas.contains(&invoice));
    assert!(schemas.contains(&"maindoc/UBL-CreditNote-2.1.xsd"));
    for schema in schemas {
        let set = load(&kosit, ubl, schema);
        if schema == invoice {
            let namespace = "urn:oasis:names:specification:ubl:schema:xsd:Invoice-2";
            let first = first_particle(&set, namespace, "Invoice");
            assert_eq!(first, ("UBLExtensions", 0));
        }
    }

    assert_cross_industry_invoice(&load(
        &kosit,
        "resources/cii/16b/xsd/",
        "CrossIndustryInvoice_100pD16B.xsd",
    ));
    assert_cross_industry_invoice(&load(
        &facturx,
        "Schema/5. CII D22B XSD/",
        "CrossIndustryInvoice_100pD22B.xsd",
    ));
    let profiles = ["MINIMUM", "BASICWL", "BASIC", "EN16931", "EXTENDED"];
    for (number, profile) in profiles.iter().enumerate() {
        let name = format!("Factur-X_1.09.2_{profile}");
        let root = format!("Schema/{number}_{name}/");
        assert_cross_industry_invoice(&load(&facturx, &root, &format!("{name}.xsd")));
    }
}
