use notar_xml::{Document, Error, Limit, Options, Position, parse, parse_resource};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

fn with(change: impl FnOnce(&mut Options)) -> Options {
    let mut options = Options::default();
    change(&mut options);
    options
}

/// The position of the error with which `input` exceeds `limit` at `maximum`.
#[track_caller]
fn exceeds(input: &[u8], options: &Options, limit: Limit, maximum: u32) -> Option<Position> {
    match parse(input, options).map(|_| "a tree") {
        Err(Error::Limit {
            limit: found,
            maximum: at,
            position,
        }) if (found, at) == (limit, maximum) => position,
        other => panic!("wanted {limit:?} over {maximum}, got {other:?}"),
    }
}

#[track_caller]
fn fits(input: &str, options: &Options) -> Document {
    parse(input.as_bytes(), options).expect(input)
}

#[test]
fn at_and_over_each_limit() {
    let size = with(|o| o.max_input_bytes = "<a>é</a>".len() as u32);
    fits("<a>é</a>", &size);
    exceeds("<a>é </a>".as_bytes(), &size, Limit::InputBytes, 9);

    let depth = with(|o| o.max_depth = 3);
    fits("<a><b><c/></b><b><c></c></b></a>", &depth);
    for input in ["<a><b><c><d/></c></b></a>", "<a><b><c><d></d></c></b></a>"] {
        exceeds(input.as_bytes(), &depth, Limit::Depth, 3);
    }

    // Seven records: element, declaration, attribute, element, merged text, comment, PI.
    let nodes = with(|o| o.max_nodes = 7);
    let seven = "<r a='1' xmlns:p='u'><e/>t&amp;<![CDATA[u]]>v<!--c--><?p?></r>";
    fits(seven, &nodes);
    let elements = "<r><a/><b/><c/><d/><e/><f/></r>";
    fits(elements, &nodes);
    for input in [
        seven.replace("</r>", "<e/></r>"),
        seven.replace("</r>", "t</r>"),
        elements.replace("<f/>", "<f xmlns:p='u'/>"),
    ] {
        exceeds(input.as_bytes(), &nodes, Limit::Nodes, 7);
    }

    let attributes = with(|o| o.max_attributes = 2);
    fits("<a x='' y=''><b xmlns='u' xmlns:p='u'/></a>", &attributes);
    for input in ["<a x='' y='' z=''/>", "<a x='' y='' xmlns:p='u'/>"] {
        exceeds(input.as_bytes(), &attributes, Limit::Attributes, 2);
    }
}

#[test]
fn limit_error_location() {
    let depth = with(|o| o.max_depth = 3);
    let attributes = with(|o| o.max_attributes = 1);
    let nodes = with(|o| o.max_nodes = 3);
    for (input, options, limit, maximum, line, column) in [
        (
            "<a>\n<b>\n😀<c><d/></c></b></a>",
            &depth,
            Limit::Depth,
            3,
            3,
            6,
        ),
        (
            "<a>\n é<b k='é' l=''/></a>",
            &attributes,
            Limit::Attributes,
            1,
            2,
            12,
        ),
        ("<a>\n<é/><b/></a>", &nodes, Limit::Nodes, 3, 2, 5),
        ("<a>\n<é/>text</a>", &nodes, Limit::Nodes, 3, 2, 5),
        ("<a>\n<é/><!--c--></a>", &nodes, Limit::Nodes, 3, 2, 5),
        ("<a>\n<é/><?p?></a>", &nodes, Limit::Nodes, 3, 2, 5),
        ("<a>\n<é k=''/></a>", &nodes, Limit::Nodes, 3, 2, 4),
        ("<a>\n<é xmlns:p='u'/></a>", &nodes, Limit::Nodes, 3, 2, 4),
    ] {
        let position = exceeds(input.as_bytes(), options, limit, maximum);
        assert_eq!(position, Some(Position { line, column }), "{input:?}");
    }

    let shown =
        |input: &str, options: &Options| parse(input.as_bytes(), options).unwrap_err().to_string();
    assert_eq!(
        shown("<a/>", &with(|o| o.max_input_bytes = 3)),
        "input exceeds the limit of 3 bytes"
    );
    assert_eq!(
        shown("<a/>", &with(|o| o.max_depth = 0)),
        "1:1: element nesting exceeds the depth limit of 0"
    );
    assert_eq!(
        shown("<a/>", &with(|o| o.max_nodes = 0)),
        "1:1: document exceeds the node limit of 0"
    );
    assert_eq!(
        shown("<a b=''/>", &with(|o| o.max_attributes = 0)),
        "1:4: element exceeds the attribute limit of 0"
    );
}

#[test]
fn hostile_shapes() {
    let options = Options::default();
    let deep = "<a>".repeat(1_000_000);
    exceeds(deep.as_bytes(), &options, Limit::Depth, 256);

    let attributes: String = (0..100_000).map(|i| format!(" a{i}=''")).collect();
    let wide = format!("<a{attributes}/>");
    exceeds(wide.as_bytes(), &options, Limit::Attributes, 1_024);

    let many = format!("<r>{}</r>", "<a/>".repeat(10_000_000));
    exceeds(many.as_bytes(), &options, Limit::Nodes, 4_000_000);

    let large = vec![b' '; 67_108_865];
    let position = exceeds(&large, &options, Limit::InputBytes, 67_108_864);
    assert_eq!(position, None);
}

#[test]
fn size_checked_first() {
    for input in [&b"\xFF<a/>"[..], b"<!DOCTYPE a><a/>"] {
        let maximum = input.len() as u32 - 1;
        let options = with(|o| o.max_input_bytes = maximum);
        exceeds(input, &options, Limit::InputBytes, maximum);
        let resource = parse_resource(input, &options).map(|_| "a tree");
        assert_eq!(
            resource,
            Err(Error::Limit {
                limit: Limit::InputBytes,
                maximum,
                position: None
            })
        );
    }
}

#[test]
fn raised_limits_deep_tree() {
    let options = with(|o| {
        o.max_depth = 1_000_000;
        o.max_nodes = 1_000_000;
    });
    let input = "<a>".repeat(1_000_000) + &"</a>".repeat(1_000_000);
    let doc = parse(input.as_bytes(), &options).expect("within the raised limits");
    let mut node = doc.root();
    while let Some(child) = doc.children(node).next() {
        node = child;
    }
    let depth = std::iter::successors(doc.parent(node), |&n| doc.parent(n)).count();
    assert_eq!(depth, 1_000_000);
    drop(doc);
}

/// Parses `input` under the default limits within the time budget and returns the namespace of
/// the last attribute of the last element.
#[track_caller]
fn namespace_within_budget(input: String) -> Option<String> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let doc = parse(input.as_bytes(), &Options::default()).expect("within the limits");
        let mut node = doc.root();
        while let Some(child) = doc.children(node).last() {
            node = child;
        }
        let attribute = doc.attributes(node).last().expect("attributes");
        let _ = send.send(doc.namespace_uri(attribute).map(str::to_owned));
    });
    receive
        .recv_timeout(Duration::from_secs(10))
        .expect("parse exceeded the 10 s budget or panicked")
}

#[test]
fn namespace_hostile_shapes() {
    let carrier = |prefix: &str| {
        let attributes: String = (0..1_000).map(|i| format!(" {prefix}:a{i}=''")).collect();
        format!("<x{attributes}/>")
    };

    let mut deep = String::new();
    for level in 0..100 {
        deep += "<e";
        for i in 0..1_000 {
            let name = if (level, i) == (0, 0) {
                "urn:first"
            } else {
                "u"
            };
            deep += &format!(" xmlns:p{level}_{i}='{name}'");
        }
        deep += ">";
    }
    deep += &carrier("p0_0").repeat(100);
    deep += &"</e>".repeat(100);
    assert_eq!(namespace_within_budget(deep).as_deref(), Some("urn:first"));

    let name = "n".repeat(16 * 1024 * 1024);
    let long = format!("<r xmlns:p='{name}'>{}</r>", carrier("p").repeat(50));
    assert!(
        namespace_within_budget(long) == Some(name),
        "wrong namespace"
    );
}
