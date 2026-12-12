//! Validation of EN 16931 e-invoices against rule packs.
//!
//! A [`Validator`] is loaded once and shared; [`Validator::validate`] turns the bytes of an XML
//! document into a [`Report`]. Nothing here does I/O or reads the clock: the caller supplies the
//! current date and time in [`Options`].

#![forbid(unsafe_code)]

#[cfg(feature = "xsd")]
use std::collections::BTreeMap;
use std::fmt;

use notar_report::kosit;
use notar_rules::{Messages, Scenario};
use notar_schematron::{RunError as SourceError, Schema};
use notar_xml::Document;
use notar_xml::{NodeId, NodeKind};
use notar_xpath::{
    Atomic, AtomicType, DateTime, Duration, DynamicContext, Item, effective_boolean_value,
};
use notar_xslt::{RunError, RunOptions, Stylesheet};

#[cfg(feature = "report-html")]
pub use notar_report::html_page;
pub use notar_report::{
    Diagnostic, Finding, PackId, Property, Report, Severity, Stage, Verdict, json_lines, junit,
};
#[cfg(feature = "rules-loader")]
pub use notar_rules::TrustedKeys;
pub use notar_rules::{Date, Language, Pack as RulePack};

/// The rule family a caller prefers for a document that both families could judge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RuleFamily {
    /// The rules of the KoSIT validator: EN 16931 and XRechnung.
    Kosit,
    /// The Factur-X and ZUGFeRD rules.
    FacturX,
}

impl RuleFamily {
    /// The family of the rule packs whose manifest `family` is `manifest_family`; `None` for a
    /// pack that belongs to neither.
    fn of(manifest_family: &str) -> Option<Self> {
        match manifest_family {
            "en16931" => Some(Self::Kosit),
            _ if manifest_family.starts_with("xrechnung") => Some(Self::Kosit),
            _ if manifest_family.starts_with("facturx") || manifest_family == "fr-ctc" => {
                Some(Self::FacturX)
            }
            _ => None,
        }
    }
}

impl std::str::FromStr for RuleFamily {
    type Err = Error;

    /// Reads exactly `kosit` or `facturx`.
    fn from_str(name: &str) -> Result<Self, Error> {
        match name {
            "kosit" => Ok(Self::Kosit),
            "facturx" => Ok(Self::FacturX),
            _ => Err(Error::UnknownRuleFamily {
                name: name.to_owned(),
            }),
        }
    }
}

/// What one validation reads besides the rule packs and the document.
#[derive(Debug)]
#[non_exhaustive]
pub struct Options {
    /// The limits of the parse. `max_nodes` bounds each tree a stylesheet builds too.
    pub parse: notar_xml::Options,
    /// The steps all stylesheets and Schematron sources of one call may take together.
    pub step_budget: u64,
    /// The template and function calls that may be active at once; see
    /// [`RunOptions::max_call_depth`].
    pub max_call_depth: u32,
    /// What the rules read as the current date and time.
    pub current_date_time: Option<DateTime>,
    /// The timezone of values written without one, as an `xs:dayTimeDuration`.
    pub implicit_timezone: Option<Duration>,
    /// The name of a scenario to run on the document whatever its `match` says; `None` runs the
    /// scenario the document matches. A name no pack chosen for the date holds is
    /// [`Error::UnknownScenario`].
    pub scenario: Option<String>,
    /// The day whose rules judge the document: of the versions of each rule pack family, the one
    /// whose validity period covers it. `None` takes the issue date of the document, and the
    /// newest version when the document has no readable one. The clock is never consulted.
    pub as_of: Option<Date>,
    /// The language of [`Finding::message`]. A finding with no text in it, and every finding
    /// when this build lacks the language (the features `i18n-en` and `i18n-de`), keeps the text
    /// of its rule pack.
    pub language: Language,
    /// The rule family asked first for a document that both families could judge, whether the
    /// document picks its scenario or [`Options::scenario`] names one. A document only the other
    /// family judges still gets it. `None` keeps the order of the rule packs.
    pub rules: Option<RuleFamily>,
}

impl Default for Options {
    fn default() -> Self {
        let run = RunOptions::default();
        Self {
            parse: notar_xml::Options::default(),
            step_budget: run.step_budget,
            max_call_depth: run.max_call_depth,
            current_date_time: None,
            implicit_timezone: None,
            scenario: None,
            as_of: None,
            language: Language::English,
            rules: None,
        }
    }
}

impl Options {
    /// Sets the current date and time to the instant `unix_seconds` after 1970-01-01T00:00:00Z,
    /// in UTC, and the implicit timezone to UTC. An instant outside the years an `xs:dateTime`
    /// holds leaves both unset.
    pub fn set_clock(&mut self, unix_seconds: i64) {
        let cast = |text: String, target| Atomic::String(text.into()).cast(target, &|_| None);
        (self.current_date_time, self.implicit_timezone) = match (
            cast(utc(unix_seconds), AtomicType::DateTime),
            cast("PT0S".to_owned(), AtomicType::DayTimeDuration),
        ) {
            (Ok(Atomic::DateTime(now)), Ok(Atomic::DayTimeDuration(zone))) => {
                (Some(now), Some(zone))
            }
            _ => (None, None),
        };
    }
}

/// The `xs:dateTime` lexical form of an instant, in the proleptic Gregorian calendar.
fn utc(unix_seconds: i64) -> String {
    let second = unix_seconds.rem_euclid(86_400);
    // Counted from 0000-03-01, so that a leap day ends its year; 400 years are 146097 days.
    let days = unix_seconds.div_euclid(86_400) + 719_468;
    let (era, day_of_era) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    // Months counted from March.
    let from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * from_march + 2) / 5 + 1;
    let month = (from_march + 2) % 12 + 1;
    let year = era * 400 + year_of_era + i64::from(month <= 2);
    format!(
        "{}{:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        if year < 0 { "-" } else { "" },
        year.unsigned_abs(),
        second / 3600,
        second / 60 % 60,
        second % 60,
    )
}

/// Why a validation gave no report. A document that is invalid, or no invoice at all, is not
/// among the reasons.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The document, or a tree built from it, exceeds a limit of [`Options::parse`].
    Limit(notar_xml::Error),
    /// The rules need more than [`Options::step_budget`] steps.
    StepBudget { maximum: u64 },
    /// Calls nest beyond [`Options::max_call_depth`].
    CallDepth { maximum: u32 },
    /// `stylesheet`, a stylesheet or Schematron source, reads the current date and time or the
    /// implicit timezone, and [`Options`] does not hold it.
    DateNotSupplied { stylesheet: String },
    /// [`Validator::kosit_report`] needs [`Options::current_date_time`] for the timestamp of the
    /// report, and [`Options`] does not hold it.
    TimestampNotSupplied,
    /// [`Options::scenario`] names a scenario that no pack chosen for the date holds.
    UnknownScenario { name: String },
    /// A rule family name that is neither `kosit` nor `facturx`.
    UnknownRuleFamily { name: String },
    /// Two versions of the rule pack `family` have validity periods that share a day, or the
    /// earlier has none that ends.
    Overlap {
        family: String,
        first: String,
        second: String,
    },
    /// A rule pack is defective.
    Pack {
        pack: String,
        error: notar_rules::Error,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(error) => error.fmt(f),
            Self::StepBudget { maximum } => {
                write!(f, "the validation exceeds the step budget of {maximum}")
            }
            Self::CallDepth { maximum } => {
                write!(f, "calls nest beyond the call depth limit of {maximum}")
            }
            Self::DateNotSupplied { stylesheet } => write!(
                f,
                "{stylesheet} reads the current date or the implicit timezone, \
                 which was not supplied"
            ),
            Self::TimestampNotSupplied => f.write_str(
                "the KoSIT report needs the current date and time, which was not supplied",
            ),
            Self::UnknownScenario { name } => {
                write!(
                    f,
                    "no rule pack chosen for the date has a scenario named {name:?}"
                )
            }
            Self::UnknownRuleFamily { name } => {
                write!(
                    f,
                    "{name:?} is not a rule family, expected kosit or facturx"
                )
            }
            Self::Overlap {
                family,
                first,
                second,
            } => write!(
                f,
                "the rule packs {first} and {second} of the family {family} \
                 are valid on the same day"
            ),
            Self::Pack { pack, error } => write!(f, "rule pack {pack}: {error}"),
        }
    }
}

impl std::error::Error for Error {}

/// Rule packs ready to validate with, shareable between threads.
#[derive(Debug)]
pub struct Validator {
    /// The packs by family, in order of first appearance, each family by validity start. A family
    /// holds at least one pack, and its validity periods do not overlap.
    families: Vec<Vec<RulePack>>,
    /// The catalogues of the languages this build holds.
    english: Option<Messages>,
    german: Option<Messages>,
}

const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Validator>();
};

/// The stack of a thread of [`Validator::validate_all`], the same on every system: 16 MiB, more
/// than the 2 MiB a spawned thread has by default, which hostile rule files can come close to.
#[cfg(all(feature = "parallel", not(target_family = "wasm")))]
const WORKER_STACK_BYTES: usize = 16 << 20;

impl Validator {
    /// A validator over `packs`. Of the versions of each family, the one whose validity period
    /// covers the date of a document judges it; the first family with a scenario for it wins.
    ///
    /// # Errors
    ///
    /// [`Error::Overlap`] for two versions of a family that are valid on the same day.
    pub fn new(packs: Vec<RulePack>) -> Result<Self, Error> {
        let mut families: Vec<Vec<RulePack>> = Vec::new();
        for pack in packs {
            let family = &pack.manifest().family;
            match families
                .iter_mut()
                .find(|held| held[0].manifest().family == *family)
            {
                Some(held) => held.push(pack),
                None => families.push(vec![pack]),
            }
        }
        for family in &mut families {
            family.sort_by_key(|pack| pack.manifest().valid_from);
            for pair in family.windows(2) {
                let (first, second) = (pair[0].manifest(), pair[1].manifest());
                if first.valid_until.is_none_or(|end| end >= second.valid_from) {
                    return Err(Error::Overlap {
                        family: first.family.clone(),
                        first: first.name.clone(),
                        second: second.name.clone(),
                    });
                }
            }
        }
        Ok(Self {
            families,
            english: Messages::built(Language::English),
            german: Messages::built(Language::German),
        })
    }

    /// A validator over the embedded rule packs, those of the features `rules-en16931`,
    /// `rules-xrechnung` and `rules-facturx` that are on, in the order EN 16931, XRechnung,
    /// Factur-X. With none on the validator has no packs and every report has no scenario.
    ///
    /// # Errors
    ///
    /// [`Error::Pack`] for a pack that does not load.
    pub fn embedded() -> Result<Self, Error> {
        Self::embedded_with(Vec::new())
    }

    /// A validator over the embedded rule packs (see [`Validator::embedded`]), then `more`.
    ///
    /// # Errors
    ///
    /// [`Error::Pack`] for a pack that does not load, [`Error::Overlap`] for a pack of `more`
    /// whose validity period meets that of another version of its family.
    pub fn embedded_with(more: Vec<RulePack>) -> Result<Self, Error> {
        let mut packs = notar_rules::embedded()
            .iter()
            .map(|pack| {
                RulePack::load(pack.files).map_err(|error| Error::Pack {
                    pack: pack.name.to_owned(),
                    error,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        packs.extend(more);
        Self::new(packs)
    }

    /// Whether a stylesheet or Schematron source of any pack reads the current date and time, so
    /// that [`Options::current_date_time`] has to be set for the documents it validates.
    pub fn needs_date(&self) -> bool {
        self.families.iter().flatten().any(RulePack::reads_clock)
    }

    /// Runs the XML schema, then the Schematron steps of the scenario matching the document
    /// `bytes`, or of the one [`Options::scenario`] names, among the versions of the packs that
    /// [`Options::as_of`] or the issue date of the document chooses, asking the family of
    /// [`Options::rules`] first. A version that has ended before that day adds a `PACK-EXPIRED`
    /// warning to the report. A schema error ends the run with a
    /// rejecting report of every schema finding; without the `xsd` feature a leading
    /// `XSD-SKIPPED` warning stands for the check. Input that is not well-formed, holds a DOCTYPE
    /// or matches no scenario gives a report without a scenario. Each report names the [`Stage`]
    /// at which the run stopped. Fails with [`Error`] on a limit,
    /// a missing date, an unknown scenario name or a defective pack.
    pub fn validate(&self, bytes: &[u8], options: &Options) -> Result<Report, Error> {
        self.run(bytes, options).map(|run| run.report)
    }

    /// The result of [`validate`](Self::validate) for each of `documents`, in their order. With
    /// the `parallel` feature the documents are validated on several threads, except on WASM; the
    /// results do not depend on it.
    pub fn validate_all(
        &self,
        documents: &[&[u8]],
        options: &Options,
    ) -> Vec<Result<Report, Error>> {
        #[cfg(all(feature = "parallel", not(target_family = "wasm")))]
        {
            let threads = std::thread::available_parallelism().map_or(1, usize::from);
            let part = documents.len().div_ceil(threads).max(1);
            std::thread::scope(|scope| {
                let workers: Vec<_> = documents
                    .chunks(part)
                    .map(|part| {
                        std::thread::Builder::new()
                            .stack_size(WORKER_STACK_BYTES)
                            .spawn_scoped(scope, || {
                                let each = |bytes: &&[u8]| self.validate(bytes, options);
                                part.iter().map(each).collect::<Vec<_>>()
                            })
                            .expect("a worker thread")
                    })
                    .collect();
                let joined = workers.into_iter().map(|worker| worker.join());
                joined
                    .flat_map(|results| results.unwrap_or_else(|p| std::panic::resume_unwind(p)))
                    .collect()
            })
        }
        #[cfg(not(all(feature = "parallel", not(target_family = "wasm"))))]
        {
            documents
                .iter()
                .map(|bytes| self.validate(bytes, options))
                .collect()
        }
    }

    /// The [`Report`] of `validate` and the KoSIT report of the same run as XML text.
    ///
    /// # Errors
    ///
    /// [`Error::TimestampNotSupplied`] when the options hold no current date and time,
    /// [`Error::Limit`] for a report beyond the node limit, else the errors of `validate`.
    pub fn kosit_report(
        &self,
        bytes: &[u8],
        reference: &str,
        options: &Options,
    ) -> Result<(Report, String), Error> {
        let now = options
            .current_date_time
            .ok_or(Error::TimestampNotSupplied)?;
        let timestamp = Atomic::DateTime(now).to_string();
        let Run { report, parsed } = self.run(bytes, options)?;
        let described;
        let scope = match &parsed {
            Parsed::Unreadable(error) => {
                described = error.to_string();
                match error {
                    notar_xml::Error::WellFormedness { position, message } => {
                        kosit::Scope::Unreadable {
                            message,
                            line: Some(position.line),
                            column: Some(position.column),
                        }
                    }
                    _ => kosit::Scope::Unreadable {
                        message: &described,
                        line: None,
                        column: None,
                    },
                }
            }
            Parsed::Unmatched(_) => kosit::Scope::Unmatched,
            Parsed::Matched {
                pack,
                scenario,
                produced,
                ..
            } => kosit::Scope::Matched(matched(&report, pack, scenario, produced)),
        };
        let document = match &parsed {
            Parsed::Unreadable(_) => None,
            Parsed::Unmatched(document) | Parsed::Matched { document, .. } => Some(&**document),
        };
        let input = kosit::Input {
            engine: concat!("Notar ", env!("CARGO_PKG_VERSION")),
            timestamp: &timestamp,
            document: bytes,
            reference,
            parsed: document,
            scope,
        };
        let tree = kosit::report(&input, options.parse.max_nodes).map_err(Error::Limit)?;
        Ok((report, notar_xml::serialize(&tree)))
    }

    /// Sets the `message` of each finding of `report` to its translation into `language`, from
    /// the German texts of `pack` and then the catalogue of this crate; none leaves the text.
    fn translate(&self, report: &mut Report, language: Language, pack: Option<&RulePack>) {
        let chain: Vec<&Messages> = match language {
            Language::English => self.english.iter().collect(),
            Language::German if language.is_built() => pack
                .and_then(RulePack::german)
                .into_iter()
                .chain(&self.german)
                .collect(),
            Language::German => Vec::new(),
        };
        for finding in &mut report.findings {
            finding.message = message(finding, &chain);
        }
    }

    /// The validation of `bytes`, with what the KoSIT report builds on besides the [`Report`].
    fn run(&self, bytes: &[u8], options: &Options) -> Result<Run<'_>, Error> {
        let document = match notar_xml::parse(bytes, &options.parse) {
            Ok(document) => document,
            Err(error @ notar_xml::Error::Limit { .. }) => return Err(Error::Limit(error)),
            Err(error) => {
                let mut report = unreadable(&error);
                self.translate(&mut report, options.language, None);
                let parsed = Parsed::Unreadable(error);
                return Ok(Run { report, parsed });
            }
        };
        let as_of = options.as_of.or_else(|| issue_date(&document));
        let mut chosen: Vec<&RulePack> = self
            .families
            .iter()
            .map(|family| version(family, as_of))
            .collect();
        if let Some(rules) = options.rules {
            chosen.sort_by_key(|pack| RuleFamily::of(&pack.manifest().family) != Some(rules));
        }
        let selected = match &options.scenario {
            Some(name) => {
                let named = chosen.iter().find_map(|&pack| {
                    let scenarios = &pack.scenarios().scenarios;
                    Some((pack, scenarios.iter().find(|s| &s.name == name)?))
                });
                let unknown = || Error::UnknownScenario { name: name.clone() };
                Some(named.ok_or_else(unknown)?)
            }
            None => chosen.iter().find_map(|&pack| {
                let scenario = pack.scenarios().select(&document)?;
                Some((pack, scenario))
            }),
        };
        match selected {
            Some((pack, scenario)) => {
                let (mut report, produced) = apply(pack, scenario, &document, as_of, options)?;
                self.translate(&mut report, options.language, Some(pack));
                let parsed = Parsed::Matched {
                    document: Box::new(document),
                    pack,
                    scenario,
                    produced,
                };
                Ok(Run { report, parsed })
            }
            None => {
                let report = Report::new(Stage::Scenario, None, false, Vec::new(), Vec::new());
                Ok(Run {
                    report,
                    parsed: Parsed::Unmatched(Box::new(document)),
                })
            }
        }
    }
}

/// The text of `finding` in the first of `chain` that translates it, else the text of its pack.
fn message(finding: &Finding, chain: &[&Messages]) -> String {
    let rule = finding.rule.as_deref();
    let found = chain.iter().find_map(|m| m.translate(rule, &finding.text));
    found.unwrap_or_else(|| finding.text.clone())
}

/// The text of the `PROCESSING_ERROR` finding.
const PROCESSING_ERROR_TEXT: &str = "The rules of a validation step could not be evaluated.";

/// The text of the `XSD-SKIPPED` finding.
#[cfg(any(all(test, feature = "i18n-de"), not(feature = "xsd")))]
const XSD_SKIPPED_TEXT: &str =
    "The document was not checked against its XML schema: this build has no schema validation.";

/// The text of the `XSD-TRUNCATED` finding.
#[cfg(any(all(test, feature = "i18n-de"), feature = "xsd"))]
const XSD_TRUNCATED_TEXT: &str = "further schema findings are not listed";

/// The text of the `PACK-EXPIRED` finding for the pack `name`, which applies until `end`.
fn pack_expired_text(name: &str, end: Date, day: Date) -> String {
    format!("The rule pack {name} applies until {end}; no version of its family applies on {day}.")
}

/// A validation: its report, and what was at hand to make it.
struct Run<'v> {
    report: Report,
    parsed: Parsed<'v>,
}

enum Parsed<'v> {
    /// The input is not read as XML.
    Unreadable(notar_xml::Error),
    /// A document no scenario matched.
    Unmatched(Box<Document>),
    Matched {
        document: Box<Document>,
        pack: &'v RulePack,
        scenario: &'v Scenario,
        /// Per Schematron step of the scenario that was due, whether it produced output; empty
        /// where a schema error ended the run.
        produced: Vec<bool>,
    },
}

/// The manifest checksum of the `xrechnung-report.xsl` of the KoSIT configurations, which
/// writes the seller, number and date of the invoice into its report.
const XRECHNUNG_REPORT_SHA256: &str =
    "a2c9fa2272fb14667d70ed62f11c6ad6c7167f12f2abbe1b420915ccefd5af8c";

/// The manifest checksum of the file of `pack` that `resource` names.
fn checksum<'a>(pack: &'a RulePack, resource: &notar_rules::Resource) -> Option<&'a str> {
    let files = &pack.manifest().files;
    let listed = files.iter().find(|file| file.path == resource.location);
    listed.map(|file| file.sha256.as_str())
}

fn resource(resource: &notar_rules::Resource) -> kosit::Resource<'_> {
    kosit::Resource {
        name: &resource.name,
        location: &resource.location,
    }
}

/// The matched part of the KoSIT report of `report`, the run of `scenario` of `pack`.
fn matched<'a>(
    report: &'a Report,
    pack: &'a RulePack,
    scenario: &'a Scenario,
    produced: &[bool],
) -> kosit::Matched<'a> {
    let schema_failed = report.stage == Stage::Schema;
    let schema = cfg!(feature = "xsd").then(|| kosit::SchemaStep {
        resource: resource(&scenario.schemas[0]),
        findings: if schema_failed { &report.findings } else { &[] },
    });
    let mut outputs = report.svrl.iter();
    let steps = scenario
        .schematrons
        .iter()
        .zip(produced)
        .map(|(step, &made)| {
            let output = made.then(|| outputs.next().expect("each step with output has its SVRL"));
            kosit::SchematronStep {
                resource: resource(step),
                output,
            }
        });
    let report_stylesheet = scenario.report.as_ref();
    let writes_data = report_stylesheet
        .is_some_and(|created| checksum(pack, &created.resource) == Some(XRECHNUNG_REPORT_SHA256));
    let set = pack.scenarios();
    kosit::Matched {
        scenario: &set.document,
        element: scenario.element,
        name: &scenario.name,
        custom_levels: report_stylesheet.map_or(&[], |created| &created.custom_levels),
        schema,
        steps: steps.collect(),
        document_data: writes_data,
    }
}

/// The version of `family` that judges a document dated `as_of`: the last one whose period has
/// begun, the first when none has, the newest without a date.
fn version(family: &[RulePack], as_of: Option<Date>) -> &RulePack {
    let begun = as_of.map_or(family.len(), |day| {
        family.partition_point(|pack| pack.manifest().valid_from <= day)
    });
    &family[begun.saturating_sub(1)]
}

const UBL_INVOICE: &str = "urn:oasis:names:specification:ubl:schema:xsd:Invoice-2";
const UBL_CREDIT_NOTE: &str = "urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2";
const UBL_BASIC: &str = "urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2";
const CII_INVOICE: &str = "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100";
const CII_AGGREGATE: &str =
    "urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100";
const CII_DATA_TYPE: &str = "urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100";

/// The element child of `node` named `local` in `namespace`.
fn child(document: &Document, node: NodeId, namespace: &str, local: &str) -> Option<NodeId> {
    document.children(node).find(|&child| {
        document.kind(child) == NodeKind::Element
            && document.local_name(child) == Some(local)
            && document.namespace_uri(child) == Some(namespace)
    })
}

/// The issue date a UBL Invoice or CreditNote (`cbc:IssueDate`) or a CII invoice
/// (`ram:IssueDateTime`, format 102) states, `None` for any other document or a date that is
/// absent or unreadable.
fn issue_date(document: &Document) -> Option<Date> {
    let is_element = |&node: &NodeId| document.kind(node) == NodeKind::Element;
    let root = document.children(document.root()).find(is_element)?;
    let name = (document.namespace_uri(root)?, document.local_name(root)?);
    match name {
        (UBL_INVOICE, "Invoice") | (UBL_CREDIT_NOTE, "CreditNote") => {
            let date = child(document, root, UBL_BASIC, "IssueDate")?;
            ubl_date(&document.string_value(date))
        }
        (CII_INVOICE, "CrossIndustryInvoice") => {
            let exchanged = child(document, root, CII_INVOICE, "ExchangedDocument")?;
            let issued = child(document, exchanged, CII_AGGREGATE, "IssueDateTime")?;
            let text = child(document, issued, CII_DATA_TYPE, "DateTimeString")?;
            let is_102 = document.attributes(text).any(|attribute| {
                document.local_name(attribute) == Some("format")
                    && document.namespace_uri(attribute).is_none()
                    && document.value(attribute) == Some("102")
            });
            let digits = document.string_value(text);
            let digits = digits.trim();
            if !is_102 || digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Date::parse(&format!(
                "{}-{}-{}",
                &digits[..4],
                &digits[4..6],
                &digits[6..]
            ))
        }
        _ => None,
    }
}

/// The day of an `xs:date`, `YYYY-MM-DD` with an optional timezone, which is ignored.
fn ubl_date(text: &str) -> Option<Date> {
    let (day, zone) = text.trim().split_at_checked(10)?;
    let zoned = match zone.as_bytes() {
        [] | [b'Z'] => true,
        [b'+' | b'-', h1, h2, b':', m1, m2] => [h1, h2, m1, m2].iter().all(|b| b.is_ascii_digit()),
        _ => false,
    };
    zoned.then(|| Date::parse(day)).flatten()
}

/// The report on input that is not read as a document.
fn unreadable(error: &notar_xml::Error) -> Report {
    let rule = match error {
        notar_xml::Error::Doctype { .. } => "XML-DOCTYPE",
        _ => "XML-WELL-FORMED",
    };
    let finding = Finding::new(
        Some(rule.to_owned()),
        Severity::Fatal,
        String::new(),
        error.to_string(),
    );
    Report::new(
        Stage::WellFormedness,
        None,
        false,
        vec![finding],
        Vec::new(),
    )
}

/// A validation step of a scenario: a compiled stylesheet or a compiled Schematron source.
enum Step<'p> {
    Stylesheet(&'p Stylesheet),
    Source(&'p Schema),
}

impl Step<'_> {
    fn reads_clock(&self) -> bool {
        match self {
            Self::Stylesheet(stylesheet) => stylesheet.reads_clock(),
            Self::Source(schema) => schema.reads_clock(),
        }
    }
}

/// The report of `scenario` on `document`, and per Schematron step that was due whether it
/// produced output.
fn apply(
    pack: &RulePack,
    scenario: &Scenario,
    document: &Document,
    as_of: Option<Date>,
    options: &Options,
) -> Result<(Report, Vec<bool>), Error> {
    #[cfg(feature = "xsd")]
    {
        let findings = schema_findings(pack, scenario, document);
        // The schema declares no warnings: any finding rejects, whatever `acceptMatch` says.
        if !findings.is_empty() {
            let name = Some(scenario.name.clone());
            let mut report = Report::new(Stage::Schema, name, false, findings, Vec::new());
            report.pack = Some(pack_id(pack));
            return Ok((report, Vec::new()));
        }
    }
    let steps: Vec<_> = scenario
        .schematrons
        .iter()
        .map(|resource| {
            let location = resource.location.as_str();
            let step = match pack.schematron(location) {
                Some(schema) => Step::Source(schema),
                None => {
                    let stylesheet = pack.stylesheet(location);
                    let named = "a loaded pack compiles each Schematron resource it names";
                    Step::Stylesheet(stylesheet.expect(named))
                }
            };
            (location, step)
        })
        .collect();
    let date_missing = |location: &str| Error::DateNotSupplied {
        stylesheet: location.to_owned(),
    };
    if options.current_date_time.is_none()
        && let Some((location, _)) = steps.iter().find(|(_, step)| step.reads_clock())
    {
        return Err(date_missing(location));
    }

    let mut run = RunOptions::default();
    run.current_date_time = options.current_date_time;
    run.implicit_timezone = options.implicit_timezone;
    run.max_call_depth = options.max_call_depth;
    run.max_nodes = options.parse.max_nodes;
    run.resolver = Some(pack.resolver());
    let source_run = notar_schematron::RunOptions {
        phase: None,
        current_date_time: options.current_date_time,
        implicit_timezone: options.implicit_timezone,
        max_call_depth: Some(options.max_call_depth),
        max_nodes: Some(options.parse.max_nodes),
        resolver: Some(pack.resolver()),
    };
    let mut steps_left = options.step_budget;
    let (mut findings, mut svrl) = (Vec::new(), Vec::new());
    let mut produced = Vec::new();
    for (location, step) in steps {
        let output = match step {
            Step::Stylesheet(stylesheet) => {
                match stylesheet.run_within(document, &run, &mut steps_left) {
                    Ok(result) => {
                        notar_schematron::read(&result).map_err(|error| error.to_string())
                    }
                    Err(RunError::StepBudget { .. }) => {
                        let maximum = options.step_budget;
                        return Err(Error::StepBudget { maximum });
                    }
                    Err(RunError::CallDepth { maximum }) => {
                        return Err(Error::CallDepth { maximum });
                    }
                    Err(RunError::Tree(error @ notar_xml::Error::Limit { .. })) => {
                        return Err(Error::Limit(error));
                    }
                    Err(RunError::XPath(notar_xpath::Error::ClockNotSupplied(_))) => {
                        return Err(date_missing(location));
                    }
                    Err(error) => Err(error.to_string()),
                }
            }
            Step::Source(schema) => match schema.run_within(document, &source_run, &mut steps_left)
            {
                Ok(output) => Ok(output),
                Err(SourceError::XPath(notar_xpath::Error::StepBudget)) => {
                    let maximum = options.step_budget;
                    return Err(Error::StepBudget { maximum });
                }
                Err(SourceError::XPath(notar_xpath::Error::ClockNotSupplied(_))) => {
                    return Err(date_missing(location));
                }
                Err(SourceError::Function(RunError::CallDepth { maximum })) => {
                    return Err(Error::CallDepth { maximum });
                }
                Err(SourceError::Function(RunError::Tree(
                    error @ notar_xml::Error::Limit { .. },
                ))) => return Err(Error::Limit(error)),
                Err(error) => Err(error.to_string()),
            },
        };
        produced.push(output.is_ok());
        match output {
            Ok(output) => {
                let first = findings.len();
                findings.extend(notar_report::findings(&output, document));
                for finding in &mut findings[first..] {
                    if let Some(rule) = &finding.rule {
                        finding.business_terms = pack.business_terms(location, rule).to_vec();
                    }
                }
                svrl.push(output);
            }
            Err(error) => findings.push(Finding {
                cause: Some(format!("{location}: {error}")),
                ..Finding::new(
                    Some("PROCESSING_ERROR".to_owned()),
                    Severity::Error,
                    String::new(),
                    PROCESSING_ERROR_TEXT.to_owned(),
                )
            }),
        }
    }

    if let Some(report) = &scenario.report {
        kosit::apply_custom_levels(&mut findings, &report.custom_levels);
    }
    let accepted = accepted(pack, scenario, &findings, options)?;
    // Added after the acceptance, which judges the rules that ran.
    let manifest = pack.manifest();
    if let (Some(end), Some(day)) = (manifest.valid_until, as_of)
        && day > end
    {
        findings.insert(
            0,
            Finding::new(
                Some("PACK-EXPIRED".to_owned()),
                Severity::Warning,
                String::new(),
                pack_expired_text(&manifest.name, end, day),
            ),
        );
    }
    #[cfg(not(feature = "xsd"))]
    findings.insert(
        0,
        Finding::new(
            Some("XSD-SKIPPED".to_owned()),
            Severity::Warning,
            String::new(),
            XSD_SKIPPED_TEXT.to_owned(),
        ),
    );
    let name = Some(scenario.name.clone());
    let mut report = Report::new(Stage::Rules, name, accepted, findings, svrl);
    report.pack = Some(pack_id(pack));
    Ok((report, produced))
}

fn pack_id(pack: &RulePack) -> PackId {
    let manifest = pack.manifest();
    PackId {
        name: manifest.name.clone(),
        version: manifest.version.clone(),
    }
}

/// What the schema of `scenario` finds in `document`. The list is cut once the locations would
/// hold more than 8 MiB: each repeats the namespace names of all ancestors.
#[cfg(feature = "xsd")]
fn schema_findings(pack: &RulePack, scenario: &Scenario, document: &Document) -> Vec<Finding> {
    let set = pack.schema_set(&scenario.schemas[0].location);
    let set = set.expect("a loaded pack holds the schema set of each scenario");
    let mut places = BTreeMap::new();
    let mut room = 8 << 20;
    let mut findings = Vec::new();
    for found in set.validate(document) {
        let finding = |rule: &str, location, text| {
            Finding::new(Some(rule.to_owned()), Severity::Fatal, location, text)
        };
        let Some(location) = path(document, found.node, &mut places, room) else {
            let text = XSD_TRUNCATED_TEXT.to_owned();
            findings.push(finding("XSD-TRUNCATED", String::new(), text));
            break;
        };
        room -= location.len();
        findings.push(Finding {
            line: found.position.map(|position| position.line),
            column: found.position.map(|position| position.column),
            ..finding(found.code, location, found.message)
        });
    }
    findings
}

/// The XPath of `element` from the root, in the form the locations of the Schematron findings
/// take, or `None` where it is longer than `room`. `places` holds the position of each element
/// among its siblings of the same name; the children of a parent are counted once, so that many
/// findings do not cost quadratic time.
#[cfg(feature = "xsd")]
fn path(
    document: &Document,
    element: NodeId,
    places: &mut BTreeMap<NodeId, u32>,
    room: usize,
) -> Option<String> {
    let mut steps = Vec::new();
    let mut length = 0;
    let mut node = element;
    while let Some(parent) = document.parent(node) {
        if !places.contains_key(&node) {
            let mut counts = BTreeMap::new();
            for child in document.children(parent) {
                if document.kind(child) == NodeKind::Element {
                    // The document holds each namespace name once: its address stands for it.
                    let namespace = document.namespace_uri(child).map(str::as_ptr);
                    let name = (namespace, document.local_name(child));
                    let count = counts.entry(name).or_insert(0);
                    *count += 1;
                    places.insert(child, *count);
                }
            }
        }
        let local = document.local_name(node).unwrap_or_default();
        let namespace = document.namespace_uri(node).unwrap_or_default();
        let namespace = namespace.replace('\'', "''");
        let place = places[&node];
        let step = format!("/*:{local}[namespace-uri()='{namespace}'][{place}]");
        length += step.len();
        if length > room {
            return None;
        }
        steps.push(step);
        node = parent;
    }
    steps.reverse();
    Some(steps.concat())
}

/// Whether the `acceptMatch` of `scenario` holds on the assessment of `findings`; without one,
/// whether the assessment recommends to accept.
fn accepted(
    pack: &RulePack,
    scenario: &Scenario,
    findings: &[Finding],
    options: &Options,
) -> Result<bool, Error> {
    let Some(accept) = &scenario.accept else {
        return Ok(kosit::accepts(&scenario.name, findings));
    };
    let tree = kosit::assessment(&scenario.name, findings, options.parse.max_nodes)
        .map_err(Error::Limit)?;
    let mut context = DynamicContext::default();
    context.current_date_time = options.current_date_time;
    context.implicit_timezone = options.implicit_timezone;
    context.context_item = Some(Item::Node(context.add_document(&tree)));
    accept
        .expression
        .evaluate(&context)
        .and_then(|value| effective_boolean_value(&value))
        .map_err(|error| Error::Pack {
            pack: pack.manifest().name.clone(),
            error: notar_rules::Error::Defective {
                position: None,
                message: format!("acceptMatch of scenario {}: {error}", scenario.name),
            },
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The manifest checksum of the `default-report.xsl` of the KoSIT configurations.
    const DEFAULT_REPORT_SHA256: &str =
        "b40e53d6d170a1c482aedf09cb5d88ebc2e916db096237d6b3341457cd50e2d1";

    fn catalogue(xml: &str) -> Messages {
        Messages::read(xml.as_bytes()).expect("the inline catalogue reads")
    }

    fn finding(rule: &str, text: &str) -> Finding {
        Finding::new(
            Some(rule.to_owned()),
            Severity::Error,
            String::new(),
            text.to_owned(),
        )
    }

    #[test]
    fn language_english_override() {
        let english = catalogue(
            r#"<messages><message rule="R-1" text="Wrong {1}">Incorrect {1}</message></messages>"#,
        );
        assert_eq!(
            message(&finding("R-1", "Wrong 5"), &[&english]),
            "Incorrect 5"
        );
        assert_eq!(message(&finding("R-2", "Wrong 5"), &[&english]), "Wrong 5");
        assert_eq!(message(&finding("R-1", "Right 5"), &[&english]), "Right 5");
        assert_eq!(message(&finding("R-1", "Wrong 5"), &[]), "Wrong 5");
        let first = catalogue(
            r#"<messages><message rule="R-1" text="Wrong {1}">First</message></messages>"#,
        );
        let later = catalogue(
            r#"<messages><message rule="R-1" text="Wrong {1}">Later</message></messages>"#,
        );
        assert_eq!(
            message(&finding("R-1", "Wrong 5"), &[&first, &later]),
            "First"
        );
    }

    #[cfg(feature = "i18n-de")]
    #[test]
    fn junit_follows_the_chosen_language() {
        let validator = Validator::new(Vec::new()).expect("no packs, no overlap");
        let report = |bytes: &[u8], language| {
            let options = Options {
                language,
                ..Options::default()
            };
            validator.validate(bytes, &options).expect("a report")
        };
        let write = |report: &Report| junit(&[("d.xml", report)], 10_000).expect("small tree");
        for bytes in [&b"<r><a></r>"[..], b"<!DOCTYPE r><r/>"] {
            let english = report(bytes, Language::English);
            let mut german = report(bytes, Language::German);
            assert_eq!(english.findings.len(), 1);
            assert_ne!(german.findings[0].message, english.findings[0].message);
            let (english_xml, german_xml) = (write(&english), write(&german));
            assert_ne!(english_xml, german_xml);
            let start: String = german.findings[0].message.chars().take(10).collect();
            assert!(german_xml.contains(&start), "{start}: {german_xml}");
            german.findings[0]
                .message
                .clone_from(&english.findings[0].message);
            assert_eq!(write(&german), english_xml);
        }
    }

    /// The German of each of the own findings, with the parts the English text computed.
    #[cfg(feature = "i18n-de")]
    #[test]
    fn own_findings_in_german() {
        let german = Messages::built(Language::German).expect("German is built");
        let into = |rule: &str, text: &str| message(&finding(rule, text), &[&german]);

        for source in ["<r>", "", "<r><a></r>"] {
            let error = notar_xml::parse(source.as_bytes(), &notar_xml::Options::default())
                .expect_err("not well formed");
            let unread = unreadable(&error).findings.remove(0);
            assert_eq!(unread.rule.as_deref(), Some("XML-WELL-FORMED"));
            let expected = format!("Das Dokument ist nicht wohlgeformt: {}", unread.text);
            assert_eq!(into("XML-WELL-FORMED", &unread.text), expected);
        }
        let error = notar_xml::parse(b"<!DOCTYPE r><r/>", &notar_xml::Options::default())
            .expect_err("a DOCTYPE");
        let doctype = unreadable(&error).findings.remove(0);
        assert_eq!(doctype.rule.as_deref(), Some("XML-DOCTYPE"));
        let german_text = into("XML-DOCTYPE", &doctype.text);
        assert!(
            german_text.contains("Dokumenttypdeklaration"),
            "{german_text}"
        );
        assert!(german_text.starts_with("1:1: "), "{german_text}");

        assert_eq!(
            into("PROCESSING_ERROR", PROCESSING_ERROR_TEXT),
            "Die Regeln eines Prüfschritts konnten nicht ausgewertet werden."
        );
        assert_eq!(
            into("XSD-SKIPPED", XSD_SKIPPED_TEXT),
            "Das Dokument wurde nicht gegen sein XML-Schema geprüft: \
             Diese Programmversion enthält keine Schemaprüfung."
        );
        assert_eq!(
            into("XSD-TRUNCATED", XSD_TRUNCATED_TEXT),
            "Weitere Schemafehler werden nicht aufgeführt."
        );
        let day = |text| Date::parse(text).expect("a date");
        for (name, end, on) in [
            ("p-1", "2026-03-31", "2026-06-30"),
            ("Pack: with; punctuation 2", "2028-02-29", "2029-01-01"),
        ] {
            let text = pack_expired_text(name, day(end), day(on));
            assert_eq!(
                into("PACK-EXPIRED", &text),
                format!(
                    "Das Regelpaket {name} gilt bis {end}; für den {on} gilt keine Version seiner Familie."
                )
            );
        }
    }

    #[test]
    fn report_stylesheets_of_embedded_packs_are_recognized() {
        let validator = Validator::embedded().expect("the embedded packs load");
        for pack in validator.families.iter().flatten() {
            let name = &pack.manifest().name;
            let set = pack.scenarios();
            let default = checksum(pack, &set.no_scenario_report);
            assert_eq!(
                default,
                Some(DEFAULT_REPORT_SHA256),
                "{name}: noScenarioReport"
            );
            let created = set.scenarios.iter().filter_map(|s| s.report.as_ref());
            for report in created {
                let digest = checksum(pack, &report.resource);
                let known = [DEFAULT_REPORT_SHA256, XRECHNUNG_REPORT_SHA256];
                assert!(
                    digest.is_some_and(|d| known.contains(&d)),
                    "{name}: {digest:?}"
                );
            }
        }
    }

    /// The names of the packs of `validator`, in the order they are asked.
    fn pack_names(validator: &Validator) -> Vec<&str> {
        let packs = validator.families.iter().flatten();
        packs.map(|pack| pack.manifest().name.as_str()).collect()
    }

    #[test]
    fn embedded_packs_follow_features() {
        let validator = Validator::embedded().expect("the embedded packs load");
        let wanted: Vec<&str> = [
            (cfg!(feature = "rules-en16931"), "en16931-"),
            (cfg!(feature = "rules-xrechnung"), "xrechnung-"),
            (cfg!(feature = "rules-facturx"), "facturx-"),
        ]
        .into_iter()
        .filter_map(|(on, prefix)| on.then_some(prefix))
        .collect();
        let names = pack_names(&validator);
        assert_eq!(names.len(), wanted.len(), "{names:?}");
        for (name, prefix) in names.iter().zip(&wanted) {
            assert!(name.starts_with(prefix), "{names:?}");
        }
    }

    #[cfg(not(any(
        feature = "rules-en16931",
        feature = "rules-xrechnung",
        feature = "rules-facturx"
    )))]
    #[test]
    fn embedded_without_rule_features() {
        let validator = Validator::embedded().expect("no packs load");
        assert!(validator.families.is_empty());
        let invoice = include_bytes!("../../notar-cli/tests/data/valid-xrechnung-ubl.xml");
        let mut options = Options::default();
        options.set_clock(0);
        let report = validator.validate(invoice, &options).expect("a report");
        assert_eq!(report.verdict, Verdict::Invalid, "{report:?}");
        assert_eq!(report.scenario, None);
        assert_eq!(report.pack, None);
    }

    /// A guideline identifier of the XRechnung 3.0 CII profile, which the XRechnung pack and the
    /// Factur-X pack both admit.
    #[cfg(feature = "rules-facturx")]
    #[test]
    fn shared_identifier_follows_features() {
        let invoice = "<rsm:CrossIndustryInvoice \
             xmlns:rsm=\"urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100\" \
             xmlns:ram=\"urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100\">\
             <rsm:ExchangedDocumentContext>\
             <ram:GuidelineSpecifiedDocumentContextParameter><ram:ID>\
             urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0\
             </ram:ID></ram:GuidelineSpecifiedDocumentContextParameter>\
             </rsm:ExchangedDocumentContext></rsm:CrossIndustryInvoice>";
        let mut options = Options::default();
        options.set_clock(0);
        let validator = Validator::embedded().expect("the embedded packs load");
        let report = validator
            .validate(invoice.as_bytes(), &options)
            .expect("a report");
        let pack = report.pack.expect("a pack judged it");
        if cfg!(feature = "rules-xrechnung") {
            assert!(pack.name.starts_with("xrechnung-"), "{pack:?}");
        } else if !cfg!(feature = "rules-en16931") {
            assert_eq!(pack.name, "facturx-1.09.2");
            assert_eq!(
                report.scenario.as_deref(),
                Some("Factur-X 1.09.2 XRECHNUNG")
            );
        }
    }

    #[test]
    fn rule_family_parse() {
        assert!(matches!("kosit".parse(), Ok(RuleFamily::Kosit)));
        assert!(matches!("facturx".parse(), Ok(RuleFamily::FacturX)));
        for name in ["", "KoSIT", "FACTURX", "factur-x", " kosit", "kosit "] {
            let Err(error) = name.parse::<RuleFamily>() else {
                panic!("{name:?} is no rule family");
            };
            assert!(
                matches!(&error, Error::UnknownRuleFamily { name: held } if held == name),
                "{error:?}"
            );
            let text = error.to_string();
            for part in [&format!("{name:?}"), "kosit", "facturx"] {
                assert!(text.contains(part), "{name:?}: {text}");
            }
        }
    }

    #[cfg(all(not(feature = "xsd"), feature = "rules-xrechnung"))]
    #[test]
    fn stage_off_warns_that_the_schema_was_not_checked() {
        let validator = Validator::embedded().expect("the embedded packs load");
        let mut options = Options::default();
        options.set_clock(0);
        let invoice = include_bytes!("../../notar-cli/tests/data/valid-xrechnung-ubl.xml");
        let report = validator.validate(invoice, &options).expect("a report");
        assert_eq!(report.verdict, Verdict::ValidWithWarnings, "{report:?}");
        assert_eq!(report.stage, Stage::Rules);
        let [finding] = &report.findings[..] else {
            panic!("one finding: {report:?}")
        };
        assert_eq!(finding.rule.as_deref(), Some("XSD-SKIPPED"));
        assert_eq!(finding.severity, Severity::Warning);
        assert_eq!(finding.location, "");
    }

    #[test]
    fn set_clock_is_the_instant_in_utc() {
        let cast = |text: &str, target| {
            Atomic::String(text.into())
                .cast(target, &|_| None)
                .expect("a literal of its type")
        };
        for (seconds, text) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (-86_401, "1969-12-30T23:59:59Z"),
            (-62_167_219_201, "-0001-12-31T23:59:59Z"),
        ] {
            let mut options = Options::default();
            options.set_clock(seconds);
            assert_eq!(
                options.current_date_time.map(Atomic::DateTime),
                Some(cast(text, AtomicType::DateTime)),
                "{seconds}"
            );
            assert_eq!(
                options.implicit_timezone.map(Atomic::DayTimeDuration),
                Some(cast("PT0S", AtomicType::DayTimeDuration)),
                "{seconds}"
            );
        }
    }

    #[test]
    fn set_clock_past_the_years_of_a_date_time_leaves_the_clock_unset() {
        for seconds in [i64::MIN, i64::MAX] {
            let mut options = Options::default();
            options.set_clock(0);
            options.set_clock(seconds);
            assert!(options.current_date_time.is_none(), "{seconds}");
            assert!(options.implicit_timezone.is_none(), "{seconds}");
        }
    }
}
