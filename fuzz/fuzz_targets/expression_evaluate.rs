//! Compiles arbitrary expression text and evaluates it against a fixed document under a small
//! step budget.
//!
//! A first line `now` is not part of the expression: it supplies the date and the timezone.
#![no_main]
#![forbid(unsafe_code)]

use libfuzzer_sys::fuzz_target;
use notar_xpath::{Atomic, AtomicType, DynamicContext, Error, Item, StaticContext};

const DOCUMENT: &str = r#"<r a="1"><x id="a">1.5</x><x id="b">2020-01-01</x><y><x/>text</y></r>"#;

fn typed(text: &str, target: AtomicType) -> Atomic {
    Atomic::String(text.into())
        .cast(target, &|_| None)
        .expect("a value of the type")
}

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let (now, text) = match text.strip_prefix("now\n") {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let Ok(expression) = StaticContext::default().compile(text) else {
        return;
    };

    let document = notar_xml::parse(DOCUMENT.as_bytes(), &notar_xml::Options::default())
        .expect("the document is well-formed");
    let mut context = DynamicContext::default();
    context.step_budget = 10_000;
    context.context_item = Some(Item::Node(context.add_document(&document)));
    if now {
        let Atomic::DateTime(date_time) = typed("2020-02-29T12:00:00Z", AtomicType::DateTime)
        else {
            unreachable!("cast to xs:dateTime");
        };
        let Atomic::DayTimeDuration(timezone) = typed("PT1H", AtomicType::DayTimeDuration) else {
            unreachable!("cast to xs:dayTimeDuration");
        };
        context.current_date_time = Some(date_time);
        context.implicit_timezone = Some(timezone);
    }

    if let Err(error) = expression.evaluate(&context) {
        assert!(
            error.code().is_some()
                || matches!(error, Error::ClockNotSupplied(_) | Error::DigitLimit),
            "{error:?}\n{text}"
        );
    }
});
