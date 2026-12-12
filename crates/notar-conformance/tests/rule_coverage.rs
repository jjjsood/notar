//! Rule coverage: which rule IDs of each pack version fire, per invoice syntax, when the public
//! corpora and the mutants are validated with that version.

mod common;
#[path = "common/peppol.rs"]
mod peppol;
#[path = "common/releases.rs"]
mod releases;
#[path = "common/sources.rs"]
mod sources;

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use common::Members;
use notar::{Options, RulePack, Validator};
use notar_rules::Scenario;
use notar_schematron::Schema;
use notar_xml::{Document, NodeId, NodeKind};
use serde::Deserialize;

const SVRL: &str = "http://purl.oclc.org/dsdl/svrl";
const XSL: &str = "http://www.w3.org/1999/XSL/Transform";

/// A pack version and an invoice syntax, `UBL` or `CII`.
type Key = (String, String);

/// The rule IDs of one pack version in one syntax.
#[derive(Debug, Default, PartialEq)]
struct RuleIds {
    ids: BTreeSet<String>,
    /// Asserts and reports that carry no ID.
    without_id: usize,
}

/// A rule of `unreachable.json` (no schema-valid input makes it fire) or of `unfired.json` (no generated
/// mutant fires it yet), with the reason.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Listed {
    pack: String,
    syntax: String,
    rule: String,
    reason: String,
}

/// The counts of one (pack version, syntax) row.
#[derive(Debug, Default, PartialEq)]
struct Row {
    total: usize,
    fired: usize,
    unreachable: usize,
    unfired: usize,
    uncovered: usize,
}

/// What the rule IDs, the fired IDs and the two lists say together.
#[derive(Debug)]
struct Coverage {
    rows: BTreeMap<Key, Row>,
    /// Entries of either list that name no pack rule, a rule that fired or a rule the other list holds
    /// too, each described.
    stale: Vec<String>,
    /// (pack version, syntax, rule) of every rule that did not fire and is on neither list.
    uncovered: Vec<(String, String, String)>,
}

/// The IDs of the asserts and reports a compiled stylesheet writes into its report.
fn stylesheet_rule_ids(name: &str, bytes: &[u8]) -> RuleIds {
    let document = notar_xml::parse_resource(bytes, &Default::default())
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut found = RuleIds::default();
    collect_stylesheet_rules(&document, document.root(), &mut found);
    found
}

fn collect_stylesheet_rules(document: &Document, node: NodeId, found: &mut RuleIds) {
    for child in document.children(node) {
        if document.kind(child) != NodeKind::Element {
            continue;
        }
        let rule = document.namespace_uri(child) == Some(SVRL)
            && matches!(
                document.local_name(child),
                Some("failed-assert" | "successful-report")
            );
        if rule {
            // The ID is a literal attribute, or the text of an `xsl:attribute` child.
            let literal = common::attribute(document, child, "id").map(str::to_owned);
            let written = || {
                let attribute = common::children(document, child, XSL, "attribute")
                    .find(|&a| common::attribute(document, a, "name") == Some("id"))?;
                Some(document.string_value(attribute).trim().to_owned())
            };
            match literal.or_else(written).filter(|id| !id.is_empty()) {
                Some(id) => {
                    found.ids.insert(id);
                }
                None => found.without_id += 1,
            }
        }
        collect_stylesheet_rules(document, child, found);
    }
}

/// The IDs of the assertions of a loaded Schematron source.
fn schema_rule_ids(schema: &Schema) -> RuleIds {
    let mut found = RuleIds::default();
    let assertions = schema.patterns.iter().flat_map(|pattern| &pattern.rules);
    for assertion in assertions.flat_map(|rule| &rule.assertions) {
        match &assertion.id {
            Some(id) => {
                found.ids.insert(id.clone());
            }
            None => found.without_id += 1,
        }
    }
    found
}

/// The syntax of a scenario, from the root element its match expression opens with, as
/// `exists(/prefix:Root[...`.
fn syntax_of(scenario: &Scenario) -> &'static str {
    let step = scenario.matcher.text.split(['/', '[', ')']).nth(1);
    match step
        .and_then(|step| step.split_once(':'))
        .map(|(_, root)| root)
    {
        Some("Invoice" | "CreditNote") => "UBL",
        Some("CrossIndustryInvoice") => "CII",
        _ => panic!("{}: no UBL or CII document element", scenario.name),
    }
}

/// The rule IDs of every syntax the scenarios of `pack` name rule files for; `files` holds the
/// pack's files as (pack-relative path, content).
fn pack_rule_ids(pack: &RulePack, files: &[(&str, &[u8])]) -> BTreeMap<Key, RuleIds> {
    let name = &pack.manifest().name;
    let mut read: BTreeSet<(&str, &str)> = BTreeSet::new();
    for scenario in &pack.scenarios().scenarios {
        for resource in &scenario.schematrons {
            read.insert((syntax_of(scenario), &resource.location));
        }
    }
    let mut found: BTreeMap<Key, RuleIds> = BTreeMap::new();
    for (syntax, location) in read {
        let from_file = match pack.schematron(location) {
            Some(schema) => schema_rule_ids(schema),
            None => {
                let file = files.iter().find(|(path, _)| *path == location);
                let (_, bytes) = file.unwrap_or_else(|| panic!("{name}: no file {location}"));
                stylesheet_rule_ids(&format!("{name}/{location}"), bytes)
            }
        };
        let held = found
            .entry((name.to_owned(), syntax.to_owned()))
            .or_default();
        held.ids.extend(from_file.ids);
        held.without_id += from_file.without_id;
    }
    found
}

/// Reads a rule list (`unreachable.json` or `unfired.json`) from `bytes`; `path` only names it in errors.
fn parse_list(path: &Path, bytes: &[u8]) -> Result<Vec<Listed>, String> {
    let malformed = |detail: String| format!("{}: {detail}", path.display());
    let list: Vec<Listed> = serde_json::from_slice(bytes).map_err(|e| malformed(e.to_string()))?;
    let mut seen = BTreeSet::new();
    for entry in &list {
        let named = format!("entry ({}, {}, {})", entry.pack, entry.syntax, entry.rule);
        let fields = [&entry.pack, &entry.syntax, &entry.rule, &entry.reason];
        if fields.iter().any(|field| field.is_empty()) {
            return Err(malformed(format!("{named}: empty field")));
        }
        if !["UBL", "CII"].contains(&entry.syntax.as_str()) {
            return Err(malformed(format!("{named}: the syntax is UBL or CII")));
        }
        if !seen.insert((&entry.pack, &entry.syntax, &entry.rule)) {
            return Err(malformed(format!("{named}: second entry")));
        }
    }
    Ok(list)
}

/// Reads the rule list `name` that sits beside this crate's `FORMAT.md`.
fn read_list(name: &str) -> Vec<Listed> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    parse_list(&path, &bytes).unwrap_or_else(|e| panic!("{e}"))
}

/// The rows, and the failures, of the rule IDs of every (pack, syntax) against the IDs that fired and
/// the two lists: `unreachable` holds proven rules, `unfired` the reachable ones no mutant fires yet.
fn check(
    ids: &BTreeMap<Key, BTreeSet<String>>,
    fired: &BTreeMap<Key, BTreeSet<String>>,
    unreachable: &[Listed],
    unfired: &[Listed],
) -> Coverage {
    let empty = BTreeSet::new();
    let fired_in = |key: &Key| fired.get(key).unwrap_or(&empty);
    let mut stale = Vec::new();
    // The entries of a list that are not stale, by (pack, syntax); `file` names the list in messages.
    let mut read = |list: &[Listed], file: &str| {
        let mut listed: BTreeMap<Key, BTreeSet<String>> = BTreeMap::new();
        for entry in list {
            let key = (entry.pack.clone(), entry.syntax.clone());
            let named = format!("{file} {} {} {}", entry.pack, entry.syntax, entry.rule);
            let problem = match ids.get(&key) {
                None if ids.keys().any(|(pack, _)| *pack == entry.pack) => {
                    Some("the pack has no rules in that syntax")
                }
                None => Some("no such pack version"),
                Some(rules) if !rules.contains(&entry.rule) => Some("the pack has no such rule"),
                Some(_) if fired_in(&key).contains(&entry.rule) => Some("the rule fired"),
                Some(_) => None,
            };
            match problem {
                Some(problem) => stale.push(format!("{named}: {problem}")),
                None => {
                    listed.entry(key).or_default().insert(entry.rule.clone());
                }
            }
        }
        listed
    };
    let proven = read(unreachable, "unreachable.json");
    let mut reachable = read(unfired, "unfired.json");
    for (key, rules) in &mut reachable {
        rules.retain(|rule| {
            let also = proven.get(key).is_some_and(|proven| proven.contains(rule));
            if also {
                stale.push(format!(
                    "unfired.json {} {} {rule}: the rule is also in unreachable.json",
                    key.0, key.1
                ));
            }
            !also
        });
    }
    let mut rows = BTreeMap::new();
    let mut uncovered = Vec::new();
    for (key, rules) in ids {
        let fired_here = fired_in(key);
        let no_entries = BTreeSet::new();
        let unreachable = proven.get(key).unwrap_or(&no_entries);
        let unfired = reachable.get(key).unwrap_or(&no_entries);
        let missing = rules.iter().filter(|rule| {
            let rule = rule.as_str();
            !fired_here.contains(rule) && !unreachable.contains(rule) && !unfired.contains(rule)
        });
        let missing: Vec<&String> = missing.collect();
        rows.insert(
            key.clone(),
            Row {
                total: rules.len(),
                fired: rules.intersection(fired_here).count(),
                unreachable: unreachable.len(),
                unfired: unfired.len(),
                uncovered: missing.len(),
            },
        );
        for rule in missing {
            uncovered.push((key.0.clone(), key.1.clone(), rule.clone()));
        }
    }
    Coverage {
        rows,
        stale,
        uncovered,
    }
}

/// The packs that are only loaded, by file name below `$NOTAR_CORPUS/packs`, without `.pack`.
const LOAD_ONLY: [&str; 13] = [
    "en16931-1.3.6a+kosit-2021-11-15",
    "en16931-1.3.7+kosit-2022-11-15",
    "en16931-1.3.9+kosit-2023-05-12",
    "xrechnung-2.1.1+kosit-2021-11-15",
    "xrechnung-2.2.0+kosit-2022-11-15",
    "xrechnung-2.3.1+kosit-2023-05-12",
    "facturx-1.0.05",
    "facturx-1.0.06",
    "facturx-1.07.3",
    "facturx-1.09.2-xrechnung-1.2-2.3",
    "fr-ctc-1.4.0.04",
    "peppol-bis3-3.0.22",
    "peppol-bis3-3.1.0",
];

/// The FNFE checkout and the directory of it that holds the examples of the extended profile.
const FRENCH_CHECKOUT: &str = "fr-ctc-france-rfe-1.4.0.04";
const FRENCH_EXAMPLES: &str = "FNFE_RFE_INVOICE/Z.example/TEST/CII/EXTENDED-CTC-FR/";

/// A pack version, ready to validate with: a validator that holds this pack alone, so that no
/// `as_of` choice hides a rule of it.
struct Version {
    name: String,
    family: String,
    /// The syntax of each scenario, by its name.
    syntaxes: BTreeMap<String, &'static str>,
    validator: Validator,
}

/// The version `pack` is, and its rule IDs.
fn version_of(pack: RulePack, files: &[(&str, &[u8])]) -> (Version, BTreeMap<Key, RuleIds>) {
    let ids = pack_rule_ids(&pack, files);
    let scenarios = &pack.scenarios().scenarios;
    let syntaxes = scenarios
        .iter()
        .map(|s| (s.name.clone(), syntax_of(s)))
        .collect();
    let manifest = pack.manifest();
    let (name, family) = (manifest.name.clone(), manifest.family.clone());
    let version = Version {
        name,
        family,
        syntaxes,
        validator: Validator::new(vec![pack]).expect("one pack"),
    };
    (version, ids)
}

/// The 3 embedded packs and the 13 that are only loaded, each as one version, with their rule IDs.
fn pack_versions(corpus: &Path) -> (Vec<Version>, BTreeMap<Key, RuleIds>) {
    let mut versions = Vec::new();
    let mut all_ids = BTreeMap::new();
    let mut add = |pack: RulePack, files: &[(&str, &[u8])]| {
        let (version, ids) = version_of(pack, files);
        all_ids.extend(ids);
        versions.push(version);
    };
    for embedded in notar_rules::embedded() {
        let pack =
            RulePack::load(embedded.files).unwrap_or_else(|e| panic!("{}: {e}", embedded.name));
        add(pack, embedded.files);
    }
    for name in LOAD_ONLY {
        let path = corpus.join("packs").join(format!("{name}.pack"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| {
            panic!(
                "{}: {e}; write it with `python3 tools/packs/build.py --load-only`",
                path.display()
            )
        });
        let entries = releases::pack_file_entries(&path, &bytes);
        let files: Vec<(&str, &[u8])> = entries
            .iter()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
            .collect();
        let pack = RulePack::load(&files).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert_eq!(pack.manifest().name, name, "{}", path.display());
        add(pack, &files);
    }
    let names: BTreeSet<&str> = versions.iter().map(|v| v.name.as_str()).collect();
    assert_eq!(names.len(), versions.len(), "a pack version twice");
    assert_eq!(versions.len(), 16, "3 embedded and 13 loaded pack versions");
    (versions, all_ids)
}

/// A document to validate, and the scenario of a Peppol pack that judges it, when it has one.
struct Pooled {
    key: String,
    bytes: Vec<u8>,
    scenario: Option<&'static str>,
}

/// The keys `index` lists, a JSON list of objects with a `key`.
fn mutant_keys(index: &Path) -> Vec<String> {
    let bytes = std::fs::read(index).unwrap_or_else(|e| panic!("{}: {e}", index.display()));
    let entries: Vec<serde_json::Value> =
        serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{}: {e}", index.display()));
    let key = |entry: &serde_json::Value| {
        let key = entry["key"].as_str();
        key.unwrap_or_else(|| panic!("{}: an entry without a key: {entry}", index.display()))
            .to_owned()
    };
    entries.iter().map(key).collect()
}

/// Every public document the manifest pins as a corpus, the examples of the Factur-X archive and
/// of the French profile, the Peppol test files and the mutants.
fn document_pool(corpus: &Path, mutants: &[String]) -> Vec<Pooled> {
    let mut pool = Vec::new();
    for entry in common::manifest_entries() {
        let id = common::field(&entry, "id");
        if peppol::is_release(&entry) {
            for input in peppol::peppol_inputs(corpus, &entry).inputs {
                let scenario = Some(input.scenario);
                pool.push(Pooled {
                    key: input.key,
                    bytes: input.bytes,
                    scenario,
                });
            }
            continue;
        }
        let below = match (entry["kind"].as_str().unwrap_or_default(), id) {
            (
                "test corpus" | "release test corpus" | "sample corpus" | "release sample corpus",
                _,
            ) => "",
            (_, "facturx-zugferd-2.5.2") => "Examples/",
            (_, FRENCH_CHECKOUT) => FRENCH_EXAMPLES,
            _ => continue,
        };
        for (member, bytes) in common::pinned_members(corpus, &entry) {
            if member.starts_with(below) && member.to_ascii_lowercase().ends_with(".xml") {
                pool.push(Pooled {
                    key: format!("{id}/{member}"),
                    bytes,
                    scenario: None,
                });
            }
        }
    }
    for key in mutants {
        let path = corpus.join("mutants").join(key);
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let scenario = key
            .starts_with("mutants-phive/")
            .then(|| peppol::scenario_of(&bytes))
            .flatten();
        pool.push(Pooled {
            key: key.clone(),
            bytes,
            scenario,
        });
    }
    let keys: BTreeSet<&str> = pool.iter().map(|d| d.key.as_str()).collect();
    assert_eq!(keys.len(), pool.len(), "a document key twice");
    pool
}

/// What validating the pool with one version found.
#[derive(Default)]
struct Run {
    /// The rule of every finding, by the syntax of the scenario that judged.
    fired: BTreeMap<Key, BTreeSet<String>>,
    /// Documents a scenario of the version matched.
    judged: usize,
    processing_errors: usize,
}

impl Run {
    fn merge(&mut self, other: Run) {
        for (key, rules) in other.fired {
            self.fired.entry(key).or_default().extend(rules);
        }
        self.judged += other.judged;
        self.processing_errors += other.processing_errors;
    }
}

/// How many uncovered rules a failure names.
const UNCOVERED_SHOWN: usize = 50;

/// Documents one job of the work queue validates.
const JOB_DOCUMENTS: usize = 8;

/// The jobs for `versions` versions over `documents` documents: (version, document range), every
/// version's first slice before any version's second, so that the slow versions do not all
/// start last.
fn jobs(versions: usize, documents: usize) -> Vec<(usize, Range<usize>)> {
    let slices = documents.div_ceil(JOB_DOCUMENTS);
    (0..slices)
        .flat_map(|slice| {
            let start = slice * JOB_DOCUMENTS;
            let range = start..(start + JOB_DOCUMENTS).min(documents);
            (0..versions).map(move |version| (version, range.clone()))
        })
        .collect()
}

/// Validates every document of `pool` with `version`.
fn run_slice(version: &Version, pool: &[Pooled]) -> Run {
    let Version {
        name,
        family,
        syntaxes,
        validator,
    } = version;
    let mut run = Run::default();
    for document in pool {
        let (now, zone) = common::fixed_clock();
        let mut options = Options::default();
        options.current_date_time = Some(now);
        options.implicit_timezone = Some(zone);
        if family == "peppol-bis3" {
            options.scenario = document.scenario.map(str::to_owned);
        }
        let report = validator
            .validate(&document.bytes, &options)
            .unwrap_or_else(|e| panic!("{name}: {}: {e}", document.key));
        let Some(scenario) = report.scenario.as_deref().filter(|_| report.pack.is_some()) else {
            continue;
        };
        run.judged += 1;
        let syntax = syntaxes[scenario];
        let fired = run
            .fired
            .entry((name.to_owned(), syntax.to_owned()))
            .or_default();
        for rule in report.findings.iter().filter_map(|f| f.rule.as_deref()) {
            if rule == "PROCESSING_ERROR" {
                run.processing_errors += 1;
            }
            fired.insert(rule.to_owned());
        }
    }
    run
}

/// Validates every document of `pool` with every version on one work queue that all host threads
/// pull jobs from; returns each version's findings and the seconds its jobs took, summed over
/// the threads.
fn run_queue(versions: &[Version], pool: &[Pooled]) -> Vec<(Run, f64)> {
    let queue = jobs(versions.len(), pool.len());
    let next = AtomicUsize::new(0);
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get());
    let done: Vec<Vec<(usize, Run, f64)>> = std::thread::scope(|scope| {
        let (queue, next) = (&queue, &next);
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(move || {
                    let mut done = Vec::new();
                    while let Some((version, range)) =
                        queue.get(next.fetch_add(1, Ordering::Relaxed))
                    {
                        let started = Instant::now();
                        let run = run_slice(&versions[*version], &pool[range.clone()]);
                        done.push((*version, run, started.elapsed().as_secs_f64()));
                    }
                    done
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|e| std::panic::resume_unwind(e))
            })
            .collect()
    });
    let mut merged: Vec<(Run, f64)> = versions.iter().map(|_| (Run::default(), 0.0)).collect();
    for (version, run, seconds) in done.into_iter().flatten() {
        merged[version].0.merge(run);
        merged[version].1 += seconds;
    }
    merged
}

#[test]
fn every_pack_rule_fires() {
    let Some(corpus) = common::corpus_root() else {
        return;
    };
    if !corpus.join("packs").is_dir() {
        eprintln!(
            "skipped: no {}/packs; write it with `python3 tools/packs/build.py --load-only`",
            corpus.display()
        );
        return;
    }
    let index = corpus.join("mutants/index.json");
    if !index.is_file() {
        eprintln!(
            "skipped: no {}; write it with `python3 tools/mutate/mutate.py`",
            index.display()
        );
        return;
    }
    let started = Instant::now();
    let (unreachable, unfired) = (read_list("unreachable.json"), read_list("unfired.json"));

    let (versions, ids) = pack_versions(&corpus);
    let pool = document_pool(&corpus, &mutant_keys(&index));
    let runs = run_queue(&versions, &pool);

    let fired: BTreeMap<Key, BTreeSet<String>> =
        runs.iter().flat_map(|(run, _)| run.fired.clone()).collect();
    let rule_sets = ids
        .iter()
        .map(|(key, found)| (key.clone(), found.ids.clone()))
        .collect();
    let coverage = check(&rule_sets, &fired, &unreachable, &unfired);
    for ((pack, syntax), row) in &coverage.rows {
        println!(
            "{pack:<40} {syntax} rules {:>4}  fired {:>4}  unreachable {:>3}  unfired {:>4}  uncovered {:>4}",
            row.total, row.fired, row.unreachable, row.unfired, row.uncovered
        );
    }
    for (version, (run, seconds)) in versions.iter().zip(&runs) {
        let name = &version.name;
        let without_id: usize = ids
            .iter()
            .filter(|((pack, _), _)| pack == name)
            .map(|(_, found)| found.without_id)
            .sum();
        println!(
            "{name:<40} judged {:>5} documents, {} PROCESSING_ERROR findings, {without_id} rules without an ID, {seconds:.1} CPU s",
            run.judged, run.processing_errors
        );
    }
    let rows: String = coverage
        .uncovered
        .iter()
        .map(|(pack, syntax, rule)| format!("{pack}\t{syntax}\t{rule}\n"))
        .collect();
    let written = Path::new(env!("CARGO_TARGET_TMPDIR")).join("uncovered.tsv");
    std::fs::write(&written, rows).unwrap_or_else(|e| panic!("{}: {e}", written.display()));
    println!(
        "{} documents, {} pack versions, {} uncovered rules written to {}, {:.1} s wall",
        pool.len(),
        runs.len(),
        coverage.uncovered.len(),
        written.display(),
        started.elapsed().as_secs_f64()
    );
    assert!(
        coverage.stale.is_empty(),
        "stale entries in unreachable.json or unfired.json:\n{}",
        coverage.stale.join("\n")
    );
    let shown: Vec<String> = coverage
        .uncovered
        .iter()
        .take(UNCOVERED_SHOWN)
        .map(|(pack, syntax, rule)| format!("{pack} {syntax} {rule}"))
        .collect();
    assert!(
        coverage.uncovered.is_empty(),
        "{} rules fire in no document and are on neither list; the first {}:\n{}",
        coverage.uncovered.len(),
        shown.len(),
        shown.join("\n")
    );
}

fn key(pack: &str, syntax: &str) -> Key {
    (pack.to_owned(), syntax.to_owned())
}

fn set(rules: &[&str]) -> BTreeSet<String> {
    rules.iter().map(|rule| (*rule).to_owned()).collect()
}

fn entry(pack: &str, syntax: &str, rule: &str) -> Listed {
    Listed {
        pack: pack.to_owned(),
        syntax: syntax.to_owned(),
        rule: rule.to_owned(),
        reason: "no schema-valid input reaches it".to_owned(),
    }
}

const STYLESHEET: &str = r#"<xsl:stylesheet version="2.0"
    xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
    xmlns:svrl="http://purl.oclc.org/dsdl/svrl">
  <xsl:template match="/">
    <svrl:active-pattern><xsl:attribute name="id">PATTERN-1</xsl:attribute></svrl:active-pattern>
    <svrl:failed-assert id="BR-01" test="a"/>
    <svrl:failed-assert test="b"><xsl:attribute name="id"> BR-02 </xsl:attribute></svrl:failed-assert>
    <svrl:successful-report id="BR-03" test="c"/>
    <svrl:failed-assert test="d"/>
    <svrl:failed-assert id="BR-01" test="e"/>
  </xsl:template>
</xsl:stylesheet>"#;

const SOURCE: &str = r#"<schema xmlns="http://purl.oclc.org/dsdl/schematron" queryBinding="xslt2">
  <pattern>
    <rule context="/">
      <assert id="S-1" test="true()">one</assert>
      <report id="S-2" test="false()">two</report>
      <assert test="true()">no id</assert>
    </rule>
    <rule context="/*"><assert id="S-3" test="true()">three</assert></rule>
    <include href="included.sch"/>
  </pattern>
</schema>"#;

/// A rule the source above includes: a new ID, and one the source already holds.
const INCLUDED: &str = r#"<rule xmlns="http://purl.oclc.org/dsdl/schematron" context="/*/*">
  <assert id="S-4" test="true()">four</assert>
  <assert id="S-1" test="true()">one again</assert>
</rule>"#;

#[test]
fn pack_rule_ids_are_read() {
    // A literal ID, one written through `xsl:attribute`, a report, and an assert without an ID;
    // the ID of an active pattern is no rule, and a rule ID twice is one ID.
    let found = stylesheet_rule_ids("synthetic.xsl", STYLESHEET.as_bytes());
    assert_eq!(found.ids, set(&["BR-01", "BR-02", "BR-03"]));
    assert_eq!(found.without_id, 1);

    // A Schematron source loaded through the source route, with an assert, a report and an assert
    // without an ID, and an included file with an assert of its own and one repeating an ID.
    let members: Arc<Members> = Arc::new(BTreeMap::from([
        ("rules.sch".to_owned(), SOURCE.as_bytes().to_vec()),
        ("included.sch".to_owned(), INCLUDED.as_bytes().to_vec()),
    ]));
    let schema = sources::load_schema(&members, "rules.sch").expect("a loadable source");
    let found = schema_rule_ids(&schema);
    assert_eq!(found.ids, set(&["S-1", "S-2", "S-3", "S-4"]));
    assert_eq!(found.without_id, 1);

    // The embedded packs: every (pack, syntax) has rules, the CEN pack holds BR-01 in both.
    let mut seen = BTreeSet::new();
    for embedded in notar_rules::embedded() {
        let pack = RulePack::load(embedded.files).expect("an embedded pack loads");
        for (key, rules) in pack_rule_ids(&pack, embedded.files) {
            assert!(!rules.ids.is_empty(), "{key:?} holds no rule");
            if key.0 == "en16931-1.3.16+kosit-2026-08-31" && rules.ids.contains("BR-01") {
                seen.insert(key.1.clone());
            }
            assert!(["UBL", "CII"].contains(&key.1.as_str()), "{key:?}");
        }
    }
    assert_eq!(seen, set(&["CII", "UBL"]));
}

#[test]
fn coverage_gaps_and_stale_entries_fail() {
    let ids = BTreeMap::from([
        (key("p", "UBL"), set(&["A", "B", "C"])),
        (key("p", "CII"), set(&["A", "D"])),
    ]);
    // A rule fired in UBL does not cover the same ID in CII; an ID outside the pack is no rule.
    let fired = BTreeMap::from([(key("p", "UBL"), set(&["A", "cvc-complex-type.2.4.a"]))]);
    let row = |total, fired, unreachable, unfired, uncovered| Row {
        total,
        fired,
        unreachable,
        unfired,
        uncovered,
    };

    let none = check(&ids, &fired, &[], &[]);
    assert!(none.stale.is_empty());
    assert_eq!(none.rows[&key("p", "UBL")], row(3, 1, 0, 0, 2));
    assert_eq!(none.rows[&key("p", "CII")], row(2, 0, 0, 0, 2));
    let gaps = [
        ("p", "CII", "A"),
        ("p", "CII", "D"),
        ("p", "UBL", "B"),
        ("p", "UBL", "C"),
    ];
    let gaps =
        gaps.map(|(pack, syntax, rule)| (pack.to_owned(), syntax.to_owned(), rule.to_owned()));
    assert_eq!(none.uncovered, gaps);

    // A listed rule that does not fire is neither uncovered nor stale, on either list.
    let listed = check(&ids, &fired, &[entry("p", "UBL", "B")], &[]);
    assert!(listed.stale.is_empty());
    assert_eq!(listed.rows[&key("p", "UBL")], row(3, 1, 1, 0, 1));
    assert_eq!(listed.uncovered.len(), 3);
    let both_lists = check(
        &ids,
        &fired,
        &[entry("p", "UBL", "B")],
        &[entry("p", "UBL", "C"), entry("p", "CII", "A")],
    );
    assert!(both_lists.stale.is_empty());
    assert_eq!(both_lists.rows[&key("p", "UBL")], row(3, 1, 1, 1, 0));
    assert_eq!(both_lists.rows[&key("p", "CII")], row(2, 0, 0, 1, 1));
    assert_eq!(both_lists.uncovered.len(), 1);
    assert_eq!(both_lists.uncovered[0].2, "D");

    // Each stale kind fails alone and names its entry, whichever list holds it; the rule stays uncovered.
    let stale = |list: Vec<Listed>, other: Vec<Listed>, named: &str| {
        let found = check(&ids, &fired, &list, &other);
        assert_eq!(found.stale.len(), 1, "{:?}", found.stale);
        assert!(found.stale[0].contains(named), "{:?}", found.stale);
    };
    let uncovered_after =
        |list: Vec<Listed>, other: Vec<Listed>| check(&ids, &fired, &list, &other).uncovered.len();
    for unreachable in [true, false] {
        let on = |rule: Listed| -> (Vec<Listed>, Vec<Listed>) {
            if unreachable {
                (vec![rule], vec![])
            } else {
                (vec![], vec![rule])
            }
        };
        for (syntax, rule, named) in [
            ("UBL", "A", "p UBL A"),
            ("CII", "B", "p CII B"),
            ("UBL", "Z", "p UBL Z"),
        ] {
            let (list, other) = on(entry("p", syntax, rule));
            stale(list, other, named);
        }
        let (list, other) = on(entry("q", "UBL", "A"));
        stale(list, other, "q UBL A");
        let (list, other) = on(entry("p", "UBL", "Z"));
        assert_eq!(
            uncovered_after(list, other),
            4,
            "a stale entry covers nothing"
        );
    }

    // A row on both lists is stale on the unfired one, which then covers nothing; the proven entry stays.
    let twice = check(
        &ids,
        &fired,
        &[entry("p", "UBL", "B")],
        &[entry("p", "UBL", "B")],
    );
    assert_eq!(twice.stale.len(), 1, "{:?}", twice.stale);
    assert!(twice.stale[0].contains("p UBL B"), "{:?}", twice.stale);
    assert!(twice.stale[0].contains("unfired.json"), "{:?}", twice.stale);
    assert_eq!(twice.rows[&key("p", "UBL")], row(3, 1, 1, 0, 1));
}

#[test]
fn jobs_cover_every_version_and_document_once_slice_by_slice() {
    let versions = 3;
    let documents = 2 * JOB_DOCUMENTS + 3;
    let all = jobs(versions, documents);
    // Slice-major: every version's first slice before any version's second.
    let slice_of = |job: &(usize, Range<usize>)| job.1.start / JOB_DOCUMENTS;
    assert!(
        all.windows(2)
            .all(|pair| slice_of(&pair[0]) <= slice_of(&pair[1]))
    );
    assert_eq!(all.len(), versions * 3);
    let mut seen = BTreeSet::new();
    for (version, range) in &all {
        assert!(range.len() <= JOB_DOCUMENTS && !range.is_empty());
        for document in range.clone() {
            assert!(
                seen.insert((*version, document)),
                "{version} {document} twice"
            );
        }
    }
    assert_eq!(seen.len(), versions * documents);
    assert!(jobs(versions, 0).is_empty());
}

#[test]
fn unreachable_list_is_refused_when_malformed() {
    let path = Path::new("unreachable.json");
    let refused = |text: &str| parse_list(path, text.as_bytes()).expect_err(text);
    let one = |field: &str, value: &str| {
        let mut entry = serde_json::json!({
            "pack": "p", "syntax": "UBL", "rule": "A", "reason": "r"
        });
        entry[field] = serde_json::Value::from(value);
        format!("[{entry}]")
    };
    assert_eq!(parse_list(path, b"[]").expect("an empty list").len(), 0);
    assert!(parse_list(path, one("rule", "B").as_bytes()).is_ok());
    for field in ["pack", "syntax", "rule", "reason"] {
        refused(&one(field, ""));
    }
    refused(&one("syntax", "XML"));
    let extra = r#"[{"pack":"p","syntax":"UBL","rule":"A","reason":"r","ticket":"t"}]"#;
    refused(extra);
    let twice = r#"{"pack":"p","syntax":"UBL","rule":"A","reason":"r"}"#;
    refused(&format!("[{twice},{twice}]"));
    refused(r#"{"pack":"p"}"#);
    refused("[1]");
}

#[test]
fn checked_in_rule_lists_parse() {
    let (unreachable, unfired) = (read_list("unreachable.json"), read_list("unfired.json"));
    let proven: BTreeSet<_> = unreachable
        .iter()
        .map(|e| (&e.pack, &e.syntax, &e.rule))
        .collect();
    for e in &unfired {
        assert!(
            !proven.contains(&(&e.pack, &e.syntax, &e.rule)),
            "{} {} {} is on both lists",
            e.pack,
            e.syntax,
            e.rule
        );
    }
}
