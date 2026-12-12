//! The node and QName functions of the function library, read from `notar-xml` trees.

use std::sync::Arc;

use notar_xml::NodeKind;

use crate::string_functions::text;
use crate::{Atomic, AtomicType, CallContext, Error, Item, Node, QName, Sequence};

type Call<'d> = Result<Sequence<'d>, Error>;

const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";

/// The node a node function is about: its argument's item, the context item without an
/// argument, `None` for an empty argument.
fn subject<'d>(args: &[Sequence<'d>], cx: &CallContext<'_, 'd>) -> Result<Option<Node<'d>>, Error> {
    let item = match args.first() {
        Some(argument) => argument.first(),
        None => Some(cx.focus.ok_or(Error::NoContextItem)?),
    };
    match item {
        None => Ok(None),
        Some(Item::Node(node)) => Ok(Some(*node)),
        Some(Item::Atomic(_)) => Err(Error::ArgumentType),
    }
}

/// The element an `element()` argument holds.
fn element<'d>(argument: &[Item<'d>]) -> Node<'d> {
    match argument.first() {
        Some(Item::Node(node)) => *node,
        _ => unreachable!("an `element()` argument is converted to an element"),
    }
}

/// The namespace name `prefix` is bound to at `element`.
fn bound_namespace<'d>(element: Node<'d>, prefix: &str) -> Option<&'d str> {
    element
        .document()
        .in_scope_namespaces(element.id())
        .find(|&(bound, _)| bound == prefix)
        .map(|(_, uri)| uri)
}

fn atomic<'d>(value: Atomic) -> Call<'d> {
    Ok(vec![Item::Atomic(value)])
}

fn string<'d>(value: &str) -> Call<'d> {
    atomic(Atomic::String(value.into()))
}

fn uri<'d>(value: &str) -> Call<'d> {
    atomic(Atomic::AnyUri(value.into()))
}

fn optional<'d>(value: Option<Atomic>) -> Call<'d> {
    Ok(value.map(Item::Atomic).into_iter().collect())
}

pub(crate) fn name<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let name = subject(&args, cx)?
        .and_then(|node| node.document().name(node.id()))
        .unwrap_or("");
    string(name)
}

pub(crate) fn local_name<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let name = subject(&args, cx)?
        .and_then(|node| node.document().local_name(node.id()))
        .unwrap_or("");
    string(name)
}

pub(crate) fn namespace_uri<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let namespace = subject(&args, cx)?
        .and_then(|node| node.document().namespace_uri(node.id()))
        .unwrap_or("");
    uri(namespace)
}

pub(crate) fn node_name<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    optional(subject(&args, cx)?.and_then(|node| {
        let document = node.document();
        let local = document.local_name(node.id())?;
        Some(Atomic::QName(QName::new(
            document.prefix(node.id()).unwrap_or(""),
            document.namespace_uri(node.id()),
            local,
        )))
    }))
}

pub(crate) fn root<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    Ok(subject(&args, cx)?
        .and_then(|node| node.at(node.document().root()))
        .map(Item::Node)
        .into_iter()
        .collect())
}

pub(crate) fn document_uri<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let uri = subject(&args, cx)?
        .filter(|node| node.document().kind(node.id()) == NodeKind::Document)
        .and_then(|node| node.document().document_uri());
    optional(uri.map(|uri| Atomic::AnyUri(uri.into())))
}

pub(crate) fn base_uri<'d>(args: Vec<Sequence<'d>>, cx: &mut CallContext<'_, 'd>) -> Call<'d> {
    let Some(node) = subject(&args, cx)? else {
        return Ok(Vec::new());
    };
    let document = node.document();
    // The `xml:base` values from the node outwards, then the document's base URI.
    let mut references = Vec::new();
    let mut at = Some(node.id());
    while let Some(id) = at {
        cx.charge(1)?;
        if document.kind(id) == NodeKind::Element {
            let base = document.attributes(id).find(|&attribute| {
                document.namespace_uri(attribute) == Some(XML_NAMESPACE)
                    && document.local_name(attribute) == Some("base")
            });
            references.extend(base.and_then(|attribute| document.value(attribute)));
        }
        at = document.parent(id);
    }
    let base =
        references
            .iter()
            .rev()
            .fold(document.base_uri().map(str::to_owned), |base, reference| {
                Some(match base {
                    Some(base) => resolve(reference, &base),
                    None => (*reference).to_owned(),
                })
            });
    optional(base.map(|base| Atomic::AnyUri(base.into())))
}

/// The parts of a URI reference, RFC 3986 appendix B.
#[derive(Clone, Copy)]
struct Parts<'a> {
    scheme: Option<&'a str>,
    authority: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
    fragment: Option<&'a str>,
}

impl<'a> Parts<'a> {
    fn of(reference: &'a str) -> Self {
        let (rest, fragment) = match reference.split_once('#') {
            Some((rest, fragment)) => (rest, Some(fragment)),
            None => (reference, None),
        };
        let (rest, query) = match rest.split_once('?') {
            Some((rest, query)) => (rest, Some(query)),
            None => (rest, None),
        };
        let (scheme, rest) = match rest.split_once(':') {
            Some((scheme, after)) if is_scheme(scheme) => (Some(scheme), after),
            _ => (None, rest),
        };
        let (authority, path) = match rest.strip_prefix("//") {
            Some(after) => {
                let end = after.find('/').unwrap_or(after.len());
                (Some(&after[..end]), &after[end..])
            }
            None => (None, rest),
        };
        Self {
            scheme,
            authority,
            path,
            query,
            fragment,
        }
    }

    fn write(&self) -> String {
        let mut out = String::new();
        if let Some(scheme) = self.scheme {
            out.push_str(scheme);
            out.push(':');
        }
        if let Some(authority) = self.authority {
            out.push_str("//");
            out.push_str(authority);
        }
        out.push_str(self.path);
        if let Some(query) = self.query {
            out.push('?');
            out.push_str(query);
        }
        if let Some(fragment) = self.fragment {
            out.push('#');
            out.push_str(fragment);
        }
        out
    }
}

fn is_scheme(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// `reference` resolved against `base` by RFC 3986 section 5.2.2, without fetching anything.
fn resolve(reference: &str, base: &str) -> String {
    let (reference, base) = (Parts::of(reference), Parts::of(base));
    let merged;
    if reference.scheme.is_some() {
        Parts {
            path: &remove_dot_segments(reference.path),
            ..reference
        }
        .write()
    } else if reference.authority.is_some() {
        Parts {
            scheme: base.scheme,
            path: &remove_dot_segments(reference.path),
            ..reference
        }
        .write()
    } else {
        let (path, query) = match reference.path {
            "" => (base.path.to_owned(), reference.query.or(base.query)),
            path if path.starts_with('/') => (remove_dot_segments(path), reference.query),
            path => {
                merged = match (base.authority, base.path) {
                    (Some(_), "") => format!("/{path}"),
                    (_, base_path) => match base_path.rfind('/') {
                        Some(slash) => format!("{}{path}", &base_path[..=slash]),
                        None => path.to_owned(),
                    },
                };
                (remove_dot_segments(&merged), reference.query)
            }
        };
        Parts {
            scheme: base.scheme,
            authority: base.authority,
            path: &path,
            query,
            fragment: reference.fragment,
        }
        .write()
    }
}

/// RFC 3986 section 5.2.4.
fn remove_dot_segments(path: &str) -> String {
    let (mut input, mut output) = (path, String::new());
    let pop = |output: &mut String| match output.rfind('/') {
        Some(slash) => output.truncate(slash),
        None => output.clear(),
    };
    while !input.is_empty() {
        if let Some(rest) = input
            .strip_prefix("../")
            .or_else(|| input.strip_prefix("./"))
        {
            input = rest;
        } else if input.starts_with("/./") {
            input = &input[2..];
        } else if input == "/." {
            input = "/";
        } else if input.starts_with("/../") {
            input = &input[3..];
            pop(&mut output);
        } else if input == "/.." {
            input = "/";
            pop(&mut output);
        } else if input == "." || input == ".." {
            input = "";
        } else {
            let start = usize::from(input.starts_with('/'));
            let end = input[start..]
                .find('/')
                .map_or(input.len(), |at| at + start);
            output.push_str(&input[..end]);
            input = &input[end..];
        }
    }
    output
}

/// The QName a lexical form names, its prefix looked up by `namespaces`.
fn cast_qname(
    lexical: &str,
    namespaces: &dyn Fn(&str) -> Option<Arc<str>>,
) -> Result<Atomic, Error> {
    match Atomic::String(lexical.into()).cast(AtomicType::QName, namespaces) {
        Err(Error::InvalidValue) => Err(Error::InvalidQName),
        other => other,
    }
}

pub(crate) fn qname<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    let namespace: Arc<str> = text(&args[0]).into();
    let name = cast_qname(text(&args[1]), &|_| Some(namespace.clone()));
    // A prefixed name needs a namespace; here that is a malformed argument, not a missing binding.
    atomic(name.map_err(|error| match error {
        Error::UnboundPrefix => Error::InvalidQName,
        error => error,
    })?)
}

pub(crate) fn resolve_qname<'d>(args: Vec<Sequence<'d>>, _: &mut CallContext<'_, 'd>) -> Call<'d> {
    if args[0].is_empty() {
        return Ok(Vec::new());
    }
    let element = element(&args[1]);
    let lookup = |prefix: &str| bound_namespace(element, prefix).map(Arc::from);
    atomic(cast_qname(text(&args[0]), &lookup)?)
}

fn qname_argument<'a>(argument: &'a [Item<'_>]) -> Option<&'a QName> {
    match argument.first() {
        Some(Item::Atomic(Atomic::QName(name))) => Some(name),
        None => None,
        Some(_) => unreachable!("an `xs:QName?` argument is converted to an `xs:QName`"),
    }
}

pub(crate) fn prefix_from_qname<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    optional(
        qname_argument(&args[0])
            .and_then(QName::prefix)
            .map(|prefix| Atomic::String(prefix.into())),
    )
}

pub(crate) fn local_name_from_qname<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    optional(qname_argument(&args[0]).map(|name| Atomic::String(name.local().into())))
}

pub(crate) fn namespace_uri_from_qname<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    optional(
        qname_argument(&args[0]).map(|name| Atomic::AnyUri(name.namespace().unwrap_or("").into())),
    )
}

pub(crate) fn in_scope_prefixes<'d>(
    args: Vec<Sequence<'d>>,
    cx: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    let element = element(&args[0]);
    let mut prefixes = Vec::new();
    for (prefix, _) in element.document().in_scope_namespaces(element.id()) {
        cx.charge(1)?;
        prefixes.push(Item::Atomic(Atomic::String(prefix.into())));
    }
    Ok(prefixes)
}

pub(crate) fn namespace_uri_for_prefix<'d>(
    args: Vec<Sequence<'d>>,
    _: &mut CallContext<'_, 'd>,
) -> Call<'d> {
    let prefix = text(&args[0]);
    let element = element(&args[1]);
    optional(bound_namespace(element, prefix).map(|uri| Atomic::AnyUri(uri.into())))
}
