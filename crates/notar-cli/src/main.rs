//! `notar`, the command line over the `notar` library.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use notar::{
    Date, Error, Finding, Language, Options, Report, RuleFamily, RulePack, Severity, Stage,
    Validator, Verdict,
};

/// Writes a line to standard error. A closed standard error is no reason to fail the run.
macro_rules! say {
    ($($text:tt)*) => {{
        let _ = writeln!(std::io::stderr(), $($text)*);
    }};
}

const HELP: &str = "\
Checks EN 16931 e-invoices against the embedded EN 16931, XRechnung and
Factur-X/ZUGFeRD rules and prints the reports.

Usage: notar check [--format json|svrl|kosit|html|junit] [--pack <file>]... [--as-of <date>] [--lang en|de]
             [--rules kosit|facturx] [--scenario <name>] [--max-members <n>]
             [--max-member-bytes <n>] <file>...
       notar --version

A <file> is an XML file, `-` for standard input, or a directory, whose .xml files
at any depth are all checked. A ZIP archive, which is told by its content, has its
.xml members checked, each named <archive>!/<member>; other members are skipped.
Several documents print as JSON Lines (json), one JUnit report (junit) or one HTML
page (html); svrl and kosit take one document. An archive counts as several.
After `--` every argument is a <file>. `--name=value` is `--name value`.

Options:
  --format <format>  the form of the report: json (default), svrl, kosit, the
                     report of the KoSIT validator, html, a page for a person
                     to read, or junit, a JUnit XML test report for CI servers
  --pack <file>      a rule pack file to validate with besides the embedded packs;
                     may be repeated
  --as-of <date>     the day YYYY-MM-DD whose rules apply, instead of the issue date
                     of the invoice
  --lang <lang>      the language of the messages: en (default) or de; XML Schema
                     messages stay English
  --rules <rules>    whose rules judge a CII invoice both could: kosit (default), the
                     KoSIT validator's, or facturx, the Factur-X rules
  --scenario <name>  the scenario to run, whatever the invoice matches
  --max-members <n>  the most members an archive may hold: 1 to 100000, default 10000
  --max-member-bytes <n>
                     the most bytes a member may decompress to: 1 to 67108864 (also
                     the default). An archive may decompress to 536870912 bytes in
                     all. A member over a limit fails as a document of its own.
  -h, --help         print this help

Exit codes:
  0  the invoice is valid, with or without warnings
  1  the invoice is invalid, or the file is no invoice the rules cover
  2  the run failed: bad arguments, an unreadable file, an exceeded limit or a
     defective rule pack
With several documents the highest code of any document is the exit code.
";

/// The form a report is printed in.
enum Format {
    Json,
    Svrl,
    Kosit,
    Html,
    Junit,
}

impl Format {
    fn name(&self) -> &'static str {
        match self {
            Format::Json => "json",
            Format::Svrl => "svrl",
            Format::Kosit => "kosit",
            Format::Html => "html",
            Format::Junit => "junit",
        }
    }
}

/// What `check` is asked to read.
enum Input {
    Stdin,
    Path(PathBuf),
}

/// The most members an archive may hold, whatever `--max-members` says.
const MEMBERS_BOUND: u64 = 100_000;
const MEMBERS_DEFAULT: u64 = 10_000;
/// The most bytes all members of an archive may decompress to.
const ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;

/// How much of an archive is read.
#[derive(Clone, Copy)]
struct Limits {
    members: u64,
    member_bytes: u64,
    archive_bytes: u64,
}

/// What the arguments ask for.
enum Command {
    Help,
    Version,
    Check {
        inputs: Vec<Input>,
        format: Format,
        packs: Vec<PathBuf>,
        as_of: Option<Date>,
        language: Language,
        rules: Option<RuleFamily>,
        scenario: Option<String>,
        limits: Limits,
    },
}

/// The stack of the thread that does the work. The main thread of a Windows process has 1 MiB,
/// less than the rule engines may use on hostile rule files; this much is only reserved, and
/// every system gives the same room.
const STACK_BYTES: usize = 64 << 20;

fn main() -> ExitCode {
    let spawned = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(work);
    match spawned {
        Ok(thread) => thread
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        Err(_) => work(),
    }
}

fn work() -> ExitCode {
    match arguments(std::env::args_os().skip(1)).and_then(run) {
        Ok(code) => code,
        Err(cause) => {
            say!("notar: {cause}");
            ExitCode::from(2)
        }
    }
}

/// Reads the arguments after the program name. Arguments are quoted in a message, so that it
/// stays one line.
fn arguments(mut args: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let is_option = |arg: &OsString| arg.as_encoded_bytes().starts_with(b"-");
    let command = args.next().ok_or("no command given, expected `check`")?;
    match command.to_str() {
        Some("-h" | "--help") => return Ok(Command::Help),
        Some("-V" | "--version") => return Ok(Command::Version),
        Some("check") => {}
        _ if is_option(&command) => return Err(format!("unknown option {command:?}")),
        _ => return Err(format!("unknown command {command:?}")),
    }
    let (mut inputs, mut format) = (Vec::new(), Format::Json);
    let (mut packs, mut as_of) = (Vec::new(), None);
    let mut language = Language::English;
    let (mut rules, mut scenario) = (None, None);
    let bytes_bound = input_limit();
    let mut limits = Limits {
        members: MEMBERS_DEFAULT,
        member_bytes: bytes_bound,
        archive_bytes: ARCHIVE_BYTES,
    };
    let mut after_separator = false;
    while let Some(arg) = args.next() {
        if after_separator {
            add_input(&mut inputs, arg)?;
            continue;
        }
        // `--name=value` reads as `--name value`.
        // The value may be any bytes, so a path that is not UTF-8 survives; only the flag must be text.
        #[cfg(unix)]
        let (flag, inline) = {
            use std::os::unix::ffi::{OsStrExt, OsStringExt};
            let bytes = arg.as_bytes();
            match bytes.iter().position(|&byte| byte == b'=') {
                Some(at) if bytes.starts_with(b"--") => (
                    std::str::from_utf8(&bytes[..at]).ok(),
                    Some(OsString::from_vec(bytes[at + 1..].to_vec())),
                ),
                _ => (arg.to_str(), None),
            }
        };
        #[cfg(not(unix))]
        let (flag, inline) = match arg.to_str() {
            Some(text) if text.starts_with("--") => match text.split_once('=') {
                Some((flag, value)) => (Some(flag), Some(OsString::from(value))),
                None => (Some(text), None),
            },
            text => (text, None),
        };
        match flag {
            Some("-h" | "--help") if inline.is_none() => return Ok(Command::Help),
            Some("--") if inline.is_none() => after_separator = true,
            Some("--format") => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or("--format needs a value: json, svrl, kosit, html or junit")?;
                format = match value.to_str() {
                    Some("json") => Format::Json,
                    Some("svrl") => Format::Svrl,
                    Some("kosit") => Format::Kosit,
                    Some("html") => Format::Html,
                    Some("junit") => Format::Junit,
                    _ => {
                        return Err(format!(
                            "unknown format {value:?}, expected json, svrl, kosit, html or junit"
                        ));
                    }
                };
            }
            Some("--pack") => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or("--pack needs a value: a rule pack file")?;
                packs.push(PathBuf::from(value));
            }
            Some("--as-of") => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or("--as-of needs a value: YYYY-MM-DD")?;
                let date = value.to_str().and_then(Date::parse);
                as_of = Some(
                    date.ok_or_else(|| format!("--as-of {value:?} is not a date YYYY-MM-DD"))?,
                );
            }
            Some("--lang") => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or("--lang needs a value: en or de")?;
                language = match value.to_str() {
                    Some("en") => Language::English,
                    Some("de") => Language::German,
                    _ => {
                        return Err(format!(
                            "--lang {value:?} is not a language, expected en or de"
                        ));
                    }
                };
                if !language.is_built() {
                    return Err(format!(
                        "--lang {value:?} is not built into this program, expected en or de"
                    ));
                }
            }
            Some("--rules") => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or("--rules needs a value: kosit or facturx")?;
                let family = value.to_string_lossy().parse::<RuleFamily>();
                rules = Some(family.map_err(|error| format!("--rules {error}"))?);
            }
            Some("--scenario") => {
                let value = inline
                    .or_else(|| args.next())
                    .ok_or("--scenario needs a value: a scenario name")?;
                let name = value.into_string();
                scenario = Some(
                    name.map_err(|value| format!("--scenario {value:?} is not a scenario name"))?,
                );
            }
            Some("--max-members") => {
                let value = inline.or_else(|| args.next());
                limits.members = limit_value("--max-members", value, MEMBERS_BOUND)?;
            }
            Some("--max-member-bytes") => {
                let value = inline.or_else(|| args.next());
                limits.member_bytes = limit_value("--max-member-bytes", value, bytes_bound)?;
            }
            _ if arg != "-" && is_option(&arg) => return Err(format!("unknown option {arg:?}")),
            _ => add_input(&mut inputs, arg)?,
        }
    }
    if inputs.is_empty() {
        return Err("check needs a <file>".into());
    }
    Ok(Command::Check {
        inputs,
        format,
        packs,
        as_of,
        language,
        rules,
        scenario,
        limits,
    })
}

/// The value of the option `name`, a whole number from 1 to `bound`.
fn limit_value(name: &str, value: Option<OsString>, bound: u64) -> Result<u64, String> {
    let range = format!("a number from 1 to {bound}");
    let value = value.ok_or_else(|| format!("{name} needs a value: {range}"))?;
    let number = value.to_str().and_then(|text| text.parse::<u64>().ok());
    number
        .filter(|number| (1..=bound).contains(number))
        .ok_or_else(|| format!("{name} {value:?} is not {range}"))
}

fn run(command: Command) -> Result<ExitCode, String> {
    match command {
        Command::Help => print(HELP).map(|()| ExitCode::SUCCESS),
        Command::Version => {
            print(concat!("notar ", env!("CARGO_PKG_VERSION"), "\n")).map(|()| ExitCode::SUCCESS)
        }
        Command::Check {
            inputs,
            format,
            packs,
            as_of,
            language,
            rules,
            scenario,
            limits,
        } => check(
            documents(&inputs, limits),
            format,
            &packs,
            as_of,
            language,
            rules,
            scenario,
        ),
    }
}

/// Adds the argument `arg` to `inputs`: `-` is standard input, which may be named once.
fn add_input(inputs: &mut Vec<Input>, arg: OsString) -> Result<(), String> {
    if arg != "-" {
        inputs.push(Input::Path(arg.into()));
    } else if inputs.iter().any(|input| matches!(input, Input::Stdin)) {
        return Err("`-` (standard input) may be named only once".into());
    } else {
        inputs.push(Input::Stdin);
    }
    Ok(())
}

/// A document to check: its name in the output and where its bytes come from.
struct Document {
    name: String,
    source: Source,
}

enum Source {
    /// The bytes themselves; the first `read` takes them.
    Bytes(Vec<u8>),
    File(PathBuf),
    /// The reason the document cannot be read.
    Unreadable(String),
}

impl Document {
    /// A document that fails with `reason`, which is prefixed by the quoted `name`.
    fn failed(name: &str, reason: &str) -> Document {
        Document {
            name: name.to_owned(),
            source: Source::Unreadable(format!("{name:?}: {reason}")),
        }
    }

    fn read(&mut self) -> Result<Vec<u8>, String> {
        match &mut self.source {
            Source::Bytes(bytes) => Ok(std::mem::take(bytes)),
            Source::File(file) => std::fs::File::open(&file)
                .and_then(|open| read_capped(open, input_limit()))
                .map_err(|error| format!("cannot read {file:?}: {error}")),
            Source::Unreadable(reason) => Err(reason.clone()),
        }
    }
}

/// Starts every ZIP archive.
const ZIP_SIGNATURE: &[u8] = b"PK\x03\x04";

/// The documents `inputs` name, in order, and whether they make a batch. A file or standard input
/// is one document, a directory is every `.xml` file below it and an archive, whose content tells
/// it, is every `.xml` member.
fn documents(inputs: &[Input], limits: Limits) -> (Vec<Document>, bool) {
    let mut found = Vec::new();
    let mut batch = inputs.len() > 1;
    for input in inputs {
        match input {
            Input::Stdin => match read_capped(std::io::stdin().lock(), input_limit()) {
                Ok(bytes) => batch |= bytes_documents("-", bytes, limits, &mut found),
                Err(error) => {
                    let reason = format!("cannot read standard input: {error}");
                    found.push(Document {
                        name: "-".into(),
                        source: Source::Unreadable(reason),
                    });
                }
            },
            Input::Path(path) if path.is_dir() => {
                batch |= directory_documents(path, &mut found);
            }
            Input::Path(path) => {
                let name = path.to_string_lossy().into_owned();
                match held_bytes(path) {
                    Ok(Some(bytes)) => batch |= bytes_documents(&name, bytes, limits, &mut found),
                    Ok(None) => found.push(Document {
                        name,
                        source: Source::File(path.clone()),
                    }),
                    Err(error) => {
                        let reason = format!("cannot read {path:?}: {error}");
                        found.push(Document {
                            name,
                            source: Source::Unreadable(reason),
                        });
                    }
                }
            }
        }
    }
    (found, batch)
}

/// The bytes of the file `path` when it is an archive or no regular file, which cannot be read
/// twice; else `None`, and the file is read when its document is checked. A file that is no
/// regular file is read up to one byte past the input limit.
fn held_bytes(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let mut file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return read_capped(file, input_limit()).map(Some);
    }
    let mut bytes = Vec::new();
    let signature = ZIP_SIGNATURE.len() as u64;
    (&mut file).take(signature).read_to_end(&mut bytes)?;
    if bytes != ZIP_SIGNATURE {
        return Ok(None);
    }
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Appends the documents `bytes` hold under `name` to `found`: the members of an archive, or the
/// one document. Whether `bytes` is an archive. An archive longer than the input limit fails as a
/// document; a longer plain document is left to the parser, which refuses it.
fn bytes_documents(name: &str, bytes: Vec<u8>, limits: Limits, found: &mut Vec<Document>) -> bool {
    let archive = bytes.starts_with(ZIP_SIGNATURE);
    if archive && bytes.len() as u64 > input_limit() {
        let reason = format!("input exceeds the limit of {} bytes", input_limit());
        found.push(Document::failed(name, &reason));
    } else if archive {
        archive_documents(name, bytes, limits, found);
    } else {
        found.push(Document {
            name: name.to_owned(),
            source: Source::Bytes(bytes),
        });
    }
    archive
}

/// Appends the `.xml` members of the archive `bytes` to `found`, in member order, each named
/// `<name>!/<member>`. Member names are shown, never used as paths, and no member is opened
/// that is no `.xml` file, so a nested archive stays closed. What is skipped is named on stderr;
/// a member or archive that cannot be read, or that breaks a limit, is a failed document.
fn archive_documents(name: &str, bytes: Vec<u8>, limits: Limits, found: &mut Vec<Document>) {
    let mut archive = match zip::ZipArchive::new(std::io::Cursor::new(bytes)) {
        Ok(archive) => archive,
        Err(error) => {
            let reason = format!("not a readable ZIP archive: {error}");
            return found.push(Document::failed(name, &reason));
        }
    };
    if archive.len() as u64 > limits.members {
        let reason = format!("holds more than {} members", limits.members);
        return found.push(Document::failed(name, &reason));
    }
    let (mut xml_members, mut total) = (0, 0u64);
    for index in 0..archive.len() {
        let mut member = match archive.by_index(index) {
            Ok(member) => member,
            Err(error) => {
                let reason = format!("cannot open member {index}: {error}");
                found.push(Document::failed(name, &reason));
                continue;
            }
        };
        let (inner, member_name) = match member.name() {
            Ok(inner) => (inner.to_string(), format!("{name}!/{inner}")),
            Err(error) => {
                let reason = format!("cannot read the name of member {index}: {error}");
                found.push(Document::failed(name, &reason));
                continue;
            }
        };
        if member.is_dir() {
            continue;
        }
        let xml = Path::new(&member_name)
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("xml"));
        let fork = inner.starts_with("__MACOSX/") || is_resource_fork(Path::new(&inner));
        if member.is_symlink() || !xml || fork {
            let why = if !xml {
                "not an .xml file"
            } else if fork {
                "a macOS resource fork"
            } else {
                "a symbolic link"
            };
            say!("notar: skipped {member_name:?}: {why}");
            continue;
        }
        xml_members += 1;
        let document = match member_bytes(&mut member, &mut total, limits) {
            Ok(bytes) => Document {
                name: member_name,
                source: Source::Bytes(bytes),
            },
            Err(reason) => Document::failed(&member_name, &reason),
        };
        found.push(document);
    }
    if xml_members == 0 {
        found.push(Document::failed(name, "holds no .xml member"));
    }
}

/// The size past which an input is refused: the limit the parser enforces.
fn input_limit() -> u64 {
    u64::from(Options::default().parse.max_input_bytes)
}

/// All of `reader`, or its first `limit + 1` bytes. The extra byte tells an input over the limit
/// from one exactly at it.
fn read_capped(reader: impl Read, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    reader.take(limit + 1).read_to_end(&mut data)?;
    Ok(data)
}

/// The decompressed bytes of an archive member, which add to `total`, those of all members read
/// so far. Fails past a limit; the bytes that come out count, not the size the header claims.
fn member_bytes(member: impl Read, total: &mut u64, limits: Limits) -> Result<Vec<u8>, String> {
    let over_total = || {
        format!(
            "the archive decompresses to more than {} bytes",
            limits.archive_bytes
        )
    };
    if *total > limits.archive_bytes {
        return Err(over_total());
    }
    let data = read_capped(member, limits.member_bytes)
        .map_err(|error| format!("cannot read the member: {error}"))?;
    if data.len() as u64 > limits.member_bytes {
        return Err(format!(
            "decompresses to more than {} bytes",
            limits.member_bytes
        ));
    }
    *total += data.len() as u64;
    if *total > limits.archive_bytes {
        return Err(over_total());
    }
    Ok(data)
}

/// Whether `path` names an AppleDouble file `._name`, which macOS writes beside a file on volumes
/// that cannot hold its extended attributes. It is no document.
fn is_resource_fork(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.as_encoded_bytes().starts_with(b"._"))
}

/// Appends the `.xml` files below `root` to `found`, in sorted path order, each named by its path
/// under `root`. Symbolic links are not followed. Anything else that is skipped is named on
/// stderr. Whether the directory makes a batch: not when it holds no `.xml` file, which is one
/// failed input.
fn directory_documents(root: &Path, found: &mut Vec<Document>) -> bool {
    enum Entry {
        Xml,
        Skipped(&'static str),
        Unreadable(String),
    }
    let mut entries = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let listing =
            std::fs::read_dir(&directory).and_then(|list| list.collect::<Result<Vec<_>, _>>());
        let list = match listing {
            Ok(list) => list,
            Err(error) => {
                let reason = format!("cannot read directory {directory:?}: {error}");
                entries.push((directory, Entry::Unreadable(reason)));
                continue;
            }
        };
        for entry in list {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(path),
                Ok(kind) if kind.is_symlink() => {
                    entries.push((path, Entry::Skipped("a symbolic link")))
                }
                Ok(kind) if kind.is_file() => {
                    let xml = path
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("xml"));
                    let entry = if !xml {
                        Entry::Skipped("not an .xml file")
                    } else if is_resource_fork(&path) {
                        Entry::Skipped("a macOS resource fork")
                    } else {
                        Entry::Xml
                    };
                    entries.push((path, entry));
                }
                Ok(_) => entries.push((path, Entry::Skipped("not a regular file"))),
                Err(error) => {
                    let reason = format!("cannot read {path:?}: {error}");
                    entries.push((path, Entry::Unreadable(reason)));
                }
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let before = found.len();
    for (path, entry) in entries {
        let name = path.to_string_lossy().into_owned();
        match entry {
            Entry::Xml => found.push(Document {
                name,
                source: Source::File(path),
            }),
            Entry::Skipped(why) => say!("notar: skipped {path:?}: {why}"),
            Entry::Unreadable(reason) => found.push(Document {
                name,
                source: Source::Unreadable(reason),
            }),
        }
    }
    if found.len() == before {
        found.push(Document {
            name: root.to_string_lossy().into_owned(),
            source: Source::Unreadable(format!("{root:?}: holds no .xml file")),
        });
        return false;
    }
    true
}

/// Validates the inputs and prints the reports. The exit code is that of the verdict, and of the
/// worst document when there are several.
fn check(
    (mut documents, batch): (Vec<Document>, bool),
    format: Format,
    packs: &[PathBuf],
    as_of: Option<Date>,
    language: Language,
    rules: Option<RuleFamily>,
    scenario: Option<String>,
) -> Result<ExitCode, String> {
    if batch && matches!(format, Format::Svrl | Format::Kosit) {
        return Err(format!(
            "--format {} takes one document; for several use json, html or junit",
            format.name()
        ));
    }
    let single = match documents.as_mut_slice() {
        [only] if !batch => Some((only.name.clone(), only.read()?)),
        _ => None,
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("cannot read the system clock: {error}"))?;
    let mut options = Options::default();
    options.set_clock(i64::try_from(now.as_secs()).unwrap_or(i64::MAX));
    options.as_of = as_of;
    options.language = language;
    options.rules = rules;
    options.scenario = scenario;
    let loaded = packs.iter().map(|path| load_pack(path));
    let validator = Validator::embedded_with(loaded.collect::<Result<_, _>>()?).map_err(
        |error| match error {
            Error::Overlap { .. } => format!("--pack: {error}"),
            _ => error.to_string(),
        },
    )?;
    match single {
        Some((name, bytes)) => check_one(&name, &bytes, &validator, &options, format),
        None => check_batch(&mut documents, &validator, &options, format),
    }
}

/// The message of a failed run of the validator.
fn describe(error: &Error) -> String {
    match error {
        Error::UnknownScenario { .. } => format!("--scenario: {error}"),
        _ => error.to_string(),
    }
}

/// The exit code of a verdict.
fn verdict_code(verdict: Verdict) -> u8 {
    match verdict {
        Verdict::Valid | Verdict::ValidWithWarnings => 0,
        Verdict::Invalid => 1,
    }
}

/// The stand-in report of a document that failed to run: invalid, with one fatal finding
/// `RUN-FAILED` whose text is `reason`.
fn failed_report(reason: &str) -> Report {
    let finding = Finding::new(
        Some("RUN-FAILED".to_owned()),
        Severity::Fatal,
        String::new(),
        reason.to_owned(),
    );
    Report::new(
        Stage::WellFormedness,
        None,
        false,
        vec![finding],
        Vec::new(),
    )
}

/// Validates the one document `bytes` and prints its report in `format`.
fn check_one(
    name: &str,
    bytes: &[u8],
    validator: &Validator,
    options: &Options,
    format: Format,
) -> Result<ExitCode, String> {
    let (report, text) = match format {
        Format::Kosit => validator.kosit_report(bytes, name, options),
        _ => validator
            .validate(bytes, options)
            .map(|report| (report, String::new())),
    }
    .map_err(|error| describe(&error))?;
    let text = match format {
        Format::Json => report.to_json(),
        Format::Svrl => report
            .svrl_output(options.parse.max_nodes)
            .map_err(|error| error.to_string())?,
        Format::Kosit => text,
        Format::Html => report.to_html(options.language.tag()),
        Format::Junit => notar::junit(&[(name, &report)], options.parse.max_nodes)
            .map_err(|error| error.to_string())?,
    };
    print(&text)?;
    // SVRL cannot hold the findings of a schema error.
    if matches!(format, Format::Svrl) && report.stage == Stage::Schema {
        say!(
            "notar: XML Schema validation failed and no Schematron step ran; \
             use --format json for the findings"
        );
    }
    Ok(ExitCode::from(verdict_code(report.verdict)))
}

/// How many documents of a batch are in memory at once.
const BATCH_CHUNK: usize = 64;

/// Validates `documents` and prints their reports in `format` as one output, in the order of the
/// documents. A document that cannot be checked is named on stderr and listed as a failed entry,
/// and the others are still reported. The exit code is the highest of any document: 2 for one
/// that failed to run.
fn check_batch(
    documents: &mut [Document],
    validator: &Validator,
    options: &Options,
    format: Format,
) -> Result<ExitCode, String> {
    let (mut names, mut reports, mut code) = (Vec::new(), Vec::new(), 0);
    for chunk in documents.chunks_mut(BATCH_CHUNK) {
        let read: Vec<Result<Vec<u8>, String>> = chunk.iter_mut().map(Document::read).collect();
        let held: Vec<&[u8]> = read.iter().flatten().map(Vec::as_slice).collect();
        let mut validated = validator.validate_all(&held, options).into_iter();
        for (document, read) in chunk.iter().zip(&read) {
            let report = match read {
                Ok(_) => {
                    let result = validated.next();
                    let result = result.expect("validate_all gives a result per document");
                    result.map_err(|error| format!("{:?}: {}", document.name, describe(&error)))
                }
                Err(message) => Err(message.clone()),
            };
            names.push(document.name.as_str());
            match report {
                Ok(report) => {
                    code = code.max(verdict_code(report.verdict));
                    reports.push(report);
                }
                Err(message) => {
                    say!("notar: {message}");
                    code = 2;
                    reports.push(failed_report(&message));
                }
            }
        }
    }
    let named: Vec<(&str, &Report)> = names.into_iter().zip(&reports).collect();
    let text = match format {
        Format::Json => notar::json_lines(&named),
        Format::Html => notar::html_page(&named, options.language.tag()),
        Format::Junit => {
            notar::junit(&named, options.parse.max_nodes).map_err(|error| error.to_string())?
        }
        Format::Svrl | Format::Kosit => unreachable!("`check` refuses svrl and kosit for a batch"),
    };
    if !text.is_empty() {
        print(&text)?;
    }
    Ok(ExitCode::from(code))
}

/// The rule pack held in the file `path`.
fn load_pack(path: &Path) -> Result<RulePack, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("--pack {path:?}: cannot read the file: {error}"))?;
    RulePack::from_pack_file(&bytes).map_err(|error| format!("--pack {path:?}: {error}"))
}

/// Writes `text` to stdout, ending in one newline.
fn print(text: &str) -> Result<(), String> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", text.trim_end())
        .and_then(|()| out.flush())
        .map_err(|error| format!("cannot write to standard output: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_bytes_are_counted_while_reading() {
        let limits = Limits {
            members: 10,
            member_bytes: 100,
            archive_bytes: 150,
        };
        // A stream that never ends stops at the member limit.
        let endless = member_bytes(std::io::repeat(b'x'), &mut 0, limits);
        assert_eq!(
            endless,
            Err("decompresses to more than 100 bytes".to_owned())
        );

        // The member that passes the total fails, and every later one with it.
        let member = || std::io::repeat(b'x').take(100);
        let mut total = 0;
        assert_eq!(
            member_bytes(member(), &mut total, limits),
            Ok(vec![b'x'; 100])
        );
        for _ in 0..2 {
            let error = member_bytes(member(), &mut total, limits).unwrap_err();
            assert_eq!(error, "the archive decompresses to more than 150 bytes");
        }
    }

    #[test]
    fn read_capped_keeps_one_byte_past_the_limit() {
        for limit in [100, 1] {
            let endless = read_capped(std::io::repeat(b'x'), limit).unwrap();
            assert_eq!(endless.len() as u64, limit + 1);
            let exact = read_capped(std::io::repeat(b'x').take(limit), limit).unwrap();
            assert_eq!(exact.len() as u64, limit);
        }
        let short = read_capped(std::io::repeat(b'x').take(37), 100).unwrap();
        assert_eq!(short, vec![b'x'; 37]);
    }
}
