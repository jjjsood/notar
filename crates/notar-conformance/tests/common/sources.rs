//! The construct inventory and the Schematron sources it names, loaded through the source route.
//! Kept apart from `common` so a test binary that includes `common` without `notar-schematron`
//! still compiles.

// Each test binary uses its own part of this module.
#![allow(dead_code)]

use std::sync::Arc;

use notar_schematron::{LoadError, Resolver, Schema};

use crate::common::{Members, member_name, read_xml};

/// The construct inventory: one tab-separated row per construct and artefact.
pub const INVENTORY: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tools/construct-inventory/inventory.txt"
));

/// Loads the Schematron source `name` of `members` through the source route, its includes
/// resolved from `members` too.
pub fn load_schema(members: &Arc<Members>, name: &str) -> Result<Schema, Vec<LoadError>> {
    let included = Arc::clone(members);
    let resolver: Resolver = Arc::new(move |href: &str, base: Option<&str>| {
        let name = member_name(base?, href);
        let found = included.contains_key(&name);
        found.then(|| Arc::new(read_xml(&included, &name).with_base_uri(&name)))
    });
    Schema::load(&read_xml(members, name).with_base_uri(name), &resolver)
}
