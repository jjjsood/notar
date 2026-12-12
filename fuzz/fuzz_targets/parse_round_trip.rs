//! Parses arbitrary bytes under tight limits; a tree must survive serialize-then-reparse.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use notar_xml::{Options, parse, serialize};

fuzz_target!(|data: &[u8]| {
    let mut options = Options::default();
    options.max_input_bytes = 512 * 1024;
    options.max_depth = 32;
    options.max_nodes = 20_000;
    options.max_attributes = 16;
    let Ok(doc) = parse(data, &options) else {
        return;
    };
    let text = serialize(&doc);
    // Escaping makes the output up to six times as long as the input.
    options.max_input_bytes = Options::default().max_input_bytes;
    let reparsed = parse(text.as_bytes(), &options)
        .unwrap_or_else(|error| panic!("the output does not parse: {error}\n{text}"));
    assert!(reparsed == doc, "the output parses to another tree\n{text}");
});
