//! Every function the stylesheets and rule packs call resolves, or is excluded with a reason and
//! an owner. A function of the library or of the stylesheet language resolves in the stylesheet
//! compiler; one in a stylesheet's own namespace resolves against the pinned stylesheet or
//! Schematron source declaring it. Every construct the schemas use is one the schema loader
//! accepts.

mod common;
#[path = "common/sources.rs"]
mod sources;

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use common::read_xml;
use common::{corpus_root, entry, manifest_entries, pinned_members};
use notar_xml::Options;
use notar_xpath::StaticErrorKind;
use notar_xsd::{Construct, supports};
use notar_xslt::{ErrorKind, Stylesheet};
use sources::{INVENTORY, load_schema};

const FN: &str = "http://www.w3.org/2005/xpath-functions";

/// The namespaces whose functions a processor provides.
const PROVIDED: [&str; 5] = [
    FN,
    "http://www.w3.org/2001/XMLSchema",
    "http://www.w3.org/2005/xpath-functions/math",
    "http://www.w3.org/2005/xpath-functions/map",
    "http://www.w3.org/2005/xpath-functions/array",
];

/// The namespace the inventory prints as a fixed prefix.
fn prefix_namespace(prefix: &str) -> Option<&'static str> {
    Some(match prefix {
        "xs" => "http://www.w3.org/2001/XMLSchema",
        "math" => "http://www.w3.org/2005/xpath-functions/math",
        "map" => "http://www.w3.org/2005/xpath-functions/map",
        "array" => "http://www.w3.org/2005/xpath-functions/array",
        "schxslt" => "https://doi.org/10.5281/zenodo.1495494",
        _ => return None,
    })
}

/// The namespace and local name of a function name as the inventory prints it; `None` for an
/// unknown prefix. A prefix the source leaves unbound, printed `?prefix`, stands for itself as the
/// namespace.
fn expanded(name: &str) -> Option<(&str, &str)> {
    if let Some(braced) = name.strip_prefix('{') {
        return braced.split_once('}');
    }
    match name.split_once(':') {
        None if !name.starts_with('?') => Some((FN, name)),
        Some((prefix, local)) if prefix.starts_with('?') => Some((prefix, local)),
        Some((prefix, local)) => prefix_namespace(prefix).map(|ns| (ns, local)),
        None => None,
    }
}

/// The prefixes the Schematron source loader binds when a source does not, and their namespaces.
const PREDECLARED: [(&str, &str); 3] = [
    ("xml", "http://www.w3.org/XML/1998/namespace"),
    ("xs", "http://www.w3.org/2001/XMLSchema"),
    ("fn", FN),
];

/// Functions that do not resolve: `(construct, reason, owner)`, with the construct spelled as the
/// inventory prints it.
const EXCLUDED: [(&str, &str, &str); 0] = [];

/// The `xpath-function` rows of `inventory` that `resolves` does not answer and `excluded` does not
/// cover, and the exclusions no row uses, each named by its inventory text.
fn gaps(
    inventory: &str,
    excluded: &[(&str, &str, &str)],
    resolves: impl Fn(&str, &str, usize) -> bool,
) -> Vec<String> {
    let mut found = Vec::new();
    let mut used = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for line in inventory.lines() {
        let mut fields = line.split('\t');
        if fields.next() != Some("xpath-function") {
            continue;
        }
        let Some(construct) = fields.next().filter(|_| fields.next().is_some()) else {
            found.push(format!("{line}: not a row of kind, construct and artefact"));
            continue;
        };
        if !seen.insert(construct) {
            continue;
        }
        if excluded.iter().any(|(entry, _, _)| *entry == construct) {
            used.insert(construct);
            continue;
        }
        let Some((name, arity)) = construct.rsplit_once('/') else {
            found.push(format!("{construct}: no arity"));
            continue;
        };
        let Ok(arity) = arity.parse::<usize>() else {
            found.push(format!("{construct}: the arity is not a number"));
            continue;
        };
        match expanded(name) {
            None => found.push(format!("{construct}: no exclusion entry")),
            Some((namespace, local)) if !resolves(namespace, local, arity) => {
                found.push(format!("{construct}: the registry has no such function"));
            }
            Some(_) => {}
        }
    }
    for (entry, _, _) in excluded {
        if !used.contains(entry) {
            found.push(format!("{entry}: an exclusion that matches no row"));
        }
    }
    found
}

/// The construct an `xsd-*` row of the inventory names; `None` for a row of no known form.
fn xsd_construct<'a>(kind: &str, text: &'a str) -> Option<Construct<'a>> {
    Some(match kind {
        "xsd-element" => Construct::Element(text),
        "xsd-attribute" => {
            let (element, attribute) = text.split_once("/@")?;
            Construct::Attribute { element, attribute }
        }
        "xsd-value" => {
            let (element, rest) = text.split_once("/@")?;
            let (attribute, value) = rest.split_once('=')?;
            Construct::Value {
                element,
                attribute,
                value,
            }
        }
        "xsd-context" => {
            let (parent, child) = text.rsplit_once('/')?;
            Construct::Child { parent, child }
        }
        "xsd-builtin-type" => Construct::Builtin(text),
        _ => return None,
    })
}

/// The `xsd-*` rows of `inventory` that name a construct the schema loader does not accept, each
/// named by its inventory text.
fn xsd_gaps(inventory: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    for line in inventory.lines().filter(|line| line.starts_with("xsd-")) {
        let fields: Vec<&str> = line.split('\t').collect();
        let [kind, text, _, ..] = fields[..] else {
            found.push(format!("{line}: not a row of kind, construct and artefact"));
            continue;
        };
        if !seen.insert((kind, text)) {
            continue;
        }
        match xsd_construct(kind, text) {
            None => found.push(format!("{kind} {text}: not a construct")),
            Some(construct) if !supports(&construct) => {
                found.push(format!("{kind} {text}: the loader does not accept it"));
            }
            Some(_) => {}
        }
    }
    found
}

#[test]
fn xsd_inventory_is_supported() {
    for text in [
        "xsd-attribute\txs:documentation/@xml:lang\t",
        "xsd-value\txs:element/@maxOccurs=2\t",
        "xsd-value\txs:schema/@version=",
        "xsd-value\txs:anyAttribute/@processContents=strict\t",
        "xsd-context\txs:complexContent/xs:restriction\t",
    ] {
        assert!(INVENTORY.contains(text), "{text}");
    }
    assert_eq!(xsd_gaps(INVENTORY), Vec::<String>::new());
}

#[test]
fn xsd_check_rejects_a_planted_row() {
    for (kind, text) in [
        ("xsd-element", "xs:group"),
        ("xsd-value", "xs:any/@namespace=##local"),
        ("xsd-builtin-type", "xs:gYear"),
        ("xsd-value", "xs:attribute/@use=sometimes"),
        ("xsd-context", "xs:simpleType/xs:extension"),
        ("xsd-attribute", "xs:element/@nillable"),
        ("xsd-attribute", "xs:element/@xs:type"),
        ("xsd-attribute", "xs:anyAttribute/@processContents"),
        ("xsd-value", "xs:anyAttribute/@processContents=lax"),
        ("xsd-value", "xs:element/@maxOccurs=5001"),
        ("xsd-value", "xs:element/@minOccurs=unbounded"),
    ] {
        let planted = format!("{INVENTORY}{kind}\t{text}\tpack/a.xsd\t1\n");
        let expected = format!("{kind} {text}: the loader does not accept it");
        assert_eq!(xsd_gaps(&planted), [expected]);
    }
}

#[test]
fn xsd_check_rejects_a_line_it_cannot_parse() {
    for line in [
        "xsd-element\txs:element",
        "xsd-value\txs:element/@maxOccurs\tpack/a.xsd\t1",
        "xsd-attribute\txs:element\tpack/a.xsd\t1",
        "xsd-nonesuch\txs:element\tpack/a.xsd\t1",
    ] {
        assert_eq!(xsd_gaps(line).len(), 1, "{line}");
    }
}

/// Compiles a stylesheet that calls the function and counts the function missing only when the
/// compiler reports it unknown.
fn registered(namespace: &str, local: &str, arity: usize) -> bool {
    let arguments = vec!["()"; arity].join(", ");
    let text = format!(
        r#"<xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
        <xsl:template match="/"><xsl:sequence select="Q{{{namespace}}}{local}({arguments})"/>
        </xsl:template></xsl:stylesheet>"#
    );
    let document = notar_xml::parse(text.as_bytes(), &Options::default()).expect(&text);
    let Err(errors) = Stylesheet::compile(&document) else {
        return true;
    };
    !errors.iter().any(|error| {
        matches!(&error.kind, ErrorKind::Expression { error, .. }
            if matches!(error.kind(), StaticErrorKind::UnknownFunction(_)))
    })
}

/// A function by namespace name, local name and arity.
type Signature = (String, String, usize);

fn signatures(functions: &[notar_xslt::Function]) -> Vec<Signature> {
    let signature = |function: &notar_xslt::Function| {
        let namespace = function.name.namespace.clone().unwrap_or_default();
        (
            namespace,
            function.name.local.clone(),
            function.params.len(),
        )
    };
    functions.iter().map(signature).collect()
}

/// The functions that a pinned stylesheet or Schematron source the inventory names for them
/// declares; a source is loaded through the source route, which compiles its functions. A source
/// named for a function of a prefix it leaves unbound must load as well.
fn declared_in_pinned_artefacts(corpus: &Path, inventory: &str) -> BTreeSet<Signature> {
    // The artefact id and member of each artefact named for a function.
    let mut named: BTreeMap<&str, BTreeSet<Signature>> = BTreeMap::new();
    for line in inventory.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        let ["xpath-function", construct, artefact, ..] = fields[..] else {
            continue;
        };
        let called = construct.rsplit_once('/').and_then(|(name, arity)| {
            let (namespace, local) = expanded(name)?;
            Some((namespace.to_owned(), local.to_owned(), arity.parse().ok()?))
        });
        if let Some(called) = called
            && !PROVIDED.contains(&called.0.as_str())
            && [".xsl", ".xslt", ".sch"]
                .iter()
                .any(|suffix| artefact.ends_with(suffix))
        {
            named.entry(artefact).or_default().insert(called);
        }
    }
    let entries = manifest_entries();
    let mut found = BTreeSet::new();
    for (artefact, called) in named {
        let (id, member) = artefact.split_once('/').expect("an id and a member");
        let members = pinned_members(corpus, entry(&entries, id));
        let declared = if artefact.ends_with(".sch") {
            let schema = load_schema(&Arc::new(members), member)
                .unwrap_or_else(|errors| panic!("{artefact}: {errors:?}"));
            signatures(&schema.functions.functions)
        } else {
            let stylesheet = Stylesheet::compile(&read_xml(&members, member))
                .unwrap_or_else(|errors| panic!("{artefact}: {errors:?}"));
            signatures(&stylesheet.functions)
        };
        found.extend(declared.into_iter().filter(|s| called.contains(s)));
    }
    found
}

/// The `xpath-function` rows of `inventory` no function resolves: those of the registry against
/// the stylesheet compiler, the rest against the pinned artefacts below `corpus`, which are
/// skipped (and counted) without one.
fn resolution_gaps(inventory: &str, corpus: Option<&Path>) -> Vec<String> {
    let declared = corpus.map(|corpus| declared_in_pinned_artefacts(corpus, inventory));
    let skipped = Cell::new(0);
    let resolves = |namespace: &str, local: &str, arity: usize| {
        if let Some(prefix) = namespace.strip_prefix('?') {
            // The source leaves the prefix unbound, and the loader binds it.
            let bound = PREDECLARED.iter().find(|(known, _)| *known == prefix);
            return bound.is_some_and(|(_, uri)| registered(uri, local, arity));
        }
        if PROVIDED.contains(&namespace) {
            return registered(namespace, local, arity);
        }
        let Some(declared) = &declared else {
            skipped.set(skipped.get() + 1);
            return true;
        };
        declared.contains(&(namespace.to_owned(), local.to_owned(), arity))
    };
    let found = gaps(inventory, &EXCLUDED, resolves);
    if declared.is_none() {
        println!(
            "skipped: {} functions that stylesheets and sources declare",
            skipped.get()
        );
    }
    found
}

#[test]
fn inventory_functions_resolve() {
    let corpus = corpus_root();
    assert_eq!(
        resolution_gaps(INVENTORY, corpus.as_deref()),
        Vec::<String>::new()
    );
    assert!(
        EXCLUDED
            .iter()
            .all(|(_, reason, owner)| !reason.is_empty() && !owner.is_empty())
    );
}

#[test]
fn inventory_check_rejects_an_undeclared_sch_function() {
    let Some(corpus) = corpus_root() else {
        return;
    };
    let source = "peppol-bis3-3.1.0/rules/sch/PEPPOL-EN16931-UBL.sch";
    let planted = format!("{INVENTORY}xpath-function\t{{utils}}nonesuch/1\t{source}\t1\n");
    assert_eq!(
        resolution_gaps(&planted, Some(&corpus)),
        ["{utils}nonesuch/1: the registry has no such function"]
    );
}

fn rows(constructs: &[&str]) -> String {
    constructs
        .iter()
        .map(|construct| format!("xpath-function\t{construct}\tpack/a.sch\t3\n"))
        .collect()
}

fn known(namespace: &str, local: &str, arity: usize) -> bool {
    matches!(
        (namespace, local, arity),
        (FN, "abs", 1) | ("http://www.w3.org/2001/XMLSchema", "date", 1)
    )
}

fn one_gap(constructs: &[&str], excluded: &[(&str, &str, &str)], expected: &str) {
    let found = gaps(&rows(constructs), excluded, known);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with(expected), "{found:?}");
}

#[test]
fn inventory_check_rejects_a_function_the_registry_lacks() {
    one_gap(&["nonesuch/1"], &[], "nonesuch/1");
}

#[test]
fn inventory_check_rejects_an_arity_the_function_does_not_take() {
    one_gap(&["abs/2"], &[], "abs/2");
}

#[test]
fn inventory_check_rejects_an_exclusion_that_matches_no_row() {
    one_gap(&["abs/1"], &[("gone/1", "reason", "owner")], "gone/1");
}

#[test]
fn inventory_check_rejects_a_line_it_cannot_parse() {
    one_gap(&["abs"], &[], "abs");
    one_gap(&["abs/x"], &[], "abs/x");
    let found = gaps("xpath-function\tabs/1\n", &[], known);
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn inventory_check_rejects_an_unprefixed_namespace_without_an_exclusion() {
    one_gap(&["{utils}abn/1"], &[], "{utils}abn/1");
    one_gap(&["?xs:date/1"], &[], "?xs:date/1");
    one_gap(&["schxslt:location/1"], &[], "schxslt:location/1");
}

#[test]
fn inventory_check_rejects_nothing_in_a_mixed_passing_input() {
    let excluded = [("{utils}abn/1", "reason", "owner")];
    let constructs = ["abs/1", "xs:date/1", "{utils}abn/1", "abs/1"];
    assert_eq!(
        gaps(&rows(&constructs), &excluded, known),
        Vec::<String>::new()
    );
    let other_kind = "xslt-instruction\tnonesuch/1\tpack/a.xsl\t1\n";
    assert_eq!(gaps(other_kind, &[], known), Vec::<String>::new());
}
