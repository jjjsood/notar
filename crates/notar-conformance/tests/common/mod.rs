//! Access to the reference data below `$NOTAR_CORPUS`, and what the W3C suite runners share.

// Each test binary uses its own part of this module.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use notar_xml::{Document, NodeId, NodeKind, Options};
use notar_xpath::{
    Atomic, AtomicType, DateTime, Duration, StaticError, StaticErrorKind, UnknownFunction,
};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The directory `NOTAR_CORPUS` names; prints a `skipped:` line when it is unset or empty.
pub fn corpus_root() -> Option<PathBuf> {
    let Some(corpus) = std::env::var_os("NOTAR_CORPUS").filter(|v| !v.is_empty()) else {
        eprintln!("skipped: NOTAR_CORPUS is not set");
        return None;
    };
    Some(PathBuf::from(corpus))
}

/// The checked-in corpus manifest.
pub fn manifest_bytes() -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/corpus/manifest.json");
    fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The manifest hash recordings carry, see [`notar_conformance::manifest_sha256`].
pub fn manifest_sha256() -> String {
    notar_conformance::manifest_sha256(&manifest_bytes()).expect("the manifest is JSON")
}

/// Appends every file below `dir` to `out`, leaving out Git's own `.git` directory.
pub fn files_below(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            if !path.ends_with(".git") {
                files_below(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}

/// SHA-256 of `bytes`, lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Member name to content.
pub type Members = BTreeMap<String, Vec<u8>>;

pub fn manifest_entries() -> Vec<Value> {
    let manifest: Value = serde_json::from_slice(&manifest_bytes()).expect("the manifest is JSON");
    manifest["artefacts"]
        .as_array()
        .expect("the manifest lists artefacts")
        .clone()
}

pub fn field<'a>(entry: &'a Value, name: &str) -> &'a str {
    entry[name]
        .as_str()
        .unwrap_or_else(|| panic!("manifest entry without {name}: {entry}"))
}

/// The manifest entry named `id`.
pub fn entry<'a>(entries: &'a [Value], id: &str) -> &'a Value {
    entries
        .iter()
        .find(|entry| field(entry, "id") == id)
        .unwrap_or_else(|| panic!("the manifest has no {id}"))
}

/// The member globs of the artefacts the construct inventory reads, by manifest id.
pub fn selection() -> BTreeMap<String, Vec<String>> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/construct-inventory/selection.json");
    let selection = fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_slice(&selection).expect("a map of artefacts to member globs")
}

/// Whether `name` matches `pattern`: `**/` is any run of directories, `*` any run of characters
/// within one segment and `?` one of them.
pub fn glob(pattern: &[u8], name: &[u8]) -> bool {
    if let Some(rest) = pattern.strip_prefix(b"**/") {
        return glob(rest, name)
            || (0..name.len()).any(|at| name[at] == b'/' && glob(rest, &name[at + 1..]));
    }
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len())
            .take_while(|&at| at == 0 || name[at - 1] != b'/')
            .any(|at| glob(rest, &name[at..])),
        Some((&expected, rest)) => name.split_first().is_some_and(|(&found, tail)| {
            (expected == found || (expected == b'?' && found != b'/')) && glob(rest, tail)
        }),
    }
}

/// The members of one manifest entry below `corpus`, read after its pinned hash is verified.
pub fn pinned_members(corpus: &Path, entry: &Value) -> Members {
    let (id, pin) = (field(entry, "id"), field(entry, "sha256"));
    let base = corpus.join(id);
    match field(entry, "access") {
        access @ ("direct" | "form") => {
            // A form download has no URL naming its file.
            let name = if access == "form" {
                field(entry, "file")
            } else {
                field(entry, "url").rsplit('/').next().expect("a segment")
            };
            let path = base.join(name);
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{id}: {}: {e}", path.display()));
            let hash = sha256_hex(&bytes);
            assert!(
                hash == pin,
                "{id}: {}: SHA-256 {hash} differs from the pin {pin}",
                path.display()
            );
            if name.ends_with(".zip") {
                zip_members(bytes)
            } else if name.ends_with(".tar.gz") {
                tar_gz_members(&bytes)
            } else {
                panic!("{id}: {name}: unknown archive format")
            }
        }
        "git-commit" => {
            let path = entry["path_in_repo"].as_str().unwrap_or("");
            checkout_members(id, &base.join(path), pin)
        }
        other => panic!("{id}: unknown access {other}"),
    }
}

fn zip_members(bytes: Vec<u8>) -> Members {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).expect("a zip archive");
    let mut members = Members::new();
    for index in 0..archive.len() {
        let mut file = archive.by_index(index).expect("a zip member");
        let name = file.name().expect("a member name").into_owned();
        if !name.ends_with('/') {
            let mut data = Vec::new();
            file.read_to_end(&mut data).expect("member content");
            members.insert(name, data);
        }
    }
    members
}

fn tar_gz_members(bytes: &[u8]) -> Members {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut members = Members::new();
    for entry in archive.entries().expect("a tar archive") {
        let mut entry = entry.expect("a tar member");
        if entry.header().entry_type().is_file() {
            let path = entry.path().expect("a member path");
            let name = path.to_str().expect("a UTF-8 member name").to_owned();
            let mut data = Vec::new();
            entry.read_to_end(&mut data).expect("member content");
            members.insert(name, data);
        }
    }
    members
}

/// The files below a checked-out directory, pinned by the SHA-256 over one
/// `<hex SHA-256>  <relative path>` line per file, paths sorted bytewise.
fn checkout_members(id: &str, dir: &Path, pin: &str) -> Members {
    assert!(dir.is_dir(), "{id}: {}: no such directory", dir.display());
    let mut files = Vec::new();
    files_below(dir, &mut files);
    let members: Members = files
        .iter()
        .map(|path| {
            let name = path.strip_prefix(dir).expect("a file below the directory");
            let name: Vec<&str> = name
                .components()
                .map(|part| part.as_os_str().to_str().expect("a UTF-8 file name"))
                .collect();
            let name = name.join("/");
            let data = fs::read(path).unwrap_or_else(|e| panic!("{id}: {}: {e}", path.display()));
            (name, data)
        })
        .collect();
    let listing: String = members
        .iter()
        .map(|(name, data)| format!("{}  {name}\n", sha256_hex(data)))
        .collect();
    let hash = sha256_hex(listing.as_bytes());
    assert!(
        hash == pin,
        "{id}: {}: tree hash {hash} differs from the pin {pin}",
        dir.display()
    );
    members
}

/// A stylesheet of the pinned selection.
pub struct PinnedStylesheet {
    /// `<artefact id>/<member>`.
    pub key: String,
    pub member: String,
    /// The members of the stylesheet's own directory, itself included.
    pub directory: Members,
}

/// The 13 stylesheets the `.xsl` and `.xslt` globs of the selection name below `corpus`.
pub fn pinned_stylesheets(corpus: &Path) -> Vec<PinnedStylesheet> {
    let entries = manifest_entries();
    let mut stylesheets = Vec::new();
    for (id, globs) in &selection() {
        let globs: Vec<&String> = globs
            .iter()
            .filter(|g| g.ends_with(".xsl") || g.ends_with(".xslt"))
            .collect();
        if globs.is_empty() {
            continue;
        }
        let members = pinned_members(corpus, entry(&entries, id));
        for member in members.keys() {
            if !globs.iter().any(|g| glob(g.as_bytes(), member.as_bytes())) {
                continue;
            }
            stylesheets.push(pinned_stylesheet(id, &members, member));
        }
    }
    assert_eq!(stylesheets.len(), 13);
    stylesheets
}

/// The stylesheet `member` of the artefact `id` whose `members` are given, with the members of
/// its own directory.
pub fn pinned_stylesheet(id: &str, members: &Members, member: &str) -> PinnedStylesheet {
    let beside = members
        .iter()
        .filter(|(name, _)| directory_of(name) == directory_of(member));
    PinnedStylesheet {
        key: format!("{id}/{member}"),
        member: member.to_owned(),
        directory: beside.map(|(n, b)| (n.clone(), b.clone())).collect(),
    }
}

/// Every XML member of the test corpora below `corpus`, named `<artefact id>/<member>`.
pub fn corpus_documents(corpus: &Path) -> Members {
    let mut documents = Members::new();
    for entry in manifest_entries() {
        if entry["kind"] != "test corpus" {
            continue;
        }
        for (member, bytes) in pinned_members(corpus, &entry) {
            if member.ends_with(".xml") {
                documents.insert(format!("{}/{member}", field(&entry, "id")), bytes);
            }
        }
    }
    documents
}

/// The directory part of the member `name`, empty at the root.
pub fn directory_of(name: &str) -> &str {
    name.rsplit_once('/').map_or("", |(directory, _)| directory)
}

/// The namespace of the QT3 catalog and its test sets.
pub const QT3: &str = "http://www.w3.org/2010/09/qt-fots-catalog";

/// The child elements of `node` named `name` in the catalog namespace `namespace`.
pub fn children<'a>(
    document: &'a Document,
    node: NodeId,
    namespace: &'a str,
    name: &'a str,
) -> impl Iterator<Item = NodeId> + 'a {
    document.children(node).filter(move |&child| {
        document.namespace_uri(child) == Some(namespace) && document.local_name(child) == Some(name)
    })
}

pub fn attribute<'a>(document: &'a Document, element: NodeId, name: &str) -> Option<&'a str> {
    document
        .attributes(element)
        .find(|&a| document.namespace_uri(a).is_none() && document.local_name(a) == Some(name))
        .and_then(|a| document.value(a))
}

/// Whether a `spec` dependency admits XPath 3.1.
pub fn spec_admits_xpath_31(document: &Document, dependency: NodeId) -> bool {
    let named = attribute(document, dependency, "value")
        .expect("a dependency value")
        .split_whitespace()
        .any(|v| matches!(v, "XP31" | "XP31+" | "XP30+" | "XP20+" | "XP10+"));
    named != (attribute(document, dependency, "satisfied") == Some("false"))
}

/// Whether the `dependency` children of a test set or case admit XPath 3.1.
pub fn admits_xpath_31(document: &Document, node: NodeId) -> bool {
    children(document, node, QT3, "dependency")
        .filter(|&d| attribute(document, d, "type") == Some("spec"))
        .all(|d| spec_admits_xpath_31(document, d))
}

pub fn element_child(document: &Document, node: NodeId) -> NodeId {
    document
        .children(node)
        .find(|&child| document.kind(child) == NodeKind::Element)
        .expect("an element child")
}

/// The bytes of the member `name`.
pub fn member<'a>(members: &'a Members, name: &str) -> &'a [u8] {
    members
        .get(name)
        .unwrap_or_else(|| panic!("no member {name}"))
}

pub fn read_xml(members: &Members, name: &str) -> Document {
    notar_xml::parse_resource(member(members, name), &Options::default())
        .unwrap_or_else(|e| panic!("{name}: {e}"))
}

/// The member name of `relative` as written in the member `from`.
pub fn member_name(from: &str, relative: &str) -> String {
    let mut parts: Vec<&str> = from.split('/').collect();
    parts.pop();
    for part in relative.split('/') {
        if part == ".." {
            parts.pop();
        } else {
            parts.push(part);
        }
    }
    parts.join("/")
}

/// The text of `element` of the member `file`: the member its `file` attribute names, else its
/// content.
pub fn text_of(members: &Members, file: &str, document: &Document, element: NodeId) -> String {
    match attribute(document, element, "file") {
        Some(external) => {
            let name = member_name(file, external);
            String::from_utf8(member(members, &name).to_vec())
                .unwrap_or_else(|e| panic!("{name}: {e}"))
        }
        None => document.string_value(element).into_owned(),
    }
}

/// Panics naming the first test whose line differs from the skip list `tests/data/<name>`.
pub fn assert_skip_list(name: &str, computed: &str) {
    let checked_in = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    let expected = fs::read_to_string(&checked_in).unwrap_or_default();
    if computed == expected {
        return;
    }
    let written = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::write(&written, computed).unwrap_or_else(|e| panic!("{}: {e}", written.display()));
    let old: BTreeSet<&str> = expected.lines().collect();
    let new: BTreeSet<&str> = computed.lines().collect();
    let first = old.symmetric_difference(&new).next();
    let id = first.and_then(|line| line.split('\t').next());
    panic!(
        "{} differs, first at {}; computed list written to {}",
        checked_in.display(),
        id.unwrap_or("the line order"),
        written.display()
    );
}

/// An element of the catalog or of a test-set file.
#[derive(Clone, Copy)]
pub struct Element<'a> {
    pub members: &'a Members,
    /// The member holding the element.
    pub file: &'a str,
    pub document: &'a Document,
    pub node: NodeId,
}

impl<'a> Element<'a> {
    /// The document element of `document`, which is the member `file`.
    pub fn root(members: &'a Members, file: &'a str, document: &'a Document) -> Self {
        Self {
            members,
            file,
            document,
            node: element_child(document, document.root()),
        }
    }

    pub fn name(self) -> &'a str {
        self.document
            .local_name(self.node)
            .expect("an element name")
    }

    pub fn attribute(self, name: &str) -> Option<&'a str> {
        attribute(self.document, self.node, name)
    }

    /// The child elements named `name` in the namespace of this element.
    pub fn named(self, name: &'static str) -> impl Iterator<Item = Element<'a>> {
        let namespace = self.document.namespace_uri(self.node).unwrap_or_default();
        children(self.document, self.node, namespace, name)
            .map(move |node| Element { node, ..self })
    }

    /// The content, or that of the member the `file` attribute names.
    pub fn text(self) -> String {
        text_of(self.members, self.file, self.document, self.node)
    }

    /// All child elements.
    pub fn elements(self) -> impl Iterator<Item = Element<'a>> {
        self.document
            .children(self.node)
            .filter(move |&child| self.document.kind(child) == NodeKind::Element)
            .map(move |node| Element { node, ..self })
    }
}

/// What a test case gives.
#[derive(Debug, PartialEq)]
pub enum Verdict {
    Pass,
    /// What was expected, and what came instead.
    Fail(String),
    /// Why the outcome cannot be judged.
    Skip(String),
}

/// Whether `assertion` accepts an error.
pub fn expects_error(assertion: Element) -> bool {
    assertion.name() == "error" || assertion.elements().any(expects_error)
}

/// The verdict of `any-of`, or with `all` of `all-of`, over the verdicts of its children;
/// `None` when no child decides it and none is skipped.
pub fn combine(all: bool, verdicts: Vec<Verdict>) -> Option<Verdict> {
    let decisive = |v: &Verdict| match v {
        Verdict::Pass => !all,
        Verdict::Fail(_) => all,
        Verdict::Skip(_) => false,
    };
    let at = verdicts
        .iter()
        .position(decisive)
        .or_else(|| verdicts.iter().position(|v| matches!(v, Verdict::Skip(_))))?;
    verdicts.into_iter().nth(at)
}

const ERRORS: &str = "http://www.w3.org/2005/xqt-errors";

/// Whether the `error` assertion for `code` accepts an error raised with the local name
/// `raised`. An error without a spec code is a limit of the engine and matches nothing.
pub fn error_matches(code: &str, raised: Option<&str>) -> bool {
    let local = code
        .strip_prefix("Q{")
        .and_then(|rest| rest.strip_prefix(ERRORS)?.strip_prefix('}'))
        .unwrap_or(code);
    raised.is_some_and(|raised| code == "*" || raised == local)
}

/// `text` with its runs of XML whitespace collapsed to one space, and none at the ends.
pub fn normalize_space(text: &str) -> String {
    let words = text.split([' ', '\t', '\n', '\r']);
    words
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The current date and time and the implicit timezone the suites are run with.
pub fn fixed_clock() -> (DateTime, Duration) {
    let value = |text: &str, target| {
        Atomic::String(text.into())
            .cast(target, &|_| None)
            .expect("a literal of its type")
    };
    let now = value("2026-03-15T10:30:00-05:00", AtomicType::DateTime);
    let Atomic::DateTime(now) = now else {
        unreachable!("a cast gives its target type")
    };
    let zone = value("-PT5H", AtomicType::DayTimeDuration);
    let Atomic::DayTimeDuration(zone) = zone else {
        unreachable!("a cast gives its target type")
    };
    (now, zone)
}

/// The skip reason of an expression that needs what the engine does not have.
pub fn unimplemented(error: &StaticError) -> Option<String> {
    match error.kind() {
        StaticErrorKind::Unsupported(_) | StaticErrorKind::NamespaceAxis => Some(error.to_string()),
        StaticErrorKind::UnknownFunction(function) => {
            let UnknownFunction {
                namespace,
                local,
                arity,
            } = &**function;
            let namespace = namespace.as_deref().unwrap_or_default();
            Some(format!("needs function Q{{{namespace}}}{local}#{arity}"))
        }
        _ => None,
    }
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Appends one rendering of `node` that equal trees share: names with their namespace, written
/// with or without `prefixes`, and attributes sorted.
pub fn render_node(document: &Document, node: NodeId, prefixes: bool, out: &mut String) {
    let name = || {
        let written = if prefixes {
            document.name(node)
        } else {
            document.local_name(node)
        };
        let namespace = document.namespace_uri(node).unwrap_or_default();
        format!("{{{namespace}}}{}", written.expect("a named node"))
    };
    let value = || escape(document.value(node).expect("a node with a value"));
    match document.kind(node) {
        NodeKind::Document => {
            for child in document.children(node) {
                render_node(document, child, prefixes, out);
            }
        }
        NodeKind::Element => {
            let mut attributes: Vec<String> = document
                .attributes(node)
                .map(|attribute| {
                    let mut rendered = String::new();
                    render_node(document, attribute, prefixes, &mut rendered);
                    rendered
                })
                .collect();
            attributes.sort();
            *out += &format!("<{}{}>", name(), attributes.concat());
            for child in document.children(node) {
                render_node(document, child, prefixes, out);
            }
            *out += &format!("</{}>", name());
        }
        NodeKind::Attribute => *out += &format!(" {}=\"{}\"", name(), value()),
        NodeKind::Text => *out += &value(),
        NodeKind::Comment => *out += &format!("<!--{}-->", value()),
        NodeKind::ProcessingInstruction => {
            let target = document.name(node).expect("a target");
            *out += &format!("<?{target} {}?>", value());
        }
        NodeKind::NamespaceDeclaration => unreachable!("no node of the data model"),
    }
}

/// The rendering of an expected XML fragment.
pub fn expected_xml(text: &str, prefixes: bool) -> String {
    let mut body = text.trim_end_matches(['\r', '\n']);
    if body.starts_with("<?xml ") {
        // The white space after the declaration is no part of the document.
        let (_, rest) = body.split_once("?>").expect("a closed XML declaration");
        body = rest.trim_start_matches([' ', '\t', '\r', '\n']);
    }
    let wrapped = format!("<fragment>{body}</fragment>");
    let document = notar_xml::parse(wrapped.as_bytes(), &Options::default())
        .unwrap_or_else(|e| panic!("{body}: {e}"));
    let mut out = String::new();
    for child in document.children(element_child(&document, document.root())) {
        render_node(&document, child, prefixes, &mut out);
    }
    out
}

/// The name and file of every test set `list` names, one per line, in its order.
pub fn enabled_sets<'a>(catalog: Element<'a>, list: &'a str) -> Vec<(&'a str, &'a str)> {
    list.lines()
        .map(|name| {
            let set = catalog
                .named("test-set")
                .find(|set| set.attribute("name") == Some(name))
                .unwrap_or_else(|| panic!("catalog.xml has no test set {name}"));
            (name, set.attribute("file").expect("a test set file"))
        })
        .collect()
}

/// The environment of `case`: its own, or the one its `ref` names in the test set, else in the
/// catalog.
pub fn environment<'a>(
    catalog: Element<'a>,
    set: Element<'a>,
    case: Element<'a>,
) -> Option<Element<'a>> {
    let own = case.named("environment").next()?;
    let Some(name) = own.attribute("ref") else {
        return Some(own);
    };
    let found = [set, catalog]
        .into_iter()
        .flat_map(|scope| scope.named("environment"))
        .find(|environment| environment.attribute("name") == Some(name));
    Some(found.unwrap_or_else(|| panic!("{}: no environment {name}", set.file)))
}

/// An error an expression or stylesheet was refused or stopped with.
pub struct Raised {
    /// The local name of the spec's error code.
    pub code: Option<&'static str>,
    pub message: String,
}

/// An assertion as written, for a failure message.
pub fn wanted(assertion: Element) -> String {
    let name = assertion.name();
    if matches!(name, "any-of" | "all-of") {
        let children: Vec<String> = assertion.elements().map(wanted).collect();
        return format!("{name}({})", children.join(", "));
    }
    match assertion.attribute("code") {
        Some(code) => format!("{name} {code}"),
        None => format!("{name} {:?}", assertion.text()),
    }
}

/// Runs every test case of the test sets `list` names, in its order and by case name, and
/// panics when one fails or when the skipped ones differ from the list `tests/data/<skipped>`.
pub fn run_suite(
    members: &Members,
    list: &str,
    skipped: &str,
    mut verdict: impl FnMut(Element, Element, Element) -> Verdict,
) {
    let document = read_xml(members, "catalog.xml");
    let catalog = Element::root(members, "catalog.xml", &document);

    // The skip list names a test case by its name alone.
    let mut names = BTreeSet::new();
    let mut reasons = BTreeMap::<String, u32>::new();
    let mut skip_list = String::new();
    let mut failures = Vec::new();
    for (set_name, file) in enabled_sets(catalog, list) {
        let document = read_xml(members, file);
        let set = Element::root(members, file, &document);
        let case_name =
            |case: &Element| case.attribute("name").expect("a test case name").to_owned();
        let mut cases: Vec<Element> = set.named("test-case").collect();
        cases.sort_by_cached_key(case_name);
        let (mut passed, mut failed, mut skips) = (0, 0, 0);
        for case in cases {
            let name = case_name(&case);
            assert!(names.insert(name.clone()), "{name}: twice");
            match verdict(catalog, set, case) {
                Verdict::Pass => passed += 1,
                Verdict::Fail(failure) => {
                    failed += 1;
                    failures.push(format!("{set_name} {name}: {failure}"));
                }
                Verdict::Skip(reason) => {
                    skips += 1;
                    skip_list += &format!("{name}\t{reason}\n");
                    *reasons.entry(reason).or_default() += 1;
                }
            }
        }
        let run = passed + failed;
        println!("{set_name}: {run} run, {passed} passed, {skips} skipped");
    }
    for (reason, count) in &reasons {
        println!("skipped {count}: {reason}");
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_skip_list(skipped, &skip_list);
}
