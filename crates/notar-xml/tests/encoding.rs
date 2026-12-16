use notar_xml::{Document, Error, Limit, NodeId, Options, parse, parse_resource};
use std::path::PathBuf;

const BOM_UTF8: &[u8] = b"\xEF\xBB\xBF";

fn latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(c).expect("a Latin-1 character"))
        .collect()
}

fn utf16(text: &str, big_endian: bool, bom: bool) -> Vec<u8> {
    let bom = bom.then_some(0xFEFF);
    bom.into_iter()
        .chain(text.encode_utf16())
        .flat_map(|unit| {
            if big_endian {
                unit.to_be_bytes()
            } else {
                unit.to_le_bytes()
            }
        })
        .collect()
}

fn declared(encoding: &str) -> String {
    format!("<?xml version='1.0' encoding='{encoding}'?>")
}

/// Kind, name, namespace, value and position of every node in document order.
fn outline(doc: &Document, node: NodeId, out: &mut Vec<String>) {
    out.push(format!(
        "{:?} {:?} {:?} {:?} {:?}",
        doc.kind(node),
        doc.name(node),
        doc.namespace_uri(node),
        doc.value(node),
        doc.position(node),
    ));
    let declarations = doc.namespace_declarations(node);
    for child in declarations
        .chain(doc.attributes(node))
        .chain(doc.children(node))
    {
        outline(doc, child, out);
    }
}

#[test]
fn same_tree_in_every_accepted_encoding() {
    // `extra` stands for a character outside the BMP.
    let body = |extra: &str| {
        format!(
            "\r\n<!--é-->\r<?pi ÿ?>\r\n<p:r xmlns:p='urn:é' a='ÿ{extra}'>\r\n \
             é<![CDATA[ÿ\r]]>{extra}<b/>\r</p:r>"
        )
    };
    let full = body("😀");
    let narrow = body("");
    let ascii = narrow.replace('é', "e").replace('ÿ', "y");
    let with = |name: &str, body: &str| declared(name) + body;

    let mut cases: Vec<(String, &str, Vec<u8>)> = vec![
        ("UTF-8".into(), &full, full.clone().into_bytes()),
        (
            "UTF-8 BOM".into(),
            &full,
            [BOM_UTF8, full.as_bytes()].concat(),
        ),
        (
            "UTF-8 declared".into(),
            &full,
            with("UTF-8", &full).into_bytes(),
        ),
        (
            "UTF-8 BOM declared".into(),
            &full,
            [BOM_UTF8, with("UTF-8", &full).as_bytes()].concat(),
        ),
        (
            "US-ASCII".into(),
            &ascii,
            with("US-ASCII", &ascii).into_bytes(),
        ),
        (
            "ISO-8859-1".into(),
            &narrow,
            latin1(&with("ISO-8859-1", &narrow)),
        ),
    ];
    for (big_endian, order) in [(true, "UTF-16BE"), (false, "UTF-16LE")] {
        for name in ["UTF-16", order] {
            for bom in [true, false] {
                let label = format!("{order} bytes, declared {name}, BOM {bom}");
                let bytes = utf16(&with(name, &full), big_endian, bom);
                cases.push((label, &full, bytes));
            }
        }
        let label = format!("{order} BOM, no declaration");
        cases.push((label, &full, utf16(&full, big_endian, true)));
    }

    for (label, body, bytes) in cases {
        let reference = parse(with("UTF-8", body).as_bytes(), &Options::default()).unwrap();
        let mut wanted = Vec::new();
        outline(&reference, reference.root(), &mut wanted);
        for parse in [parse, parse_resource] {
            let doc = parse(&bytes, &Options::default())
                .unwrap_or_else(|error| panic!("{label}: {error}"));
            let mut found = Vec::new();
            outline(&doc, doc.root(), &mut found);
            assert_eq!(found, wanted, "{label}");
        }
    }
}

/// The string value of the document, or the message of its error.
fn text(input: &[u8]) -> Result<String, String> {
    let doc = parse(input, &Options::default()).map_err(|error| error.to_string())?;
    Ok(doc.string_value(doc.root()).into_owned())
}

#[test]
fn aliases_are_accepted() {
    let document = |name: &str, content: &str| declared(name) + "<a>" + content + "</a>";
    let e_acute = Ok("é".to_owned());

    assert_eq!(text(document("Utf-8", "é").as_bytes()), e_acute);
    for (name, big_endian) in [
        ("utf-16", true),
        ("utf-16", false),
        ("Utf-16be", true),
        ("uTF-16le", false),
    ] {
        let bytes = utf16(&document(name, "é"), big_endian, false);
        assert_eq!(text(&bytes), e_acute, "{name}");
    }
    for name in [
        "us-ascii",
        "ascii",
        "US",
        "ansi_x3.4-1968",
        "ansi_x3.4-1986",
        "iso_646.IRV:1991",
        "iso646-us",
        "ISO-IR-6",
        "ibm367",
        "CP367",
        "CSascii",
    ] {
        let plain = document(name, "x");
        assert_eq!(text(plain.as_bytes()), Ok("x".to_owned()), "{name}");
        let high = latin1(&document(name, "é"));
        assert!(text(&high).is_err(), "{name}");
    }
    for name in [
        "iso-8859-1",
        "iso_8859-1",
        "iso_8859-1:1987",
        "ISO-IR-100",
        "LATIN1",
        "L1",
        "ibm819",
        "cp819",
        "CSisoLATIN1",
    ] {
        assert_eq!(text(&latin1(&document(name, "é"))), e_acute, "{name}");
    }
    for name in [
        "Windows-1252",
        "CP1252",
        "cp5348",
        "iso-8859-15",
        "ISO_8859-15",
        "LATIN-9",
        "latin9",
        "csISO885915",
        "L9",
        "ibm923",
        "cp923",
        "iso8859-15",
        "ISO8859_15",
    ] {
        assert_eq!(text(&latin1(&document(name, "é"))), e_acute, "{name}");
    }
}

/// The mappings were read from the JDK parser, which KoSIT uses.
#[test]
fn high_bytes_decode_as_the_reference_parser_does() {
    let high: Vec<u8> = (0x80..=0xFF).collect();
    let decoded = |name: &str| {
        let start = declared(name) + "<a>";
        text(&[start.as_bytes(), &high, b"</a>"].concat()).expect(name)
    };
    let latin: String = (0xA0..=0xFF_u8).map(char::from).collect();
    let windows = "\u{20AC}\u{FFFD}\u{201A}\u{192}\u{201E}\u{2026}\u{2020}\u{2021}\
                   \u{2C6}\u{2030}\u{160}\u{2039}\u{152}\u{FFFD}\u{17D}\u{FFFD}\
                   \u{FFFD}\u{2018}\u{2019}\u{201C}\u{201D}\u{2022}\u{2013}\u{2014}\
                   \u{2DC}\u{2122}\u{161}\u{203A}\u{153}\u{FFFD}\u{17E}\u{178}";
    assert_eq!(decoded("windows-1252"), format!("{windows}{latin}"));

    let controls: String = (0x80..=0x9F_u8).map(char::from).collect();
    let latin9: String = latin
        .chars()
        .map(|c| match c {
            '\u{A4}' => '\u{20AC}',
            '\u{A6}' => '\u{160}',
            '\u{A8}' => '\u{161}',
            '\u{B4}' => '\u{17D}',
            '\u{B8}' => '\u{17E}',
            '\u{BC}' => '\u{152}',
            '\u{BD}' => '\u{153}',
            '\u{BE}' => '\u{178}',
            other => other,
        })
        .collect();
    assert_eq!(decoded("ISO-8859-15"), format!("{controls}{latin9}"));
}

#[track_caller]
fn refused(input: &[u8], position: Option<(u32, u32)>, part: &str) {
    for parse in [parse, parse_resource] {
        match parse(input, &Options::default()).map(|_| "a tree") {
            Err(Error::WellFormedness {
                position: at,
                message,
            }) if message.contains(part)
                && position.is_none_or(|wanted| wanted == (at.line, at.column)) => {}
            other => panic!(
                "{}: wanted {position:?} {part:?}, got {other:?}",
                input.escape_ascii()
            ),
        }
    }
}

#[test]
fn unsupported_encoding_is_refused_by_name() {
    for name in [
        "cswindows1252",
        "ISO885915",
        "windows-1250",
        "Shift_JIS",
        "EUC-JP",
        "FOO",
        "UTF:8",
    ] {
        let declaration = declared(name);
        // The column after the closing quote of the name.
        let at = Some((1, declaration.len() as u32 - 1));
        refused((declaration.clone() + "<a/>").as_bytes(), at, name);
        let high = [declaration.as_bytes(), b"<a>\x80\x80</a>"].concat();
        refused(&high, at, name);
    }
    for (start, name) in [
        (b"\x00\x00\xFE\xFF", "UTF-32"),
        (b"\xFF\xFE\x00\x00", "UTF-32"),
        (b"\x00\x00\x00<", "UCS-4"),
        (b"<\x00\x00\x00", "UCS-4"),
        (b"\x00\x00<\x00", "UCS-4"),
        (b"\x00<\x00\x00", "UCS-4"),
        (b"\x4C\x6F\xA7\x94", "EBCDIC"),
    ] {
        refused(start, Some((1, 1)), name);
        refused(&[&start[..], b"\x00\x00\x00a"].concat(), Some((1, 1)), name);
    }
}

#[test]
fn invalid_bytes_are_located_errors() {
    let ascii = (declared("US-ASCII") + "\n<a>x").into_bytes();
    let ascii = [&ascii[..], b"\xE9</a>"].concat();
    refused(&ascii, Some((2, 5)), "US-ASCII");
    refused(b"<a>\r\n\xC3\xA9\xFF</a>", Some((2, 2)), "UTF-8");
    refused(b"<a>\ncaf\xE9</a>", Some((2, 4)), "UTF-8");
    let utf8 = (declared("UTF-8") + "\r<a>é").into_bytes();
    refused(&[&utf8[..], b"\xC3</a>"].concat(), Some((2, 5)), "UTF-8");

    for big_endian in [true, false] {
        let encoded = |text: &str| utf16(text, big_endian, false);
        for surrogate in [0xD800_u16, 0xDC00] {
            let unit = if big_endian {
                surrogate.to_be_bytes()
            } else {
                surrogate.to_le_bytes()
            };
            let mut bytes = utf16("<a>\r\n😀", big_endian, true);
            bytes.extend(unit);
            refused(&bytes, Some((2, 3)), "UTF-16");
            bytes.extend(encoded("</a>"));
            refused(&bytes, Some((2, 3)), "UTF-16");
        }
        let mut odd = utf16("<a>\n</a>", big_endian, true);
        odd.push(b' ');
        refused(&odd, Some((2, 5)), "UTF-16");

        let replacement = utf16("<a>\u{FFFD}</a>", big_endian, true);
        assert_eq!(text(&replacement), Ok("\u{FFFD}".to_owned()));
    }

    let declaration = |name: &str| declared(name) + "<a/>";
    let end = declared("").len();
    let mut forms = vec![
        (declaration("UTF-8").into_bytes(), end + 5),
        (
            [BOM_UTF8, declaration("UTF-8").as_bytes()].concat(),
            end + 8,
        ),
        (declaration("US-ASCII").into_bytes(), end + 8),
        (declaration("ISO-8859-1").into_bytes(), end + 10),
    ];
    for big_endian in [true, false] {
        for bom in [true, false] {
            let bytes = utf16(&declaration("UTF-16"), big_endian, bom);
            forms.push((bytes, 2 * (end + 6 + usize::from(bom))));
        }
    }
    for (bytes, declaration_end) in forms {
        for length in 0..=declaration_end {
            let found = parse(&bytes[..length], &Options::default()).map(|_| "a tree");
            assert!(found.is_err(), "{}", bytes[..length].escape_ascii());
        }
        assert!(parse(&bytes, &Options::default()).is_ok());
    }
}

#[test]
fn bom_and_declaration_must_agree() {
    let document = |name: &str| declared(name) + "<a/>";
    let after_bom = |name: &str| [BOM_UTF8, document(name).as_bytes()].concat();

    for name in [
        "ISO-8859-1",
        "ISO-8859-15",
        "windows-1252",
        "US-ASCII",
        "UTF-16",
    ] {
        refused(&after_bom(name), None, name);
    }
    for big_endian in [true, false] {
        let other_order = if big_endian { "UTF-16LE" } else { "UTF-16BE" };
        for name in [
            "UTF-8",
            "ISO-8859-1",
            "ISO-8859-15",
            "windows-1252",
            "US-ASCII",
            other_order,
        ] {
            for bom in [true, false] {
                refused(&utf16(&document(name), big_endian, bom), None, name);
            }
        }
        // A UTF-16 byte-order mark before UTF-8 bytes.
        let mark = utf16("", big_endian, true);
        let mixed = [&mark[..], document("UTF-8").as_bytes()].concat();
        refused(&mixed, None, "");

        for undeclared in ["<?xml version='1.0'?><a/>", "<?p?><a/>"] {
            refused(&utf16(undeclared, big_endian, false), None, "declaration");
            assert!(text(&utf16(undeclared, big_endian, true)).is_ok());
        }
        assert!(text(&utf16(&document("UTF-16"), big_endian, true)).is_ok());
    }
    // ASCII-compatible bytes without a mark that name UTF-16.
    for name in ["UTF-16", "UTF-16BE", "UTF-16LE"] {
        refused(document(name).as_bytes(), None, name);
    }
    assert!(text(&after_bom("UTF-8")).is_ok());
    assert!(text(&[BOM_UTF8, b"<a/>"].concat()).is_ok());
}

#[test]
fn size_limit_applies_before_decoding() {
    let limited = |input: &[u8], maximum: usize| {
        let mut options = Options::default();
        options.max_input_bytes = maximum as u32;
        let found = parse(input, &options).map(|_| "a tree");
        let resource = parse_resource(input, &options).map(|_| "a tree");
        assert_eq!(found, resource);
        found
    };
    let over = |maximum: usize| {
        Err(Error::Limit {
            limit: Limit::InputBytes,
            maximum: maximum as u32,
            position: None,
        })
    };

    for input in [
        b"<a/>".to_vec(),
        [BOM_UTF8, b"<a/>"].concat(),
        utf16("<a/>", true, true),
        utf16(&(declared("UTF-16") + "<a/>"), false, false),
        (declared("US-ASCII") + "<a/>").into_bytes(),
        latin1(&(declared("ISO-8859-1") + "<a>é</a>")),
        b"\x00\x00\xFE\xFF<a/>".to_vec(),
    ] {
        let maximum = input.len() - 1;
        assert_eq!(
            limited(&input, maximum),
            over(maximum),
            "{}",
            input.escape_ascii()
        );
    }

    let text = declared("ISO-8859-1") + "<a>éééé</a>";
    let latin = latin1(&text);
    // Three UTF-8 bytes for every two UTF-16 bytes.
    let euros = format!("<a>{}</a>", "€".repeat(20));
    // Three UTF-8 bytes for the one byte of a euro sign.
    let euro = |name: &str, byte: u8| {
        let start = declared(name) + "<a>";
        let bytes = [start.as_bytes(), &[byte; 20], b"</a>"].concat();
        let decoded = bytes.len() + 40;
        (bytes, decoded)
    };
    for (bytes, decoded) in [
        (latin, text.len()),
        euro("windows-1252", 0x80),
        euro("ISO-8859-15", 0xA4),
        (utf16(&euros, true, true), euros.len()),
    ] {
        assert!(bytes.len() < decoded);
        for maximum in [bytes.len(), decoded - 1] {
            assert_eq!(limited(&bytes, maximum), over(maximum));
        }
        assert_eq!(limited(&bytes, decoded), Ok("a tree"));
    }
}

fn files_below(directory: PathBuf, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).expect("readable directory") {
        let entry = entry.expect("readable directory entry");
        let kind = entry.file_type().expect("file type");
        if kind.is_dir() {
            files_below(entry.path(), out);
        } else if kind.is_file() {
            out.push(entry.path());
        }
    }
}

#[test]
fn corpus_iso_8859_1_rule_artefacts_parse() {
    let Some(corpus) = std::env::var_os("NOTAR_CORPUS") else {
        eprintln!("skipped: NOTAR_CORPUS is not set");
        return;
    };
    let mut files = Vec::new();
    for entry in std::fs::read_dir(corpus).expect("readable corpus") {
        let entry = entry.expect("readable directory entry");
        // The W3C suites hold documents with external DTDs, which neither parse mode reads.
        let suite = entry.file_name().to_string_lossy().starts_with("w3c-");
        if !suite && entry.path().is_dir() {
            files_below(entry.path(), &mut files);
        }
    }
    let mut found = 0;
    for path in files {
        let extension = path.extension().and_then(|e| e.to_str());
        if !matches!(extension, Some("sch" | "xsl" | "xsd" | "xml")) {
            continue;
        }
        let bytes = std::fs::read(&path).expect("readable file");
        let head = String::from_utf8_lossy(&bytes[..bytes.len().min(300)]).to_ascii_lowercase();
        if !["\"", "'"]
            .iter()
            .any(|q| head.contains(&format!("encoding={q}iso-8859-1{q}")))
        {
            continue;
        }
        if let Err(error) = parse_resource(&bytes, &Options::default()) {
            panic!("{}: {error}", path.display());
        }
        found += 1;
    }
    eprintln!("{found} ISO-8859-1 files parsed");
    assert!(found > 0, "no file declaring ISO-8859-1 in the corpus");
}
