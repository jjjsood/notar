//! Loading a schema set out of archive members.

use std::cell::Cell;

use notar_xsd::{Limits, SchemaSet};

use crate::common::Members;

/// Loads the set whose documents are the members below `root`, and prints its size.
pub fn load(members: &Members, root: &str, schema: &str) -> SchemaSet {
    let documents = Cell::new(0);
    let resolver = |key: &str| {
        documents.set(documents.get() + 1);
        members.get(&format!("{root}{key}")).cloned()
    };
    let set = SchemaSet::load(schema, &resolver, &Limits::default())
        .unwrap_or_else(|e| panic!("{root}: {e}"));
    let components = set.global_elements().count()
        + set.global_types().count()
        + set.global_attributes().count();
    println!(
        "{root}{schema}: {} documents, {components} global components",
        documents.get()
    );
    set
}
