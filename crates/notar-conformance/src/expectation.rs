//! Typed expectation values, their reader and the refusals around it.
//! The file format itself is defined in the crate documentation.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use sha2::{Digest as _, Sha256};

/// The major format version this reader understands.
const SUPPORTED_MAJOR: u32 = 1;

const SVRL_NAMESPACE: &str = "http://purl.oclc.org/dsdl/svrl";

/// What no canonical SVRL may hold: processor metadata and paths of the recording machine.
const FORBIDDEN_IN_SVRL: [&str; 4] = ["<svrl:metadata", "file:", "document=\"/", "documents=\"/"];

/// What no normalized KoSIT report may hold: the recorder's container path of the input document.
const FORBIDDEN_IN_KOSIT_REPORT: &str = "/w/in/";

/// Which reference implementation produced a recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reference {
    /// Saxon-HE running a stylesheet over a document.
    Saxon,
    /// The KoSIT validator.
    Kosit,
    /// The Mustang validator.
    Mustang,
    /// phive running a Peppol validation execution set.
    Phive,
}

impl Reference {
    /// The directory name below `expectations/` and the value of the `reference` field.
    pub fn as_str(self) -> &'static str {
        match self {
            Reference::Saxon => "saxon",
            Reference::Kosit => "kosit",
            Reference::Mustang => "mustang",
            Reference::Phive => "phive",
        }
    }
}

/// One finding of a reference. Ordered by rule, location, severity and message type.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
pub struct Finding {
    /// Rule identifier as the reference reports it.
    pub rule: String,
    /// Location as the reference reports it, never a file path: an XPath, or
    /// `<line>:<column>` for a schema message that has no XPath.
    pub location: String,
    /// Severity as the reference reports it.
    pub severity: String,
    /// Mustang's message type, which tells the validation stage; every Mustang finding has one.
    #[serde(default, rename = "type")]
    pub message_type: Option<String>,
}

/// The KoSIT validator's overall result for a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// The document was accepted.
    Accept,
    /// The document was rejected, including when no scenario matched.
    Reject,
}

/// The Mustang validator's overall result for a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MustangVerdict {
    /// The document is valid.
    Valid,
    /// The document is invalid, including when Mustang could not read it.
    Invalid,
}

/// phive's overall result for a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PhiveVerdict {
    /// The document passed every layer of the validation execution set.
    Valid,
    /// A layer reported an error, including a document that is not well-formed.
    Invalid,
}

/// What Saxon produced for a stylesheet and document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaxonResult {
    /// Canonical SVRL text without `svrl:metadata`.
    Svrl(String),
    /// The Saxon error code of a refused document, for example `SXXP0003`.
    Refusal(String),
}

/// The reference-specific part of a recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// A Saxon recording.
    Saxon {
        /// Stylesheet key, in the same form as a document key.
        stylesheet: String,
        /// The SVRL or the refusal.
        result: SaxonResult,
    },
    /// A KoSIT recording.
    Kosit {
        /// The overall verdict.
        verdict: Verdict,
        /// The matched scenario, `None` when no scenario matched.
        scenario: Option<String>,
        /// The normalized report XML of a recording, `None` for a result built from Notar's side.
        report: Option<String>,
    },
    /// A Mustang recording.
    Mustang {
        /// The overall verdict.
        verdict: MustangVerdict,
        /// The profile identifier Mustang reports, `None` when it reports none.
        profile: Option<String>,
    },
    /// A phive recording.
    Phive {
        /// The overall verdict.
        verdict: PhiveVerdict,
        /// The validation execution set that ran, for example `eu.peppol.bis3:invoice:2026.11`.
        vesid: String,
    },
}

/// One recording: what a reference said about one document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expectation {
    /// Document key, `<manifest entry id>/<path>`.
    pub document: String,
    /// SHA-256 of the corpus manifest the recording was made against, lowercase hex.
    pub manifest_sha256: String,
    /// SHA-256 of the document's bytes, lowercase hex; recorded for documents outside the corpus
    /// manifest, `None` for a corpus recording.
    pub document_sha256: Option<String>,
    /// Findings, sorted; duplicates are kept.
    pub findings: Vec<Finding>,
    /// The reference-specific result.
    pub outcome: Outcome,
}

impl Expectation {
    /// The reference that produced this recording.
    pub fn reference(&self) -> Reference {
        match self.outcome {
            Outcome::Saxon { .. } => Reference::Saxon,
            Outcome::Kosit { .. } => Reference::Kosit,
            Outcome::Mustang { .. } => Reference::Mustang,
            Outcome::Phive { .. } => Reference::Phive,
        }
    }

    /// The recording key: `<stylesheet>/<document>` for Saxon, else the document
    /// key.
    pub fn key(&self) -> String {
        match &self.outcome {
            Outcome::Saxon { stylesheet, .. } => format!("{stylesheet}/{}", self.document),
            Outcome::Kosit { .. } | Outcome::Mustang { .. } | Outcome::Phive { .. } => {
                self.document.clone()
            }
        }
    }

    /// The path below the expectation root where this recording belongs.
    fn layout_path(&self) -> String {
        format!("{}/{}.json", self.reference().as_str(), self.key())
    }
}

/// One item of an expression result: its string value and primitive type.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Item {
    /// The string value.
    pub value: String,
    /// The local name of the primitive type in the XML Schema namespace, or `other`.
    #[serde(rename = "type")]
    pub primitive: String,
}

/// What Saxon produced for one expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpressionResult {
    /// The result sequence, empty for the empty sequence.
    Items(Vec<Item>),
    /// The expression raised an error.
    Error {
        /// The error code, for example `FOAR0001`.
        code: String,
        /// The first line of the message.
        message: String,
    },
}

/// One recorded expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpressionRow {
    /// The expression text.
    pub expression: String,
    /// What Saxon produced.
    pub result: ExpressionResult,
}

/// The recording of an expression list: one row per expression id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpressionTable {
    /// SHA-256 of the corpus manifest the recording was made against, lowercase hex.
    pub manifest_sha256: String,
    /// The container image, by digest, that evaluated the expressions.
    pub image: String,
    /// The rows by id.
    pub rows: BTreeMap<String, ExpressionRow>,
}

/// The canonical SVRL of `doc`, as the `svrl` field of a Saxon recording holds it.
///
/// Refuses a result that still holds a substring a recording must not have.
pub fn canonical_svrl(doc: &notar_xml::Document) -> Result<String, Error> {
    let svrl = notar_xml::canonicalize(doc, |doc, node| {
        doc.namespace_uri(node) != Some(SVRL_NAMESPACE) || doc.local_name(node) != Some("metadata")
    });
    match FORBIDDEN_IN_SVRL.into_iter().find(|bad| svrl.contains(bad)) {
        Some(found) => Err(Error::ForbiddenSvrl { found }),
        None => Ok(svrl),
    }
}

/// Why a file, an entry or a result was refused. Every variant but [`Error::ForbiddenSvrl`]
/// names the file or the entry.
#[derive(Debug)]
pub enum Error {
    /// The canonical SVRL of a tree holds a substring a recording must not have.
    ForbiddenSvrl {
        /// The substring found.
        found: &'static str,
    },
    /// The file or directory could not be read.
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        source: io::Error,
    },
    /// Not valid JSON, a required field is missing or has the wrong type, or the
    /// content breaks the field rules.
    Malformed {
        /// The refused file.
        path: PathBuf,
        /// What is wrong, with line and column when the JSON itself is invalid.
        detail: String,
    },
    /// The major format version is not supported.
    UnknownVersion {
        /// The refused file.
        path: PathBuf,
        /// The `format_version` value found.
        found: String,
    },
    /// The content breaks a normalization rule (absolute path, `svrl:metadata`).
    Unnormalized {
        /// The refused file.
        path: PathBuf,
        /// Which rule and what offends it.
        detail: String,
    },
    /// The recording was made against a different manifest.
    StaleManifest {
        /// The refused file.
        path: PathBuf,
        /// The hash the file carries.
        recorded: String,
        /// The hash the caller supplied.
        expected: String,
    },
    /// A file in a reference tree is not where its keys put it, or is not a recording.
    Misplaced {
        /// The refused file.
        path: PathBuf,
        /// What belongs there instead.
        expected: String,
    },
    /// An exception entry matches no difference.
    UnusedException {
        /// The recording key the entry names.
        document: String,
        /// The rule the entry names.
        rule: String,
    },
    /// A line that waits for a ticket matches no difference.
    StaleAwaiting {
        /// The recording key the line names.
        document: String,
        /// The rule the line names.
        rule: String,
    },
    /// A line that waits for a ticket is also an exception entry.
    ListedTwice {
        /// The recording key of the line.
        document: String,
        /// The rule of the line.
        rule: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::ForbiddenSvrl { found } => {
                write!(f, "canonical SVRL still holds {found:?}")
            }
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Malformed { path, detail } => {
                write!(f, "{}: malformed: {detail}", path.display())
            }
            Error::UnknownVersion { path, found } => write!(
                f,
                "{}: unsupported format_version {found:?}, this reader supports major version {SUPPORTED_MAJOR}",
                path.display()
            ),
            Error::Unnormalized { path, detail } => {
                write!(f, "{}: not normalized: {detail}", path.display())
            }
            Error::StaleManifest {
                path,
                recorded,
                expected,
            } => write!(
                f,
                "{}: recorded against manifest {recorded}, current manifest is {expected}; record again",
                path.display()
            ),
            Error::Misplaced { path, expected } => {
                write!(f, "{}: misplaced, expected {expected}", path.display())
            }
            Error::UnusedException { document, rule } => write!(
                f,
                "exception for document {document:?}, rule {rule:?} matches no difference; remove it"
            ),
            Error::StaleAwaiting { document, rule } => write!(
                f,
                "line awaiting a ticket for document {document:?}, rule {rule:?} matches no difference; remove it"
            ),
            Error::ListedTwice { document, rule } => write!(
                f,
                "document {document:?}, rule {rule:?} is on both the exception list and the list of lines awaiting a ticket"
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Header {
    format_version: String,
}

#[derive(Deserialize)]
struct Digest {
    #[serde(default)]
    document_sha256: Option<String>,
}

/// A field that must be present but may be `null`.
fn required_nullable<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(d)
}

#[derive(Deserialize)]
#[serde(tag = "reference", rename_all = "lowercase")]
enum Raw {
    Saxon {
        document: String,
        manifest_sha256: String,
        findings: Vec<Finding>,
        stylesheet: String,
        svrl: Option<String>,
        refusal: Option<String>,
    },
    Kosit {
        document: String,
        manifest_sha256: String,
        findings: Vec<Finding>,
        verdict: Verdict,
        #[serde(deserialize_with = "required_nullable")]
        scenario: Option<String>,
        report: String,
    },
    Mustang {
        document: String,
        manifest_sha256: String,
        findings: Vec<Finding>,
        verdict: MustangVerdict,
        #[serde(deserialize_with = "required_nullable")]
        profile: Option<String>,
    },
    Phive {
        document: String,
        manifest_sha256: String,
        findings: Vec<Finding>,
        verdict: PhiveVerdict,
        vesid: String,
    },
}

/// Parses one expectation file. `path` only names the file in errors;
/// `manifest_sha256` is the lowercase hex SHA-256 of the current corpus manifest.
pub fn parse(path: &Path, bytes: &[u8], manifest_sha256: &str) -> Result<Expectation, Error> {
    let malformed = |detail: String| Error::Malformed {
        path: path.to_path_buf(),
        detail,
    };
    let unnormalized = |detail: String| Error::Unnormalized {
        path: path.to_path_buf(),
        detail,
    };

    check_version(path, bytes)?;

    let raw: Raw = serde_json::from_slice(bytes).map_err(|e| malformed(e.to_string()))?;
    let (document, recorded, mut findings, outcome) = match raw {
        Raw::Saxon {
            document,
            manifest_sha256,
            findings,
            stylesheet,
            svrl,
            refusal,
        } => {
            check_key("stylesheet", &stylesheet).map_err(unnormalized)?;
            let result = match (svrl, refusal) {
                (Some(svrl), None) => {
                    if let Some(bad) = FORBIDDEN_IN_SVRL.into_iter().find(|bad| svrl.contains(bad))
                    {
                        return Err(unnormalized(format!("svrl contains {bad:?}")));
                    }
                    SaxonResult::Svrl(svrl)
                }
                (None, Some(refusal)) => SaxonResult::Refusal(refusal),
                _ => {
                    return Err(malformed(
                        "a saxon recording needs exactly one of svrl and refusal".to_string(),
                    ));
                }
            };
            (
                document,
                manifest_sha256,
                findings,
                Outcome::Saxon { stylesheet, result },
            )
        }
        Raw::Kosit {
            document,
            manifest_sha256,
            findings,
            verdict,
            scenario,
            report,
        } => {
            if report.contains(FORBIDDEN_IN_KOSIT_REPORT) {
                return Err(unnormalized(format!(
                    "report contains {FORBIDDEN_IN_KOSIT_REPORT:?}"
                )));
            }
            (
                document,
                manifest_sha256,
                findings,
                Outcome::Kosit {
                    verdict,
                    scenario,
                    report: Some(report),
                },
            )
        }
        Raw::Mustang {
            document,
            manifest_sha256,
            findings,
            verdict,
            profile,
        } => {
            if findings.iter().any(|f| f.message_type.is_none()) {
                return Err(malformed("a mustang finding needs a type".to_string()));
            }
            (
                document,
                manifest_sha256,
                findings,
                Outcome::Mustang { verdict, profile },
            )
        }
        Raw::Phive {
            document,
            manifest_sha256,
            findings,
            verdict,
            vesid,
        } => (
            document,
            manifest_sha256,
            findings,
            Outcome::Phive { verdict, vesid },
        ),
    };
    check_key("document", &document).map_err(unnormalized)?;
    check_manifest(path, &recorded, manifest_sha256)?;
    let digest: Digest = serde_json::from_slice(bytes).map_err(|e| malformed(e.to_string()))?;
    if let Some(found) = &digest.document_sha256
        && !is_hex_digest(found)
    {
        return Err(malformed(format!(
            "document_sha256 {found:?} is not 64 lowercase hex digits"
        )));
    }
    findings.sort();
    Ok(Expectation {
        document,
        manifest_sha256: recorded,
        document_sha256: digest.document_sha256,
        findings,
        outcome,
    })
}

/// Refuses bytes that are not JSON with a `major.minor` `format_version` of a supported major.
fn check_version(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let malformed = |detail: String| Error::Malformed {
        path: path.to_path_buf(),
        detail,
    };
    let header: Header = serde_json::from_slice(bytes).map_err(|e| malformed(e.to_string()))?;
    let major = major_of(&header.format_version).ok_or_else(|| {
        malformed(format!(
            "format_version {:?} is not \"major.minor\"",
            header.format_version
        ))
    })?;
    if major != SUPPORTED_MAJOR {
        return Err(Error::UnknownVersion {
            path: path.to_path_buf(),
            found: header.format_version,
        });
    }
    Ok(())
}

fn is_hex_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Artefact kinds no recording depends on; editing one leaves [`manifest_sha256`] unchanged.
const UNRECORDED_KINDS: [&str; 3] = ["licence text", "message texts", "unicode data"];

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Lowercase hex SHA-256 of the corpus manifest in canonical JSON (sorted keys, no whitespace,
/// UTF-8) without its `licence text`, `message texts` and `unicode data` artefacts, the value a
/// recording stores as `manifest_sha256`.
pub fn manifest_sha256(manifest: &[u8]) -> Result<String, serde_json::Error> {
    let mut manifest: serde_json::Value = serde_json::from_slice(manifest)?;
    if let Some(artefacts) = manifest
        .get_mut("artefacts")
        .and_then(serde_json::Value::as_array_mut)
    {
        artefacts.retain(|a| {
            !a.get("kind")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|kind| UNRECORDED_KINDS.contains(&kind))
        });
    }
    Ok(sha256_hex(&serde_json::to_vec(&manifest)?))
}

/// Refuses a recorded manifest hash that is not 64 lowercase hex digits or differs from `expected`.
fn check_manifest(path: &Path, recorded: &str, expected: &str) -> Result<(), Error> {
    if !is_hex_digest(recorded) {
        return Err(Error::Malformed {
            path: path.to_path_buf(),
            detail: format!("manifest_sha256 {recorded:?} is not 64 lowercase hex digits"),
        });
    }
    if recorded != expected {
        return Err(Error::StaleManifest {
            path: path.to_path_buf(),
            recorded: recorded.to_string(),
            expected: expected.to_string(),
        });
    }
    Ok(())
}

#[derive(Deserialize)]
struct RawExpressionError {
    code: String,
    message: String,
}

#[derive(Deserialize)]
struct RawExpressionRow {
    id: String,
    expression: String,
    items: Option<Vec<Item>>,
    error: Option<RawExpressionError>,
}

#[derive(Deserialize)]
struct RawExpressionTable {
    manifest_sha256: String,
    image: String,
    rows: Vec<RawExpressionRow>,
}

/// Parses an expression table. `path` only names the file in errors;
/// `manifest_sha256` is the lowercase hex SHA-256 of the current corpus manifest.
pub fn parse_expressions(
    path: &Path,
    bytes: &[u8],
    manifest_sha256: &str,
) -> Result<ExpressionTable, Error> {
    let malformed = |detail: String| Error::Malformed {
        path: path.to_path_buf(),
        detail,
    };
    check_version(path, bytes)?;
    let raw: RawExpressionTable =
        serde_json::from_slice(bytes).map_err(|e| malformed(e.to_string()))?;
    check_manifest(path, &raw.manifest_sha256, manifest_sha256)?;
    let mut rows = BTreeMap::new();
    for row in raw.rows {
        let result = match (row.items, row.error) {
            (Some(items), None) => ExpressionResult::Items(items),
            (None, Some(e)) => ExpressionResult::Error {
                code: e.code,
                message: e.message,
            },
            _ => {
                return Err(malformed(format!(
                    "row {:?} needs exactly one of items and error",
                    row.id
                )));
            }
        };
        let expression = row.expression;
        if rows
            .insert(row.id.clone(), ExpressionRow { expression, result })
            .is_some()
        {
            return Err(malformed(format!("duplicate row id {:?}", row.id)));
        }
    }
    Ok(ExpressionTable {
        manifest_sha256: raw.manifest_sha256,
        image: raw.image,
        rows,
    })
}

/// Reads and parses an expression table.
pub fn read_expressions(path: &Path, manifest_sha256: &str) -> Result<ExpressionTable, Error> {
    let bytes = fs::read(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_expressions(path, &bytes, manifest_sha256)
}

/// The major number of a `major.minor` version of decimal digits, `None` for any other text.
fn major_of(version: &str) -> Option<u32> {
    let (major, minor) = version.split_once('.')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (digits(major) && digits(minor)).then(|| major.parse().ok())?
}

/// Checks that `key` is a relative `/`-separated path without `.` or `..` segments.
fn check_key(field: &str, key: &str) -> Result<(), String> {
    let first = key.split('/').next().unwrap_or_default();
    if key.contains('\\')
        || first.contains(':')
        || key.split('/').any(|s| matches!(s, "" | "." | ".."))
    {
        return Err(format!(
            "{field} {key:?} is not a relative corpus path (no leading `/`, `\\`, drive or scheme, empty, `.` or `..` segment)"
        ));
    }
    Ok(())
}

/// Reads and parses one expectation file.
pub fn read(path: &Path, manifest_sha256: &str) -> Result<Expectation, Error> {
    let bytes = fs::read(path).map_err(|source| Error::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse(path, &bytes, manifest_sha256)
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), Error> {
    let io = |source| Error::Io {
        path: dir.to_path_buf(),
        source,
    };
    for entry in fs::read_dir(dir).map_err(io)? {
        let path = entry.map_err(io)?.path();
        if path.is_dir() {
            collect_files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// Reads every recording of one reference below `root/<reference>/`, sorted by path.
/// Refuses a file that is not `.json` or whose place differs from the one its keys give.
pub fn read_reference(
    root: &Path,
    reference: Reference,
    manifest_sha256: &str,
) -> Result<Vec<Expectation>, Error> {
    let mut files = Vec::new();
    collect_files(&root.join(reference.as_str()), &mut files)?;
    files.sort();
    files
        .iter()
        .map(|path| {
            if path.extension().is_none_or(|e| e != "json") {
                return Err(Error::Misplaced {
                    path: path.clone(),
                    expected: "a .json expectation file".to_string(),
                });
            }
            let expectation = read(path, manifest_sha256)?;
            let expected = expectation.layout_path();
            let actual = path
                .strip_prefix(root)
                .map(|p| {
                    p.components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/")
                })
                .unwrap_or_default();
            if actual == expected {
                Ok(expectation)
            } else {
                Err(Error::Misplaced {
                    path: path.clone(),
                    expected: format!("{}/{expected}", root.display()),
                })
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const OTHER: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    fn sample(rel: &str) -> Expectation {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/data/expectations")
            .join(rel);
        read(&path, HASH).unwrap_or_else(|e| panic!("{e}"))
    }

    fn finding(rule: &str, location: &str) -> Finding {
        Finding {
            rule: rule.into(),
            location: location.into(),
            severity: "fatal".into(),
            message_type: None,
        }
    }

    const SAMPLE_REPORT: &str = r#"<rep:report xmlns:rep="http://www.xoev.de/de/validator/varl/1"><rep:timestamp>1970-01-01T00:00:00Z</rep:timestamp></rep:report>"#;

    fn kosit(version: &str, findings: &str) -> String {
        format!(
            r#"{{"format_version":"{version}","reference":"kosit","document":"c/d.xml",
            "manifest_sha256":"{HASH}","verdict":"accept","scenario":null,"findings":{findings},"report":"<rep:report/>"}}"#
        )
    }

    #[test]
    fn kosit_recording_report() {
        let report = r#"<rep:report><rep:timestamp>1970-01-01T00:00:00Z</rep:timestamp><p title=\"docs/a.xml\">[message text]</p></rep:report>"#;
        let with = kosit("1.0", "[]").replace("<rep:report/>", report);
        let read = parse_str(&with).unwrap();
        let Outcome::Kosit {
            report: Some(stored),
            ..
        } = &read.outcome
        else {
            panic!("no report: {read:?}");
        };
        assert_eq!(stored, &report.replace("\\\"", "\""));

        let without = kosit("1.0", "[]").replace(r#","report":"<rep:report/>""#, "");
        let err = parse_str(&without).unwrap_err();
        assert!(matches!(&err, Error::Malformed { .. }), "{err}");
        assert!(err.to_string().contains("report"), "{err}");

        for leaked in [
            "/w/in/00000.xml",
            "<rep:documentReference>/w/in/00000.xml</rep:documentReference>",
            "<p title=\\\"x\\\">See file:/w/in/a.xml</p>",
        ] {
            let text = kosit("1.0", "[]").replace("<rep:report/>", leaked);
            let err = parse_str(&text).expect_err(leaked);
            assert!(
                matches!(&err, Error::Unnormalized { .. }),
                "{leaked}: {err}"
            );
            assert!(err.to_string().contains("/w/in/"), "{err}");
        }
    }

    fn mustang(verdict: &str, profile: &str, findings: &str) -> String {
        format!(
            r#"{{"format_version":"1.0","reference":"mustang","document":"c/d.xml",
            "manifest_sha256":"{HASH}","verdict":"{verdict}",{profile}"findings":{findings}}}"#
        )
    }

    #[test]
    fn reads_the_document_digest() {
        let digest = "ab".repeat(32);
        let with = |text: &str| {
            let field = format!(r#""document_sha256":{text},"findings""#);
            kosit("1.0", "[]").replace(r#""findings""#, &field)
        };
        let read = parse_str(&with(&format!("\"{digest}\""))).unwrap();
        assert_eq!(read.document_sha256.as_deref(), Some(digest.as_str()));
        assert_eq!(
            parse_str(&kosit("1.0", "[]")).unwrap().document_sha256,
            None
        );
        for bad in [
            digest.to_uppercase(),
            digest[1..].to_string(),
            format!("{digest}0"),
            "g".repeat(64),
            String::new(),
        ] {
            let error = parse_str(&with(&format!("\"{bad}\""))).unwrap_err();
            assert!(
                matches!(&error, Error::Malformed { detail, .. } if detail.contains("document_sha256")),
                "{bad:?}: {error:?}"
            );
        }
        assert!(matches!(
            parse_str(&with("7")).unwrap_err(),
            Error::Malformed { .. }
        ));
    }

    #[test]
    fn reads_mustang() {
        let valid = parse_str(&mustang("valid", r#""profile":null,"#, "[]")).unwrap();
        assert_eq!(valid.reference(), Reference::Mustang);
        assert_eq!(valid.key(), "c/d.xml");
        assert_eq!(
            valid.outcome,
            Outcome::Mustang {
                verdict: MustangVerdict::Valid,
                profile: None
            }
        );

        let findings = r#"[{"rule":"R","severity":"notice","location":"/a","type":"27"},
            {"rule":"","severity":"error","location":"7:31","type":"18"}]"#;
        let text = mustang("invalid", r#""profile":"urn:p","#, findings);
        let tree = TempTree::new("mustang");
        tree.write("mustang/c/d.xml.json", &text);
        let read = read_reference(&tree.0, Reference::Mustang, HASH).unwrap();
        assert_eq!(
            read[0].outcome,
            Outcome::Mustang {
                verdict: MustangVerdict::Invalid,
                profile: Some("urn:p".into())
            }
        );
        let types: Vec<_> = read[0]
            .findings
            .iter()
            .map(|f| (f.location.as_str(), f.message_type.as_deref()))
            .collect();
        assert_eq!(types, [("7:31", Some("18")), ("/a", Some("27"))]);

        let plain = r#"[{"rule":"R","severity":"error","location":"/a"}]"#;
        let kosit_plain = parse_str(&kosit("1.0", plain)).unwrap();
        assert_eq!(kosit_plain.findings[0].message_type, None);
        let typed = r#"[{"rule":"R","severity":"error","location":"/a","type":"x"}]"#;
        assert!(parse_str(&kosit("1.0", typed)).is_ok());
    }

    #[test]
    fn refuses_mustang() {
        let profile = r#""profile":null,"#;
        let untyped = r#"[{"rule":"R","severity":"error","location":"/a"}]"#;
        for (name, text, fragment) in [
            ("verdict", mustang("accept", profile, "[]"), "accept"),
            ("profile", mustang("valid", "", "[]"), "profile"),
            ("type", mustang("invalid", profile, untyped), "type"),
        ] {
            let err = parse_str(&text).unwrap_err();
            let message = err.to_string();
            assert!(matches!(err, Error::Malformed { .. }), "{name}: {message}");
            assert!(
                message.contains("x/doc.json") && message.contains(fragment),
                "{name}: {message}"
            );
        }
        let stale = mustang("valid", profile, "[]").replace(HASH, OTHER);
        let err = parse_str(&stale).unwrap_err();
        assert!(matches!(err, Error::StaleManifest { .. }), "{err}");
        assert!(err.to_string().contains("x/doc.json"), "{err}");
    }

    fn phive(verdict: &str, vesid: &str, findings: &str) -> String {
        format!(
            r#"{{"format_version":"1.0","reference":"phive","document":"c/d.xml/test-1",
            "manifest_sha256":"{HASH}",{vesid}"verdict":"{verdict}","findings":{findings}}}"#
        )
    }

    #[test]
    fn reads_phive() {
        let vesid = r#""vesid":"eu.peppol.bis3:creditnote:2026.5","#;
        let valid = parse_str(&phive("valid", vesid, "[]")).unwrap();
        assert_eq!(valid.reference(), Reference::Phive);
        assert_eq!(valid.key(), "c/d.xml/test-1");
        assert_eq!(
            valid.outcome,
            Outcome::Phive {
                verdict: PhiveVerdict::Valid,
                vesid: "eu.peppol.bis3:creditnote:2026.5".into()
            }
        );

        let findings = r#"[{"rule":"R2","severity":"WARN","location":"/a"},
            {"rule":"","severity":"ERROR","location":"7:31"},
            {"rule":"R1","severity":"ERROR","location":""}]"#;
        let tree = TempTree::new("phive");
        tree.write(
            "phive/c/d.xml/test-1.json",
            &phive("invalid", vesid, findings),
        );
        let read = read_reference(&tree.0, Reference::Phive, HASH).unwrap();
        assert_eq!(read[0].outcome.clone(), {
            Outcome::Phive {
                verdict: PhiveVerdict::Invalid,
                vesid: "eu.peppol.bis3:creditnote:2026.5".into(),
            }
        });
        let rules: Vec<_> = read[0].findings.iter().map(|f| f.rule.as_str()).collect();
        assert_eq!(rules, ["", "R1", "R2"]);
        assert_eq!(read[0].findings[0].message_type, None);
    }

    #[test]
    fn refuses_phive() {
        let vesid = r#""vesid":"eu.peppol.bis3:invoice:2026.11","#;
        let no_verdict = phive("valid", vesid, "[]").replace(r#""verdict":"valid","#, "");
        for (name, text, fragment) in [
            ("verdict", phive("accept", vesid, "[]"), "accept"),
            ("missing verdict", no_verdict, "verdict"),
            ("vesid", phive("valid", "", "[]"), "vesid"),
        ] {
            let err = parse_str(&text).unwrap_err();
            let message = err.to_string();
            assert!(matches!(err, Error::Malformed { .. }), "{name}: {message}");
            assert!(
                message.contains("x/doc.json") && message.contains(fragment),
                "{name}: {message}"
            );
        }
        let stale = phive("valid", vesid, "[]").replace(HASH, OTHER);
        let err = parse_str(&stale).unwrap_err();
        assert!(matches!(err, Error::StaleManifest { .. }), "{err}");
        assert!(err.to_string().contains("x/doc.json"), "{err}");
    }

    fn saxon(document: &str, stylesheet: &str, outcome: &str) -> String {
        format!(
            r#"{{"format_version":"1.0","reference":"saxon","document":{document:?},
            "manifest_sha256":"{HASH}","stylesheet":{stylesheet:?},"findings":[],{outcome}}}"#
        )
    }

    fn parse_str(text: &str) -> Result<Expectation, Error> {
        parse(Path::new("x/doc.json"), text.as_bytes(), HASH)
    }

    /// A directory under the system temp dir, removed on drop.
    struct TempTree(PathBuf);

    impl TempTree {
        fn new(test: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("notar-conformance-{}-{test}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempTree(dir)
        }

        fn write(&self, rel: &str, content: &str) -> PathBuf {
            let path = self.0.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn reads() {
        let svrl = sample("saxon/sch/validation.xsl/corpus-a/inv/one.xml.json");
        assert_eq!(svrl.reference(), Reference::Saxon);
        assert_eq!(svrl.document, "corpus-a/inv/one.xml");
        assert_eq!(svrl.manifest_sha256, HASH);
        assert_eq!(
            svrl.findings,
            vec![
                Finding {
                    rule: "BR-01".into(),
                    location: "/*:Invoice[1]/*:ID[1]".into(),
                    severity: "fatal".into(),
                    message_type: None
                },
                Finding {
                    rule: "BR-01".into(),
                    location: "/*:Invoice[1]/*:ID[2]".into(),
                    severity: "fatal".into(),
                    message_type: None
                },
            ]
        );
        let Outcome::Saxon { stylesheet, result } = &svrl.outcome else {
            panic!("not saxon")
        };
        assert_eq!(stylesheet, "sch/validation.xsl");
        let SaxonResult::Svrl(text) = result else {
            panic!("no svrl")
        };
        assert!(text.starts_with("<svrl:schematron-output"));

        let refusal = sample("saxon/sch/validation.xsl/corpus-a/inv/bad.xml.json");
        assert!(refusal.findings.is_empty());
        assert_eq!(
            refusal.outcome,
            Outcome::Saxon {
                stylesheet: "sch/validation.xsl".into(),
                result: SaxonResult::Refusal("SXXP0003".into())
            }
        );

        let accept = sample("kosit/corpus-a/inv/one.xml.json");
        assert_eq!(accept.reference(), Reference::Kosit);
        assert_eq!(accept.findings.len(), 1);
        assert_eq!(accept.findings[0].rule, "BR-DE-21");
        assert_eq!(accept.findings[0].severity, "warning");
        assert_eq!(
            accept.outcome,
            Outcome::Kosit {
                verdict: Verdict::Accept,
                scenario: Some("EN16931 XRechnung (UBL Invoice)".into()),
                report: Some(SAMPLE_REPORT.into())
            }
        );

        let reject = sample("kosit/corpus-a/inv/none.xml.json");
        assert_eq!(
            reject.outcome,
            Outcome::Kosit {
                verdict: Verdict::Reject,
                scenario: None,
                report: Some(SAMPLE_REPORT.into())
            }
        );
    }

    #[test]
    fn finding_order() {
        let a = r#"{"rule":"R1","severity":"fatal","location":"/a"}"#;
        let b = r#"{"rule":"R1","severity":"fatal","location":"/b"}"#;
        let c = r#"{"rule":"R0","severity":"warning","location":"/z"}"#;
        let one = parse_str(&kosit("1.0", &format!("[{a},{b},{c}]"))).unwrap();
        let two = parse_str(&kosit("1.0", &format!("[{c},{b},{a}]"))).unwrap();
        assert_eq!(one, two);
        assert_eq!(
            one.findings,
            vec![
                finding("R0", "/z").with_severity("warning"),
                finding("R1", "/a"),
                finding("R1", "/b")
            ]
        );

        let dup = parse_str(&kosit("1.0", &format!("[{a},{a}]"))).unwrap();
        assert_eq!(dup.findings, vec![finding("R1", "/a"), finding("R1", "/a")]);
    }

    #[test]
    fn schema_findings_read_back() {
        let cvc = r#"{"rule":"cvc-type.3.1.3","severity":"error","location":"7:31"}"#;
        let generic = r#"{"rule":"generic-error","severity":"warning","location":"7:31"}"#;
        let read = parse_str(&kosit("1.0", &format!("[{cvc},{generic}]"))).unwrap();
        assert_eq!(
            read.findings,
            vec![
                finding("cvc-type.3.1.3", "7:31").with_severity("error"),
                finding("generic-error", "7:31").with_severity("warning"),
            ]
        );
    }

    impl Finding {
        fn with_severity(mut self, severity: &str) -> Self {
            self.severity = severity.into();
            self
        }
    }

    #[test]
    fn version() {
        for found in ["2.0", "0.9"] {
            let err = parse_str(&format!(r#"{{"format_version":"{found}"}}"#)).unwrap_err();
            assert!(matches!(&err, Error::UnknownVersion { found: f, .. } if f == found));
            let message = err.to_string();
            assert!(
                message.contains("x/doc.json") && message.contains(found),
                "{message}"
            );
        }
        assert!(parse_str(&kosit("1.0", "[]")).is_ok());
        let extra = kosit("1.7", "[]").replacen('{', r#"{"added_later":[1,2],"#, 1);
        assert!(parse_str(&extra).is_ok());

        let missing = kosit("1.0", "[]").replace(r#""format_version":"1.0","#, "");
        assert!(matches!(parse_str(&missing), Err(Error::Malformed { .. })));
        for bad in ["1", "one.zero", "1.", "1.0.0", ""] {
            assert!(
                matches!(parse_str(&kosit(bad, "[]")), Err(Error::Malformed { .. })),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rejects_malformed() {
        let ok_saxon = r#""svrl":"<svrl:schematron-output/>""#;
        let cases: Vec<(&str, String, &str)> = vec![
            ("invalid json", "{".into(), "line 1"),
            (
                "missing field",
                kosit("1.0", "[]").replace(r#""verdict":"accept","#, ""),
                "verdict",
            ),
            (
                "unknown reference",
                kosit("1.0", "[]").replace("kosit", "nonesuch"),
                "nonesuch",
            ),
            (
                "both outcomes",
                saxon(
                    "c/d.xml",
                    "s.xsl",
                    &format!(r#"{ok_saxon},"refusal":"SXXP0003""#),
                ),
                "exactly one",
            ),
            (
                "neither outcome",
                saxon("c/d.xml", "s.xsl", r#""x":1"#),
                "exactly one",
            ),
            (
                "scenario missing",
                kosit("1.0", "[]").replace(r#""scenario":null,"#, ""),
                "scenario",
            ),
            (
                "short hash",
                kosit("1.0", "[]").replace(HASH, "abc"),
                "manifest_sha256",
            ),
            (
                "uppercase hash",
                kosit("1.0", "[]").replace(HASH, &HASH.to_uppercase()),
                "manifest_sha256",
            ),
        ];
        for (name, text, problem) in cases {
            let err = parse_str(&text).expect_err(name);
            assert!(matches!(err, Error::Malformed { .. }), "{name}: {err}");
            let message = err.to_string();
            assert!(
                message.contains("x/doc.json") && message.contains(problem),
                "{name}: {message}"
            );
        }

        let tree = TempTree::new("malformed");
        let missing = read(&tree.0.join("nope.json"), HASH).unwrap_err();
        assert!(matches!(missing, Error::Io { .. }));
        assert!(missing.to_string().contains("nope.json"));
        let directory = read(&tree.0, HASH).unwrap_err();
        assert!(matches!(directory, Error::Io { .. }));
        assert!(directory.to_string().contains("notar-conformance-"));
    }

    #[test]
    fn rejects_unnormalized() {
        for key in [
            "/home/u/x.xml",
            "C:/x.xml",
            "file:///x.xml",
            "../x.xml",
            "a/../b.xml",
            "a/./b.xml",
            // spliced into JSON text, so the backslash is escaped there
            "a\\\\b.xml",
            "a//b.xml",
            "",
        ] {
            let document = kosit("1.0", "[]").replace("c/d.xml", key);
            let err = parse_str(&document).expect_err(key);
            assert!(
                matches!(&err, Error::Unnormalized { .. }),
                "document {key:?}: {err}"
            );
            assert!(err.to_string().contains("x/doc.json"));
            let stylesheet = saxon("c/d.xml", key, r#""refusal":"SXXP0003""#);
            let err = parse_str(&stylesheet).expect_err(key);
            assert!(
                matches!(&err, Error::Unnormalized { .. }),
                "stylesheet {key:?}: {err}"
            );
        }

        for svrl in [
            "<svrl:schematron-output><svrl:metadata/></svrl:schematron-output>",
            "<svrl:schematron-output><svrl:active-pattern document=\\\"file:/tmp/a.xml\\\"/></svrl:schematron-output>",
            "<svrl:schematron-output><svrl:active-pattern document=\\\"/tmp/a.xml\\\"/></svrl:schematron-output>",
            "<svrl:schematron-output documents=\\\"/tmp/a.xml\\\"/>",
        ] {
            let text = saxon("c/d.xml", "s.xsl", &format!(r#""svrl":"{svrl}""#));
            let err = parse_str(&text).expect_err(svrl);
            assert!(matches!(&err, Error::Unnormalized { .. }), "{svrl}: {err}");
        }

        let xpath = kosit(
            "1.0",
            r#"[{"rule":"R","severity":"fatal","location":"/*:Invoice[1]"}]"#,
        );
        assert!(parse_str(&xpath).is_ok());
    }

    #[test]
    fn stale_manifest() {
        let tree = TempTree::new("stale");
        let doc = |name: &str, hash: &str| {
            kosit("1.0", "[]")
                .replace("c/d.xml", &format!("c/{name}.xml"))
                .replace(HASH, hash)
        };
        tree.write("kosit/c/a.xml.json", &doc("a", HASH));
        let stale = tree.write("kosit/c/b.xml.json", &doc("b", OTHER));
        tree.write("kosit/c/c.xml.json", &doc("c", HASH));

        let err = read(&stale, HASH).unwrap_err();
        assert!(matches!(&err, Error::StaleManifest { .. }));
        let err = read_reference(&tree.0, Reference::Kosit, HASH).unwrap_err();
        let message = err.to_string();
        assert!(matches!(&err, Error::StaleManifest { .. }), "{message}");
        assert!(
            message.contains("b.xml.json") && message.contains(HASH) && message.contains(OTHER),
            "{message}"
        );
    }

    // The same text and digest sit in `_HASH_VECTOR` of tools/corpus/fetch.py.
    const VECTOR: &str = r#"{"references":[{"id":"r","image":"img@sha256:aa"}],"artefacts":[
{"kind":"licence text","id":"l","note":"x"},{"kind":"message texts","id":"m"},{"kind":"unicode data","id":"u"},
{"z":1,"kind":"test corpus","id":"t","a":"Gr\u00f6\u00dfe \u20ac \"q\" \\ / \u0001 \n \t \u007f","n":[1,-2,true,null]}]}"#;
    const VECTOR_SHA256: &str = "766fe27f5c072e936684fcde150f1dd3e5e99d59bb16b006a6fb6f67e2ce8618";

    fn vector_hash(edit: impl Fn(&str) -> String) -> String {
        manifest_sha256(edit(VECTOR).as_bytes()).unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn manifest_sha256_equals_the_python_digest() {
        assert_eq!(vector_hash(str::to_string), VECTOR_SHA256);
    }

    #[test]
    fn manifest_sha256_ignores_entries_no_recording_depends_on() {
        for (old, new) in [
            (r#""note":"x""#, r#""note":"y""#),
            (
                r#""kind":"message texts","id":"m""#,
                r#""kind":"message texts","id":"m2""#,
            ),
            (r#"{"kind":"unicode data","id":"u"},"#, ""),
        ] {
            assert!(VECTOR.contains(old), "{old}");
            assert_eq!(vector_hash(|v| v.replace(old, new)), VECTOR_SHA256, "{old}");
        }
    }

    #[test]
    fn manifest_sha256_follows_references_and_corpus_pins() {
        for (old, new) in [
            ("img@sha256:aa", "img@sha256:ab"),
            (r#""id":"t""#, r#""id":"t2""#),
        ] {
            assert_ne!(vector_hash(|v| v.replace(old, new)), VECTOR_SHA256, "{old}");
        }
    }

    #[test]
    fn manifest_sha256_refuses_text_that_is_not_json() {
        assert!(manifest_sha256(b"{").is_err());
    }

    #[test]
    fn stale_manifest_names_a_whole_file_hash() {
        let whole_file = sha256_hex(VECTOR.as_bytes());
        let canonical = manifest_sha256(VECTOR.as_bytes()).unwrap();
        assert_ne!(whole_file, canonical);
        let err = check_manifest(Path::new("k/d.json"), &whole_file, &canonical).unwrap_err();
        let message = err.to_string();
        assert!(matches!(&err, Error::StaleManifest { .. }), "{message}");
        assert!(
            message.contains(&whole_file)
                && message.contains(&canonical)
                && message.contains("record again"),
            "{message}"
        );
    }

    /// The message of `err` with `/` for every `\`, as a path reads on every system.
    fn slashed(err: &Error) -> String {
        err.to_string().replace('\\', "/")
    }

    #[test]
    fn tree_layout() {
        let tree = TempTree::new("layout");
        let saxon_doc = saxon("c/z.xml", "s/v.xsl", r#""refusal":"SXXP0003""#);
        tree.write("saxon/s/v.xsl/c/z.xml.json", &saxon_doc);
        tree.write(
            "kosit/c/b.xml.json",
            &kosit("1.0", "[]").replace("c/d.xml", "c/b.xml"),
        );
        tree.write(
            "kosit/c/a.xml.json",
            &kosit("1.0", "[]").replace("c/d.xml", "c/a.xml"),
        );

        let all = read_reference(&tree.0, Reference::Kosit, HASH).unwrap();
        let documents: Vec<_> = all.iter().map(|e| e.document.as_str()).collect();
        assert_eq!(documents, ["c/a.xml", "c/b.xml"]);
        let all = read_reference(&tree.0, Reference::Saxon, HASH).unwrap();
        assert_eq!(all.len(), 1);

        // a KoSIT file under saxon/
        let stray = tree.write("saxon/c/d.xml.json", &kosit("1.0", "[]"));
        let err = read_reference(&tree.0, Reference::Saxon, HASH).unwrap_err();
        assert!(matches!(&err, Error::Misplaced { .. }), "{err}");
        assert!(slashed(&err).contains("saxon/c/d.xml.json"), "{err}");
        fs::remove_file(stray).unwrap();

        // a document under the wrong name
        let wrong = tree.write("kosit/c/other.json", &kosit("1.0", "[]"));
        let err = read_reference(&tree.0, Reference::Kosit, HASH).unwrap_err();
        assert!(matches!(&err, Error::Misplaced { .. }), "{err}");
        assert!(
            slashed(&err).contains("other.json") && slashed(&err).contains("kosit/c/d.xml.json")
        );
        fs::remove_file(wrong).unwrap();

        // a non-JSON file
        tree.write("kosit/c/notes.txt", "x");
        let err = read_reference(&tree.0, Reference::Kosit, HASH).unwrap_err();
        assert!(matches!(&err, Error::Misplaced { .. }), "{err}");
        assert!(err.to_string().contains("notes.txt"));

        // a missing reference directory
        let empty = TempTree::new("layout-empty");
        let err = read_reference(&empty.0, Reference::Kosit, HASH).unwrap_err();
        assert!(matches!(&err, Error::Io { .. }), "{err}");
        assert!(err.to_string().contains("kosit"));
    }

    fn expressions(rows: &str) -> String {
        format!(
            r#"{{"format_version":"1.0","manifest_sha256":"{HASH}","image":"example.invalid/jre@sha256:aa","rows":[{rows}]}}"#
        )
    }

    fn parse_expressions_str(text: &str) -> Result<ExpressionTable, Error> {
        parse_expressions(Path::new("x/saxon-expressions.json"), text.as_bytes(), HASH)
    }

    #[test]
    fn expression_table_reads_back_by_id() {
        let table = parse_expressions_str(&expressions(
            r#"{"id":"a","expression":"1 div 4","items":[{"value":"0.25","type":"decimal"}]},
            {"id":"b","expression":"()","items":[]},
            {"id":"c","expression":"'x'","items":[{"value":"a\\c\nz\u00e9","type":"string"}]},
            {"id":"d","expression":"1 div 0","error":{"code":"FOAR0001","message":"Integer division by zero"}}"#,
        ))
        .unwrap();
        assert_eq!(table.manifest_sha256, HASH);
        assert_eq!(table.image, "example.invalid/jre@sha256:aa");
        assert_eq!(table.rows.len(), 4);
        assert_eq!(table.rows["a"].expression, "1 div 4");
        assert_eq!(
            table.rows["a"].result,
            ExpressionResult::Items(vec![Item {
                value: "0.25".into(),
                primitive: "decimal".into()
            }])
        );
        assert_eq!(table.rows["b"].result, ExpressionResult::Items(vec![]));
        let ExpressionResult::Items(items) = &table.rows["c"].result else {
            panic!("not items")
        };
        assert_eq!(items[0].value, "a\\c\nz\u{e9}");
        assert_eq!(
            table.rows["d"].result,
            ExpressionResult::Error {
                code: "FOAR0001".into(),
                message: "Integer division by zero".into()
            }
        );
    }

    #[test]
    fn expression_table_refusals_name_the_file() {
        let item = r#""items":[]"#;
        let error = r#""error":{"code":"FOAR0001","message":"m"}"#;
        let row = |id: &str, result: &str| format!(r#"{{"id":"{id}","expression":"e",{result}}}"#);
        let err =
            parse_expressions_str(&expressions(&row("a", item)).replace("1.0", "2.0")).unwrap_err();
        assert!(matches!(&err, Error::UnknownVersion { found, .. } if found == "2.0"));
        let duplicate = format!("{},{}", row("a", item), row("a", item));
        let both = row("a", &format!("{item},{error}"));
        let neither = r#"{"id":"a","expression":"e"}"#.to_string();
        for (name, rows) in [
            ("duplicate id", duplicate),
            ("both", both),
            ("neither", neither),
        ] {
            let err = parse_expressions_str(&expressions(&rows)).expect_err(name);
            assert!(matches!(&err, Error::Malformed { .. }), "{name}: {err}");
            assert!(
                err.to_string().contains("x/saxon-expressions.json"),
                "{err}"
            );
        }
        let stale = expressions(&row("a", item)).replace(HASH, OTHER);
        let err = parse_expressions_str(&stale).unwrap_err();
        assert!(matches!(&err, Error::StaleManifest { .. }), "{err}");
        assert!(err.to_string().contains("x/saxon-expressions.json"));
        let short = expressions(&row("a", item)).replace(HASH, "abc");
        assert!(matches!(
            parse_expressions_str(&short),
            Err(Error::Malformed { .. })
        ));
    }

    #[test]
    fn expression_table_reads_from_a_file() {
        let tree = TempTree::new("expressions");
        let path = tree.write(
            "saxon-expressions.json",
            &expressions(r#"{"id":"a","expression":"e","items":[]}"#),
        );
        assert_eq!(read_expressions(&path, HASH).unwrap().rows.len(), 1);
        let missing = read_expressions(&tree.0.join("nope.json"), HASH).unwrap_err();
        assert!(matches!(missing, Error::Io { .. }));
    }
}
