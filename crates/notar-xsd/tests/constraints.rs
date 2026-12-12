use std::collections::BTreeMap;

use notar_xml::Position;
use notar_xsd::{
    Content, ErrorKind, Limits, LoadError, Name, Particle, SchemaSet, Term, TypeDefinition,
};

const XS: &str = "http://www.w3.org/2001/XMLSchema";

/// Loads a set whose entry is the first document.
fn load(documents: &[(&str, &str)]) -> Result<SchemaSet, LoadError> {
    let map: BTreeMap<&str, &str> = documents.iter().copied().collect();
    SchemaSet::load(
        documents[0].0,
        &|key| map.get(key).map(|text| text.as_bytes().to_vec()),
        &Limits::default(),
    )
}

/// A schema without a target namespace, its body starting on line 2.
fn plain(body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"{XS}\">\n{body}\n</xs:schema>")
}

/// The position of the only occurrence of `marker` in an ASCII text.
fn at(text: &str, marker: &str) -> Position {
    assert_eq!(text.matches(marker).count(), 1, "{marker} in {text}");
    let before = &text[..text.find(marker).unwrap()];
    let line = before.matches('\n').count() + 1;
    let column = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    Position {
        line: line as u32,
        column: column as u32,
    }
}

/// `documents` is refused for `constraint` at `marker` of the document `key`.
fn refused(constraint: &str, documents: &[(&str, &str)], key: &str, marker: &str) {
    let text = documents.iter().find(|(k, _)| *k == key).unwrap().1;
    let error = load(documents).expect_err(text);
    let ErrorKind::Constraint {
        constraint: found, ..
    } = error.kind
    else {
        panic!("{constraint}: {error} for {text}");
    };
    assert_eq!(
        (found, error.document.as_str(), error.position),
        (constraint, key, Some(at(text, marker))),
        "{error} for {text}"
    );
}

fn loads(documents: &[(&str, &str)]) {
    if let Err(error) = load(documents) {
        panic!("{error} for {documents:?}");
    }
}

/// A schema body that breaks `constraint`, where, and a body close to it that satisfies it.
fn check(constraint: &str, broken: &str, marker: &str, near: &str) {
    refused(constraint, &[("s.xsd", &plain(broken))], "s.xsd", marker);
    loads(&[("s.xsd", &plain(near))]);
}

fn simple(name: &str, base: &str, facets: &str) -> String {
    format!(
        "<xs:simpleType name=\"{name}\"><xs:restriction base=\"{base}\">{facets}\
         </xs:restriction></xs:simpleType>\n"
    )
}

fn complex(name: &str, body: &str) -> String {
    format!("<xs:complexType name=\"{name}\">{body}</xs:complexType>\n")
}

fn derived(name: &str, content: &str, method: &str, base: &str, body: &str) -> String {
    complex(
        name,
        &format!("<xs:{content}><xs:{method} base=\"{base}\">{body}</xs:{method}></xs:{content}>"),
    )
}

fn sequence(particles: &str) -> String {
    format!("<xs:sequence>{particles}</xs:sequence>")
}

fn element(name: &str, ty: &str) -> String {
    format!("<xs:element name=\"{name}\" type=\"{ty}\"/>")
}

fn attribute(name: &str, rest: &str) -> String {
    format!("<xs:attribute name=\"{name}\" {rest}/>")
}

fn enumeration(value: &str) -> String {
    format!("<xs:enumeration value=\"{value}\"/>")
}

fn min_length(value: u32) -> String {
    format!("<xs:minLength value=\"{value}\"/>")
}

fn max_length(value: u32) -> String {
    format!("<xs:maxLength value=\"{value}\"/>")
}

/// The constraints a schema document alone breaks.
fn representation_constraints() {
    let global = "<xs:element name=\"g\"/>\n";
    let reference = |extra: &str| {
        let particle = format!("<xs:element ref=\"g\" {extra}</xs:element>");
        format!("{global}{}", complex("C", &sequence(&particle)))
    };
    check(
        "src-element.2.1",
        &reference("name=\"x\">"),
        "name=\"x\"",
        &reference(">"),
    );
    check(
        "src-element.2.2",
        &reference("type=\"xs:string\">"),
        "type=",
        &reference(">"),
    );
    check(
        "src-element.2.2",
        &reference("><xs:complexType/>"),
        "<xs:complexType/>",
        &reference("><xs:annotation/>"),
    );
    check(
        "src-element.3",
        "<xs:element name=\"e\" type=\"xs:string\"><xs:complexType/></xs:element>",
        "<xs:complexType",
        "<xs:element name=\"e\"><xs:complexType/></xs:element>",
    );
    check(
        "src-attribute.1",
        &attribute("a", "default=\"1\" fixed=\"1\""),
        "fixed=",
        &attribute("a", "fixed=\"1\""),
    );
    check(
        "src-attribute.2",
        &complex("C", &attribute("a", "default=\"1\" use=\"required\"")),
        "use=",
        &complex("C", &attribute("a", "default=\"1\" use=\"optional\"")),
    );
    let inline = "<xs:simpleType><xs:restriction base=\"xs:string\"/></xs:simpleType>";
    check(
        "src-attribute.4",
        &format!("<xs:attribute name=\"a\" type=\"xs:string\">{inline}</xs:attribute>"),
        "<xs:simpleType",
        &format!("<xs:attribute name=\"a\">{inline}</xs:attribute>"),
    );
    let occurs = |bounds: &str| complex("C", &format!("<xs:sequence {bounds}/>"));
    check(
        "p-props-correct.2.1",
        &occurs("minOccurs=\"2\""),
        "<xs:sequence",
        &occurs("minOccurs=\"2\" maxOccurs=\"2\""),
    );
    check(
        "p-props-correct.2.1",
        &occurs("minOccurs=\"1\" maxOccurs=\"0\""),
        "<xs:sequence",
        &occurs("minOccurs=\"0\" maxOccurs=\"0\""),
    );
    // Two bounds of 0 write no particle, neither as a content model nor inside one.
    let never = "minOccurs=\"0\" maxOccurs=\"0\"";
    let second = format!("<xs:element name=\"a\" type=\"xs:token\" {never}/>");
    let inner = sequence(&(element("a", "xs:string") + &second));
    let outer = format!(
        "<xs:sequence {never}>{}</xs:sequence>",
        element("a", "xs:string")
    );
    let text = plain(&(complex("C", &inner) + &complex("D", &outer)));
    let set = load(&[("s.xsd", &text)]).unwrap_or_else(|error| panic!("{error} for {text}"));
    let content = |local: &str| {
        let name = Name {
            namespace: None,
            local: local.to_owned(),
        };
        match set.global_type(&name) {
            Some(TypeDefinition::Complex(ty)) => &ty.content,
            other => panic!("{other:?}"),
        }
    };
    assert!(matches!(
        content("C"),
        Content::Elements(Some(Particle { term: Term::Sequence(members), .. })) if members.len() == 1
    ));
    assert_eq!(content("D"), &Content::Elements(None));
    check(
        "no-xmlns",
        &attribute("xmlns", ""),
        "name=",
        &attribute("xmlnsx", ""),
    );
    let xsi = |namespace: &str| {
        format!(
            "<xs:schema xmlns:xs=\"{XS}\" targetNamespace=\"{namespace}\">\n\
             <xs:attribute name=\"a\"/></xs:schema>"
        )
    };
    let broken = xsi("http://www.w3.org/2001/XMLSchema-instance");
    refused("no-xsi", &[("s.xsd", &broken)], "s.xsd", "<xs:attribute");
    loads(&[("s.xsd", &xsi("urn:xsi"))]);
}

/// A name is only usable in a document that targets or imports its namespace.
fn resolution_constraints() {
    let schema = |ns: &str, body: &str| {
        format!(
            "<xs:schema xmlns:xs=\"{XS}\" xmlns:a=\"urn:a\" xmlns:b=\"urn:b\" \
             targetNamespace=\"urn:{ns}\">\n{body}\n</xs:schema>"
        )
    };
    let entry = schema(
        "a",
        "<xs:import namespace=\"urn:b\" schemaLocation=\"b.xsd\"/>\
         <xs:include schemaLocation=\"c.xsd\"/>",
    );
    let b = schema("b", "<xs:element name=\"e\"/><xs:complexType name=\"T\"/>");
    let import = "<xs:import namespace=\"urn:b\"/>";
    for (body, marker) in [
        ("<xs:element name=\"x\" type=\"b:T\"/>", "type="),
        (
            "<xs:complexType name=\"C\"><xs:sequence><xs:element ref=\"b:e\"/></xs:sequence>\
             </xs:complexType>",
            "ref=",
        ),
    ] {
        let broken = schema("a", body);
        let near = schema("a", &format!("{import}{body}"));
        let set = [("a.xsd", &*entry), ("b.xsd", &*b), ("c.xsd", &*broken)];
        refused("src-resolve", &set, "c.xsd", marker);
        loads(&[("a.xsd", &entry), ("b.xsd", &b), ("c.xsd", &near)]);
    }
}

/// [`check`], and the message ends with `detail`.
fn check_naming(constraint: &str, detail: &str, broken: &str, marker: &str, near: &str) {
    check(constraint, broken, marker, near);
    let shown = load(&[("s.xsd", &plain(broken))]).unwrap_err().to_string();
    assert!(
        shown.ends_with(&format!("{constraint}: {detail}")),
        "{shown}"
    );
}

/// A name no document of the set declares.
fn undeclared_names() {
    let typed = |ty: &str| format!("<xs:element name=\"e\" type=\"{ty}\"/>\n");
    check_naming(
        "src-resolve",
        "no type Nope",
        &typed("Nope"),
        "type=",
        &(complex("Nope", "") + &typed("Nope")),
    );
    let reference = complex("C", &sequence("<xs:element ref=\"nope\"/>"));
    check_naming(
        "src-resolve",
        "no element nope",
        &reference,
        "ref=",
        &format!("<xs:element name=\"nope\"/>\n{reference}"),
    );
    let extended = derived("C", "complexContent", "extension", "Nope", "");
    check_naming(
        "src-resolve",
        "no type Nope",
        &extended,
        "base=",
        &(complex("Nope", "") + &extended),
    );
    let restricted = simple("S", "Nope", "");
    check_naming(
        "src-resolve",
        "no simple type Nope",
        &restricted,
        "base=",
        &(simple("Nope", "xs:string", "") + &restricted),
    );
    let of_type = attribute("a", "type=\"T\"");
    check_naming(
        "src-resolve",
        "no simple type T",
        &(complex("T", "") + &of_type),
        "type=",
        &(simple("T", "xs:string", "") + &of_type),
    );
    check_naming(
        "src-resolve",
        &format!("no type {{{XS}}}Strin"),
        &typed("xs:Strin"),
        "type=",
        &typed("xs:string"),
    );
}

/// A prefix that no namespace declaration in scope binds.
fn unbound_prefixes() {
    let detail = "the prefix p of p:string is not bound";
    let element = |rest: &str| format!("<xs:element name=\"e\" {rest}/>");
    check_naming(
        "src-qname",
        detail,
        &element("type=\"p:string\""),
        "type=",
        &element(&format!("xmlns:p=\"{XS}\" type=\"p:string\"")),
    );
    check_naming(
        "src-qname",
        detail,
        &simple("S", "p:string", ""),
        "base=",
        &simple("S", "xs:string", ""),
    );
    let reference = |name: &str| {
        let particle = format!("<xs:element ref=\"{name}\"/>");
        format!(
            "<xs:element name=\"g\"/>\n{}",
            complex("C", &sequence(&particle))
        )
    };
    check_naming(
        "src-qname",
        "the prefix p of p:g is not bound",
        &reference("p:g"),
        "ref=",
        &reference("g"),
    );
}

fn type_constraints() {
    let string = "xs:string";
    check(
        "st-props-correct.2",
        &(simple("A", "B", "") + &simple("B", "A", "")),
        "<xs:simpleType name=\"A\"",
        &(simple("A", "B", "") + &simple("B", string, "")),
    );
    let through = |base: &str| {
        format!(
            "<xs:simpleType name=\"A\"><xs:restriction><xs:simpleType>\
             <xs:restriction base=\"{base}\"/></xs:simpleType></xs:restriction></xs:simpleType>"
        )
    };
    check(
        "st-props-correct.2",
        &through("A"),
        "<xs:simpleType name=\"A\"",
        &through(string),
    );
    let extension = |name: &str, base: &str| derived(name, "complexContent", "extension", base, "");
    check(
        "ct-props-correct.3",
        &(extension("A", "B") + &extension("B", "A")),
        "<xs:complexType name=\"A\"",
        &(extension("A", "B") + &complex("B", "")),
    );

    check(
        "src-ct.1",
        &derived("C", "complexContent", "extension", string, ""),
        "<xs:complexType",
        &derived("C", "simpleContent", "extension", string, ""),
    );
    let on_base = |base: &str| derived("C", "simpleContent", "extension", base, "");
    let with_text = derived("T", "simpleContent", "extension", string, "");
    check(
        "src-ct.2.1",
        &(complex("B", "") + &on_base("B")),
        "<xs:complexType name=\"C\"",
        &(with_text.clone() + &on_base("T")),
    );
    check(
        "src-ct.2.1",
        &derived("C", "simpleContent", "restriction", string, ""),
        "<xs:complexType",
        &derived("C", "simpleContent", "extension", string, ""),
    );
    // A mixed base that may be empty takes simple content, given its type.
    let inline = "<xs:simpleType><xs:restriction base=\"xs:string\"/></xs:simpleType>";
    let mixed = "<xs:complexType name=\"M\" mixed=\"true\"/>\n";
    let of_mixed = |body: &str| derived("C", "simpleContent", "restriction", "M", body);
    check(
        "src-ct.2.1",
        &format!("{mixed}{}", of_mixed("")),
        "<xs:complexType name=\"C\"",
        &format!("{mixed}{}", of_mixed(inline)),
    );

    let a = attribute("a", "");
    let b = attribute("b", "");
    check(
        "ct-props-correct.4",
        &complex("C", &(a.clone() + &a)),
        "<xs:complexType",
        &complex("C", &(a.clone() + &b)),
    );
    let extending =
        |name: &str, body: &str| derived(name, "complexContent", "extension", "B", body);
    let base = complex("B", &a);
    check(
        "ct-props-correct.4",
        &(base.clone() + &extending("C", &a)),
        "<xs:complexType name=\"C\"",
        &(base + &extending("C", &b)),
    );
    let id = attribute("i", "type=\"xs:ID\"");
    let second = attribute("j", "type=\"xs:ID\"");
    let plain_second = attribute("j", "type=\"xs:string\"");
    check(
        "ct-props-correct.5",
        &complex("C", &(id.clone() + &second)),
        "<xs:complexType",
        &complex("C", &(id.clone() + &plain_second)),
    );
    let base = complex("B", &id);
    check(
        "ct-props-correct.5",
        &(base.clone() + &extending("C", &second)),
        "<xs:complexType name=\"C\"",
        &(base + &extending("C", &plain_second)),
    );
    check(
        "a-props-correct.3",
        &complex("C", &attribute("i", "type=\"xs:ID\" default=\"x\"")),
        "<xs:complexType",
        &complex("C", &attribute("i", "type=\"xs:token\" default=\"x\"")),
    );

    let both = |first: &str, second: &str| {
        complex(
            "C",
            &sequence(&(element("a", first) + &element("a", second))),
        )
    };
    check(
        "cos-element-consistent",
        &both(string, "xs:token"),
        "<xs:complexType",
        &both(string, string),
    );
    let base = complex("B", &sequence(&element("a", string)));
    check(
        "cos-element-consistent",
        &(base.clone() + &extending("C", &sequence(&element("a", "xs:token")))),
        "<xs:complexType name=\"C\"",
        &(base + &extending("C", &sequence(&element("a", string)))),
    );
}

fn value_constraints() {
    let string = "xs:string";
    for (base, facet) in [
        ("xs:boolean", max_length(1)),
        ("xs:boolean", enumeration("true")),
        ("xs:decimal", min_length(1)),
    ] {
        check(
            "cos-applicable-facets",
            &simple("T", base, &facet),
            "<xs:simpleType",
            &simple("T", string, &facet),
        );
    }
    check(
        "cos-st-restricts.1.1",
        &simple("T", "xs:anySimpleType", ""),
        "<xs:simpleType",
        &simple("T", string, ""),
    );

    let short = simple("B", string, &max_length(3));
    let narrowed = |facets: &str| short.clone() + &simple("T", "B", facets);
    check(
        "minLength-less-than-equal-to-maxLength",
        &narrowed(&min_length(4)),
        "<xs:simpleType name=\"T\"",
        &narrowed(&min_length(3)),
    );
    check(
        "cos-st-restricts",
        &narrowed(&max_length(4)),
        "<xs:simpleType name=\"T\"",
        &narrowed(&max_length(3)),
    );
    let long = simple("B", string, &min_length(2));
    check(
        "cos-st-restricts",
        &(long.clone() + &simple("T", "B", &min_length(1))),
        "<xs:simpleType name=\"T\"",
        &(long + &simple("T", "B", &min_length(2))),
    );

    let one = |base: &str, value: &str| simple("T", base, &enumeration(value));
    for (base, broken, near) in [
        ("xs:decimal", "1,5", "1.50"),
        ("xs:integer", "1.0", "1"),
        ("xs:date", "2026-02-30", "2026-02-28"),
        ("xs:ID", "1a", "a1"),
        ("xs:base64Binary", "abc", "YWJj"),
    ] {
        check(
            "enumeration-valid-restriction",
            &one(base, broken),
            "<xs:simpleType",
            &one(base, near),
        );
    }
    check(
        "enumeration-valid-restriction",
        &narrowed(&enumeration("abcd")),
        "<xs:simpleType name=\"T\"",
        &narrowed(&enumeration("abc")),
    );
    // Three octets, written as four characters.
    let octets = simple("B", "xs:base64Binary", &max_length(3));
    check(
        "enumeration-valid-restriction",
        &(octets.clone() + &one("B", "YWJjZA==")),
        "<xs:simpleType name=\"T\"",
        &(octets + &one("B", "YWJj")),
    );
    for (base, first, broken, near) in [
        ("xs:decimal", "1.50", "1.6", "1.5"),
        ("xs:time", "12:00:00Z", "12:00:00", "13:00:00+01:00"),
        ("xs:token", "a b", "ab", " a  b "),
    ] {
        let listed = simple("B", base, &enumeration(first));
        check(
            "cos-st-restricts",
            &(listed.clone() + &one("B", broken)),
            "<xs:simpleType name=\"T\"",
            &(listed + &one("B", near)),
        );
    }

    let text = derived("B", "simpleContent", "extension", "xs:string", "");
    let content =
        |base: &str, facets: &str| derived("C", "simpleContent", "restriction", base, facets);
    let bounded = derived("M", "simpleContent", "restriction", "B", &max_length(3));
    check(
        "derivation-ok-restriction.5",
        &(text.clone() + &bounded + &content("M", &max_length(4))),
        "<xs:complexType name=\"C\"",
        &(text.clone() + &bounded + &content("M", &max_length(2))),
    );
    check(
        "enumeration-valid-restriction",
        &(text.clone() + &bounded + &content("M", &enumeration("abcd"))),
        "<xs:complexType name=\"C\"",
        &(text.clone() + &bounded + &content("M", &enumeration("abc"))),
    );
    check(
        "cos-applicable-facets",
        &(derived("N", "simpleContent", "extension", "xs:decimal", "")
            + &content("N", &max_length(1))),
        "<xs:complexType name=\"C\"",
        &(text.clone() + &content("B", &max_length(1))),
    );
    let inline =
        |base: &str| format!("<xs:simpleType><xs:restriction base=\"{base}\"/></xs:simpleType>");
    check(
        "derivation-ok-restriction.5",
        &(text.clone() + &content("B", &inline("xs:decimal"))),
        "<xs:complexType name=\"C\"",
        &(text + &content("B", &inline("xs:token"))),
    );

    let decimal = |value: &str| attribute("a", &format!("type=\"xs:decimal\" {value}"));
    check(
        "a-props-correct.2",
        &complex("C", &decimal("default=\"x\"")),
        "<xs:complexType",
        &complex("C", &decimal("default=\"1\"")),
    );
    check(
        "a-props-correct.2",
        &decimal("fixed=\"\""),
        "<xs:attribute",
        &decimal("fixed=\" 1 \""),
    );
    let listed = simple("L", "xs:token", &enumeration("a"));
    let fixed = |value: &str| attribute("a", &format!("type=\"L\" fixed=\"{value}\""));
    check(
        "a-props-correct.2",
        &(listed.clone() + &fixed("b")),
        "<xs:attribute",
        &(listed + &fixed("a")),
    );
    loads(&[("s.xsd", &plain(&attribute("a", "default=\"anything\"")))]);
}

fn extension_constraints() {
    let particle = sequence(&element("a", "xs:string"));
    let extending = |mixed: &str, body: &str| {
        format!(
            "<xs:complexType name=\"C\" {mixed}><xs:complexContent><xs:extension base=\"B\">\
             {body}</xs:extension></xs:complexContent></xs:complexType>\n"
        )
    };
    let yes = "mixed=\"true\"";
    let mixed = format!(
        "<xs:complexType name=\"B\" mixed=\"true\">{}</xs:complexType>\n",
        sequence(&element("b", "xs:string"))
    );
    check(
        "cos-ct-extends.1.4",
        &(mixed.clone() + &extending("", &particle)),
        "<xs:complexType name=\"C\"",
        &(mixed.clone() + &extending(yes, &particle)),
    );
    // Without content of its own a type takes the content of its base.
    loads(&[("s.xsd", &plain(&(mixed + &extending("", ""))))]);
    let elements = complex("B", &sequence(&element("b", "xs:string")));
    check(
        "cos-ct-extends.1.4",
        &(elements.clone() + &extending(yes, &particle)),
        "<xs:complexType name=\"C\"",
        &(elements + &extending("", &particle)),
    );
    let empty = complex("B", "");
    loads(&[("s.xsd", &plain(&(empty + &extending(yes, &particle))))]);
    let text = derived("B", "simpleContent", "extension", "xs:string", "");
    check(
        "cos-ct-extends.1.4",
        &(text.clone() + &extending("", &particle)),
        "<xs:complexType name=\"C\"",
        &(text + &extending("", &attribute("a", ""))),
    );
}

/// A schema with the target namespace `urn:<ns>`, its body starting on line 2.
fn of(ns: &str, body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"{XS}\" targetNamespace=\"urn:{ns}\">\n{body}\n</xs:schema>")
}

fn own_namespace_import() {
    let import = |ns: &str| {
        of(
            "m",
            &format!("<xs:import namespace=\"urn:{ns}\" schemaLocation=\"o.xsd\"/>"),
        )
    };
    let broken = import("m");
    let set = [("s.xsd", &*broken), ("o.xsd", &*of("m", ""))];
    refused("src-import.1.1", &set, "s.xsd", "namespace=");
    loads(&[("s.xsd", &import("o")), ("o.xsd", &of("o", ""))]);
}

fn unnamed_import_without_target() {
    let broken = plain("<xs:import/>");
    refused(
        "src-import.1.2",
        &[("s.xsd", &broken)],
        "s.xsd",
        "<xs:import",
    );
    loads(&[("s.xsd", &of("m", "<xs:import/>"))]);
}

fn target_namespaces() {
    let include = "<xs:include schemaLocation=\"o.xsd\"/>";
    let import = of(
        "m",
        "<xs:import namespace=\"urn:o\" schemaLocation=\"o.xsd\"/>",
    );
    let unnamed = of("m", "<xs:import schemaLocation=\"o.xsd\"/>");
    let (named, bare) = (of("m", include), plain(include));
    let (m, o, none) = (of("m", ""), of("o", ""), plain(""));
    // (constraint, entry, o.xsd that breaks it, o.xsd that satisfies it)
    for (constraint, entry, broken, near) in [
        ("src-include.2.1", &named, &o, &m),
        ("src-include.2.1", &bare, &o, &none),
        ("src-import.3.1", &import, &m, &o),
        ("src-import.3.1", &import, &none, &o),
        ("src-import.3.2", &unnamed, &o, &none),
    ] {
        let marker = if constraint.starts_with("src-include") {
            "<xs:include"
        } else {
            "<xs:import"
        };
        let set = [("s.xsd", &**entry), ("o.xsd", &**broken)];
        refused(constraint, &set, "s.xsd", marker);
        loads(&[("s.xsd", entry), ("o.xsd", near)]);
    }
}

fn duplicate_components() {
    let global =
        |kind: &str, name: &str, rest: &str| format!("<xs:{kind} name=\"{name}\"{rest}/>\n");
    for kind in ["element", "attribute"] {
        let typed = " type=\"xs:string\"";
        check(
            "sch-props-correct.2",
            &(global(kind, "a", "") + &global(kind, "a", typed)),
            &format!("<xs:{kind} name=\"a\" type"),
            &(global(kind, "a", "") + &global(kind, "b", typed)),
        );
    }
    // Simple and complex types share their names, elements and types do not.
    check(
        "sch-props-correct.2",
        &(complex("T", "") + &simple("T", "xs:string", "")),
        "<xs:simpleType",
        &(complex("T", "") + &simple("U", "xs:string", "") + &global("element", "T", "")),
    );
    let entry = plain("<xs:include schemaLocation=\"o.xsd\"/><xs:element name=\"a\"/>");
    let twice = plain("<xs:element name=\"a\"/>");
    let set = [("s.xsd", &*entry), ("o.xsd", &*twice)];
    refused("sch-props-correct.2", &set, "o.xsd", "<xs:element");
}

fn repeated_facets() {
    let string = |facets: String| simple("S", "xs:string", &facets);
    check(
        "src-single-facet-value",
        &string(min_length(1) + &min_length(2)),
        "<xs:minLength value=\"2\"",
        &string(min_length(1) + &max_length(2)),
    );
    check(
        "src-single-facet-value",
        &string(max_length(3) + &max_length(4)),
        "<xs:maxLength value=\"4\"",
        &string(enumeration("a") + &enumeration("b")),
    );
    let content = |facets: String| {
        derived("B", "simpleContent", "extension", "xs:string", "")
            + &derived("C", "simpleContent", "restriction", "B", &facets)
    };
    check(
        "src-single-facet-value",
        &content(min_length(1) + &min_length(2)),
        "<xs:minLength value=\"2\"",
        &content(min_length(1)),
    );
}

fn restriction_base() {
    let inline = "<xs:simpleType><xs:restriction base=\"xs:token\"/></xs:simpleType>";
    let unnamed = |body: &str| {
        format!("<xs:simpleType name=\"S\"><xs:restriction>{body}</xs:restriction></xs:simpleType>")
    };
    check(
        "src-simple-type.2",
        &simple("S", "xs:string", inline),
        "<xs:simpleType><",
        &simple("S", "xs:string", ""),
    );
    check(
        "src-simple-type.2",
        &unnamed(""),
        "<xs:restriction",
        &unnamed(inline),
    );
}

fn nameless_declarations() {
    check(
        "src-element.2.1",
        &complex("C", &sequence("<xs:element/>")),
        "<xs:element",
        &complex("C", &sequence(&element("a", "xs:string"))),
    );
    check(
        "src-attribute.3.1",
        &complex("C", "<xs:attribute/>"),
        "<xs:attribute",
        &complex("C", &attribute("a", "")),
    );
}

#[test]
fn schema_component_constraints() {
    representation_constraints();
    resolution_constraints();
    undeclared_names();
    unbound_prefixes();
    type_constraints();
    value_constraints();
    extension_constraints();
    own_namespace_import();
    unnamed_import_without_target();
    target_namespaces();
    duplicate_components();
    repeated_facets();
    restriction_base();
    nameless_declarations();
}

/// A string element with the given occurrence bounds.
fn particle(name: &str, min: u32, max: &str) -> String {
    format!(
        "<xs:element name=\"{name}\" type=\"xs:string\" minOccurs=\"{min}\" maxOccurs=\"{max}\"/>"
    )
}

fn one(name: &str) -> String {
    element(name, "xs:string")
}

fn group(compositor: &str, bounds: &str, particles: &str) -> String {
    format!("<xs:{compositor} {bounds}>{particles}</xs:{compositor}>")
}

fn choice(particles: &str) -> String {
    group("choice", "", particles)
}

fn any(rest: &str) -> String {
    format!("<xs:any {rest}/>")
}

/// A type `R` restricting a type `B`, both given by their bodies.
fn pair(base: &str, own: &str) -> String {
    complex("B", base) + &derived("R", "complexContent", "restriction", "B", own)
}

fn valid(base: &str, own: &str) {
    loads(&[("s.xsd", &plain(&pair(base, own)))]);
}

fn invalid(constraint: &str, base: &str, own: &str) {
    let text = plain(&pair(base, own));
    let marker = "<xs:complexType name=\"R\"";
    refused(constraint, &[("s.xsd", &text)], "s.xsd", marker);
}

fn element_restrictions() {
    let base = sequence(&(particle("a", 1, "2") + &particle("b", 0, "1")));
    valid(&base, &base);
    valid(&base, &sequence(&one("a")));
    invalid(
        "rcase-NameAndTypeOK.3",
        &base,
        &sequence(&particle("a", 1, "3")),
    );
    invalid("rcase-Recurse.2", &base, &sequence(&(one("a") + &one("c"))));
    invalid("rcase-NameAndTypeOK.1", &base, &sequence(&one("b")));
    invalid(
        "rcase-Recurse.2",
        &sequence(&(one("a") + &one("b"))),
        &sequence(&(one("a") + &group("sequence", "minOccurs=\"0\"", ""))),
    );
    invalid(
        "rcase-Recurse.1",
        &base,
        &group("sequence", "maxOccurs=\"2\"", &(one("a") + &one("b"))),
    );
    let typed = |ty: &str| sequence(&element("a", ty));
    valid(&typed("xs:string"), &typed("xs:token"));
    invalid(
        "rcase-NameAndTypeOK.7",
        &typed("xs:token"),
        &typed("xs:string"),
    );

    let three = choice(&(one("a") + &one("b") + &one("c")));
    valid(&three, &choice(&(one("a") + &one("c"))));
    valid(&three, &choice(&one("c")));
    invalid(
        "rcase-RecurseLax.2",
        &three,
        &choice(&(one("a") + &one("d"))),
    );
    invalid(
        "rcase-RecurseLax.2",
        &three,
        &choice(&(one("c") + &one("a"))),
    );

    // Groups that add nothing are looked through.
    let nested = sequence(&(sequence(&(one("a") + &one("b"))) + &one("c")));
    valid(&nested, &sequence(&(one("a") + &one("b") + &one("c"))));

    // A choice of the base met by one of its branches.
    let stamp = |first: &str| {
        let last = group("choice", "maxOccurs=\"unbounded\"", &(one("e") + &one("x")));
        sequence(&(first.to_owned() + &particle("m", 0, "1") + &last))
    };
    let included = particle("i", 0, "unbounded");
    let referenced = particle("r", 1, "unbounded");
    let base = stamp(&group(
        "choice",
        "minOccurs=\"0\"",
        &(included.clone() + &referenced),
    ));
    valid(&base, &stamp(&included));
    valid(&base, &stamp(&referenced));

    let either = group("choice", "maxOccurs=\"unbounded\"", &(one("a") + &one("b")));
    let both = sequence(&(one("a") + &one("b")));
    valid(&either, &both);
    let once = choice(&(one("a") + &one("b")));
    invalid("rcase-MapAndSum.2", &once, &both);
    invalid(
        "rcase-MapAndSum.1",
        &either,
        &sequence(&(one("a") + &one("c"))),
    );
    invalid("cos-particle-restrict.2", &both, &once);
}

fn wildcard_restrictions() {
    let open = |rest: &str| sequence(&any(rest));
    valid(&open(""), &sequence(&one("a")));
    invalid(
        "rcase-NSCompat.1",
        &open("namespace=\"##other\""),
        &sequence(&one("a")),
    );
    invalid(
        "rcase-NSCompat.2",
        &open(""),
        &sequence(&particle("a", 0, "1")),
    );
    let lax = "processContents=\"lax\"";
    valid(&open(lax), &open("namespace=\"##other\""));
    invalid(
        "rcase-NSSubset.3",
        &open(lax),
        &open("processContents=\"skip\""),
    );
    invalid(
        "rcase-NSSubset.2",
        &open("namespace=\"##other\""),
        &open(""),
    );
    invalid("rcase-NSSubset.1", &open(""), &open("maxOccurs=\"2\""));
    let two = sequence(&any("minOccurs=\"0\" maxOccurs=\"2\""));
    valid(&two, &sequence(&(one("a") + &one("b"))));
    invalid(
        "rcase-NSRecurseCheckCardinality.2",
        &two,
        &sequence(&(one("a") + &one("b") + &one("c"))),
    );
}

fn content_restrictions() {
    let required = sequence(&one("a"));
    let optional = sequence(&particle("a", 0, "1"));
    valid(&optional, "");
    invalid("derivation-ok-restriction.5.3", &required, "");
    invalid("derivation-ok-restriction.5.4.2", "", &required);
    let marker = "<xs:complexType name=\"R\"";
    let restriction = derived("R", "complexContent", "restriction", "B", &required);
    let mixed = restriction.replace("name=\"R\"", "name=\"R\" mixed=\"true\"");
    let text = plain(&(complex("B", &required) + &mixed));
    refused(
        "derivation-ok-restriction.5.4.1.2",
        &[("s.xsd", &text)],
        "s.xsd",
        marker,
    );
    let from_mixed = format!(
        "<xs:complexType name=\"B\" mixed=\"true\">{required}</xs:complexType>\n{restriction}"
    );
    loads(&[("s.xsd", &plain(&from_mixed))]);

    // The base's content includes what it takes from its own base.
    let chain = |own: &str| {
        let more = sequence(&one("b"));
        complex("A", &sequence(&one("a")))
            + &derived("B", "complexContent", "extension", "A", &more)
            + &derived("R", "complexContent", "restriction", "B", own)
    };
    let whole = sequence(&(one("a") + &one("b")));
    loads(&[("s.xsd", &plain(&chain(&whole)))]);
    let short = plain(&chain(&sequence(&one("a"))));
    refused("rcase-Recurse.2", &[("s.xsd", &short)], "s.xsd", marker);
}

fn attribute_restrictions() {
    let required = attribute("a", "type=\"xs:token\" use=\"required\"");
    let optional = attribute("a", "type=\"xs:token\"");
    let prohibited = attribute("a", "use=\"prohibited\"");
    valid(&required, "");
    valid(&required, &required);
    valid(&optional, &prohibited);
    valid(&optional, &required);
    invalid("derivation-ok-restriction.3", &required, &prohibited);
    invalid("derivation-ok-restriction.2.1.1", &required, &optional);
    invalid(
        "derivation-ok-restriction.2.1.2",
        &optional,
        &attribute("a", "type=\"xs:string\""),
    );
    let fixed = attribute("a", "type=\"xs:decimal\" fixed=\"1.50\"");
    valid(&fixed, &attribute("a", "type=\"xs:decimal\" fixed=\"1.5\""));
    for own in ["fixed=\"2\"", "default=\"1.5\""] {
        invalid(
            "derivation-ok-restriction.2.1.3",
            &fixed,
            &attribute("a", &format!("type=\"xs:decimal\" {own}")),
        );
    }
    let wildcard = "<xs:anyAttribute/>";
    let other = "<xs:anyAttribute namespace=\"##other\"/>";
    invalid("derivation-ok-restriction.2.2", "", &optional);
    invalid("derivation-ok-restriction.2.2", other, &optional);
    valid(wildcard, &optional);
    invalid("derivation-ok-restriction.4.1", "", wildcard);
    valid(wildcard, other);
    valid(other, other);
    invalid("cos-ns-subset", other, wildcard);
}

#[test]
fn restriction_checks() {
    element_restrictions();
    wildcard_restrictions();
    content_restrictions();
    attribute_restrictions();
}

#[test]
fn unique_particle_attribution() {
    let a = element("a", "xs:string");
    let model = |particles: &str| complex("T", &sequence(particles));
    let occurs = |min: u32, max: u32| {
        format!(
            "<xs:element name=\"a\" type=\"xs:string\" minOccurs=\"{min}\" maxOccurs=\"{max}\"/>"
        )
    };
    let optional = occurs(0, 1);
    for (broken, near) in [
        (
            model(&format!("{}{optional}", occurs(1, 2))),
            model(&format!("{}{optional}", occurs(2, 2))),
        ),
        (
            complex("T", &format!("<xs:choice>{a}{a}</xs:choice>")),
            model(&occurs(1, 2)),
        ),
        (
            complex("T", &format!("<xs:choice><xs:any/>{a}</xs:choice>")),
            model(&format!(
                "<xs:sequence maxOccurs=\"unbounded\">{a}{}</xs:sequence>",
                element("b", "xs:string")
            )),
        ),
    ] {
        check("cos-nonambig", &broken, "<xs:complexType", &near);
    }
}
