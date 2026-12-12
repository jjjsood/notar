use std::collections::{BTreeMap, HashMap};

use notar_xml::Position;
use notar_xsd::{
    Attribute, Builtin, Content, Derivation, ErrorKind, Limit, Limits, LoadError, Name, Namespaces,
    Particle, ProcessContents, SchemaSet, Term, TypeDefinition, TypeRef, Use, ValueConstraint,
    Wildcard,
};

const XS: &str = "http://www.w3.org/2001/XMLSchema";

/// Loads a set whose entry is the first document.
fn load_with(documents: &[(&str, &str)], limits: &Limits) -> Result<SchemaSet, LoadError> {
    let map: BTreeMap<&str, &str> = documents.iter().copied().collect();
    SchemaSet::load(
        documents[0].0,
        &|key| map.get(key).map(|text| text.as_bytes().to_vec()),
        limits,
    )
}

fn load(documents: &[(&str, &str)]) -> Result<SchemaSet, LoadError> {
    load_with(documents, &Limits::default())
}

/// A schema without a target namespace, its body starting on line 2.
fn plain(body: &str) -> String {
    format!("<xs:schema xmlns:xs=\"{XS}\">\n{body}\n</xs:schema>")
}

/// A schema for `urn:{ns}`, bound to the prefix `{ns}`.
fn of(ns: &str, body: &str) -> String {
    format!(
        "<xs:schema xmlns:xs=\"{XS}\" targetNamespace=\"urn:{ns}\" xmlns:{ns}=\"urn:{ns}\">\n\
         {body}\n</xs:schema>"
    )
}

fn name(namespace: Option<&str>, local: &str) -> Name {
    Name {
        namespace: namespace.map(Into::into),
        local: local.to_owned(),
    }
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

fn main_schema() -> String {
    let builtins: String = [
        "string",
        "normalizedString",
        "token",
        "language",
        "ID",
        "boolean",
        "decimal",
        "integer",
        "date",
        "dateTime",
        "time",
        "anyURI",
        "base64Binary",
        "anyType",
        "anySimpleType",
    ]
    .iter()
    .map(|t| format!("<xs:element name=\"{t}\" type=\"xs:{t}\"/>"))
    .collect();
    format!(
        r###"<xs:schema xmlns:xs="{XS}" xmlns:m="urn:main" xmlns:o="urn:other"
    targetNamespace="urn:main" elementFormDefault="qualified"
    attributeFormDefault="unqualified" version="1">
  <xs:include schemaLocation="part/included.xsd"/>
  <xs:import namespace="urn:other" schemaLocation="other/imported.xsd"/>
  <xs:annotation>
    <xs:documentation source="urn:doc" xml:lang="en">
      <ccts:Component xmlns:ccts="urn:ccts">text <ccts:Name>x</ccts:Name></ccts:Component>
    </xs:documentation>
  </xs:annotation>
  <xs:element name="Root" type="m:RootType"/>
  <xs:complexType name="RootType" mixed="true">
    <xs:sequence>
      <xs:element ref="o:Item" minOccurs="0" maxOccurs="2"/>
      <xs:element name="Local" type="m:Code"/>
      <xs:choice minOccurs="0" maxOccurs="unbounded">{builtins}</xs:choice>
      <xs:any namespace="##other" processContents="lax"/>
      <xs:any namespace="##any" processContents="skip"/>
      <xs:any/>
    </xs:sequence>
    <xs:attribute name="req" type="xs:ID" use="required"/>
    <xs:attribute name="def" type="xs:token" default="d"/>
    <xs:attribute name="fix" type="xs:boolean" fixed="true" use="optional"/>
    <xs:anyAttribute namespace="##other"/>
  </xs:complexType>
</xs:schema>"###
    )
}

fn included_schema() -> String {
    format!(
        r#"<schema xmlns="{XS}" xmlns:m="urn:main" targetNamespace="urn:main">
  <simpleType name="Code">
    <restriction base="token">
      <enumeration value="a"/><enumeration value=" b "/>
      <minLength value="1"/><maxLength value="3"/>
    </restriction>
  </simpleType>
  <complexType name="Base" abstract="true">
    <sequence><element name="b" type="m:Code"/></sequence>
  </complexType>
  <complexType name="Extended">
    <complexContent>
      <extension base="m:Base">
        <sequence><element name="e"/></sequence>
        <attribute name="x" type="string"/>
      </extension>
    </complexContent>
  </complexType>
  <complexType name="Restricted">
    <complexContent>
      <restriction base="m:Base">
        <sequence><element name="b" type="m:Code"/></sequence>
      </restriction>
    </complexContent>
  </complexType>
</schema>"#
    )
}

fn imported_schema() -> String {
    format!(
        r#"<xs:schema xmlns:xs="{XS}" xmlns:o="urn:other" targetNamespace="urn:other"
    attributeFormDefault="qualified">
  <xs:element name="Item" type="o:ItemType"/>
  <xs:attribute name="global" type="o:Short"/>
  <xs:complexType name="ItemType">
    <xs:simpleContent>
      <xs:extension base="xs:decimal"><xs:attribute name="unit"/></xs:extension>
    </xs:simpleContent>
  </xs:complexType>
  <xs:complexType name="NarrowItem">
    <xs:simpleContent>
      <xs:restriction base="o:ItemType">
        <xs:enumeration value="2"/>
        <xs:attribute name="unit" use="prohibited"/>
      </xs:restriction>
    </xs:simpleContent>
  </xs:complexType>
  <xs:simpleType name="Short">
    <xs:restriction>
      <xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType>
      <xs:maxLength value="9"/>
    </xs:restriction>
  </xs:simpleType>
</xs:schema>"#
    )
}

fn complex<'a>(set: &'a SchemaSet, ty: &TypeRef) -> &'a notar_xsd::ComplexType {
    let TypeRef::Defined(id) = ty else {
        panic!("built-in {ty:?}");
    };
    match set.type_definition(*id) {
        TypeDefinition::Complex(complex) => complex,
        other => panic!("not complex: {other:?}"),
    }
}

fn particles(content: &Content) -> &[Particle] {
    match content {
        Content::Elements(Some(Particle {
            term: Term::Sequence(particles),
            ..
        })) => particles,
        other => panic!("not a sequence: {other:?}"),
    }
}

#[test]
fn load_inventory_subset() {
    let set = {
        let (main, included, imported) = (main_schema(), included_schema(), imported_schema());
        load(&[
            ("main.xsd", &main),
            ("part/included.xsd", &included),
            ("other/imported.xsd", &imported),
        ])
        .unwrap()
    };
    let main = |local| name(Some("urn:main"), local);
    let other = |local| name(Some("urn:other"), local);

    let root = set.global_element(&main("Root")).unwrap();
    let ty = complex(&set, &root.type_ref);
    assert_eq!(ty.name, Some(main("RootType")));
    assert!(ty.mixed && !ty.is_abstract);
    assert_eq!(ty.base, TypeRef::Builtin(Builtin::AnyType));
    let [item, local, choice, other_lax, any_skip, any] = particles(&ty.content) else {
        panic!("{:?}", ty.content);
    };

    assert_eq!((item.min_occurs, item.max_occurs), (0, Some(2)));
    let Term::Element(id) = item.term else {
        panic!("{item:?}");
    };
    assert_eq!(set.element(id).name, other("Item"));
    assert_eq!(set.global_element(&other("Item")), Some(set.element(id)));

    assert_eq!((local.min_occurs, local.max_occurs), (1, Some(1)));
    let Term::Element(id) = local.term else {
        panic!("{local:?}");
    };
    assert_eq!(set.element(id).name, main("Local"));
    let TypeRef::Defined(code) = set.element(id).type_ref else {
        panic!("{local:?}");
    };
    let TypeDefinition::Simple(code) = set.type_definition(code) else {
        panic!("{code:?}");
    };
    assert_eq!(code.base, TypeRef::Builtin(Builtin::Token));
    assert_eq!(code.facets.enumeration, ["a", " b "]);
    assert_eq!(code.facets.min_length, Some(1));
    assert_eq!(code.facets.max_length, Some(3));

    assert_eq!((choice.min_occurs, choice.max_occurs), (0, None));
    let Term::Choice(builtins) = &choice.term else {
        panic!("{choice:?}");
    };
    let builtins: Vec<TypeRef> = builtins
        .iter()
        .map(|p| match p.term {
            Term::Element(id) => set.element(id).type_ref,
            _ => panic!("{p:?}"),
        })
        .collect();
    use Builtin::*;
    assert_eq!(
        builtins,
        [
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
            AnyType,
            AnySimpleType
        ]
        .map(TypeRef::Builtin)
    );

    let wildcard = |namespaces, process_contents| {
        Term::Wildcard(Wildcard {
            namespaces,
            process_contents,
        })
    };
    let not_main = Namespaces::Other(Some("urn:main".to_owned()));
    assert_eq!(
        other_lax.term,
        wildcard(not_main.clone(), ProcessContents::Lax)
    );
    assert_eq!(
        any_skip.term,
        wildcard(Namespaces::Any, ProcessContents::Skip)
    );
    assert_eq!(any.term, wildcard(Namespaces::Any, ProcessContents::Strict));

    let attribute = |local: &str, builtin, usage, value| Attribute {
        name: name(None, local),
        type_ref: TypeRef::Builtin(builtin),
        usage,
        value,
    };
    assert_eq!(
        ty.attributes,
        [
            attribute("req", Id, Use::Required, None),
            attribute(
                "def",
                Token,
                Use::Optional,
                Some(ValueConstraint::Default("d".to_owned()))
            ),
            attribute(
                "fix",
                Boolean,
                Use::Optional,
                Some(ValueConstraint::Fixed("true".to_owned()))
            ),
        ]
    );
    assert_eq!(
        ty.attribute_wildcard,
        Some(Wildcard {
            namespaces: not_main,
            process_contents: ProcessContents::Strict,
        })
    );

    let named = |n: &Name| match set.global_type(n) {
        Some(TypeDefinition::Complex(complex)) => complex,
        other => panic!("{other:?}"),
    };
    let base = named(&main("Base"));
    assert!(base.is_abstract);
    // The included document leaves local names unqualified.
    let Term::Element(b) = particles(&base.content)[0].term else {
        panic!("{base:?}");
    };
    assert_eq!(set.element(b).name, name(None, "b"));
    let extended = named(&main("Extended"));
    assert_eq!(extended.derivation, Derivation::Extension);
    assert_eq!(complex(&set, &extended.base), base);
    assert_eq!(particles(&extended.content).len(), 1);
    assert_eq!(extended.attributes[0].name, name(None, "x"));
    let restricted = named(&main("Restricted"));
    assert_eq!(restricted.derivation, Derivation::Restriction);
    assert_eq!(complex(&set, &restricted.base), base);

    let item_type = named(&other("ItemType"));
    assert_eq!(item_type.base, TypeRef::Builtin(Decimal));
    assert!(matches!(
        &item_type.content,
        Content::Simple { inline: None, .. }
    ));
    assert_eq!(item_type.attributes[0].name, other("unit"));
    assert_eq!(
        item_type.attributes[0].type_ref,
        TypeRef::Builtin(AnySimpleType)
    );
    let narrow = named(&other("NarrowItem"));
    assert!(matches!(
        &narrow.content,
        Content::Simple { facets, .. } if facets.enumeration == ["2"]
    ));
    assert_eq!(narrow.attributes[0].usage, Use::Prohibited);
    assert!(set.global_attribute(&other("global")).is_some());
}

#[test]
fn refuses_outside_inventory() {
    let element = |construct: &str| ErrorKind::Element(construct.to_owned());
    let constraint = |constraint, detail: &str| ErrorKind::Constraint {
        constraint,
        detail: detail.to_owned(),
    };
    let attribute = |element: &str, attribute: &str| ErrorKind::Attribute {
        element: element.to_owned(),
        attribute: attribute.to_owned(),
    };
    let value = |element: &str, attribute: &str, value: &str| ErrorKind::Value {
        element: element.to_owned(),
        attribute: attribute.to_owned(),
        value: value.to_owned(),
    };
    let simple = |inner: &str| format!("<xs:simpleType name=\"S\">\n  {inner}\n</xs:simpleType>");
    let facet = |inner: &str| {
        simple(&format!(
            "<xs:restriction base=\"xs:string\">{inner}</xs:restriction>"
        ))
    };
    let complex =
        |inner: &str| format!("<xs:complexType name=\"C\">\n  {inner}\n</xs:complexType>");
    let global = |attributes: &str| format!("<xs:element name=\"e\" {attributes}/>");
    let local = |attributes: &str| {
        complex(&format!(
            "<xs:sequence><xs:element name=\"l\" {attributes}/></xs:sequence>"
        ))
    };

    // (schema body, marker of the offending element or attribute, error)
    let cases = [
        (
            "<xs:group name=\"g\"/>".to_owned(),
            "<xs:group",
            element("xs:group"),
        ),
        (
            "<xs:attributeGroup name=\"g\"/>".to_owned(),
            "<xs:attributeGroup",
            element("xs:attributeGroup"),
        ),
        (
            complex("<xs:group ref=\"g\"/>"),
            "<xs:group",
            element("xs:group"),
        ),
        (complex("<xs:all/>"), "<xs:all", element("xs:all")),
        (
            simple("<xs:list itemType=\"xs:string\"/>"),
            "<xs:list",
            element("xs:list"),
        ),
        (simple("<xs:union/>"), "<xs:union", element("xs:union")),
        (
            facet("<xs:pattern value=\"a\"/>"),
            "<xs:pattern",
            element("xs:pattern"),
        ),
        (
            facet("<xs:totalDigits value=\"1\"/>"),
            "<xs:totalDigits",
            element("xs:totalDigits"),
        ),
        (
            facet("<xs:length value=\"1\"/>"),
            "<xs:length",
            element("xs:length"),
        ),
        (
            facet("<xs:whiteSpace value=\"collapse\"/>"),
            "<xs:whiteSpace",
            element("xs:whiteSpace"),
        ),
        (
            facet("<xs:minInclusive value=\"1\"/>"),
            "<xs:minInclusive",
            element("xs:minInclusive"),
        ),
        (
            "<xs:redefine schemaLocation=\"a.xsd\"/>".to_owned(),
            "<xs:redefine",
            element("xs:redefine"),
        ),
        (
            "<xs:notation name=\"n\"/>".to_owned(),
            "<xs:notation",
            element("xs:notation"),
        ),
        (
            "<xs:annotation><xs:appinfo/></xs:annotation>".to_owned(),
            "<xs:appinfo",
            element("xs:appinfo"),
        ),
        (
            "<xs:element name=\"e\"><xs:key name=\"k\"/></xs:element>".to_owned(),
            "<xs:key",
            element("xs:key"),
        ),
        (
            "<xs:element name=\"e\"><xs:keyref name=\"k\"/></xs:element>".to_owned(),
            "<xs:keyref",
            element("xs:keyref"),
        ),
        (
            "<xs:element name=\"e\"><xs:unique name=\"k\"/></xs:element>".to_owned(),
            "<xs:unique",
            element("xs:unique"),
        ),
        (
            "<foreign xmlns=\"urn:f\"/>".to_owned(),
            "<foreign",
            element("foreign"),
        ),
        (
            global("nillable=\"true\""),
            "nillable=",
            attribute("xs:element", "nillable"),
        ),
        (
            global("substitutionGroup=\"e\""),
            "substitutionGroup=",
            attribute("xs:element", "substitutionGroup"),
        ),
        (
            global("block=\"#all\""),
            "block=",
            attribute("xs:element", "block"),
        ),
        (
            global("final=\"#all\""),
            "final=",
            attribute("xs:element", "final"),
        ),
        (
            local("form=\"qualified\""),
            "form=",
            attribute("xs:element", "form"),
        ),
        (
            global("minOccurs=\"0\""),
            "minOccurs=",
            attribute("xs:element", "minOccurs"),
        ),
        (
            global("xs:id=\"i\""),
            "xs:id=",
            attribute("xs:element", "xs:id"),
        ),
        (
            "<xs:attribute name=\"a\" use=\"required\"/>".to_owned(),
            "use=",
            attribute("xs:attribute", "use"),
        ),
        (
            complex("<xs:attribute ref=\"a\"/>"),
            "ref=",
            attribute("xs:attribute", "ref"),
        ),
        (
            complex("<xs:anyAttribute processContents=\"lax\"/>"),
            "processContents=",
            attribute("xs:anyAttribute", "processContents"),
        ),
        (
            complex("<xs:sequence><xs:any namespace=\"##local\"/></xs:sequence>"),
            "namespace=",
            value("xs:any", "namespace", "##local"),
        ),
        (
            complex("<xs:anyAttribute namespace=\"urn:a\"/>"),
            "namespace=",
            value("xs:anyAttribute", "namespace", "urn:a"),
        ),
        (
            global("type=\"xs:gYear\""),
            "type=",
            value("xs:element", "type", "xs:gYear"),
        ),
        (
            global("type=\"p:T\""),
            "type=",
            constraint("src-qname", "the prefix p of p:T is not bound"),
        ),
        // No QName starts with a colon, whatever the default namespace is.
        (
            global(&format!("xmlns=\"{XS}\" type=\":string\"")),
            "type=",
            value("xs:element", "type", ":string"),
        ),
        (
            "<xs:element name=\"a b\"/>".to_owned(),
            "name=",
            value("xs:element", "name", "a b"),
        ),
        // What would otherwise be dropped from the model.
        (
            "<xs:element name=\"e\" type=\"xs:string\"><xs:complexType/></xs:element>".to_owned(),
            "<xs:complexType",
            constraint(
                "src-element.3",
                "an element has one type, named or written inline",
            ),
        ),
        (
            complex("<xs:sequence/><xs:choice/>"),
            "<xs:choice",
            element("xs:choice"),
        ),
        (
            facet("<xs:minLength value=\"1\"/><xs:minLength value=\"2\"/>"),
            "<xs:minLength value=\"2\"",
            constraint("src-single-facet-value", "xs:minLength is given twice"),
        ),
        (
            "<xs:attribute name=\"a\" default=\"1\" fixed=\"2\"/>".to_owned(),
            "fixed=",
            constraint(
                "src-attribute.1",
                "an attribute has a default or a fixed value, not both",
            ),
        ),
        (
            "text".to_owned(),
            "text",
            ErrorKind::Text {
                element: "xs:schema".to_owned(),
            },
        ),
    ];
    for (body, marker, kind) in cases {
        let text = plain(&body);
        let error = load(&[("dir/s.xsd", &text)]).expect_err(&body);
        let mut position = at(&text, marker);
        if marker == "text" {
            // A text node starts at its first character: the line break after the root tag.
            position = Position {
                line: 1,
                column: text.find('\n').unwrap() as u32 + 1,
            };
        }
        assert_eq!(
            (&error.kind, error.document.as_str(), error.position),
            (&kind, "dir/s.xsd", Some(position)),
            "{body}"
        );
        let shown = error.to_string();
        let place = format!("dir/s.xsd:{}:{}: ", position.line, position.column);
        assert!(shown.starts_with(&place), "{shown}");
    }

    let main = of("m", "<xs:include schemaLocation=\"c.xsd\"/>");
    let chameleon = plain("");
    let error = load(&[("m.xsd", &main), ("c.xsd", &chameleon)]).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Chameleon("c.xsd".to_owned()));
    assert_eq!(error.document, "m.xsd");
    assert_eq!(error.position, Some(at(&main, "<xs:include")));
    assert!(error.to_string().contains("chameleon include"), "{error}");

    let wildcards = plain(
        "<xs:complexType name=\"C\"><xs:sequence><xs:any processContents=\"strict\"/>\
         <xs:any processContents=\"skip\"/></xs:sequence></xs:complexType>",
    );
    load(&[("s.xsd", &wildcards)]).unwrap();
}

#[test]
fn resolves_references() {
    // `common/a.xsd` is reached as `../common/a.xsd` and as `a.xsd`; the entry and it import each
    // other; `Late` is used before it is declared.
    let entry = format!(
        "<xs:schema xmlns:xs=\"{XS}\" targetNamespace=\"urn:m\" xmlns:m=\"urn:m\" \
         xmlns:a=\"urn:a\">\
         <xs:import namespace=\"urn:a\" schemaLocation=\"../common/a.xsd\"/>\
         <xs:import namespace=\"urn:b\" schemaLocation=\"../common/./b.xsd\"/>\
         <xs:element name=\"r\" type=\"m:Late\"/>\
         <xs:complexType name=\"Late\"><xs:sequence><xs:element ref=\"a:x\"/></xs:sequence>\
         </xs:complexType></xs:schema>"
    );
    let a = of(
        "a",
        "<xs:import namespace=\"urn:m\" schemaLocation=\"../main/m.xsd\"/>\
         <xs:element name=\"x\"/>",
    );
    let b = of(
        "b",
        "<xs:import namespace=\"urn:a\" schemaLocation=\"a.xsd\"/>",
    );
    let mut asked = std::cell::RefCell::new(Vec::new());
    let set = SchemaSet::load(
        "main/m.xsd",
        &|key| {
            asked.borrow_mut().push(key.to_owned());
            let text = match key {
                "main/m.xsd" => &entry,
                "common/a.xsd" => &a,
                "common/b.xsd" => &b,
                _ => return None,
            };
            Some(text.clone().into_bytes())
        },
        &Limits::default(),
    )
    .unwrap();
    assert_eq!(
        *asked.get_mut(),
        ["main/m.xsd", "common/a.xsd", "common/b.xsd"]
    );
    assert!(set.global_element(&name(Some("urn:a"), "x")).is_some());

    let unresolved = |component: &str, namespace: Option<&str>, local| ErrorKind::Constraint {
        constraint: "src-resolve",
        detail: format!("no {component} {}", name(namespace, local)),
    };
    let duplicate = |component: &str, local| ErrorKind::Constraint {
        constraint: "sch-props-correct.2",
        detail: format!("{component} {} is declared twice", name(None, local)),
    };
    let cases = [
        (
            plain("<xs:element name=\"e\" type=\"Nope\"/>"),
            "type=",
            unresolved("type", None, "Nope"),
        ),
        (
            plain(
                "<xs:complexType name=\"C\"><xs:sequence><xs:element ref=\"nope\"/>\
                 </xs:sequence></xs:complexType>",
            ),
            "ref=",
            unresolved("element", None, "nope"),
        ),
        (
            plain(
                "<xs:complexType name=\"C\"><xs:complexContent><xs:extension base=\"Nope\"/>\
                 </xs:complexContent></xs:complexType>",
            ),
            "base=",
            unresolved("type", None, "Nope"),
        ),
        (
            plain("<xs:complexType name=\"C\"/>\n<xs:attribute name=\"a\" type=\"C\"/>"),
            "type=",
            unresolved("simple type", None, "C"),
        ),
        (
            plain("<xs:attribute name=\"a\" type=\"xs:anyType\"/>"),
            "type=",
            unresolved("simple type", Some(XS), "anyType"),
        ),
        (
            format!(
                "<xs:schema xmlns:xs=\"{XS}\" xmlns:a=\"urn:a\"><xs:import namespace=\"urn:a\"/>\
                 <xs:element name=\"e\" type=\"a:T\"/></xs:schema>"
            ),
            "type=",
            unresolved("type", Some("urn:a"), "T"),
        ),
        (
            plain("<xs:element name=\"e\"/>\n<xs:element name=\"e\" type=\"xs:string\"/>"),
            "<xs:element name=\"e\" type",
            duplicate("element", "e"),
        ),
        (
            plain(
                "<xs:complexType name=\"T\"/>\n<xs:simpleType name=\"T\">\
                 <xs:restriction base=\"xs:string\"/></xs:simpleType>",
            ),
            "<xs:simpleType",
            duplicate("type", "T"),
        ),
        (
            plain("<xs:attribute name=\"a\"/>\n<xs:attribute name=\"a\" type=\"xs:string\"/>"),
            "<xs:attribute name=\"a\" type",
            duplicate("attribute", "a"),
        ),
    ];
    for (text, marker, kind) in cases {
        let error = load(&[("s.xsd", &text)]).expect_err(&text);
        assert_eq!(
            (&error.kind, error.document.as_str(), error.position),
            (&kind, "s.xsd", Some(at(&text, marker))),
            "{text}"
        );
    }
    let error = load(&[("s.xsd", &plain("<xs:element name=\"e\" type=\"Nope\"/>"))]).unwrap_err();
    assert!(error.to_string().contains("Nope"), "{error}");
}

#[test]
fn load_errors() {
    for (directive, namespace) in [("include", ""), ("import", " namespace=\"urn:o\"")] {
        let main = plain(&format!(
            "<xs:{directive}{namespace} schemaLocation=\"gone.xsd\"/>"
        ));
        let error = load(&[("d/m.xsd", &main)]).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Missing("d/gone.xsd".to_owned()));
        assert_eq!(error.document, "d/m.xsd");
        assert_eq!(error.position, Some(at(&main, "schemaLocation=")));
        let shown = error.to_string();
        assert!(shown.contains("d/m.xsd") && shown.contains("d/gone.xsd"));
    }
    let error = SchemaSet::load("gone.xsd", &|_| None, &Limits::default()).unwrap_err();
    assert_eq!(error.kind, ErrorKind::Missing("gone.xsd".to_owned()));

    // Each defective document is reported under its own key, not the including one.
    let main = plain("<xs:include schemaLocation=\"bad.xsd\"/>");
    for bad in [
        "<a>",
        "",
        "<!DOCTYPE s SYSTEM \"s.dtd\"><s/>",
        "<!DOCTYPE s PUBLIC \"p\" \"s.dtd\"><s/>",
        "<!DOCTYPE s [ %p; ]><s/>",
    ] {
        let error = load(&[("m.xsd", &main), ("bad.xsd", bad)]).expect_err(bad);
        assert!(
            matches!(
                error.kind,
                ErrorKind::Parse(notar_xml::Error::WellFormedness { .. })
            ),
            "{bad}: {error:?}"
        );
        assert_eq!(error.document, "bad.xsd", "{bad}");
        assert!(error.position.is_some(), "{bad}");
        assert!(error.to_string().starts_with("bad.xsd:"), "{error}");
    }

    for bad in [
        "<schema/>",
        "<element xmlns=\"http://www.w3.org/2001/XMLSchema\"/>",
    ] {
        let error = load(&[("m.xsd", &main), ("bad.xsd", bad)]).expect_err(bad);
        assert!(matches!(error.kind, ErrorKind::Root(_)), "{error:?}");
        assert_eq!(error.document, "bad.xsd");
    }

    for location in [
        "../../x.xsd",
        "/etc/x.xsd",
        "http://e.example/x.xsd",
        "file:x.xsd",
    ] {
        let main = plain(&format!("<xs:include schemaLocation=\"{location}\"/>"));
        let error = load(&[("d/m.xsd", &main)]).expect_err(location);
        assert_eq!(error.kind, ErrorKind::Location(location.to_owned()));
        assert_eq!(error.document, "d/m.xsd");
        let error = SchemaSet::load(location, &|_| panic!("asked"), &Limits::default());
        assert_eq!(
            error.unwrap_err().kind,
            ErrorKind::Location(location.to_owned())
        );
    }

    // An import names the namespace of the document it loads, and never the importer's own.
    let broken = |error: &LoadError, name: &str| matches!(error.kind, ErrorKind::Constraint { constraint, .. } if constraint == name);
    for (namespace, expected, constraint) in [
        (" namespace=\"urn:x\"", "urn:x", "src-import.3.1"),
        ("", "none", "src-import.3.2"),
    ] {
        let main = of(
            "m",
            &format!("<xs:import{namespace} schemaLocation=\"o.xsd\"/>"),
        );
        let error = load(&[("m.xsd", &main), ("o.xsd", &of("o", ""))]).unwrap_err();
        assert!(broken(&error, constraint), "{error:?}");
        let shown = format!("o.xsd has the target namespace urn:o, not {expected}");
        assert!(error.to_string().ends_with(&shown), "{error}");
    }
    let main = of(
        "m",
        "<xs:import namespace=\"urn:m\" schemaLocation=\"o.xsd\"/>",
    );
    let error = load(&[("m.xsd", &main), ("o.xsd", &of("m", ""))]).unwrap_err();
    assert!(broken(&error, "src-import.1.1"), "{error:?}");

    let main = plain("<xs:import schemaLocation=\"o.xsd\"/>");
    let error = load(&[("m.xsd", &main)]).unwrap_err();
    assert!(broken(&error, "src-import.1.2"), "{error:?}");

    // An internal subset alone is skipped.
    let internal = format!(
        "<!DOCTYPE xs:schema [ <!ATTLIST xs:schema id ID #IMPLIED> <!ENTITY % p \"x\"> ]>\n{}",
        plain("<xs:element name=\"e\"/>")
    );
    load(&[("s.xsd", &internal)]).unwrap();
}

#[test]
fn load_limits() {
    let limit = |result: Result<SchemaSet, LoadError>, limit, maximum| {
        let error = result.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Limit { limit, maximum }, "{error}");
        assert!(error.to_string().contains(&maximum.to_string()), "{error}");
        error
    };

    let main = plain("<xs:include schemaLocation=\"b.xsd\"/>");
    let b = plain("<xs:include schemaLocation=\"c.xsd\"/>");
    let c = plain("<xs:include schemaLocation=\"m.xsd\"/>");
    let documents = [("m.xsd", &*main), ("b.xsd", &*b), ("c.xsd", &*c)];
    let mut limits = Limits::default();
    limits.max_documents = 3;
    load_with(&documents, &limits).unwrap();
    limits.max_documents = 2;
    let error = limit(load_with(&documents, &limits), Limit::Documents, 2);
    assert_eq!(error.document, "b.xsd");
    assert!(error.to_string().contains("document"), "{error}");

    let text = plain("<xs:element name=\"e\"/>");
    let mut limits = Limits::default();
    limits.xml.max_input_bytes = text.len() as u32;
    load_with(&[("s.xsd", &text)], &limits).unwrap();
    limits.xml.max_input_bytes -= 1;
    let error = load_with(&[("s.xsd", &text)], &limits).unwrap_err();
    assert_eq!(error.document, "s.xsd");
    assert_eq!(
        error.kind,
        ErrorKind::Parse(notar_xml::Error::Limit {
            limit: notar_xml::Limit::InputBytes,
            maximum: limits.xml.max_input_bytes,
            position: None,
        })
    );

    // Two element declarations, a complex type, a sequence, a reference, a wildcard, an attribute,
    // its wildcard, a simple type and two facets: 11 components over two documents.
    let main = plain(
        "<xs:include schemaLocation=\"b.xsd\"/><xs:element name=\"e\"/>\
         <xs:complexType name=\"C\"><xs:sequence><xs:element ref=\"e\"/><xs:any/></xs:sequence>\
         <xs:attribute name=\"a\"/><xs:anyAttribute/></xs:complexType>",
    );
    let b = plain(
        "<xs:element name=\"f\"/><xs:simpleType name=\"S\"><xs:restriction base=\"xs:string\">\
         <xs:enumeration value=\"1\"/><xs:enumeration value=\"2\"/></xs:restriction>\
         </xs:simpleType>",
    );
    let documents = [("m.xsd", &*main), ("b.xsd", &*b)];
    let mut limits = Limits::default();
    limits.max_components = 11;
    load_with(&documents, &limits).unwrap();
    limits.max_components = 10;
    limit(load_with(&documents, &limits), Limit::Components, 10);

    let occurs = |attributes: &str| {
        let text = plain(&format!(
            "<xs:complexType name=\"C\"><xs:sequence {attributes}/></xs:complexType>"
        ));
        let mut limits = Limits::default();
        limits.max_occurs = 3;
        load_with(&[("s.xsd", &text)], &limits)
    };
    occurs("minOccurs=\"3\" maxOccurs=\"3\"").unwrap();
    occurs("maxOccurs=\"unbounded\"").unwrap();
    for over in [
        "maxOccurs=\"4\"",
        "maxOccurs=\"99999999999999999999\"",
        "minOccurs=\"4\" maxOccurs=\"unbounded\"",
    ] {
        limit(occurs(over), Limit::Occurs, 3);
    }
    let error = occurs("maxOccurs=\"-1\"").unwrap_err();
    assert!(matches!(error.kind, ErrorKind::Value { .. }), "{error:?}");
    let limits = Limits::default();
    assert_eq!((limits.max_documents, limits.max_occurs), (1_000, 5_000));
}

#[test]
fn unread_builtin_is_named_with_the_xs_prefix() {
    for (binding, written) in [("xmlns:q", "q:int"), ("xmlns", "int")] {
        let text = format!(
            "<xs:schema xmlns:xs=\"{XS}\" {binding}=\"{XS}\">\
             <xs:element name=\"e\" type=\"{written}\"/></xs:schema>"
        );
        let error = load(&[("s.xsd", &text)]).unwrap_err();
        let expected = ErrorKind::Value {
            element: "xs:element".to_owned(),
            attribute: "type".to_owned(),
            value: "xs:int".to_owned(),
        };
        assert_eq!(error.kind, expected, "{written}");
    }
}

#[test]
fn load_is_deterministic() {
    let documents = [
        ("main.xsd", main_schema()),
        ("part/included.xsd", included_schema()),
        ("other/imported.xsd", imported_schema()),
    ];
    let load = |map: &HashMap<&str, &str>| {
        SchemaSet::load(
            "main.xsd",
            &|key| map.get(key).map(|text| text.as_bytes().to_vec()),
            &Limits::default(),
        )
        .unwrap()
    };
    let forward: HashMap<&str, &str> = documents.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let reverse: HashMap<&str, &str> = documents
        .iter()
        .rev()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();
    let set = load(&forward);
    assert_eq!(set, load(&forward));
    assert_eq!(set, load(&reverse));

    let names: Vec<&Name> = set.global_elements().map(|e| &e.name).collect();
    assert_eq!(
        names,
        [
            &name(Some("urn:main"), "Root"),
            &name(Some("urn:other"), "Item")
        ]
    );
    let names: Vec<&Name> = set
        .global_types()
        .filter_map(TypeDefinition::name)
        .collect();
    assert_eq!(names.len(), 8);
    assert!(names.is_sorted(), "{names:?}");
    assert_eq!(set.global_attributes().count(), 1);
}

#[test]
fn an_annotation_comes_once_and_first_outside_the_schema() {
    let around = plain("<xs:annotation/><xs:element name=\"e\"/><xs:annotation/>");
    load(&[("s.xsd", &around)]).unwrap();
    for body in [
        "<xs:complexType name=\"C\"><xs:annotation/><xs:annotation/></xs:complexType>",
        "<xs:complexType name=\"C\"><xs:sequence/><xs:annotation/></xs:complexType>",
        "<xs:element name=\"e\"><xs:annotation><xs:annotation/></xs:annotation></xs:element>",
    ] {
        let error = load(&[("s.xsd", &plain(body))]).unwrap_err();
        let expected = ErrorKind::Element("xs:annotation".to_owned());
        assert_eq!(error.kind, expected, "{body}");
    }
}

#[test]
fn the_language_of_a_documentation_is_a_language_tag() {
    let schema = |language: &str| {
        plain(&format!(
            "<xs:annotation><xs:documentation xml:lang=\"{language}\"/></xs:annotation>"
        ))
    };
    load(&[("s.xsd", &schema("de-AT"))]).unwrap();
    for language in ["", " ", "no such"] {
        let error = load(&[("s.xsd", &schema(language))]).unwrap_err();
        let expected = ErrorKind::Value {
            element: "xs:documentation".to_owned(),
            attribute: "xml:lang".to_owned(),
            value: language.to_owned(),
        };
        assert_eq!(error.kind, expected, "{language:?}");
    }
}

/// Runs `work`, prints its time and holds it under the 10 s a hostile schema may take, far below what a quadratic run needs.
fn within_ceiling<T>(shape: &str, work: impl FnOnce() -> T) -> T {
    let start = std::time::Instant::now();
    let result = work();
    let elapsed = start.elapsed();
    eprintln!("{shape}: {elapsed:?}");
    assert!(elapsed.as_secs() < 10, "{shape}: {elapsed:?}");
    result
}

/// `chains` chains of `length` types, each type after the first of a chain extending the one
/// before by an attribute.
fn extension_chains(chains: u32, length: u32) -> String {
    let mut body = String::new();
    for c in 0..chains {
        body += &format!("<xs:complexType name=\"T{c}-1\"/>");
        for i in 2..=length {
            body += &format!(
                "<xs:complexType name=\"T{c}-{i}\"><xs:complexContent>\
                 <xs:extension base=\"T{c}-{}\"><xs:attribute name=\"a{i}\"/></xs:extension>\
                 </xs:complexContent></xs:complexType>",
                i - 1
            );
        }
    }
    plain(&body)
}

#[test]
fn hostile_extension_chain() {
    let refused = ErrorKind::Limit {
        limit: Limit::Derivation,
        maximum: 100,
    };
    for length in [101, 10_000] {
        let text = extension_chains(1, length);
        let error = within_ceiling("one chain refused", || {
            load(&[("s.xsd", &text)]).unwrap_err()
        });
        assert_eq!(error.kind, refused, "{error}");
    }
    let text = extension_chains(100, 100);
    within_ceiling("100 chains of 100 types", || {
        load(&[("s.xsd", &text)]).unwrap()
    });
}

fn attributes(count: u32) -> String {
    (0..count)
        .map(|i| format!("<xs:attribute name=\"a{i}\"/>"))
        .collect()
}

/// A sequence of `count` elements, each with the occurrence attributes `occurs`.
fn elements(count: u32, occurs: &str) -> String {
    let members: String = (0..count)
        .map(|i| format!("<xs:element name=\"e{i}\" {occurs}/>"))
        .collect();
    format!("<xs:sequence>{members}</xs:sequence>")
}

/// A type with the content `declared` and `types` types extending it.
fn extension_fan(declared: &str, types: u32) -> String {
    let extending: String = (0..types)
        .map(|i| {
            format!(
                "<xs:complexType name=\"T{i}\"><xs:complexContent>\
                 <xs:extension base=\"B\"/></xs:complexContent></xs:complexType>"
            )
        })
        .collect();
    plain(&format!(
        "<xs:complexType name=\"B\">{declared}</xs:complexType>{extending}"
    ))
}

#[test]
fn hostile_extension_fan() {
    let refused = ErrorKind::Limit {
        limit: Limit::AttributeUses,
        maximum: 1_000_000,
    };
    for (count, types) in [(1_000, 1_000), (5_000, 5_000)] {
        let text = extension_fan(&attributes(count), types);
        let error = within_ceiling("a fan refused", || load(&[("s.xsd", &text)]).unwrap_err());
        assert_eq!(error.kind, refused, "{error}");
    }
    let text = extension_fan(&attributes(1_000), 999);
    within_ceiling("1,000,000 attribute uses", || {
        load(&[("s.xsd", &text)]).unwrap()
    });
}

/// A date enumeration of `values` values, restricted to the same values again.
fn restated_dates(values: u32) -> String {
    let facets: String = (0..values)
        .map(|i| {
            let (year, month, day) = (1000 + i / 336, i / 28 % 12 + 1, i % 28 + 1);
            format!("<xs:enumeration value=\"{year}-{month:02}-{day:02}\"/>")
        })
        .collect();
    plain(&format!(
        "<xs:simpleType name=\"A\"><xs:restriction base=\"xs:date\">{facets}</xs:restriction>\
         </xs:simpleType><xs:simpleType name=\"B\"><xs:restriction base=\"A\">{facets}\
         </xs:restriction></xs:simpleType><xs:element name=\"d\" type=\"B\"/>"
    ))
}

#[test]
fn hostile_date_enumeration() {
    let text = restated_dates(20_000);
    let set = within_ceiling("20,000 dates restated", || {
        load(&[("s.xsd", &text)]).unwrap()
    });
    // The last listed value, then one not listed, many times over.
    for (value, listed) in [("1059-07-08", true), ("0999-01-01", false)] {
        let instance = format!("<d>{value}</d>");
        let document = notar_xml::parse(instance.as_bytes(), &Default::default()).unwrap();
        within_ceiling("1,000 look-ups", || {
            for _ in 0..1_000 {
                assert_eq!(set.validate(&document).is_empty(), listed, "{value}");
            }
        });
    }
}

#[test]
fn hostile_content_model_fan() {
    let refused = ErrorKind::Limit {
        limit: Limit::ModelSize,
        maximum: 2_000_000,
    };
    let optional = "minOccurs=\"0\"";
    for (shape, text) in [
        (
            "3,000 types over 3,000 elements",
            extension_fan(&elements(3_000, ""), 3_000),
        ),
        (
            "5,000 optional elements",
            extension_fan(&elements(5_000, optional), 0),
        ),
    ] {
        let error = within_ceiling(shape, || load(&[("s.xsd", &text)]).unwrap_err());
        assert_eq!(error.kind, refused, "{error}");
    }
    // n required elements are n positions and n - 1 steps, in each of the types.
    let text = extension_fan(&elements(1_000, ""), 999);
    within_ceiling("1,999,000 positions and steps", || {
        load(&[("s.xsd", &text)]).unwrap()
    });
}
