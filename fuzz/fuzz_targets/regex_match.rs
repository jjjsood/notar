//! Runs the regex functions over arbitrary pattern, flags and input under a small step budget.
//!
//! The text is split at its first two newlines into pattern, flags and input. The three values
//! are variables, so no pattern is checked while compiling.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use notar_xpath::{Atomic, DynamicContext, Item, StaticContext};

const CALLS: [&str; 3] = [
    "fn:matches($input, $pattern, $flags)",
    "fn:tokenize($input, $pattern, $flags)",
    "fn:replace($input, $pattern, '[$1]', $flags)",
];

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let mut parts = text.splitn(3, '\n');
    let values = [
        ("pattern", parts.next().unwrap_or_default()),
        ("flags", parts.next().unwrap_or_default()),
        ("input", parts.next().unwrap_or_default()),
    ];

    let mut static_context = StaticContext::default();
    let mut dynamic_context = DynamicContext::default();
    dynamic_context.step_budget = 100_000;
    for (name, value) in values {
        static_context.declare_variable(None, name);
        dynamic_context.bind(None, name, vec![Item::Atomic(Atomic::String(value.into()))]);
    }

    for call in CALLS {
        let expression = static_context
            .compile(call)
            .unwrap_or_else(|error| panic!("{call} does not compile: {error}"));
        if let Err(error) = expression.evaluate(&dynamic_context) {
            assert!(
                matches!(
                    error.code(),
                    Some("FORX0001" | "FORX0002" | "FORX0003" | "XPDY0130")
                ),
                "{call} ended with {error:?}\n{text}"
            );
        }
    }
});
