//! A pinned XSLT stylesheet compiled and run as the recorder runs it: the oracle the compiled
//! route is compared by.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notar_xml::{Document, Options};
use notar_xslt::{Resolver, RunOptions, Stylesheet};

use crate::common::{
    Members, PinnedStylesheet, directory_of, fixed_clock, member, member_name, read_xml,
};

/// Serves `document()` of a stylesheet whose base URI is its member name: an href naming a member
/// in the stylesheet's own directory, parsed once.
pub fn resolver(members: Members) -> Resolver {
    let parsed = Mutex::new(BTreeMap::<String, Arc<Document>>::new());
    Arc::new(move |href: &str, base: Option<&str>| {
        let name = member_name(base?, href);
        if directory_of(&name) != directory_of(base?) || !members.contains_key(&name) {
            return None;
        }
        let mut parsed = parsed.lock().expect("a parse does not panic");
        let tree = parsed
            .entry(name)
            .or_insert_with_key(|name| Arc::new(read_xml(&members, name)));
        Some(Arc::clone(tree))
    })
}

/// The options of the recorder's run: no parameter.
pub fn options(resolver: &Resolver) -> RunOptions {
    let (now, zone) = fixed_clock();
    let mut options = RunOptions::default();
    options.current_date_time = Some(now);
    options.implicit_timezone = Some(zone);
    options.resolver = Some(Arc::clone(resolver));
    options
}

/// The compiled stylesheet and the time the compilation took.
pub fn compiled(pinned: &PinnedStylesheet) -> (Stylesheet, Duration) {
    let document = read_xml(&pinned.directory, &pinned.member);
    let started = Instant::now();
    let mut stylesheet = Stylesheet::compile(&document)
        .unwrap_or_else(|errors| panic!("{}: {errors:?}", pinned.key));
    let took = started.elapsed();
    stylesheet.base_uri = Some(pinned.member.clone());
    (stylesheet, took)
}

/// The input tree of the document `key`, which is its base URI. The recorder's input has no
/// document URI: its SVRL holds an empty `document-uri(/)`.
pub fn input(documents: &Members, key: &str) -> Result<Document, notar_xml::Error> {
    let parsed = notar_xml::parse(member(documents, key), &Options::default())?;
    Ok(parsed.with_base_uri(key))
}
