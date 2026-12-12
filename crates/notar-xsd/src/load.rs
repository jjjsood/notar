//! The documents of a set: the entry and everything it includes or imports.

use std::collections::BTreeMap;

use notar_xml::Position;

use crate::read::{Schema, read};
use crate::{ErrorKind, Limit, Limits, LoadError};

pub(crate) fn load(
    entry: &str,
    resolver: &dyn Fn(&str) -> Option<Vec<u8>>,
    limits: &Limits,
) -> Result<Vec<Schema>, LoadError> {
    let error = |document: &str, position: Option<Position>, kind| LoadError {
        kind,
        document: document.to_owned(),
        position,
    };
    let Some(entry_key) = join(entry, "") else {
        return Err(error(entry, None, ErrorKind::Location(entry.to_owned())));
    };
    let mut components = 0;
    // `from` and `position` name the reference to `key`, `count` the documents loaded before it.
    let mut fetch = |key: &str, from: &str, position, count: usize| {
        let maximum = limits.max_documents;
        if count >= maximum as usize {
            let limit = Limit::Documents;
            return Err(error(from, position, ErrorKind::Limit { limit, maximum }));
        }
        let bytes = resolver(key)
            .ok_or_else(|| error(from, position, ErrorKind::Missing(key.to_owned())))?;
        read(key, &bytes, limits, &mut components)
    };

    let mut schemas = vec![fetch(&entry_key, &entry_key, None, 0)?];
    let mut keys = BTreeMap::from([(entry_key, 0)]);
    let mut next = 0;
    while next < schemas.len() {
        let from = schemas[next].key.clone();
        for link in std::mem::take(&mut schemas[next].links) {
            let Some((location, position)) = link.location else {
                continue;
            };
            let Some(key) = join(&location, &from) else {
                return Err(error(&from, position, ErrorKind::Location(location)));
            };
            let found = match keys.get(&key) {
                Some(&found) => found,
                None => {
                    let count = schemas.len();
                    schemas.push(fetch(&key, &from, position, count)?);
                    keys.insert(key.clone(), count);
                    count
                }
            };
            let expected = if link.include {
                &schemas[next].target
            } else {
                &link.namespace
            };
            let target = &schemas[found].target;
            if target != expected {
                let kind = if link.include && target.is_none() {
                    ErrorKind::Chameleon(key)
                } else {
                    let constraint = if link.include {
                        "src-include.2.1"
                    } else if link.namespace.is_some() {
                        "src-import.3.1"
                    } else {
                        "src-import.3.2"
                    };
                    let detail = format!(
                        "{key} has the target namespace {}, not {}",
                        target.as_deref().unwrap_or("none"),
                        expected.as_deref().unwrap_or("none")
                    );
                    ErrorKind::Constraint { constraint, detail }
                };
                return Err(error(&from, link.position, kind));
            }
        }
        next += 1;
    }
    Ok(schemas)
}

/// The key `href` names from the document `base`; `None` for an absolute path, a URI with a
/// scheme and a path that climbs above the root.
fn join(href: &str, base: &str) -> Option<String> {
    let first = href.split('/').next().unwrap_or_default();
    if href.starts_with('/') || first.contains(':') {
        return None;
    }
    let mut path: Vec<&str> = base.split('/').collect();
    path.pop();
    for segment in href.split('/') {
        match segment {
            "." => {}
            ".." => {
                path.pop()?;
            }
            _ => path.push(segment),
        }
    }
    Some(path.join("/"))
}
