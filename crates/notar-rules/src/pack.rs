//! A rule pack: unchanged artefact files and the `manifest.xml` that lists them.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use notar_schematron::{LoadError, LoadErrorKind, Schema};
use notar_xml::{Document, NodeId, Options};
use notar_xpath::{
    Argument, Axis, EQName, Expr, ExprKind, KeySpecifier, NameTest, NodeTestKind, PostfixKind,
};
use notar_xslt::{CompileError, ErrorKind, Resolver, Stylesheet};
use sha2::{Digest, Sha256};

use crate::read::{
    Content, attribute, defective, engine_gap, find_attribute, local, root_element, unparsed,
};
use crate::{
    Cause, Date, Error, Messages, REPORT_ELEMENTS, REPORT_NAMESPACE, Scenario, ScenarioSet,
};

const MANIFEST: &str = "manifest.xml";
const XSD: &str = "http://www.w3.org/2001/XMLSchema";
const SCHEMATRON: &str = "http://purl.oclc.org/dsdl/schematron";

/// What a pack says about itself.
#[derive(Debug)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    /// The pack family: versions of one family differ only in their validity period.
    pub family: String,
    /// Where the artefacts were published.
    pub source_url: String,
    /// SHA-256 of what `source_url` serves, lowercase hex.
    pub source_sha256: String,
    /// The first day the rules apply.
    pub valid_from: Date,
    /// The last day the rules apply; `None` for an open end.
    pub valid_until: Option<Date>,
    /// SPDX expression.
    pub licence: String,
    /// (SPDX identifier, pack-relative path) of each licence text.
    pub licence_texts: Vec<(String, String)>,
    /// Pack-relative paths of the notice files.
    pub notices: Vec<String>,
    /// Pack-relative path of the scenario file.
    pub scenario_file: String,
    pub scenario_origin: Origin,
    /// Pack-relative path of the business-term mapping, for a pack that has one.
    pub terms_file: Option<String>,
    /// Pack-relative path of the English message templates, for a pack that has them.
    pub messages_file: Option<String>,
    /// Pack-relative path of the pack's own German message texts, for a pack that has them.
    pub german_file: Option<String>,
    /// Every file of the pack but the manifest itself.
    pub files: Vec<PackFile>,
}

/// Who wrote the scenario file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The publisher of the artefacts; the file is unchanged.
    Published,
    /// Notar.
    Notar,
}

/// One `file` entry of a manifest.
#[derive(Debug)]
pub struct PackFile {
    pub path: String,
    /// SHA-256 of the content, lowercase hex.
    pub sha256: String,
    /// An XML data file, which `document()` may read.
    pub data: bool,
}

/// A loaded rule pack: its scenarios, and the schemas, compiled stylesheets and compiled
/// Schematron sources they validate with.
#[derive(Debug)]
pub struct Pack {
    manifest: Manifest,
    scenarios: ScenarioSet,
    stylesheets: BTreeMap<String, Stylesheet>,
    schematrons: BTreeMap<String, Schema>,
    /// Per artefact location and rule id, the BT/BG identifiers the rule's text names.
    terms: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    german: Option<Messages>,
    schemas: BTreeMap<String, Vec<u8>>,
    /// By the key of the schema a scenario names.
    #[cfg(feature = "xsd")]
    schema_sets: BTreeMap<String, notar_xsd::SchemaSet>,
    data: Arc<BTreeMap<String, Arc<Document>>>,
}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Pack>();
};

impl Pack {
    /// Loads `files`, given as (pack-relative path, content), one of them `manifest.xml`.
    ///
    /// # Errors
    ///
    /// [`Error::Pack`] for a manifest that is not read, a file that is absent, unlisted or not
    /// well-formed, a scenario file that is refused, a stylesheet or Schematron source that does
    /// not compile or load, and a schema location, or an include or import of a schema, that
    /// names no file of the pack. With the `xsd` feature also for a schema set that does not load
    /// and a scenario that names more than one schema.
    ///
    /// The cause is [`Cause::Checksum`] for a file that differs from its SHA-256 in the manifest,
    /// [`Cause::Unsupported`] for a construct the engine lacks, in a stylesheet or in a Schematron
    /// source or a file it includes, and [`Cause::Content`] for an `acceptMatch` that addresses a
    /// part of the report outside [`REPORT_ELEMENTS`] and for a Schematron `include` that names
    /// no file of the pack.
    pub fn load(files: &[(&str, &[u8])]) -> Result<Self, Error> {
        let mut given = BTreeMap::new();
        for &(path, bytes) in files {
            if given.insert(path, bytes).is_some() {
                return Err(refused(path, content("the file is given twice")));
            }
        }
        let bytes = |path: &str| {
            let found = given.get(path).copied();
            found.ok_or_else(|| refused(path, Cause::Missing))
        };
        let manifest =
            Manifest::read(bytes(MANIFEST)?).map_err(|error| in_file(MANIFEST, error))?;

        let listed: BTreeSet<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
        for path in &listed {
            bytes(path)?;
        }
        if let Some(path) = given
            .keys()
            .find(|&&path| path != MANIFEST && !listed.contains(path))
        {
            return Err(refused(path, Cause::Unlisted));
        }
        let texts = manifest.licence_texts.iter().map(|(_, file)| file);
        for path in texts
            .chain(&manifest.notices)
            .chain([&manifest.scenario_file])
            .chain(&manifest.terms_file)
            .chain(&manifest.messages_file)
            .chain(&manifest.german_file)
        {
            if !listed.contains(path.as_str()) {
                return Err(refused(path, Cause::Missing));
            }
        }
        for file in &manifest.files {
            if hex(&Sha256::digest(bytes(&file.path)?)) != file.sha256 {
                return Err(refused(&file.path, Cause::Checksum));
            }
        }

        let scenario_file = &manifest.scenario_file;
        let scenarios = ScenarioSet::read(bytes(scenario_file)?)
            .map_err(|error| in_file(scenario_file, error))?;
        for scenario in &scenarios.scenarios {
            if let Some(message) = foreign_accept_step(scenario) {
                return Err(refused(scenario_file, content(&message)));
            }
        }

        let parsed = |path: &str| {
            notar_xml::parse_resource(bytes(path)?, &Options::default())
                .map_err(|error| refused(path, Cause::Xml(error)))
        };
        let mut stylesheets = BTreeMap::new();
        let mut schematrons = BTreeMap::new();
        let mut includes = None;
        for resource in scenarios.scenarios.iter().flat_map(|s| &s.schematrons) {
            let location = &resource.location;
            if stylesheets.contains_key(location) || schematrons.contains_key(location) {
                continue;
            }
            let document = parsed(location)?;
            if is_schematron(&document) {
                let resolver = includes.get_or_insert_with(|| pack_resolver(&given));
                let document = document.with_base_uri(location);
                let schema = Schema::load(&document, resolver)
                    .map_err(|errors| source_refusal(location, errors))?;
                schematrons.insert(location.clone(), schema);
                continue;
            }
            let mut stylesheet = Stylesheet::compile(&document)
                .map_err(|errors| refused(location, compile_cause(errors)))?;
            stylesheet.base_uri = Some(location.clone());
            stylesheets.insert(location.clone(), stylesheet);
        }
        let terms = match &manifest.terms_file {
            Some(file) => {
                let known = |location: &str| {
                    stylesheets.contains_key(location) || schematrons.contains_key(location)
                };
                read_terms(bytes(file)?, &known).map_err(|error| in_file(file, error))?
            }
            None => BTreeMap::new(),
        };
        let german = match &manifest.german_file {
            Some(file) => Some(Messages::read(bytes(file)?).map_err(|error| in_file(file, error))?),
            None => None,
        };
        let mut pending = Vec::new();
        for resource in scenarios.scenarios.iter().flat_map(|s| &s.schemas) {
            let location = &resource.location;
            pending.push(join(location, None).ok_or_else(|| {
                let message = format!("the schema location {location:?} leaves the pack");
                refused(scenario_file, content(&message))
            })?);
        }
        let mut schemas = BTreeMap::new();
        while let Some(key) = pending.pop() {
            if schemas.contains_key(&key) {
                continue;
            }
            let schema = parsed(&key)?;
            for child in schema.children(root_element(&schema)) {
                if schema.namespace_uri(child) != Some(XSD)
                    || !matches!(schema.local_name(child), Some("include" | "import"))
                {
                    continue;
                }
                let Some(location) = find_attribute(&schema, child, "schemaLocation") else {
                    continue;
                };
                let location = schema.string_value(location);
                let target = join(&location, Some(&key));
                let Some(target) = target.filter(|target| given.contains_key(target.as_str()))
                else {
                    let message = format!("schemaLocation {location:?} names no file of the pack");
                    return Err(in_file(&key, defective(&schema, child, message)));
                };
                pending.push(target);
            }
            let held = bytes(&key)?.to_vec();
            schemas.insert(key, held);
        }
        #[cfg(feature = "xsd")]
        let schema_sets = {
            let mut sets = BTreeMap::new();
            for scenario in &scenarios.scenarios {
                let [resource] = &scenario.schemas[..] else {
                    let message =
                        "a scenario names more than one schema resource, which is not supported";
                    return Err(refused(scenario_file, content(message)));
                };
                let key = join(&resource.location, None);
                let key = key.expect("every schema location of a scenario was joined above");
                if sets.contains_key(&key) {
                    continue;
                }
                let held = |key: &str| schemas.get(key).cloned();
                let set = notar_xsd::SchemaSet::load(&key, &held, &notar_xsd::Limits::default())
                    .map_err(|error| {
                        let position = error.position;
                        let cause = match schema_gap(&error.kind) {
                            Some(construct) => Cause::Unsupported {
                                position,
                                construct,
                            },
                            None => Cause::Content {
                                position,
                                message: error.kind.to_string(),
                            },
                        };
                        refused(&error.document, cause)
                    })?;
                sets.insert(key, set);
            }
            sets
        };
        let reports = scenarios.scenarios.iter().filter_map(|s| s.report.as_ref());
        for resource in reports
            .map(|report| &report.resource)
            .chain([&scenarios.no_scenario_report])
        {
            bytes(&resource.location)?;
        }

        let data = manifest
            .files
            .iter()
            .filter(|file| file.data)
            .map(|file| Ok((file.path.clone(), Arc::new(parsed(&file.path)?))))
            .collect::<Result<BTreeMap<_, _>, Error>>()?;

        Ok(Self {
            manifest,
            scenarios,
            stylesheets,
            schematrons,
            terms,
            german,
            schemas,
            #[cfg(feature = "xsd")]
            schema_sets,
            data: Arc::new(data),
        })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn scenarios(&self) -> &ScenarioSet {
        &self.scenarios
    }

    /// The compiled stylesheet a `validateWithSchematron` names by `location`.
    pub fn stylesheet(&self, location: &str) -> Option<&Stylesheet> {
        self.stylesheets.get(location)
    }

    /// The compiled Schematron source a `validateWithSchematron` names by `location`: a resource
    /// whose root element is `schema` of the ISO Schematron namespace, whatever its file name.
    pub fn schematron(&self, location: &str) -> Option<&Schema> {
        self.schematrons.get(location)
    }

    /// The BT/BG identifiers the text of the rule `rule` in the artefact at `location` names, in
    /// the order it names them; empty for a rule that names none, one the pack's mapping does
    /// not list and a pack without a mapping.
    pub fn business_terms(&self, location: &str, rule: &str) -> &[String] {
        self.terms
            .get(location)
            .and_then(|rules| rules.get(rule))
            .map_or(&[], Vec::as_slice)
    }

    /// The German texts the pack carries, keyed by rule and English template; `None` for a pack
    /// without a German file.
    pub fn german(&self) -> Option<&Messages> {
        self.german.as_ref()
    }

    /// Whether a stylesheet or Schematron source of the pack reads the current date and time or
    /// the implicit timezone, which a validation then has to be given.
    pub fn reads_clock(&self) -> bool {
        self.stylesheets.values().any(Stylesheet::reads_clock)
            || self.schematrons.values().any(Schema::reads_clock)
    }

    /// The bytes of the schema at the pack-relative path `key`: one a `validateWithXmlSchema`
    /// names, or one such a schema includes or imports.
    pub fn schema(&self, key: &str) -> Option<&[u8]> {
        self.schemas.get(key).map(Vec::as_slice)
    }

    /// The loaded schema set of the `validateWithXmlSchema` that names `location`.
    #[cfg(feature = "xsd")]
    pub fn schema_set(&self, location: &str) -> Option<&notar_xsd::SchemaSet> {
        self.schema_sets.get(&join(location, None)?)
    }

    /// Every compiled stylesheet with its location, in location order.
    pub fn stylesheets(&self) -> impl Iterator<Item = (&str, &Stylesheet)> {
        self.stylesheets
            .iter()
            .map(|(location, stylesheet)| (location.as_str(), stylesheet))
    }

    /// Answers `document()` with the pack's data files: an href relative to the stylesheet
    /// that holds the call, or to the pack root without one. Nothing else is answered.
    pub fn resolver(&self) -> Resolver {
        let data = Arc::clone(&self.data);
        Arc::new(move |href, base| data.get(&join(href, base)?).cloned())
    }
}

/// Whether `document` is an ISO Schematron schema.
fn is_schematron(document: &Document) -> bool {
    let root = root_element(document);
    document.namespace_uri(root) == Some(SCHEMATRON) && document.local_name(root) == Some("schema")
}

/// Answers the includes of a Schematron source with the files of the pack, each given its
/// pack-relative path as base URI. An href that leaves the pack, names no file of it or names one
/// that is not well-formed is not answered.
fn pack_resolver(files: &BTreeMap<&str, &[u8]>) -> notar_schematron::Resolver {
    let held: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|(path, bytes)| ((*path).to_owned(), bytes.to_vec()))
        .collect();
    Arc::new(move |href, base| {
        let path = join(href, base)?;
        let document = notar_xml::parse_resource(held.get(&path)?, &Options::default()).ok()?;
        Some(Arc::new(document.with_base_uri(&path)))
    })
}

/// The refusal of the Schematron source `location`, naming the file the fault is in: the first
/// construct the engine lacks, else the first fault as it is.
fn source_refusal(location: &str, errors: Vec<LoadError>) -> Error {
    let named = |error: &LoadError| {
        error
            .base_uri
            .clone()
            .unwrap_or_else(|| location.to_owned())
    };
    let gap = errors.iter().find_map(|error| {
        let construct = match &error.kind {
            LoadErrorKind::Element(element) => element.clone(),
            LoadErrorKind::Attribute { element, attribute } => format!("{element}/@{attribute}"),
            LoadErrorKind::Value {
                element,
                attribute,
                value,
            } => format!("{element}/@{attribute}=\"{value}\""),
            LoadErrorKind::Expression { error, .. } => engine_gap(error)?,
            LoadErrorKind::Xslt(kind) => {
                let compiled = CompileError {
                    kind: kind.clone(),
                    position: error.position,
                };
                return match compile_cause(vec![compiled]) {
                    cause @ Cause::Unsupported { .. } => Some((named(error), cause)),
                    _ => None,
                };
            }
            _ => return None,
        };
        let cause = Cause::Unsupported {
            position: error.position,
            construct,
        };
        Some((named(error), cause))
    });
    if let Some((file, cause)) = gap {
        return refused(&file, cause);
    }
    let Some(first) = errors.into_iter().next() else {
        return refused(location, content("the source is refused"));
    };
    let file = named(&first);
    let position = first.position;
    let bare = LoadError {
        position: None,
        base_uri: None,
        ..first
    };
    let message = bare.to_string();
    refused(&file, Cause::Content { position, message })
}

/// The pack-relative path `href` names from the file `base`; `None` for an absolute path, a URI
/// with a scheme and a path that climbs above the pack root.
fn join(href: &str, base: Option<&str>) -> Option<String> {
    let first = href.split('/').next().unwrap_or_default();
    if href.starts_with('/') || first.contains(':') {
        return None;
    }
    let mut path: Vec<&str> = base.map_or_else(Vec::new, |base| base.split('/').collect());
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

fn refused(file: &str, cause: Cause) -> Error {
    Error::Pack {
        file: file.to_owned(),
        cause,
    }
}

fn content(message: &str) -> Cause {
    Cause::Content {
        position: None,
        message: message.to_owned(),
    }
}

/// The refusal of a file's reader, naming the file.
fn in_file(file: &str, error: Error) -> Error {
    match error {
        Error::Defective { position, message } => {
            refused(file, Cause::Content { position, message })
        }
        Error::Unsupported {
            position,
            construct,
        } => refused(
            file,
            Cause::Unsupported {
                position,
                construct,
            },
        ),
        named => named,
    }
}

/// Whether `path` is a `/`-separated path below the pack root: no empty, `.` or `..` segment.
pub(crate) fn pack_relative(path: &str) -> bool {
    !path.split('/').any(|s| matches!(s, "" | "." | ".."))
}

/// `bytes` as lowercase hex.
fn hex(bytes: &[u8]) -> String {
    let nibbles = bytes.iter().flat_map(|b| [b >> 4, b & 15]);
    nibbles
        .map(|n| char::from_digit(u32::from(n), 16).expect("a nibble is a hex digit"))
        .collect()
}

/// Why a stylesheet does not compile: the first construct of the stylesheet language or of an
/// expression that the engine lacks, else the errors as they are. An element, attribute or value
/// of a stylesheet instruction counts as lacking, whether the engine does not implement it or
/// the stylesheet places it where it is not allowed.
fn compile_cause(errors: Vec<CompileError>) -> Cause {
    let gap = errors.iter().find_map(|error| {
        let construct = match &error.kind {
            ErrorKind::Element(element) if element.starts_with("xsl:") => element.clone(),
            ErrorKind::Attribute { element, attribute } if element.starts_with("xsl:") => {
                format!("{element}/@{attribute}")
            }
            ErrorKind::Value {
                element,
                attribute,
                value,
            } if element.starts_with("xsl:") => format!("{element}/@{attribute}=\"{value}\""),
            ErrorKind::Expression { error, .. } => engine_gap(error)?,
            _ => return None,
        };
        Some((error.position, construct))
    });
    match gap {
        Some((position, construct)) => Cause::Unsupported {
            position,
            construct,
        },
        None => Cause::Compile(errors),
    }
}

/// The construct of a schema set the engine lacks, which `error` refuses; `None` for a
/// construct it implements and for any other error.
#[cfg(feature = "xsd")]
fn schema_gap(error: &notar_xsd::ErrorKind) -> Option<String> {
    use notar_xsd::{Construct, ErrorKind};
    let (construct, named) = match error {
        ErrorKind::Element(element) => (Construct::Element(element), element.clone()),
        ErrorKind::Attribute { element, attribute } => (
            Construct::Attribute { element, attribute },
            format!("{element}/@{attribute}"),
        ),
        ErrorKind::Value {
            element,
            attribute,
            value,
        } => (
            Construct::Value {
                element,
                attribute,
                value,
            },
            format!("{element}/@{attribute}=\"{value}\""),
        ),
        _ => return None,
    };
    (!notar_xsd::supports(&construct)).then_some(named)
}

/// What the `acceptMatch` of `scenario` addresses of the validation report beyond what a
/// validation builds, as a refusal message; `None` when it addresses nothing else. Every step of
/// the expression must be a name test of an element in [`REPORT_NAMESPACE`] listed in
/// [`REPORT_ELEMENTS`], on an axis other than the attribute and namespace axes.
fn foreign_accept_step(scenario: &Scenario) -> Option<String> {
    let accept = scenario.accept.as_ref()?;
    let root = notar_xpath::parse(&accept.text).expect("an expression that compiled also parses");
    let mut foreign: Vec<&Expr> = Vec::new();
    let mut pending = vec![&root];
    while let Some(expr) = pending.pop() {
        if let ExprKind::AxisStep { axis, test, .. } = &expr.kind {
            let named = match &test.kind {
                NodeTestKind::Name(NameTest::Name(name)) => in_report(scenario, name),
                _ => false,
            };
            if !named || matches!(axis, Axis::Attribute | Axis::Namespace) {
                foreign.push(expr);
            }
        }
        operands(expr, &mut pending);
    }
    let step = foreign.into_iter().min_by_key(|expr| expr.span.start)?;
    let written = accept.text.get(step.span.start..step.span.end)?;
    Some(format!(
        "scenario {:?}: acceptMatch {} addresses {written} which the validation report does not hold",
        scenario.name, accept.text
    ))
}

/// Whether `name`, read under the namespaces of `scenario`, is a report element.
fn in_report(scenario: &Scenario, name: &EQName) -> bool {
    let (namespace, local) = match name {
        EQName::Uri { uri, local } => (Some(uri.as_str()), local),
        EQName::QName {
            prefix: Some(prefix),
            local,
        } => {
            let bound = scenario.namespaces.iter().rev().find(|(p, _)| p == prefix);
            (bound.map(|(_, uri)| uri.as_str()), local)
        }
        EQName::QName {
            prefix: None,
            local,
        } => (None, local),
    };
    namespace == Some(REPORT_NAMESPACE) && REPORT_ELEMENTS.contains(&local.as_str())
}

/// Appends the expressions directly inside `expr` to `out`.
fn operands<'a>(expr: &'a Expr, out: &mut Vec<&'a Expr>) {
    let arguments = |arguments: &'a [Argument], out: &mut Vec<&'a Expr>| {
        let given = arguments.iter().filter_map(|argument| match argument {
            Argument::Expr(expr) => Some(expr),
            Argument::Placeholder(_) => None,
        });
        out.extend(given);
    };
    let key = |key: &'a KeySpecifier, out: &mut Vec<&'a Expr>| {
        if let KeySpecifier::Parenthesized(expr) = key {
            out.push(expr);
        }
    };
    match &expr.kind {
        ExprKind::Sequence(items)
        | ExprKind::Or(items)
        | ExprKind::And(items)
        | ExprKind::Concat(items)
        | ExprKind::Union(items)
        | ExprKind::SimpleMap(items)
        | ExprKind::SquareArray(items)
        | ExprKind::Path { steps: items, .. } => out.extend(items),
        ExprKind::For { bindings, body } | ExprKind::Let { bindings, body } => {
            out.extend(bindings.iter().map(|binding| &binding.value));
            out.push(body);
        }
        ExprKind::Quantified {
            bindings,
            satisfies,
            ..
        } => {
            out.extend(bindings.iter().map(|binding| &binding.value));
            out.push(satisfies);
        }
        ExprKind::If {
            condition,
            then,
            otherwise,
        } => out.extend([&**condition, &**then, &**otherwise]),
        ExprKind::Comparison { left, right, .. } => out.extend([&**left, &**right]),
        ExprKind::Range { from, to } => out.extend([&**from, &**to]),
        ExprKind::Arithmetic { first, rest } => {
            out.push(first);
            out.extend(rest.iter().map(|(_, operand)| operand));
        }
        ExprKind::IntersectExcept { first, rest } => {
            out.push(first);
            out.extend(rest.iter().map(|(_, operand)| operand));
        }
        ExprKind::InstanceOf { operand, .. }
        | ExprKind::TreatAs { operand, .. }
        | ExprKind::CastableAs { operand, .. }
        | ExprKind::CastAs { operand, .. }
        | ExprKind::Unary { operand, .. } => out.push(operand),
        ExprKind::Arrow { operand, calls } => {
            out.push(operand);
            for call in calls {
                if let notar_xpath::ArrowFunction::Expr(function) = &call.function {
                    out.push(function);
                }
                arguments(&call.arguments, out);
            }
        }
        ExprKind::AxisStep { predicates, .. } => out.extend(predicates),
        ExprKind::Postfix { primary, postfixes } => {
            out.push(primary);
            for postfix in postfixes {
                match &postfix.kind {
                    PostfixKind::Predicate(predicate) => out.push(predicate),
                    PostfixKind::Arguments(given) => arguments(given, out),
                    PostfixKind::Lookup(specifier) => key(specifier, out),
                }
            }
        }
        ExprKind::Parenthesized(inner) | ExprKind::CurlyArray(inner) => {
            out.extend(inner.as_deref());
        }
        ExprKind::FunctionCall {
            arguments: given, ..
        } => arguments(given, out),
        ExprKind::InlineFunction { body, .. } => out.extend(body.as_deref()),
        ExprKind::MapConstructor(pairs) => {
            for (name, value) in pairs {
                out.extend([name, value]);
            }
        }
        ExprKind::UnaryLookup(specifier) => key(specifier, out),
        ExprKind::Integer(_)
        | ExprKind::Decimal(_)
        | ExprKind::Double(_)
        | ExprKind::String(_)
        | ExprKind::Variable(_)
        | ExprKind::ContextItem
        | ExprKind::NamedFunctionReference { .. } => {}
    }
}

impl Manifest {
    fn read(bytes: &[u8]) -> Result<Self, Error> {
        let document = notar_xml::parse(bytes, &Options::default()).map_err(unparsed)?;
        let d = &document;
        let root = root_element(d);
        if d.namespace_uri(root).is_some() || local(d, root) != "pack" {
            let message = "the root element is not pack in no namespace".to_owned();
            return Err(defective(d, root, message));
        }
        let names = [
            "source",
            "validity",
            "licence",
            "scenarios",
            "terms",
            "messages",
            "precompiled",
            "file",
        ];
        let mut pack = Content::of(d, root, None, &["name", "version", "family"], &names)?;
        let name = value(d, root, "name")?;
        let version = value(d, root, "version")?;
        let family = value(d, root, "family")?;

        let source = empty(d, pack.required("source")?, &["url", "sha256"])?;
        let source_url = value(d, source, "url")?;
        let source_sha256 = sha256(d, source)?;

        let validity = empty(d, pack.required("validity")?, &["start", "end"])?;
        let valid_from = date(d, validity, "start")?;
        let valid_until = find_attribute(d, validity, "end")
            .map(|_| date(d, validity, "end"))
            .transpose()?;
        if let Some(end) = valid_until.filter(|end| *end < valid_from) {
            let message = format!("end {end} is before start {valid_from}");
            let node = find_attribute(d, validity, "end").expect("the end was read above");
            return Err(defective(d, node, message));
        }

        let element = pack.required("licence")?;
        let mut parts = Content::of(d, element, None, &["expression"], &["text", "notice"])?;
        let licence = value(d, element, "expression")?;
        let mut licence_texts = Vec::new();
        for text in parts.one_or_more("text")? {
            empty(d, text, &["spdx", "file"])?;
            licence_texts.push((value(d, text, "spdx")?, value(d, text, "file")?));
        }
        let mut notices = Vec::new();
        for notice in parts.one_or_more("notice")? {
            empty(d, notice, &["file"])?;
            notices.push(value(d, notice, "file")?);
        }
        parts.finish()?;

        let scenarios = empty(d, pack.required("scenarios")?, &["file", "origin"])?;
        let scenario_file = value(d, scenarios, "file")?;
        let (node, origin) = attribute(d, scenarios, "origin")?;
        let scenario_origin = match origin {
            "published" => Origin::Published,
            "notar" => Origin::Notar,
            _ => {
                let message = format!("origin {origin:?} is not published or notar");
                return Err(defective(d, node, message));
            }
        };

        let terms_file = pack
            .optional("terms")
            .map(|terms| empty(d, terms, &["file"]).and_then(|terms| value(d, terms, "file")))
            .transpose()?;

        let (messages_file, german_file) = match pack.optional("messages") {
            Some(messages) => {
                let messages = empty(d, messages, &["file", "german"])?;
                let german = find_attribute(d, messages, "german")
                    .map(|_| value(d, messages, "german"))
                    .transpose()?;
                (Some(value(d, messages, "file")?), german)
            }
            None => (None, None),
        };

        empty(d, pack.required("precompiled")?, &[])?;

        let mut seen = BTreeSet::new();
        let mut files = Vec::new();
        for file in pack.one_or_more("file")? {
            empty(d, file, &["path", "sha256", "kind"])?;
            let (node, path) = attribute(d, file, "path")?;
            if !pack_relative(path) {
                let message = format!("path {path:?} is not a pack-relative file path");
                return Err(defective(d, node, message));
            }
            if !seen.insert(path) {
                let message = format!("a second file with the path {path:?}");
                return Err(defective(d, node, message));
            }
            let data = match find_attribute(d, file, "kind") {
                None => false,
                Some(kind) if d.value(kind) == Some("data") => true,
                Some(kind) => {
                    let message = format!("kind {:?} is not data", d.string_value(kind));
                    return Err(defective(d, kind, message));
                }
            };
            files.push(PackFile {
                path: path.to_owned(),
                sha256: sha256(d, file)?,
                data,
            });
        }
        pack.finish()?;

        Ok(Self {
            name,
            version,
            family,
            source_url,
            source_sha256,
            valid_from,
            valid_until,
            licence,
            licence_texts,
            notices,
            scenario_file,
            scenario_origin,
            terms_file,
            messages_file,
            german_file,
            files,
        })
    }
}

/// The mapping file: per artefact that `known` names as a stylesheet or Schematron source of the
/// pack, each rule id once with the identifiers of its text.
fn read_terms(
    bytes: &[u8],
    known: &dyn Fn(&str) -> bool,
) -> Result<BTreeMap<String, BTreeMap<String, Vec<String>>>, Error> {
    let document = notar_xml::parse(bytes, &Options::default()).map_err(unparsed)?;
    let d = &document;
    let root = root_element(d);
    if d.namespace_uri(root).is_some() || local(d, root) != "terms" {
        let message = "the root element is not terms in no namespace".to_owned();
        return Err(defective(d, root, message));
    }
    let mut terms = Content::of(d, root, None, &[], &["artefact"])?;
    let mut mapping = BTreeMap::new();
    for artefact in terms.one_or_more("artefact")? {
        let mut content = Content::of(d, artefact, None, &["location"], &["rule"])?;
        let (node, location) = attribute(d, artefact, "location")?;
        if !known(location) {
            let message = format!("{location:?} is no stylesheet or Schematron source of the pack");
            return Err(defective(d, node, message));
        }
        let mut rules = BTreeMap::new();
        for rule in content.many("rule") {
            empty(d, rule, &["id", "terms"])?;
            let (node, id) = attribute(d, rule, "id")?;
            let (list_node, list) = attribute(d, rule, "terms")?;
            let list: Vec<String> = list.split_whitespace().map(str::to_owned).collect();
            if list.is_empty() {
                let message = format!("rule {id:?} names no identifier");
                return Err(defective(d, list_node, message));
            }
            if rules.insert(id.to_owned(), list).is_some() {
                let message = format!("a second rule with the id {id:?} in {location:?}");
                return Err(defective(d, node, message));
            }
        }
        content.finish()?;
        if mapping.insert(location.to_owned(), rules).is_some() {
            let message = format!("a second artefact with the location {location:?}");
            return Err(defective(d, node, message));
        }
    }
    terms.finish()?;
    Ok(mapping)
}

/// `element`, which holds nothing but the attributes in `attributes`.
fn empty(document: &Document, element: NodeId, attributes: &[&str]) -> Result<NodeId, Error> {
    Content::of(document, element, None, attributes, &[])?;
    Ok(element)
}

fn value(document: &Document, element: NodeId, name: &str) -> Result<String, Error> {
    Ok(attribute(document, element, name)?.1.to_owned())
}

fn sha256(document: &Document, element: NodeId) -> Result<String, Error> {
    let (node, hex) = attribute(document, element, "sha256")?;
    if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        let message = format!("sha256 {hex:?} is not 64 lowercase hex digits");
        return Err(defective(document, node, message));
    }
    Ok(hex.to_owned())
}

fn date(document: &Document, element: NodeId, name: &str) -> Result<Date, Error> {
    let (node, date) = attribute(document, element, name)?;
    Date::parse(date).ok_or_else(|| {
        let message = format!("{name} {date:?} is not a date YYYY-MM-DD");
        defective(document, node, message)
    })
}
