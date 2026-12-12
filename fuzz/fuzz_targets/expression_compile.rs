//! Compiles arbitrary text as an XPath expression. An error must carry a span inside the text on
//! character boundaries and a message, and a code unless it is an unsupported construct, the depth
//! limit or a digit-limit literal.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use notar_xpath::{Error, MAX_DEPTH, StaticContext, StaticErrorKind};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let mut context = StaticContext::default();
    context.max_depth = MAX_DEPTH;
    let Err(error) = context.compile(text) else {
        return;
    };
    let span = error.span();
    assert!(
        text.get(span.start..span.end).is_some(),
        "span {span:?} lies outside the text or off a char boundary: {error}\n{text}"
    );
    assert!(
        error.code().is_some()
            || matches!(
                error.kind(),
                StaticErrorKind::Unsupported(_)
                    | StaticErrorKind::DepthLimit
                    | StaticErrorKind::Literal(Error::DigitLimit)
            ),
        "an error with no code: {error}\n{text}"
    );
    assert!(
        !error.to_string().is_empty(),
        "an error with no message\n{text}"
    );
});
