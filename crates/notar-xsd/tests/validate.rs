use notar_xml::Position;
use notar_xsd::{ErrorKind, Limit, Limits, SchemaSet};

const XS: &str = "http://www.w3.org/2001/XMLSchema";
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// A set of one document; `target` is its target and default namespace.
fn load(target: Option<&str>, body: &str) -> SchemaSet {
    let target = target.map_or_else(String::new, |t| {
        format!(" targetNamespace=\"{t}\" xmlns=\"{t}\" elementFormDefault=\"qualified\"")
    });
    let text = format!("<xs:schema xmlns:xs=\"{XS}\"{target}>{body}</xs:schema>");
    SchemaSet::load(
        "s.xsd",
        &|_| Some(text.clone().into_bytes()),
        &Limits::default(),
    )
    .unwrap_or_else(|error| panic!("{error} for {text}"))
}

/// `instance` gives exactly `codes`, each at its `^` in order of the text.
fn gives(set: &SchemaSet, instance: &str, codes: &[&str]) {
    let mut text = String::new();
    let mut marks = Vec::new();
    for (line, content) in instance.split('\n').enumerate() {
        let mut column = 1;
        if line > 0 {
            text.push('\n');
        }
        for c in content.chars() {
            if c == '^' {
                marks.push(Position {
                    line: line as u32 + 1,
                    column,
                });
            } else {
                text.push(c);
                column += c.len_utf16() as u32;
            }
        }
    }
    assert_eq!(marks.len(), codes.len(), "marks of {instance}");
    let document = notar_xml::parse(text.as_bytes(), &Default::default())
        .unwrap_or_else(|error| panic!("{error} for {text}"));
    let found = set.validate(&document);
    let found: Vec<_> = found
        .iter()
        .map(|f| (f.code, f.position.expect("a parsed document has positions")))
        .collect();
    let expected: Vec<_> = codes.iter().copied().zip(marks).collect();
    assert_eq!(found, expected, "{instance}");
}

fn element(name: &str, occurs: &str) -> String {
    format!("<xs:element name=\"{name}\" type=\"xs:string\" {occurs}/>")
}

fn group(kind: &str, occurs: &str, particles: &str) -> String {
    format!("<xs:{kind} {occurs}>{particles}</xs:{kind}>")
}

/// A global element `r` of an anonymous complex type.
fn root(body: &str) -> String {
    format!("<xs:element name=\"r\"><xs:complexType>{body}</xs:complexType></xs:element>")
}

fn model(particles: &str) -> SchemaSet {
    load(None, &root(&group("sequence", "", particles)))
}

const ZERO_TO_UNBOUNDED: &str = "minOccurs=\"0\" maxOccurs=\"unbounded\"";

#[test]
fn content_model_conforming_documents() {
    let set = load(
        None,
        &format!(
            "<xs:element name=\"ref\" type=\"xs:string\"/>\
             <xs:complexType name=\"base\"><xs:sequence>{a}</xs:sequence>\
               <xs:attribute name=\"k\" type=\"xs:string\" use=\"required\"/></xs:complexType>\
             <xs:complexType name=\"more\"><xs:complexContent><xs:extension base=\"base\">\
               <xs:sequence>{b}</xs:sequence></xs:extension></xs:complexContent></xs:complexType>\
             <xs:complexType name=\"less\"><xs:complexContent><xs:restriction base=\"more\">\
               <xs:sequence>{a}</xs:sequence></xs:restriction></xs:complexContent></xs:complexType>\
             <xs:complexType name=\"text\"><xs:simpleContent><xs:extension base=\"xs:string\">\
               <xs:attribute name=\"u\" type=\"xs:string\"/></xs:extension></xs:simpleContent>\
             </xs:complexType>\
             <xs:complexType name=\"short\"><xs:simpleContent><xs:restriction base=\"text\">\
               <xs:maxLength value=\"9\"/></xs:restriction></xs:simpleContent></xs:complexType>\
             <xs:complexType name=\"mixed\" mixed=\"true\"><xs:sequence>{a}</xs:sequence>\
               <xs:anyAttribute/></xs:complexType><xs:attribute name=\"z\" type=\"xs:string\"/>{r}",
            a = element("a", ""),
            b = element("b", "minOccurs=\"0\""),
            r = root(&group(
                "sequence",
                "",
                &[
                    "<xs:element ref=\"ref\" minOccurs=\"0\" maxOccurs=\"2\"/>".to_owned(),
                    group(
                        "choice",
                        ZERO_TO_UNBOUNDED,
                        &[
                            element("c", ""),
                            group(
                                "sequence",
                                "",
                                &[element("d", ""), element("e", "")].concat()
                            ),
                        ]
                        .concat()
                    ),
                    "<xs:element name=\"m\" type=\"more\" minOccurs=\"0\"/>".to_owned(),
                    "<xs:element name=\"l\" type=\"less\" minOccurs=\"0\"/>".to_owned(),
                    "<xs:element name=\"t\" type=\"short\" minOccurs=\"0\"/>".to_owned(),
                    "<xs:element name=\"x\" type=\"mixed\" minOccurs=\"0\"/>".to_owned(),
                    group(
                        "sequence",
                        "minOccurs=\"0\" maxOccurs=\"2\"",
                        &[element("f", ""), element("g", "minOccurs=\"0\"")].concat()
                    ),
                ]
                .concat()
            ))
        ),
    );
    gives(&set, "<r/>", &[]);
    gives(
        &set,
        "<r>\n <ref/><ref/> <d/><e/><c/><d/><e/>\n <m k=''><a/><b/></m><l k=''><a/></l>\
         <t u=''>v</t><x z='1'>one<a/>two</x><f/><g/><f/></r>",
        &[],
    );
}

#[test]
fn content_model_counted_group() {
    let set = model(&group(
        "sequence",
        "minOccurs=\"2\" maxOccurs=\"2\"",
        &element("a", "minOccurs=\"2\" maxOccurs=\"3\""),
    ));
    for count in 4..=6 {
        gives(&set, &format!("<r>{}</r>", "<a/>".repeat(count)), &[]);
    }
    gives(&set, "<r><a/><a/><a/></r>^", &["cvc-complex-type.2.4.b"]);
    let seven = format!("<r>{}<a/>^</r>", "<a/>".repeat(6));
    gives(&set, &seven, &["cvc-complex-type.2.4.d"]);
    // A type that repeats such a group names no occurrence count.
    let set = model(&group(
        "sequence",
        "minOccurs=\"2\" maxOccurs=\"2\"",
        &[
            element("a", "minOccurs=\"2\" maxOccurs=\"3\""),
            element("b", "minOccurs=\"0\""),
        ]
        .concat(),
    ));
    gives(&set, "<r><a/><a/><a/></r>^", &["cvc-complex-type.2.4.b"]);
    gives(
        &set,
        &format!("<r>{}<a/>^</r>", "<a/>".repeat(6)),
        &["cvc-complex-type.2.4.a"],
    );
}

#[test]
fn content_model_breaks() {
    let pair = [element("a", ""), element("b", "")].concat();
    let global = "<xs:element name=\"g\" type=\"xs:string\"/>";
    let set = load(
        None,
        &format!("{global}{}", root(&group("sequence", "", &pair))),
    );
    gives(&set, "<r><b/>^</r>", &["cvc-complex-type.2.4.a"]);
    gives(&set, "<r><a/><b/><b/>^</r>", &["cvc-complex-type.2.4.d"]);
    gives(&set, "<r><a/>\n</r>^", &["cvc-complex-type.2.4.b"]);
    gives(&set, "<r/>^", &["cvc-complex-type.2.4.b"]);
    gives(&set, "<r>x<a/>y<b/>z</r>^", &["cvc-complex-type.2.3"]);
    gives(
        &set,
        "<r>x<a/></r>^^",
        &["cvc-complex-type.2.3", "cvc-complex-type.2.4.b"],
    );
    gives(&set, "<r q='1'>^<a/><b/></r>", &["cvc-complex-type.3.2.2"]);
    // The break of a later child is reported, the end of the parent's model is not.
    gives(
        &set,
        "<r><x/>^<g q=''>^</g></r>",
        &["cvc-complex-type.2.4.a", "cvc-type.3.1.1"],
    );
    gives(&set, "<r><a><b/></a>^<b/></r>", &["cvc-type.3.1.2"]);
}

#[test]
fn content_model_simple_empty_and_attributes() {
    let set = load(
        None,
        &format!(
            "<xs:complexType name=\"text\"><xs:simpleContent><xs:extension base=\"xs:string\"/>\
             </xs:simpleContent></xs:complexType>\
             <xs:complexType name=\"none\"/>\
             <xs:complexType name=\"two\">\
               <xs:attribute name=\"p\" type=\"xs:string\" use=\"required\"/>\
               <xs:attribute name=\"q\" type=\"xs:string\" use=\"required\"/></xs:complexType>{}",
            root(&group(
                "choice",
                ZERO_TO_UNBOUNDED,
                "<xs:element name=\"t\" type=\"text\"/><xs:element name=\"e\" type=\"none\"/>\
                 <xs:element name=\"w\" type=\"two\"/>"
            ))
        ),
    );
    gives(&set, "<r><t><e/></t>^</r>", &["cvc-complex-type.2.2"]);
    gives(&set, "<r><e> </e>^</r>", &["cvc-complex-type.2.1"]);
    gives(&set, "<r><e>x<y/><y/></e>^</r>", &["cvc-complex-type.2.1"]);
    gives(&set, "<r><e><!--c--></e></r>", &[]);
    gives(
        &set,
        "<r><w/>^^</r>",
        &["cvc-complex-type.4", "cvc-complex-type.4"],
    );
}

#[test]
fn content_model_occurrence_bounds() {
    let twice = element("a", "maxOccurs=\"2\"");
    let set = model(&twice);
    gives(&set, "<r><a/><a/><a/>^</r>", &["cvc-complex-type.2.4.f"]);
    gives(&set, "<r><a/><x/>^</r>", &["cvc-complex-type.2.4.a"]);
    let set = model(&[twice, element("b", "")].concat());
    gives(&set, "<r><a/><a/><a/>^</r>", &["cvc-complex-type.2.4.e"]);
    gives(
        &set,
        "<r><a/><a/><b/><a/>^</r>",
        &["cvc-complex-type.2.4.d"],
    );
    let set = model(&element("a", "minOccurs=\"3\" maxOccurs=\"3\""));
    gives(&set, "<r><a/><x/>^</r>", &["cvc-complex-type.2.4.h"]);
    gives(&set, "<r><a/><a/><x/>^</r>", &["cvc-complex-type.2.4.g"]);
    gives(&set, "<r><a/></r>^", &["cvc-complex-type.2.4.j"]);
    gives(&set, "<r><a/><a/></r>^", &["cvc-complex-type.2.4.i"]);
    gives(&set, "<r></r>^", &["cvc-complex-type.2.4.b"]);
}

#[test]
fn wildcard_namespaces_and_process_contents() {
    let wildcard = |process: &str, namespace: &str| {
        load(
            Some("urn:t"),
            &format!(
                "<xs:element name=\"g\"><xs:complexType><xs:sequence>{}</xs:sequence>\
                 </xs:complexType></xs:element><xs:attribute name=\"y\" type=\"xs:string\"/>{}",
                element("n", ""),
                root(&format!(
                    "<xs:sequence><xs:any namespace=\"{namespace}\" processContents=\"{process}\" \
                     minOccurs=\"0\"/></xs:sequence>\
                     <xs:anyAttribute/>"
                ))
            ),
        )
    };
    let lax = wildcard("lax", "##other");
    gives(&lax, "<r xmlns='urn:t'><u xmlns='urn:o'><v/></u></r>", &[]);
    gives(
        &lax,
        "<r xmlns='urn:t'><u xmlns=''/>^</r>",
        &["cvc-complex-type.2.4.a"],
    );
    gives(
        &lax,
        "<r xmlns='urn:t'><o:u xmlns:o='urn:o'><g><n/></g><g/>^</o:u></r>",
        &["cvc-complex-type.2.4.b"],
    );
    gives(
        &lax,
        "<r xmlns='urn:t'><g>^<n/></g></r>",
        &["cvc-complex-type.2.4.a"],
    );
    let any = wildcard("lax", "##any");
    gives(
        &any,
        "<r xmlns='urn:t'><g/>^</r>",
        &["cvc-complex-type.2.4.b"],
    );
    gives(&any, "<r xmlns='urn:t'><u xmlns=''/></r>", &[]);
    gives(
        &any,
        "<r xmlns='urn:t'><g><n/></g><g>^<n/></g></r>",
        &["cvc-complex-type.2.4.d"],
    );
    let strict = wildcard("strict", "##other");
    gives(
        &strict,
        "<r xmlns='urn:t'><u xmlns='urn:o'>^<v/></u></r>",
        &["cvc-complex-type.2.4.c"],
    );
    gives(
        &strict,
        "<r xmlns='urn:t' z='1'>^</r>",
        &["cvc-complex-type.3.2.2"],
    );
    gives(&lax, "<r xmlns='urn:t' xmlns:t='urn:t' t:y='1'/>", &[]);
    let skip = wildcard("skip", "##any");
    gives(&skip, "<r xmlns='urn:t'><g><g/>text</g></r>", &[]);
}

#[test]
fn xsi_type_nil_root_and_abstract() {
    let set = load(
        None,
        &format!(
            "<xs:complexType name=\"base\"><xs:sequence>{a}</xs:sequence></xs:complexType>\
             <xs:complexType name=\"more\"><xs:complexContent><xs:extension base=\"base\">\
               <xs:sequence>{b}</xs:sequence></xs:extension></xs:complexContent></xs:complexType>\
             <xs:complexType name=\"less\"><xs:complexContent><xs:restriction base=\"base\">\
               <xs:sequence>{a}</xs:sequence></xs:restriction></xs:complexContent></xs:complexType>\
             <xs:complexType name=\"other\"/>\
             <xs:complexType name=\"abstract\" abstract=\"true\"/>\
             <xs:element name=\"r\" type=\"base\"/>\
             <xs:element name=\"h\" type=\"abstract\"/>\
             <xs:element name=\"s\" type=\"xs:string\"/>",
            a = element("a", ""),
            b = element("b", ""),
        ),
    );
    let typed = |ty: &str, content: &str, codes: &[&str]| {
        gives(
            &set,
            &format!("<r xmlns:i='{XSI}' xmlns:x='{XS}' i:type='{ty}'>{content}</r>"),
            codes,
        );
    };
    typed("more", "<a/><b/>", &[]);
    typed(" less ", "<a/>", &[]);
    typed("none", "^<a/>", &["cvc-elt.4.2"]);
    typed("x:none", "^<a/>", &["cvc-elt.4.2"]);
    typed("p:more", "^<a/>", &["cvc-elt.4.1"]);
    typed("other", "^<a/>", &["cvc-elt.4.3"]);
    typed("x:string", "^<a/>", &["cvc-elt.4.3"]);
    gives(
        &set,
        &format!("<s xmlns:i='{XSI}' xmlns:x='{XS}' i:type='x:token'/>"),
        &[],
    );
    for value in ["true", "false"] {
        gives(
            &set,
            &format!("<r xmlns:i='{XSI}' i:nil='{value}'>^<a/></r>"),
            &["cvc-elt.3.1"],
        );
    }
    gives(
        &set,
        &format!("<s xmlns:i='{XSI}' i:schemaLocation='a b' i:noNamespaceSchemaLocation='c'/>"),
        &[],
    );
    gives(
        &set,
        "<z q=''>^<r/>^</z>",
        &["cvc-elt.1.a", "cvc-complex-type.2.4.b"],
    );
    gives(
        &set,
        &format!("<z xmlns:i='{XSI}' i:type='base'><a/></z>"),
        &[],
    );
    gives(&set, "<h>^</h>", &["cvc-type.2"]);
}

#[test]
fn linear_many_siblings_and_nested_bounds() {
    let set = model(&element("a", "maxOccurs=\"unbounded\""));
    let depth = 255;
    let set_deep = load(
        None,
        "<xs:element name=\"d\"><xs:complexType><xs:choice minOccurs=\"0\" maxOccurs=\"unbounded\">\
         <xs:element ref=\"d\"/></xs:choice></xs:complexType></xs:element>",
    );
    gives(&set, &format!("<r>{}</r>", "<a/>".repeat(100_000)), &[]);
    let nested = format!(
        "{}{}{}",
        "<d>".repeat(depth),
        "<d/>".repeat(100_000),
        "</d>".repeat(depth)
    );
    gives(&set_deep, &nested, &[]);
    let set = model(&group(
        "sequence",
        "maxOccurs=\"5000\"",
        &element("a", "maxOccurs=\"5000\""),
    ));
    gives(&set, &format!("<r>{}</r>", "<a/>".repeat(10_000)), &[]);
}

/// `r` holds `e` of the type `ty`, `s` with simple content of it, and the attribute `a` of it.
/// `types` declares the type where it is no built-in.
fn valued(types: &str, ty: &str) -> SchemaSet {
    load(
        None,
        &format!(
            "{types}<xs:complexType name=\"content\"><xs:simpleContent>\
             <xs:extension base=\"{ty}\"/></xs:simpleContent></xs:complexType>{}",
            root(&format!(
                "<xs:sequence><xs:element name=\"e\" type=\"{ty}\" minOccurs=\"0\"/>\
                 <xs:element name=\"s\" type=\"content\" minOccurs=\"0\"/></xs:sequence>\
                 <xs:attribute name=\"a\" type=\"{ty}\"/>"
            ))
        ),
    )
}

/// The three values in the places of [`valued`] give nothing.
fn accepts_each(set: &SchemaSet, [a, e, s]: [&str; 3]) {
    gives(set, &format!("<r a='{a}'><e>{e}</e><s>{s}</s></r>"), &[]);
}

fn accepts(set: &SchemaSet, value: &str) {
    accepts_each(set, [value; 3]);
}

/// `value` gives `code` and the wrapper of the place, in each place of [`valued`].
fn refuses(set: &SchemaSet, value: &str, code: &str) {
    gives(
        set,
        &format!("<r a='{value}'>^^<e>{value}</e>^^<s>{value}</s>^^</r>"),
        &[
            code,
            "cvc-attribute.3",
            code,
            "cvc-type.3.1.3",
            code,
            "cvc-complex-type.2.2",
        ],
    );
}

const DATATYPE: &str = "cvc-datatype-valid.1.2.1";
const ENUMERATION: &str = "cvc-enumeration-valid";

/// The simple type `name` restricting `base`.
fn restriction(name: &str, base: &str, facets: &str) -> String {
    format!(
        "<xs:simpleType name=\"{name}\"><xs:restriction base=\"{base}\">{facets}\
         </xs:restriction></xs:simpleType>"
    )
}

fn listed(values: &[&str]) -> String {
    values
        .iter()
        .map(|value| format!("<xs:enumeration value=\"{value}\"/>"))
        .collect()
}

#[test]
fn simple_value_builtin() {
    for (ty, valid, invalid) in [
        ("anyURI", " urn:x ", Some("%G1")),
        ("base64Binary", " QUJD ", Some("QUJ")),
        ("boolean", " true ", Some("yes")),
        ("date", " 2024-02-29 ", Some("2024-13-45")),
        ("dateTime", " 2024-01-02T03:04:05Z ", Some("2024-01-02")),
        ("decimal", " -1.5 ", Some("1,5")),
        ("integer", " +07 ", Some("seven")),
        ("normalizedString", "&#9;x ", None),
        ("string", " x ", None),
        ("time", " 12:00:00 ", Some("25:00:00")),
        ("token", " x  y ", None),
    ] {
        let set = valued("", &format!("xs:{ty}"));
        accepts(&set, valid);
        if let Some(invalid) = invalid {
            refuses(&set, invalid, DATATYPE);
        }
    }
    let id = valued("", "xs:ID");
    accepts_each(&id, [" a ", " b ", " c "]);
    refuses(&id, "1a", DATATYPE);
    let language = valued("", "xs:language");
    accepts(&language, " de-DE ");
    refuses(&language, "de-abcdefghi", "cvc-pattern-valid");
    accepts(&valued("", "xs:anyURI"), "a&#127;b");
}

#[test]
fn simple_value_xsd10_lexical() {
    refuses(&valued("", "xs:date"), "0000-01-01", DATATYPE);
    refuses(&valued("", "xs:dateTime"), "0000-01-01T00:00:00", DATATYPE);
    let long = "7".repeat(5_000);
    accepts(&valued("", "xs:decimal"), &long);
    accepts(&valued("", "xs:decimal"), &format!("0.{long}"));
    accepts(&valued("", "xs:integer"), &long);
    refuses(&valued("", "xs:integer"), "1.5", DATATYPE);
    // A year past what a value holds is still a year.
    let date = valued("", "xs:date");
    accepts(&date, "99999999999-01-31");
    accepts(&date, "-100000000000-02-29");
    refuses(&date, "99999999999-02-29", DATATYPE);
    refuses(&date, "99999999999-13-01", DATATYPE);
    let date_time = valued("", "xs:dateTime");
    accepts(&date_time, "99999999999-01-01T00:00:00");
    refuses(&date_time, "99999999999-01-01T25:00:00", DATATYPE);
}

#[test]
fn simple_value_whitespace() {
    let token = valued(&restriction("t", "xs:token", &listed(&["a b"])), "t");
    accepts(&token, "  a &#9; b  ");
    let string = valued(&restriction("t", "xs:string", &listed(&["a"])), "t");
    accepts(&string, "a");
    refuses(&string, " a", ENUMERATION);
    let date = valued("", "xs:date");
    gives(
        &date,
        "<r><e>20<!--x-->24-01-<?p q?>01</e><s><![CDATA[2024]]>-01-01</s></r>",
        &[],
    );
}

#[test]
fn facet_enumeration() {
    let decimal = valued(
        &restriction("t", "xs:decimal", &listed(&["1", "2.50"])),
        "t",
    );
    accepts(&decimal, "1.0");
    accepts(&decimal, "+02.5");
    refuses(&decimal, "3", ENUMERATION);
    refuses(&decimal, &"7".repeat(5_000), ENUMERATION);
    let date = valued(&restriction("t", "xs:date", &listed(&["2024-01-01Z"])), "t");
    accepts(&date, "2024-01-01+00:00");
    refuses(&date, "2024-01-01", ENUMERATION);
    // Listed out of order, with and without a timezone.
    let mixed = [
        "2024-03-01",
        "2024-01-02+14:00",
        "2023-01-01",
        "2024-01-01Z",
    ];
    let mixed = valued(&restriction("t", "xs:date", &listed(&mixed)), "t");
    for value in ["2024-03-01", "2023-01-01", "2024-01-01-00:00"] {
        accepts(&mixed, value);
    }
    accepts(&mixed, "2024-01-01-10:00");
    refuses(&mixed, "2024-01-01", ENUMERATION);
    refuses(&mixed, "2024-03-01Z", ENUMERATION);
    let codes: Vec<String> = (0..2_000).map(|n| format!("v{n:04}")).collect();
    let codes: Vec<&str> = codes.iter().map(String::as_str).collect();
    let many = valued(&restriction("t", "xs:token", &listed(&codes)), "t");
    for value in ["v0000", "v1000", "v1999"] {
        accepts(&many, value);
    }
    refuses(&many, "v199", ENUMERATION);
}

#[test]
fn facet_length() {
    let bounds = "<xs:minLength value=\"1\"/><xs:maxLength value=\"3\"/>";
    let unit = restriction("t", "xs:token", bounds);
    let set = valued(&unit, "t");
    for value in ["C62", "ÄÖÜ", "𝔸𝔹𝔻", "  C   "] {
        accepts(&set, value);
    }
    refuses(&set, "", "cvc-minLength-valid");
    refuses(&set, "   ", "cvc-minLength-valid");
    refuses(&set, "ABCD", "cvc-maxLength-valid");
    let both = format!("{bounds}{}", listed(&["C62"]));
    let set = valued(&restriction("t", "xs:token", &both), "t");
    refuses(&set, "ABCD", "cvc-maxLength-valid");
    refuses(&set, "ABC", ENUMERATION);
    let derived = format!(
        "{unit}{}{}",
        restriction("shorter", "t", "<xs:maxLength value=\"2\"/>"),
        restriction("one", "shorter", &listed(&["ab"]))
    );
    let shorter = valued(&derived, "shorter");
    refuses(&shorter, "", "cvc-minLength-valid");
    refuses(&shorter, "abc", "cvc-maxLength-valid");
    let one = valued(&derived, "one");
    accepts(&one, "ab");
    refuses(&one, "abc", "cvc-maxLength-valid");
    refuses(&one, "a", ENUMERATION);
}

#[test]
fn fixed_attribute_value() {
    let global = "<xs:attribute name=\"g\" type=\"xs:token\" fixed=\"6\"/>";
    let set = load(
        None,
        &format!(
            "{global}{}",
            root(
                "<xs:attribute name=\"a\" type=\"xs:token\" fixed=\"6\"/>\
                 <xs:attribute name=\"n\" type=\"xs:decimal\" fixed=\"6\"/>\
                 <xs:anyAttribute/>"
            )
        ),
    );
    gives(&set, "<r a='6' n='6.0'/>", &[]);
    gives(&set, "<r a=' 6 '/>", &[]);
    gives(&set, "<r/>", &[]);
    gives(&set, "<r a='5'>^</r>", &["cvc-complex-type.3.1"]);
    gives(&set, "<r n='x'>^^</r>", &[DATATYPE, "cvc-attribute.3"]);
    // `anyType` takes any attribute laxly.
    let lax = load(None, &format!("{global}<xs:element name=\"r\"/>"));
    gives(&lax, "<r g=' 6'/>", &[]);
    gives(&lax, "<r g='5'>^<u g='6'/></r>", &["cvc-attribute.4"]);
}

#[test]
fn id_unique() {
    let set = load(
        None,
        &root(
            "<xs:sequence>\
               <xs:element name=\"i\" minOccurs=\"0\" maxOccurs=\"unbounded\"><xs:complexType>\
                 <xs:attribute name=\"Id\" type=\"xs:ID\"/></xs:complexType></xs:element>\
               <xs:element name=\"e\" type=\"xs:ID\" minOccurs=\"0\"/>\
               <xs:any namespace=\"##other\" processContents=\"skip\" minOccurs=\"0\"/>\
             </xs:sequence>",
        ),
    );
    gives(&set, "<r><i Id='a'/><i Id='b'/><e>c</e></r>", &[]);
    gives(
        &set,
        "<r><i Id=' a '/><i Id='a'>^^</i></r>",
        &["cvc-id.2", "cvc-attribute.3"],
    );
    gives(
        &set,
        "<r><i Id='a'/><e> a </e>^^</r>",
        &["cvc-id.2", "cvc-type.3.1.3"],
    );
    gives(
        &set,
        "<r><i Id='a'/><x xmlns='urn:o'><i Id='a'/></x></r>",
        &[],
    );
    // Each document has its own IDs.
    gives(&set, "<r><i Id='a'/></r>", &[]);
}

#[test]
fn value_finding_stable() {
    let set = valued("", "xs:date");
    let document = notar_xml::parse(b"<r a='x' z='1'><e>y</e><s>z</s></r>", &Default::default())
        .expect("well-formed");
    let first = set.validate(&document);
    assert_eq!(first.len(), 7);
    assert!(first.iter().all(|f| f.position.is_some()));
    assert_eq!(set.validate(&document), first);
}

#[test]
fn simple_value_hostile() {
    let long = "a".repeat(1 << 20);
    let blank = " ".repeat(1 << 20);
    let digits = "1".repeat(1 << 20);
    for ty in [
        "anyURI",
        "base64Binary",
        "boolean",
        "date",
        "dateTime",
        "decimal",
        "ID",
        "integer",
        "language",
        "normalizedString",
        "string",
        "time",
        "token",
    ] {
        let set = valued("", &format!("xs:{ty}"));
        for value in [long.as_str(), &blank, &digits, "𝔸😀", "&#9;&#10;&#13; "] {
            let text = format!("<r a='{value}'><e>{value}</e><s>{value}</s></r>");
            let document =
                notar_xml::parse(text.as_bytes(), &Default::default()).expect("well-formed");
            let findings = set.validate(&document);
            assert!(findings.len() <= 6, "{ty}");
            assert!(findings.iter().all(|f| f.message.len() < 200), "{ty}");
        }
    }
    let bounds = restriction("t", "xs:token", "<xs:maxLength value=\"3\"/>");
    refuses(&valued(&bounds, "t"), &long, "cvc-maxLength-valid");
}

#[test]
fn xsi_type_builtin() {
    let set = load(
        None,
        "<xs:complexType name=\"c\"/><xs:element name=\"r\" type=\"c\"/>\
         <xs:element name=\"d\" type=\"xs:decimal\"/><xs:element name=\"s\" type=\"xs:string\"/>",
    );
    let typed = |element: &str, ty: &str, rest: &str, codes: &[&str]| {
        gives(
            &set,
            &format!("<{element} xmlns:i='{XSI}' xmlns:x='{XS}' i:type='x:{ty}'>{rest}"),
            codes,
        );
    };
    typed("r", "int", "^</r>", &["cvc-elt.4.3"]);
    typed("d", "int", "^1</d>", &["cvc-elt.4.2"]);
    typed("d", "float", "^1</d>", &["cvc-elt.4.3"]);
    typed("s", "int", "^1</s>", &["cvc-elt.4.3"]);
    typed("s", "NMTOKEN", "^1</s>", &["cvc-elt.4.2"]);
    typed("s", "token", " a  b </s>", &[]);
    typed(
        "s",
        "language",
        "1</s>^^",
        &["cvc-pattern-valid", "cvc-type.3.1.3"],
    );
}

#[test]
fn a_wildcard_admits_one_id_attribute_where_none_is_declared() {
    let set = load(
        None,
        "<xs:attribute name='a' type='xs:ID'/><xs:attribute name='b' type='xs:ID'/>\
         <xs:element name='w'><xs:complexType><xs:anyAttribute/></xs:complexType></xs:element>\
         <xs:element name='d'><xs:complexType><xs:attribute name='own' type='xs:ID'/>\
         <xs:anyAttribute/></xs:complexType></xs:element>\
         <xs:element name='any'/>",
    );
    gives(&set, "<w a='x'/>", &[]);
    gives(&set, "<w a='x' b='y'>^</w>", &["cvc-complex-type.5.1"]);
    gives(&set, "<any a='x' b='y'>^</any>", &["cvc-complex-type.5.1"]);
    gives(&set, "<d own='x'/>", &[]);
    gives(&set, "<d b='y'>^</d>", &["cvc-complex-type.5.2"]);
}

#[test]
fn hostile_nested_counters() {
    let load = |outer: &str, inner: &str| {
        let body = root(&group("sequence", outer, &element("a", inner)));
        let text = format!("<xs:schema xmlns:xs=\"{XS}\">{body}</xs:schema>");
        let resolver = |_: &str| Some(text.clone().into_bytes());
        SchemaSet::load("s.xsd", &resolver, &Limits::default())
    };
    let refused = ErrorKind::Limit {
        limit: Limit::Counters,
        maximum: 64,
    };
    let bounds = "minOccurs=\"2500\" maxOccurs=\"5000\"";
    assert_eq!(load(bounds, bounds).unwrap_err().kind, refused);
    let some = "maxOccurs=\"2\"";
    let over = "minOccurs=\"65\" maxOccurs=\"unbounded\"";
    assert_eq!(load(over, some).unwrap_err().kind, refused);
    // One count only: one counting particle, or fixed bounds inside the outermost.
    load("", bounds).unwrap();
    load(
        "maxOccurs=\"unbounded\"",
        "minOccurs=\"5000\" maxOccurs=\"5000\"",
    )
    .unwrap();

    let most = "minOccurs=\"64\" maxOccurs=\"unbounded\"";
    let set = load(most, some).unwrap();
    let instance = format!("<r>{}</r>", "<a/>".repeat(20_000));
    let document = notar_xml::parse(instance.as_bytes(), &Default::default()).unwrap();
    let start = std::time::Instant::now();
    let findings = set.validate(&document);
    let elapsed = start.elapsed();
    eprintln!("20,000 children under 64 counts: {elapsed:?}");
    assert!(
        findings.is_empty(),
        "{:?}",
        findings.first().map(|f| f.code)
    );
    assert!(elapsed.as_secs() < 10, "{elapsed:?}");
}

#[test]
fn findings_are_cut_at_a_number_and_a_size() {
    let set = model(&element("a", ZERO_TO_UNBOUNDED));
    // One finding for each `a`: its type allows no attribute.
    let broken = |count: usize, name: &str| {
        let instance = format!("<r>{}</r>", format!("<a {name}='1'/>").repeat(count));
        let document = notar_xml::parse(instance.as_bytes(), &Default::default()).unwrap();
        let findings = set.validate(&document);
        let cut = findings.iter().position(|f| f.code == "XSD-TRUNCATED");
        (findings.len(), cut)
    };
    assert_eq!(broken(10_000, "z"), (10_000, None));
    assert_eq!(broken(10_002, "z"), (10_001, Some(10_000)));
    // Each message names the attribute, so four of them spend 4 MiB.
    assert_eq!(broken(6, &"n".repeat(1 << 20)), (5, Some(4)));
}

#[test]
fn hostile_long_namespace_name() {
    let set = load(None, "<xs:element name=\"r\"/>");
    let instance = format!(
        "<r><x xmlns=\"urn:{0}\" xmlns:p=\"urn:p{0}\">{1}</x></r>",
        "n".repeat(1 << 20),
        "<e p:a=''/>".repeat(100_000)
    );
    let document = notar_xml::parse(instance.as_bytes(), &Default::default()).unwrap();
    let start = std::time::Instant::now();
    let findings = set.validate(&document);
    let elapsed = start.elapsed();
    eprintln!("100,000 elements and attributes in 1 MiB namespaces: {elapsed:?}");
    assert!(findings.is_empty(), "{}", findings.len());
    assert!(elapsed.as_secs() < 10, "{elapsed:?}");
}
