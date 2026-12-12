//! Loads arbitrary bytes as a schema and validates arbitrary bytes against it. The input is split
//! at the first NUL into the schema, served under one key, and the instance. A refused schema
//! must say why, and each finding must carry a `cvc-` code and a message.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use notar_xsd::{Limits, SchemaSet};

fuzz_target!(|data: &[u8]| {
    let mut parts = data.splitn(2, |&byte| byte == 0);
    let schema = parts.next().unwrap_or_default();
    let instance = parts.next().unwrap_or_default();
    let resolver = |key: &str| (key == "s.xsd").then(|| schema.to_vec());
    let set = match SchemaSet::load("s.xsd", &resolver, &Limits::default()) {
        Ok(set) => set,
        Err(error) => {
            assert!(!error.to_string().is_empty(), "an error with no message");
            return;
        }
    };
    let Ok(document) = notar_xml::parse(instance, &Default::default()) else {
        return;
    };
    for finding in set.validate(&document) {
        assert!(finding.code.starts_with("cvc-"), "{}", finding.code);
        assert!(!finding.message.is_empty(), "{} says nothing", finding.code);
    }
});
