//! Runs the built binary on checked-in inputs.

use std::ffi::OsStr;
use std::io::Write;
use std::process::{Command, Output, Stdio};

use notar::{Options, Validator};

/// What one run of the binary gave.
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_notar"));
    command.current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data"));
    command
}

fn finished(output: Output) -> Run {
    Run {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("UTF-8 on stdout"),
        stderr: String::from_utf8(output.stderr).expect("UTF-8 on stderr"),
    }
}

fn run(mut command: Command) -> Run {
    finished(command.output().expect("the binary runs"))
}

/// `notar` with `arguments`, standard input holding `input`.
fn notar_stdin<S: AsRef<OsStr>>(arguments: &[S], input: &[u8]) -> Run {
    let mut child = command()
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the binary runs");
    // The run may end before it reads the input.
    let _ = child.stdin.take().expect("a pipe").write_all(input);
    finished(child.wait_with_output().expect("the binary ends"))
}

/// The bytes of the checked-in input `name`.
fn input_bytes(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/data/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(path).expect("a checked-in input")
}

/// A new empty directory `name` under the test directory.
fn fresh_directory(name: &str) -> std::path::PathBuf {
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("a writable test directory");
    path
}

/// The `document` member of every JSON Lines line of `run`, in order, without the JSON escapes of
/// a backslash and a quote.
fn documents_of(run: &Run) -> Vec<String> {
    run.stdout
        .lines()
        .map(|line| {
            let name = line.strip_prefix("{\"document\":\"");
            let (name, _) = name
                .and_then(|rest| rest.split_once("\",\"report\":"))
                .unwrap_or_else(|| panic!("a JSON Lines line: {line}"));
            name.replace("\\\\", "\\").replace("\\\"", "\"")
        })
        .collect()
}

/// `text` with `/` for every `\`: a path reads the same on every system.
fn slashed(text: &str) -> String {
    text.replace('\\', "/")
}

/// Asserts that the JSON Lines of `run` name exactly `expected`, in order, whatever the separator
/// of paths on the system.
fn assert_documents(run: &Run, expected: &[&str]) {
    let found: Vec<String> = documents_of(run).iter().map(|name| slashed(name)).collect();
    let expected: Vec<String> = expected.iter().map(|name| slashed(name)).collect();
    assert_eq!(found, expected, "{}", run.stdout);
}

/// `text` as `Debug` writes it inside quotes, which is how messages show a path.
fn shown(text: &str) -> String {
    let quoted = format!("{text:?}");
    quoted[1..quoted.len() - 1].to_owned()
}

/// `notar` with `arguments`, in the directory of the inputs.
fn notar<S: AsRef<OsStr>>(arguments: &[S]) -> Run {
    let mut command = command();
    command.args(arguments);
    run(command)
}

/// Whether the indented JSON of `run` holds `member` on a line of its top level.
fn top_level(run: &Run, member: &str) -> bool {
    run.stdout
        .lines()
        .any(|line| line.strip_prefix("  ").map(|l| l.trim_end_matches(',')) == Some(member))
}

#[test]
fn valid_invoice_exits_zero() {
    let run = notar(&["check", "valid-xrechnung-ubl.xml"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert_eq!(run.stderr, "");
    assert!(
        top_level(&run, r#""schema_version": "1.1""#),
        "{}",
        run.stdout
    );
    assert!(
        top_level(&run, r#""verdict": "valid""#)
            || top_level(&run, r#""verdict": "valid_with_warnings""#),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("\n  \"scenario\": \""),
        "{}",
        run.stdout
    );
}

#[test]
fn rejected_input_exits_one() {
    for (input, rule) in [
        ("no-scenario.xml", None),
        ("not-well-formed.xml", Some("XML-WELL-FORMED")),
        ("doctype.xml", Some("XML-DOCTYPE")),
        ("en16931-cii-incomplete.xml", None),
        ("schema-invalid-ubl.xml", Some("cvc-complex-type.2.4.a")),
    ] {
        let run = notar(&["check", input]);
        assert_eq!(run.code, Some(1), "{input}: {}{}", run.stdout, run.stderr);
        assert_eq!(run.stderr, "", "{input}");
        assert!(
            top_level(&run, r#""verdict": "invalid""#),
            "{input}: {}",
            run.stdout
        );
        if let Some(rule) = rule {
            let member = format!(r#""rule": "{rule}""#);
            assert!(run.stdout.contains(&member), "{input}: {}", run.stdout);
        }
        if input == "schema-invalid-ubl.xml" {
            // No business rule runs on a document its schema refuses.
            for (member, value) in [("\"rule\": ", "\"cvc-"), ("\"severity\": ", "\"fatal\"")] {
                let mut found = run.stdout.split(member).skip(1).peekable();
                assert!(found.peek().is_some(), "{input}: {}", run.stdout);
                assert!(
                    found.all(|rest| rest.starts_with(value)),
                    "{input}: {}",
                    run.stdout
                );
            }
        }
    }
}

#[test]
fn finding_position() {
    let run = notar(&["check", "--format", "json", "failing-rule-ubl.xml"]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    let (_, after_rule) = run
        .stdout
        .split_once("\"rule\": \"BR-DE-15\"")
        .unwrap_or_else(|| panic!("{}", run.stdout));
    let finding = after_rule.split("\"rule\"").next().expect("a finding");
    for member in ["\"line\": 2,", "\"column\": 1,"] {
        assert!(finding.contains(member), "{member}: {finding}");
    }
}

#[test]
fn business_terms_in_json() {
    let run = notar(&["check", "--format", "json", "failing-rule-ubl.xml"]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    let (_, after_rule) = run
        .stdout
        .split_once("\"rule\": \"BR-DE-15\"")
        .unwrap_or_else(|| panic!("{}", run.stdout));
    let finding = after_rule.split("\"rule\"").next().expect("a finding");
    let listed = "\"business_terms\": [\n        \"BT-10\"\n      ]";
    assert!(finding.contains(listed), "{finding}");
}

#[test]
fn svrl_format() {
    let validator = Validator::embedded().expect("the embedded packs load");
    let mut options = Options::default();
    options.set_clock(0);
    for (input, marked, warning) in [
        ("failing-rule-ubl.xml", Some("BR-DE-15"), None),
        ("no-scenario.xml", None, None),
        ("schema-invalid-ubl.xml", None, Some("XML Schema")),
    ] {
        let run = notar(&["check", "--format", "svrl", input]);
        assert_eq!(run.code, Some(1), "{input}: {}", run.stderr);
        match warning {
            // The SVRL cannot say why: no Schematron step ran.
            Some(named) => {
                assert_eq!(run.stderr.lines().count(), 1, "{input}: {}", run.stderr);
                for name in [named, "Schematron", "--format json"] {
                    assert!(run.stderr.contains(name), "{input}: {}", run.stderr);
                }
            }
            None => assert_eq!(run.stderr, "", "{input}"),
        }
        if let Some(rule) = marked {
            let failed = format!("<svrl:failed-assert id=\"{rule}\"");
            assert!(run.stdout.contains(&failed), "{input}: {}", run.stdout);
        }

        let path = format!("{}/tests/data/{input}", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(path).expect("a checked-in input");
        let report = validator.validate(&bytes, &options).expect("a report");
        let svrl = report
            .svrl_output(options.parse.max_nodes)
            .expect("below the node limit");
        assert_eq!(run.stdout.trim_end(), svrl.trim_end(), "{input}");
        assert!(
            run.stdout.contains("<svrl:schematron-output"),
            "{input}: {}",
            run.stdout
        );

        // Without a pack, a finding can only say that the input does not parse.
        let reparsed = Validator::new(Vec::new())
            .expect("no packs, no overlap")
            .validate(run.stdout.as_bytes(), &options)
            .expect("a report");
        assert!(reparsed.findings.is_empty(), "{:?}", reparsed.findings);
    }

    // The format may follow the file, and the verdict decides the code as for JSON.
    let run = notar(&["check", "valid-xrechnung-ubl.xml", "--format", "svrl"]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(run.stdout.contains("<svrl:schematron-output"));

    let json = notar(&["check", "--format", "json", "no-scenario.xml"]);
    assert_eq!(json.stdout, notar(&["check", "no-scenario.xml"]).stdout);

    let unknown = notar(&["check", "--format", "pdf", "no-scenario.xml"]);
    assert_eq!(unknown.code, Some(2));
    assert_eq!(unknown.stdout, "");
    assert!(unknown.stderr.contains("pdf"), "{}", unknown.stderr);
}

#[test]
fn junit_format() {
    let validator = Validator::embedded().expect("the embedded packs load");
    let mut options = Options::default();
    options.set_clock(0);
    for (input, code) in [
        ("failing-rule-ubl.xml", 1),
        ("valid-xrechnung-ubl.xml", 0),
        ("schema-invalid-ubl.xml", 1),
        ("no-scenario.xml", 1),
    ] {
        let run = notar(&["check", "--format", "junit", input]);
        assert_eq!(run.code, Some(code), "{input}: {}", run.stderr);
        assert_eq!(run.stderr, "", "{input}");

        let path = format!("{}/tests/data/{input}", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(path).expect("a checked-in input");
        let report = validator.validate(&bytes, &options).expect("a report");
        let junit = notar::junit(&[(input, &report)], options.parse.max_nodes)
            .expect("below the node limit");
        assert_eq!(run.stdout.trim_end(), junit.trim_end(), "{input}");

        // Without a pack, a finding can only say that the input does not parse.
        let reparsed = Validator::new(Vec::new())
            .expect("no packs, no overlap")
            .validate(run.stdout.as_bytes(), &options)
            .expect("a report");
        assert!(reparsed.findings.is_empty(), "{:?}", reparsed.findings);
    }

    let failing = notar(&["check", "--format", "junit", "failing-rule-ubl.xml"]);
    let text = failing.stdout.as_str();
    assert!(text.starts_with("<?xml version=\"1.0\""), "{text}");
    assert!(text.contains("<testsuites "), "{text}");
    assert!(
        text.contains("<testsuite name=\"failing-rule-ubl.xml\""),
        "{text}"
    );
    let rule = text.split("<testcase name=\"BR-DE-15\"").nth(1);
    assert!(rule.is_some_and(|rest| rest.contains("<failure")), "{text}");
    let verdict = text.split("<testcase name=\"verdict\"").nth(1);
    assert!(
        verdict.is_some_and(|rest| rest.contains("<failure")),
        "{text}"
    );

    let german = notar(&[
        "check",
        "--format",
        "junit",
        "--lang",
        "de",
        "not-well-formed.xml",
    ]);
    assert_eq!(german.code, Some(1), "{}", german.stderr);
    assert!(
        german.stdout.contains("Das Dokument ist nicht wohlgeformt"),
        "{}",
        german.stdout
    );
    let english = notar(&["check", "--format", "junit", "not-well-formed.xml"]);
    assert!(
        !english.stdout.contains("Das Dokument"),
        "{}",
        english.stdout
    );

    for arguments in [&["--help"][..], &["check", "--help"]] {
        assert!(notar(arguments).stdout.contains("junit"), "{arguments:?}");
    }
}

#[test]
fn kosit_format() {
    for (input, code, valid, recommendation) in [
        ("valid-xrechnung-ubl.xml", 0, "true", "accept"),
        ("failing-rule-ubl.xml", 1, "false", "reject"),
        ("no-scenario.xml", 1, "false", "reject"),
        ("not-well-formed.xml", 1, "false", "reject"),
        ("doctype.xml", 1, "false", "reject"),
    ] {
        let run = notar(&["check", "--format", "kosit", input]);
        assert_eq!(
            run.code,
            Some(code),
            "{input}: {}{}",
            run.stdout,
            run.stderr
        );
        assert_eq!(run.stderr, "", "{input}");
        let text = run.stdout.trim_end();
        let declaration = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><rep:report ";
        assert!(text.starts_with(declaration), "{input}: {text}");
        let before_explanation = text.split("<rep:explanation>").next().unwrap_or_default();
        assert_eq!(
            before_explanation.lines().count(),
            1,
            "{input}: no indentation"
        );
        let valid = format!("varlVersion=\"1.0.0\" valid=\"{valid}\"");
        assert!(text.contains(&valid), "{input}: {text}");
        let reference = format!("<rep:documentReference>{input}</rep:documentReference>");
        assert!(text.contains(&reference), "{input}: {text}");
        assert!(
            text.contains(&format!("<rep:{recommendation}>")),
            "{input}: {text}"
        );
    }
    let run = notar(&["check", "--format", "kosit", "failing-rule-ubl.xml"]);
    let message = run
        .stdout
        .split("<rep:message ")
        .find(|m| m.contains("code=\"BR-DE-15\""));
    assert!(
        message.is_some_and(|m| m.contains("level=\"error\"")),
        "{}",
        run.stdout
    );

    let unknown = notar(&["check", "--format", "pdf", "no-scenario.xml"]);
    assert_eq!(unknown.code, Some(2));
    for name in ["json", "svrl", "kosit", "html", "junit"] {
        assert!(unknown.stderr.contains(name), "{}", unknown.stderr);
    }
    let missing = notar(&["check", "no-scenario.xml", "--format"]);
    assert_failed(&missing, &["json", "svrl", "kosit", "html", "junit"]);
    for arguments in [&["--help"][..], &["check", "--help"]] {
        assert!(notar(arguments).stdout.contains("kosit"), "{arguments:?}");
    }
}

#[test]
fn html_format() {
    for (input, code) in [
        ("valid-xrechnung-ubl.xml", 0),
        ("failing-rule-ubl.xml", 1),
        ("not-well-formed.xml", 1),
    ] {
        let run = notar(&["check", "--format", "html", input]);
        assert_eq!(run.code, Some(code), "{input}: {}", run.stderr);
        assert_eq!(run.stderr, "", "{input}");
        assert!(run.stdout.starts_with("<!DOCTYPE html>"), "{input}");
        assert!(run.stdout.contains("<html lang=\"en\">"), "{input}");
    }
    let failing = notar(&["check", "failing-rule-ubl.xml", "--format", "html"]);
    assert_eq!(failing.code, Some(1), "{}", failing.stderr);
    assert!(failing.stdout.contains("BR-DE-15"), "{}", failing.stdout);

    let german = notar(&[
        "check",
        "--format",
        "html",
        "--lang",
        "de",
        "not-well-formed.xml",
    ]);
    assert_eq!(german.code, Some(1), "{}", german.stderr);
    assert!(
        german.stdout.contains("<html lang=\"de\">"),
        "{}",
        german.stdout
    );
    assert!(
        german.stdout.contains("Das Dokument ist nicht wohlgeformt"),
        "{}",
        german.stdout
    );
    for arguments in [&["--help"][..], &["check", "--help"]] {
        assert!(notar(arguments).stdout.contains("html"), "{arguments:?}");
    }
}

#[test]
fn kosit_explanation() {
    let html = "<html xmlns=\"http://www.w3.org/1999/xhtml\" data-report-type=\"report\">";
    let explained = |input: &str| {
        let run = notar(&["check", "--format", "kosit", input]);
        let (_, after) = run.stdout.split_once("<rep:explanation>").expect(input);
        assert!(after.starts_with(html), "{input}: {after}");
        after.to_owned()
    };
    let failing = explained("failing-rule-ubl.xml");
    assert!(
        failing.contains("<td rowspan=\"2\">BR-DE-15</td>"),
        "{failing}"
    );
    assert!(
        failing.contains("<tr class=\"error\"><td rowspan=\"2\">val-sch."),
        "{failing}"
    );
    assert!(
        failing.contains("Bewertung: Es wird empfohlen das Dokument zurückzuweisen.</p>"),
        "{failing}"
    );
    assert!(!failing.contains("unbekannt"), "{failing}");
    let unmatched = explained("no-scenario.xml");
    assert!(
        unmatched.contains("<b class=\"error\">unbekannt</b>"),
        "{unmatched}"
    );
    assert!(!unmatched.contains("processing-errors"), "{unmatched}");
    for input in ["not-well-formed.xml", "doctype.xml"] {
        let unreadable = explained(input);
        assert!(
            unreadable.contains("<b class=\"error\">unbekannt</b>"),
            "{input}"
        );
        assert!(
            unreadable.contains("<div class=\"processing-errors\">"),
            "{input}"
        );
        assert!(
            unreadable.contains("<b>Verarbeitungsfehler: </b>"),
            "{input}"
        );
        assert!(unreadable.contains("title=\"error-message\""), "{input}");
        assert!(
            unreadable.contains(
                "Bewertung: Die Validierung konnte nicht vollständig durchgeführt werden."
            ),
            "{input}"
        );
    }
}

/// Exit code 2, nothing on stdout and one line on stderr that holds every one of `named`.
fn assert_failed(run: &Run, named: &[&str]) {
    assert_eq!(run.code, Some(2), "{named:?}: {}", run.stderr);
    assert_eq!(run.stdout, "", "{named:?}");
    assert_eq!(run.stderr.lines().count(), 1, "{named:?}: {}", run.stderr);
    for name in named {
        assert!(run.stderr.contains(name), "{name}: {}", run.stderr);
    }
}

#[test]
fn run_failure_exits_two() {
    let cases: [(&[&str], &[&str]); 8] = [
        (
            &["check", "does-not-exist.xml"],
            &["does-not-exist.xml", "(os error 2)"],
        ),
        (&["check"], &["<file>"]),
        (&[], &["command"]),
        (&["verify", "no-scenario.xml"], &["verify"]),
        (&["check", "--strict", "no-scenario.xml"], &["--strict"]),
        (&["check", "no-scenario.xml", "--format"], &["--format"]),
        (&["check", "no-scenario.xml", "--rules"], &["--rules"]),
        (&["check", "-", "-"], &["`-`", "once"]),
    ];
    for (arguments, named) in cases {
        assert_failed(&notar(arguments), named);
    }
    assert_failed(&notar(&["check", "two\nlines.xml"]), &["lines.xml"]);

    // A directory with no .xml file is a failed input, not an unreadable file.
    let empty = fresh_directory("empty-input");
    let name = empty.to_str().expect("a UTF-8 path");
    assert_failed(&notar(&["check", name]), &[&shown(name), "no .xml file"]);

    // A parse limit fails the run; it is no verdict on the invoice.
    let nested = concat!(env!("CARGO_TARGET_TMPDIR"), "/nested.xml");
    std::fs::write(nested, "<a>".repeat(100_000)).expect("a writable test directory");
    assert_failed(&notar(&["check", nested]), &["limit"]);
}

#[cfg(target_os = "linux")]
#[test]
fn run_failure_exits_two_on_arguments_and_streams_of_the_system() {
    use std::os::unix::ffi::OsStrExt;

    for option in [&b"--\xff"[..], b"--\xff=x", b"--pack\xff=x"] {
        let option = OsStr::from_bytes(option);
        assert_failed(
            &notar(&[OsStr::new("check"), option, OsStr::new("no-scenario.xml")]),
            &["unknown option"],
        );
    }
    let path = OsStr::from_bytes(b"\xff.xml");
    assert_failed(&notar(&[OsStr::new("check"), path]), &["(os error 2)"]);

    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .expect("/dev/full");
    let mut command = command();
    command.args(["check", "no-scenario.xml"]).stdout(full);
    assert_failed(&run(command), &["standard output"]);
}

#[test]
fn clock_is_supplied() {
    for (input, code) in [
        ("valid-xrechnung-ubl.xml", 0),
        ("en16931-cii-incomplete.xml", 1),
    ] {
        let run = notar(&["check", input]);
        assert_eq!(run.code, Some(code), "{input}: {}", run.stderr);
        assert_eq!(run.stderr, "", "{input}");
        assert!(
            run.stdout.contains("\n  \"scenario\": \""),
            "{input}: {}",
            run.stdout
        );
    }
}

#[test]
fn help_states_exit_codes() {
    for arguments in [
        &["--help"][..],
        &["-h"],
        &["check", "--help"],
        &["check", "-h"],
    ] {
        let run = notar(arguments);
        assert_eq!(run.code, Some(0), "{arguments:?}: {}", run.stderr);
        assert_eq!(run.stderr, "", "{arguments:?}");
        for line in [
            "Factur-X/ZUGFeRD rules",
            "json (default)",
            "--pack <file>",
            "--as-of <date>",
            "0  the invoice is valid",
            "1  the invoice is invalid",
            "2  the run failed",
        ] {
            assert!(run.stdout.contains(line), "{arguments:?}: {}", run.stdout);
        }
        let words = run.stdout.split_whitespace().collect::<Vec<_>>().join(" ");
        for line in [
            "[--rules kosit|facturx]",
            "--rules <rules>",
            "kosit (default)",
            "or facturx",
            "[--scenario <name>]",
            "--scenario <name>",
            "<file>...",
            "`-` for standard input",
            "a directory",
            "JSON Lines",
            "one JUnit report",
            "one HTML page",
            "svrl and kosit take one document",
            "With several documents the highest code of any document is the exit code.",
        ] {
            assert!(words.contains(line), "{arguments:?} {line}: {}", run.stdout);
        }
    }
}

/// The pack file of `name` and `version`, valid over `validity`, in the test directory: the
/// minimal pack of the rule crate, with its manifest rewritten. Its scenario `one` matches `/r`.
fn pack_file(name: &str, version: &str, validity: &str) -> String {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../notar-rules/tests/signed/minimal.pack"
    );
    let bytes = std::fs::read(path).expect("the minimal pack file");
    let magic = b"notar-pack 1\n";
    let mut rest = bytes.strip_prefix(magic).expect("a pack file");
    let mut written = magic.to_vec();
    while !rest.is_empty() {
        let (length, tail) = rest.split_at(4);
        let length = u32::from_be_bytes(length.try_into().expect("four bytes")) as usize;
        let (entry, tail) = tail.split_at(length);
        let (size, tail) = tail.split_at(8);
        let size = u64::from_be_bytes(size.try_into().expect("eight bytes")) as usize;
        let (content, tail) = tail.split_at(size);
        rest = tail;
        let content = if entry == b"manifest.xml" {
            let text = String::from_utf8(content.to_vec()).expect("UTF-8");
            let text = text
                .replace(
                    r#"name="fixture-1" version="1""#,
                    &format!(r#"name="{name}" version="{version}""#),
                )
                .replace(r#"start="2026-08-31""#, validity);
            text.into_bytes()
        } else {
            content.to_vec()
        };
        written.extend(u32::try_from(entry.len()).expect("short").to_be_bytes());
        written.extend(entry);
        written.extend(u64::try_from(content.len()).expect("short").to_be_bytes());
        written.extend(content);
    }
    let file = format!("{}/{name}.pack", env!("CARGO_TARGET_TMPDIR"));
    std::fs::write(&file, written).expect("a writable test directory");
    file
}

/// Writes a document `<r/>` under `name`; each test passes its own name so
/// parallel tests never rewrite the same file.
fn document_r(name: &str) -> String {
    let file = format!("{}/{name}.xml", env!("CARGO_TARGET_TMPDIR"));
    std::fs::write(&file, "<r/>").expect("a writable test directory");
    file
}

#[test]
fn pack_and_as_of_choose_the_version() {
    let old = pack_file("fixture-1", "1", r#"start="2026-01-01" end="2026-12-31""#);
    let new = pack_file("fixture-2", "2", r#"start="2027-01-01""#);
    let input = document_r("choose-version");
    // The embedded packs hold no scenario for the document; the loaded ones do.
    let judged_by = |extra: &[&str]| {
        let mut arguments = vec!["check", "--pack", &old, "--pack", &new];
        arguments.extend(extra);
        arguments.push(&input);
        let run = notar(&arguments);
        assert_eq!(run.code, Some(1), "{extra:?}: {}{}", run.stdout, run.stderr);
        assert!(
            run.stdout.contains("\"scenario\": \"one\""),
            "{}",
            run.stdout
        );
        run.stdout
    };
    // Without a date in the document the newest version judges.
    let json = judged_by(&[]);
    assert!(json.contains("\"name\": \"fixture-2\""), "{json}");
    assert!(json.contains("\"version\": \"2\""), "{json}");
    let json = judged_by(&["--as-of", "2026-12-31"]);
    assert!(json.contains("\"name\": \"fixture-1\""), "{json}");
    let json = judged_by(&["--as-of", "2027-01-01"]);
    assert!(json.contains("\"name\": \"fixture-2\""), "{json}");
    // The option may precede the packs.
    let run = notar(&[
        "check",
        "--as-of",
        "2026-01-01",
        "--pack",
        &new,
        "--pack",
        &old,
        &input,
    ]);
    assert!(
        run.stdout.contains("\"name\": \"fixture-1\""),
        "{}",
        run.stdout
    );

    // The embedded packs still judge their own documents.
    let run = notar(&["check", "--pack", &old, "valid-xrechnung-ubl.xml"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("\"name\": \"xrechnung-"),
        "{}",
        run.stdout
    );
}

#[test]
fn pack_and_as_of_failures_exit_two() {
    let first = pack_file("open-1", "1", r#"start="2026-01-01""#);
    let second = pack_file("open-2", "2", r#"start="2027-01-01""#);
    let input = document_r("failures");
    let not_a_pack = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/no-scenario.xml");
    let cases: [(&[&str], &[&str]); 8] = [
        (
            &["check", "--pack", "missing.pack", &input],
            &["--pack", "missing.pack", "(os error 2)"],
        ),
        (
            &["check", "--pack", not_a_pack, &input],
            &["--pack", "no-scenario.xml", "not a pack file"],
        ),
        // The first version never ends.
        (
            &["check", "--pack", &first, "--pack", &second, &input],
            &["--pack", "open-1", "open-2"],
        ),
        (&["check", "--as-of", "x", &input], &["--as-of", "\"x\""]),
        (
            &["check", "--as-of", "2026-02-30", &input],
            &["--as-of", "2026-02-30"],
        ),
        (
            &["check", "--as-of", "20260101", &input],
            &["--as-of", "20260101"],
        ),
        (&["check", &input, "--as-of"], &["--as-of"]),
        (&["check", &input, "--pack"], &["--pack"]),
    ];
    for (arguments, named) in cases {
        assert_failed(&notar(arguments), named);
    }
}

/// The JSON string written after `"member": ` on the first line of `json` that has it, quotes
/// included.
fn member<'a>(json: &'a str, member: &str) -> &'a str {
    let key = format!("\"{member}\": ");
    let line = json
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(&key));
    line.unwrap_or_else(|| panic!("{member}: {json}"))
        .trim_end_matches(',')
}

#[test]
fn lang_german_translates_a_finding_of_its_own() {
    let run = notar(&["check", "--lang", "de", "not-well-formed.xml"]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_eq!(run.stderr, "");
    let text = member(&run.stdout, "text");
    let expected = format!("\"Das Dokument ist nicht wohlgeformt: {}", &text[1..]);
    assert_eq!(member(&run.stdout, "message"), expected, "{}", run.stdout);
    let english = notar(&["check", "--lang", "en", "not-well-formed.xml"]);
    assert_eq!(member(&english.stdout, "text"), text);
    assert_eq!(member(&english.stdout, "message"), text);
    assert_eq!(
        english.stdout,
        notar(&["check", "not-well-formed.xml"]).stdout
    );
}

/// The JSON of the finding of `rule` in `check options --lang language input`, which exits 1.
fn finding_of(options: &[&str], input: &str, rule: &str, language: &str) -> String {
    let mut arguments = vec!["check"];
    arguments.extend(options);
    arguments.extend(["--lang", language, input]);
    let run = notar(&arguments);
    assert_eq!(run.code, Some(1), "{language}: {}", run.stderr);
    let (_, after_rule) = run
        .stdout
        .split_once(&format!("\"rule\": \"{rule}\""))
        .unwrap_or_else(|| panic!("{}", run.stdout));
    after_rule
        .split("\"rule\"")
        .next()
        .expect("a finding")
        .to_owned()
}

#[test]
fn lang_gives_a_german_source_rule_the_pack_text_in_german_and_notars_in_english() {
    let german = finding_of(&[], "failing-rule-ubl.xml", "BR-DE-15", "de");
    assert_eq!(member(&german, "message"), member(&german, "text"));
    assert!(
        member(&german, "text").contains("muss übermittelt werden"),
        "{german}"
    );
    let english = finding_of(&[], "failing-rule-ubl.xml", "BR-DE-15", "en");
    assert_eq!(member(&english, "text"), member(&german, "text"));
    assert_eq!(
        member(&english, "message"),
        "\"[BR-DE-15] The element \\\"Buyer reference\\\" (BT-10) must be provided.\"",
        "{english}"
    );
}

#[test]
fn lang_german_text_for_an_en16931_rule() {
    let german = finding_of(&[], "failing-total-ubl.xml", "BR-CO-15", "de");
    assert_eq!(
        member(&german, "message"),
        "\"[BR-CO-15]-Gesamtbetrag der Rechnung mit Umsatzsteuer (BT-112) = Gesamtbetrag der Rechnung ohne Umsatzsteuer (BT-109) + Gesamtbetrag der Umsatzsteuer der Rechnung (BT-110).\"",
        "{german}"
    );
    let english = finding_of(&[], "failing-total-ubl.xml", "BR-CO-15", "en");
    assert_eq!(member(&english, "text"), member(&german, "text"));
    assert_eq!(member(&english, "message"), member(&english, "text"));
    assert!(
        member(&english, "text").starts_with("\"[BR-CO-15]-Invoice total amount with VAT (BT-112)"),
        "{english}"
    );
}

#[test]
fn lang_german_text_for_a_facturx_rule() {
    let options = ["--rules", "facturx"];
    let german = finding_of(
        &options,
        "facturx-minimum-incomplete.xml",
        "FX-SCH-A-000023",
        "de",
    );
    assert_eq!(
        member(&german, "message"),
        "\"Der Wert von 'ram:TypeCode' ist nicht zulässig.\"",
        "{german}"
    );
    let english = finding_of(
        &options,
        "facturx-minimum-incomplete.xml",
        "FX-SCH-A-000023",
        "en",
    );
    assert_eq!(member(&english, "text"), member(&german, "text"));
    assert_eq!(member(&english, "message"), member(&english, "text"));
    assert!(
        member(&english, "text").ends_with("Value of 'ram:TypeCode' is not allowed.\""),
        "{english}"
    );
    assert_eq!(member(&english, "location"), member(&german, "location"));
}

#[test]
fn lang_german_text_for_a_peppol_rule() {
    let Some(corpus) = std::env::var_os("NOTAR_CORPUS").filter(|v| !v.is_empty()) else {
        eprintln!("skipped: NOTAR_CORPUS is not set");
        return;
    };
    let pack = std::path::Path::new(&corpus).join("packs/peppol-bis3-3.1.0.pack");
    if !pack.is_file() {
        eprintln!(
            "skipped: no {}; write it with `python3 tools/packs/build.py --load-only`",
            pack.display()
        );
        return;
    }
    let pack = pack.to_str().expect("a UTF-8 path");
    let options = ["--pack", pack];
    let rule = "PEPPOL-EN16931-R007";
    let german = finding_of(&options, "peppol-incomplete-ubl.xml", rule, "de");
    assert_eq!(
        member(&german, "message"),
        "\"[PEPPOL-EN16931-R007]-Der Geschäftsprozess MUSS eine zugelassene Kennung haben.\"",
        "{german}; rebuild the pack with `python3 tools/packs/build.py --load-only`"
    );
    let english = finding_of(&options, "peppol-incomplete-ubl.xml", rule, "en");
    assert_eq!(member(&english, "text"), member(&german, "text"));
    assert_eq!(member(&english, "message"), member(&english, "text"));
    assert_eq!(member(&english, "location"), member(&german, "location"));
}

#[test]
fn lang_refused_values_exit_two() {
    for (arguments, named) in [
        (&["check", "--lang"][..], "--lang needs a value: en or de"),
        (
            &["check", "--lang", "fr", "no-scenario.xml"],
            "--lang \"fr\" is not a language, expected en or de",
        ),
        (
            &["check", "--lang", "DE", "no-scenario.xml"],
            "--lang \"DE\" is not a language, expected en or de",
        ),
        (
            &["check", "--lang", "", "no-scenario.xml"],
            "--lang \"\" is not a language, expected en or de",
        ),
    ] {
        let run = notar(arguments);
        assert_failed(&run, &[named]);
        assert_eq!(run.stderr, format!("notar: {named}\n"), "{arguments:?}");
    }
}

#[test]
fn lang_help_lists_the_option() {
    for arguments in [&["--help"][..], &["check", "--help"]] {
        let run = notar(arguments);
        // The help wraps its lines.
        let words = run.stdout.split_whitespace().collect::<Vec<_>>().join(" ");
        for line in [
            "[--lang en|de]",
            "--lang <lang>",
            "en (default) or de",
            "XML Schema messages stay English",
        ] {
            assert!(words.contains(line), "{arguments:?} {line}: {}", run.stdout);
        }
    }
}

#[test]
fn rules_option_chooses_the_family() {
    let input = "en16931-cii-incomplete.xml";
    for (arguments, scenario) in [
        (
            &["check", "--rules", "facturx", input][..],
            "Factur-X 1.09.2 EN16931",
        ),
        (&["check", "--rules", "kosit", input], "EN16931 (CII)"),
        (&["check", input], "EN16931 (CII)"),
    ] {
        let run = notar(arguments);
        assert_eq!(run.stderr, "", "{arguments:?}");
        let member = format!(r#""scenario": "{scenario}""#);
        assert!(top_level(&run, &member), "{arguments:?}: {}", run.stdout);
        let pack = if scenario.starts_with("Factur-X") {
            r#""name": "facturx-1.09.2""#
        } else {
            r#""name": "en16931-"#
        };
        assert!(run.stdout.contains(pack), "{arguments:?}: {}", run.stdout);
    }
    let run = notar(&["check", "--rules", "facturx", "valid-xrechnung-ubl.xml"]);
    assert_eq!(run.code, Some(0), "{}{}", run.stdout, run.stderr);

    for (arguments, named) in [
        (
            &["check", "--rules", "nope", input][..],
            r#"--rules "nope" is not a rule family, expected kosit or facturx"#,
        ),
        (
            &["check", "--rules", "Kosit", input],
            r#"--rules "Kosit" is not a rule family, expected kosit or facturx"#,
        ),
        (
            &["check", "--rules", "", input],
            r#"--rules "" is not a rule family, expected kosit or facturx"#,
        ),
        (
            &["check", input, "--rules"],
            "--rules needs a value: kosit or facturx",
        ),
    ] {
        let run = notar(arguments);
        assert_failed(&run, &[named]);
        assert_eq!(run.stderr, format!("notar: {named}\n"), "{arguments:?}");
    }
}

#[test]
fn stdin_equals_the_file() {
    for input in [
        "valid-xrechnung-ubl.xml",
        "failing-rule-ubl.xml",
        "not-well-formed.xml",
        "no-scenario.xml",
    ] {
        let file = notar(&["check", input]);
        let stdin = notar_stdin(&["check", "-"], &input_bytes(input));
        assert_eq!(stdin.code, file.code, "{input}: {}", stdin.stderr);
        assert_eq!(stdin.stdout, file.stdout, "{input}");
        assert_eq!(stdin.stderr, file.stderr, "{input}");
        assert!(!stdin.stdout.is_empty(), "{input}");
    }
    let bytes = input_bytes("failing-rule-ubl.xml");
    let svrl = notar_stdin(&["check", "--format", "svrl", "-"], &bytes);
    assert_eq!(svrl.code, Some(1), "{}", svrl.stderr);
    assert!(
        svrl.stdout.contains("<svrl:schematron-output"),
        "{}",
        svrl.stdout
    );
}

#[test]
fn stdin_may_be_named_once() {
    let bytes = input_bytes("valid-xrechnung-ubl.xml");
    for arguments in [
        &["check", "-", "-"][..],
        &["check", "-", "valid-xrechnung-ubl.xml", "-"],
        &["check", "--format", "junit", "-", "--", "-"],
    ] {
        let run = notar_stdin(arguments, &bytes);
        assert_failed(&run, &["`-`", "once"]);
        assert_eq!(
            run.stderr,
            "notar: `-` (standard input) may be named only once\n"
        );
    }
}

#[test]
fn stdin_after_the_double_dash_the_arguments_are_inputs() {
    let name = "-valid-xrechnung-ubl.xml";
    let copy = fresh_directory("dash-input");
    std::fs::write(copy.join(name), input_bytes("valid-xrechnung-ubl.xml")).expect("writable");
    let mut dashed = command();
    dashed.current_dir(&copy).args(["check", "--", name]);
    let found = run(dashed);
    assert_eq!(found.code, Some(0), "{}", found.stderr);
    assert_eq!(found.stderr, "");
    assert!(
        top_level(&found, r#""schema_version": "1.1""#),
        "{}",
        found.stdout
    );

    // Without `--` the same argument is an option.
    let mut bare = command();
    bare.current_dir(&copy).args(["check", name]);
    assert_failed(&run(bare), &["unknown option", name]);

    // After `--` an option name is a file name, `-` still standard input.
    assert_failed(
        &notar(&["check", "--", "--format"]),
        &["--format", "(os error 2)"],
    );
    let bytes = input_bytes("valid-xrechnung-ubl.xml");
    let found = notar_stdin(&["check", "--", "-"], &bytes);
    assert_eq!(found.code, Some(0), "{}", found.stderr);
}

#[test]
fn option_values_may_follow_an_equals_sign() {
    let input = "failing-rule-ubl.xml";
    let pack = pack_file("equals-1", "1", "start=\"2026-08-31\"");
    let joined_pack = format!("--pack={pack}");
    for (spaced, joined) in [
        (&["--format", "junit"][..], &["--format=junit"][..]),
        (
            &["--format", "html", "--lang", "de"],
            &["--format=html", "--lang=de"],
        ),
        (&["--rules", "facturx"], &["--rules=facturx"]),
        (&["--as-of", "2026-01-31"], &["--as-of=2026-01-31"]),
        (&["--scenario", "no such"], &["--scenario=no such"]),
        (&["--format", "xx"], &["--format=xx"]),
        (&["--format", ""], &["--format="]),
        (&["--pack", &pack], &[&joined_pack]),
    ] {
        let check = |options: &[&str]| {
            let mut arguments = vec!["check"];
            arguments.extend(options);
            arguments.push(input);
            notar(&arguments)
        };
        let (spaced, joined) = (check(spaced), check(joined));
        assert_eq!(joined.code, spaced.code, "{}", joined.stderr);
        assert_eq!(joined.stdout, spaced.stdout);
        assert_eq!(joined.stderr, spaced.stderr);
    }
    // A value is split at the first `=` only, and a flag takes none.
    assert_failed(
        &notar(&["check", "--scenario=a=b", input]),
        &["--scenario", "a=b"],
    );
    for flag in ["--help=x", "--=x", "--check=x"] {
        assert_failed(&notar(&["check", flag, input]), &["unknown option", flag]);
    }
}

#[cfg(unix)]
#[test]
fn pack_equals_accepts_a_path_that_is_not_utf8() {
    use std::os::unix::ffi::OsStrExt;

    let input = OsStr::new("failing-rule-ubl.xml");
    let made = pack_file("equals-raw", "1", "start=\"2026-08-31\"");
    let mut path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("equals-raw-dir");
    std::fs::create_dir_all(&path).expect("a writable test directory");
    path.push(OsStr::from_bytes(b"\xff=\xfe.pack"));
    if std::fs::rename(made, &path).is_err() {
        // The file system refuses a name that is not UTF-8, as APFS does.
        return;
    }

    let joined = [b"--pack=".as_slice(), path.as_os_str().as_bytes()].concat();
    let joined = notar(&[OsStr::new("check"), OsStr::from_bytes(&joined), input]);
    let spaced = notar(&[
        OsStr::new("check"),
        OsStr::new("--pack"),
        path.as_os_str(),
        input,
    ]);
    assert_eq!(joined.code, spaced.code, "{}", joined.stderr);
    assert_eq!(joined.stdout, spaced.stdout);
    assert_eq!(joined.stderr, spaced.stderr);
    assert!(
        !joined.stderr.contains("unknown option"),
        "{}",
        joined.stderr
    );

    let missing = OsStr::from_bytes(b"--pack=/nope/\xff.pack");
    let missing = notar(&[OsStr::new("check"), missing, input]);
    assert_failed(&missing, &["(os error 2)"]);
    assert!(!missing.stderr.contains("unknown option"));
}

#[test]
fn batch_reports_follow_the_input_order() {
    let names = [
        "failing-rule-ubl.xml",
        "valid-xrechnung-ubl.xml",
        "failing-rule-ubl.xml",
    ];
    let run = notar(&["check", names[0], names[1], names[2]]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_eq!(run.stderr, "");
    assert_documents(&run, &names);

    let valid = ["valid-xrechnung-ubl.xml"; 2];
    let run = notar(&["check", valid[0], valid[1]]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_documents(&run, &valid);
}

#[test]
fn batch_stdin_is_named_by_a_dash() {
    let bytes = input_bytes("failing-rule-ubl.xml");
    let run = notar_stdin(&["check", "valid-xrechnung-ubl.xml", "-"], &bytes);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_documents(&run, &["valid-xrechnung-ubl.xml", "-"]);
}

#[test]
fn batch_failures_name_the_document_and_keep_the_others() {
    let nested = concat!(env!("CARGO_TARGET_TMPDIR"), "/batch-nested.xml");
    std::fs::write(nested, "<a>".repeat(100_000)).expect("a writable test directory");
    let run = notar(&[
        "check",
        "valid-xrechnung-ubl.xml",
        "does-not-exist.xml",
        nested,
        "failing-rule-ubl.xml",
    ]);
    assert_eq!(run.code, Some(2), "{}", run.stderr);
    assert_documents(
        &run,
        &[
            "valid-xrechnung-ubl.xml",
            "does-not-exist.xml",
            nested,
            "failing-rule-ubl.xml",
        ],
    );
    // The reports of the other documents are those of the library.
    let kept = ["valid-xrechnung-ubl.xml", "failing-rule-ubl.xml"];
    let (reports, _) = library_reports(&kept);
    let named: Vec<(&str, &notar::Report)> = kept.into_iter().zip(&reports).collect();
    let expected = notar::json_lines(&named);
    let (valid, failing) = expected.split_once('\n').expect("two lines");
    let lines: Vec<&str> = run.stdout.lines().collect();
    assert_eq!([lines[0], lines[3]], [valid, failing.trim_end()]);
    let lines: Vec<&str> = run.stderr.lines().collect();
    assert_eq!(lines.len(), 2, "{}", run.stderr);
    for (line, named) in lines.iter().zip([
        ["does-not-exist.xml", "(os error 2)"],
        ["batch-nested.xml", "limit"],
    ]) {
        assert!(line.starts_with("notar: "), "{line}");
        for name in named {
            assert!(line.contains(name), "{name}: {line}");
        }
    }

    // Every document failed: one line each.
    let run = notar(&["check", "does-not-exist.xml", "also-missing.xml"]);
    assert_eq!(run.code, Some(2));
    assert_documents(&run, &["does-not-exist.xml", "also-missing.xml"]);
    assert_eq!(run.stderr.lines().count(), 2, "{}", run.stderr);
}

/// Runs `check` over `arguments` once per batch format and asserts that each lists `documents` in
/// order, with `failed` among them as a `RUN-FAILED` entry whose text holds `reason`, and that the
/// code is 2.
fn failed_entry_in_every_format(
    arguments: &[&str],
    documents: &[&str],
    failed: &str,
    reason: &str,
) {
    let run_as = |format: &str| {
        let mut all = vec!["check", "--format", format];
        all.extend(arguments);
        let run = notar(&all);
        assert_eq!(run.code, Some(2), "{format}: {}", run.stderr);
        run
    };
    let escape = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let escaped = escape(failed);
    let position = |text: &str, names: Vec<String>, format: &str| {
        let mut from = 0;
        for name in names {
            let at = text[from..]
                .find(&name)
                .unwrap_or_else(|| panic!("{format}: {name} in order: {text}"));
            from += at + name.len();
        }
    };
    // The text from the entry of `failed` to the next entry or the end.
    let entry = |text: &str, start: &str, end: &str, format: &str| {
        let rest = text
            .split_once(start)
            .unwrap_or_else(|| panic!("{format}: {start}: {text}"))
            .1;
        rest.split(end).next().expect("a split").to_owned()
    };

    let json = run_as("json");
    assert_documents(&json, documents);
    let line = json
        .stdout
        .lines()
        .nth(documents.iter().position(|d| *d == failed).expect("listed"))
        .expect("a line");
    for needle in [
        "\"rule\":\"RUN-FAILED\"",
        "\"severity\":\"fatal\"",
        "\"stage\":\"well_formedness\"",
        "\"verdict\":\"invalid\"",
        reason,
    ] {
        assert!(line.contains(needle), "{needle}: {line}");
    }

    let junit = run_as("junit");
    let suites: Vec<String> = documents
        .iter()
        .map(|d| format!("<testsuite name=\"{}\"", escape(d)))
        .collect();
    position(&junit.stdout, suites.clone(), "junit");
    let suite = entry(
        &junit.stdout,
        &format!("<testsuite name=\"{escaped}\""),
        "</testsuite>",
        "junit",
    );
    for needle in ["RUN-FAILED", "fatal", reason] {
        assert!(suite.contains(needle), "{needle}: {suite}");
    }

    let html = run_as("html");
    let headings = documents.iter().map(|d| format!("<h2>{}</h2>", escape(d)));
    position(&html.stdout, headings.collect(), "html");
    let section = entry(&html.stdout, &format!("<h2>{escaped}</h2>"), "<h2>", "html");
    for needle in ["RUN-FAILED", reason] {
        assert!(section.contains(needle), "{needle}: {section}");
    }
}

#[test]
fn batch_failed_document_appears_in_every_format() {
    let documents = [
        "valid-xrechnung-ubl.xml",
        "does-not-exist.xml",
        "failing-rule-ubl.xml",
    ];
    failed_entry_in_every_format(&documents, &documents, "does-not-exist.xml", "(os error 2)");
}

#[test]
fn batch_failed_archive_member_appears_in_every_format() {
    let path = saved("failed-member.zip", &claimed_ten_bytes_archive());
    let failed = format!("{path}!/big.xml");
    failed_entry_in_every_format(
        &["valid-xrechnung-ubl.xml", &path],
        &["valid-xrechnung-ubl.xml", &failed],
        &failed,
        "cannot read the member",
    );
}

#[test]
fn batch_parse_limit_failure_appears_in_every_format() {
    let path = saved("limit-member.zip", &big_member_archive());
    let failed = format!("{path}!/big.xml");
    failed_entry_in_every_format(
        &[
            "--max-member-bytes",
            "4096",
            "valid-xrechnung-ubl.xml",
            &path,
        ],
        &["valid-xrechnung-ubl.xml", &failed],
        &failed,
        "decompresses to more than 4096 bytes",
    );
}

/// The reports of the library for `names`, validated as the binary does with the clock at 0.
fn library_reports(names: &[&str]) -> (Vec<notar::Report>, Options) {
    let validator = Validator::embedded().expect("the embedded packs load");
    let mut options = Options::default();
    options.set_clock(0);
    let reports = names
        .iter()
        .map(|name| {
            validator
                .validate(&input_bytes(name), &options)
                .expect("a report")
        })
        .collect();
    (reports, options)
}

#[test]
fn batch_format_json_lines_equal_the_library() {
    let names = [
        "no-scenario.xml",
        "valid-xrechnung-ubl.xml",
        "not-well-formed.xml",
    ];
    let (reports, _) = library_reports(&names);
    let named: Vec<(&str, &notar::Report)> = names.into_iter().zip(&reports).collect();

    let run = notar(&["check", "--format", "json", names[0], names[1], names[2]]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_eq!(run.stdout, notar::json_lines(&named));
    let default = notar(&["check", names[0], names[1], names[2]]);
    assert_eq!(default.stdout, run.stdout);
}

#[test]
fn batch_format_junit_is_one_testsuites_document() {
    let names = ["failing-rule-ubl.xml", "valid-xrechnung-ubl.xml"];
    let (reports, options) = library_reports(&names);
    let named: Vec<(&str, &notar::Report)> = names.into_iter().zip(&reports).collect();
    let junit = notar::junit(&named, options.parse.max_nodes).expect("below the node limit");

    let run = notar(&["check", "--format", "junit", names[0], names[1]]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_eq!(run.stdout.trim_end(), junit.trim_end());
    assert_eq!(run.stdout.matches("<testsuites ").count(), 1);
    assert_eq!(run.stdout.matches("<testsuite ").count(), 2);
}

#[test]
fn batch_format_svrl_and_kosit_take_one_document() {
    let tree = fresh_directory("refused-format");
    std::fs::write(tree.join("a.xml"), input_bytes("valid-xrechnung-ubl.xml")).expect("writable");
    let directory = tree.to_str().expect("a UTF-8 path");
    for format in ["svrl", "kosit"] {
        for inputs in [
            // The second input is no file: its absence does not stop the refusal.
            &["valid-xrechnung-ubl.xml", "does-not-exist.xml"][..],
            &["valid-xrechnung-ubl.xml", "failing-rule-ubl.xml"],
            &["-", "valid-xrechnung-ubl.xml"],
            &[directory],
        ] {
            let mut arguments = vec!["check", "--format", format];
            arguments.extend(inputs);
            assert_failed(&notar(&arguments), &[format, "json, html or junit"]);
        }
    }
    // A single file is no batch.
    let run = notar(&["check", "--format", "kosit", "valid-xrechnung-ubl.xml"]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
}

#[test]
fn batch_html_page_lists_every_document() {
    // Windows allows no `<` or `>` in a name.
    let raw = if cfg!(windows) {
        "a&b.xml"
    } else {
        "a&b<c>.xml"
    };
    let copy = &format!("{}/{raw}", env!("CARGO_TARGET_TMPDIR"));
    std::fs::write(copy, input_bytes("failing-rule-ubl.xml")).expect("a writable test directory");
    let run = notar(&["check", "--format", "html", "valid-xrechnung-ubl.xml", copy]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_eq!(run.stderr, "");
    assert_eq!(run.stdout.matches("<!DOCTYPE html>").count(), 1);
    let escaped = copy
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let page = &run.stdout;
    assert!(page.contains(&format!("<h2>{escaped}</h2>")), "{page}");
    assert!(!page.contains(raw), "{page}");
    let at = |needle: &str| page.find(needle).expect(needle);
    assert!(
        at("<h2>valid-xrechnung-ubl.xml</h2>") < at(&escaped),
        "{page}"
    );
    assert!(page.contains("BR-DE-15"), "{page}");

    let german = notar(&[
        "check",
        "--format",
        "html",
        "--lang",
        "de",
        "valid-xrechnung-ubl.xml",
        copy,
    ]);
    assert!(
        german.stdout.contains("<html lang=\"de\">"),
        "{}",
        german.stdout
    );

    // One document: the page of one report, with no document heading.
    let single = notar(&["check", "--format", "html", "valid-xrechnung-ubl.xml"]);
    assert!(!single.stdout.contains("<h2>valid-xrechnung-ubl.xml</h2>"));
}

#[test]
fn dir_input_walks_the_xml_files_in_sorted_order() {
    let tree = fresh_directory("walked");
    let valid = input_bytes("valid-xrechnung-ubl.xml");
    std::fs::create_dir(tree.join("b")).expect("writable");
    std::fs::write(tree.join("b/Z.XML"), &valid).expect("writable");
    std::fs::write(tree.join("a.xml"), &valid).expect("writable");
    std::fs::write(tree.join("notes.txt"), "text").expect("writable");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(tree.join("a.xml"), tree.join("link.xml")).expect("a link");
        std::os::unix::fs::symlink(tree.join("b"), tree.join("linked-directory")).expect("a link");
    }

    let directory = tree.to_str().expect("a UTF-8 path");
    let run = notar(&["check", directory]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let (a, z) = (format!("{directory}/a.xml"), format!("{directory}/b/Z.XML"));
    assert_documents(&run, &[a.as_str(), z.as_str()]);
    assert!(run.stderr.contains("notes.txt"), "{}", run.stderr);
    #[cfg(unix)]
    {
        assert!(run.stderr.contains("link.xml"), "{}", run.stderr);
        assert!(run.stderr.contains("linked-directory"), "{}", run.stderr);
        assert!(!run.stderr.contains("Z.XML"), "{}", run.stderr);
    }
    for line in run.stderr.lines() {
        assert!(line.starts_with("notar: skipped "), "{line}");
    }

    // The directory comes where it is named, and a trailing slash does not double.
    let with_slash = format!("{directory}/");
    let run = notar(&["check", "failing-rule-ubl.xml", &with_slash]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_documents(&run, &["failing-rule-ubl.xml", a.as_str(), z.as_str()]);
}

#[test]
fn dir_input_without_an_xml_file_fails_that_input() {
    let tree = fresh_directory("holds-no-xml");
    std::fs::write(tree.join("notes.txt"), "text").expect("writable");
    let directory = tree.to_str().expect("a UTF-8 path");
    let run = notar(&["check", directory, "valid-xrechnung-ubl.xml"]);
    assert_eq!(run.code, Some(2), "{}", run.stderr);
    assert_documents(&run, &[directory, "valid-xrechnung-ubl.xml"]);
    assert!(run.stderr.contains(&shown(directory)), "{}", run.stderr);
    assert!(run.stderr.contains("no .xml file"), "{}", run.stderr);
}

#[test]
fn scenario_option() {
    let run = notar(&[
        "check",
        "--scenario",
        "Factur-X 1.09.2 MINIMUM",
        "valid-xrechnung-ubl.xml",
    ]);
    assert!(
        top_level(&run, r#""scenario": "Factur-X 1.09.2 MINIMUM""#),
        "{}{}",
        run.stdout,
        run.stderr
    );
    for (arguments, named) in [
        (
            &["check", "--scenario", "no such", "valid-xrechnung-ubl.xml"][..],
            r#"--scenario: no rule pack chosen for the date has a scenario named "no such""#,
        ),
        (
            &["check", "valid-xrechnung-ubl.xml", "--scenario"],
            "--scenario needs a value: a scenario name",
        ),
    ] {
        let run = notar(arguments);
        assert_failed(&run, &[named]);
        assert_eq!(run.stderr, format!("notar: {named}\n"), "{arguments:?}");
    }
}

/// An archive written with `fill`.
fn archive(fill: impl FnOnce(&mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>)) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    fill(&mut writer);
    writer.finish().expect("a finished archive").into_inner()
}

/// Adds the deflated file `name` holding `bytes`.
fn add_file(writer: &mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>, name: &str, bytes: &[u8]) {
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer.start_file(name, options).expect("a started member");
    writer.write_all(bytes).expect("a written member");
}

/// An archive of the files `members`, in order.
fn archive_of(members: &[(&str, &[u8])]) -> Vec<u8> {
    archive(|writer| {
        for (name, bytes) in members {
            add_file(writer, name, bytes);
        }
    })
}

/// Writes `bytes` as the file `name` in the test directory and returns its path.
fn saved(name: &str, bytes: &[u8]) -> String {
    let path = format!("{}/{name}", env!("CARGO_TARGET_TMPDIR"));
    std::fs::write(&path, bytes).expect("a writable test directory");
    path
}

/// An archive of a directory, a symbolic link and the members `.xml`, `.txt` and `.zip`.
fn mixed_archive() -> Vec<u8> {
    let options = zip::write::SimpleFileOptions::default();
    archive(|writer| {
        add_file(
            writer,
            "z/valid.xml",
            &input_bytes("valid-xrechnung-ubl.xml"),
        );
        writer.add_directory("dir/", options).expect("a directory");
        add_file(writer, "A.XML", &input_bytes("failing-rule-ubl.xml"));
        add_file(writer, "readme.txt", b"text");
        add_file(writer, "inner.zip", &archive_of(&[("x.xml", b"<a/>")]));
        writer
            .add_symlink("link.xml", "z/valid.xml", options)
            .expect("a symbolic link");
    })
}

#[test]
fn zip_members_are_documents_named_by_the_archive() {
    // The content, not the name, makes it an archive.
    let path = saved("members.dat", &mixed_archive());
    let run = notar(&["check", &path]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    let (valid, failing) = (format!("{path}!/z/valid.xml"), format!("{path}!/A.XML"));
    assert_documents(&run, &[valid.as_str(), failing.as_str()]);
    for skipped in ["readme.txt", "inner.zip", "link.xml"] {
        let line = run.stderr.lines().find(|line| line.contains(skipped));
        let line = line.unwrap_or_else(|| panic!("{skipped}: {}", run.stderr));
        assert!(line.starts_with("notar: skipped "), "{line}");
    }
    assert_eq!(run.stderr.lines().count(), 3, "{}", run.stderr);
}

#[test]
fn zip_on_stdin_is_named_by_a_dash() {
    let run = notar_stdin(&["check", "-"], &mixed_archive());
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_documents(&run, &["-!/z/valid.xml", "-!/A.XML"]);
}

#[test]
fn zip_is_a_batch_even_with_one_member() {
    let path = saved(
        "one-member.zip",
        &archive_of(&[("only.xml", &input_bytes("valid-xrechnung-ubl.xml"))]),
    );
    let run = notar(&["check", &path]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_documents(&run, &[&format!("{path}!/only.xml")]);
    for format in ["svrl", "kosit"] {
        let run = notar(&["check", "--format", format, &path]);
        assert_failed(&run, &[format, "json, html or junit"]);
    }
}

#[test]
fn zip_without_an_xml_member_fails_that_input() {
    let path = saved("no-xml.zip", &archive_of(&[("readme.txt", b"text")]));
    let run = notar(&["check", &path, "valid-xrechnung-ubl.xml"]);
    assert_eq!(run.code, Some(2), "{}", run.stderr);
    assert_documents(&run, &[path.as_str(), "valid-xrechnung-ubl.xml"]);
    let line = run
        .stderr
        .lines()
        .find(|line| line.contains("no .xml member"));
    let line = line.unwrap_or_else(|| panic!("{}", run.stderr));
    assert!(line.contains(&shown(&path)), "{line}");
}

/// A run over the archive `bytes` saved as `name`, beside a valid invoice, which must still be
/// reported. The one stderr line naming the archive must hold every one of `named`.
fn failing_archive(name: &str, bytes: &[u8], options: &[&str], named: &[&str]) -> String {
    let path = saved(name, bytes);
    let mut arguments = vec!["check", "valid-xrechnung-ubl.xml", &path];
    arguments.extend(options);
    let run = notar(&arguments);
    assert_eq!(run.code, Some(2), "{}", run.stderr);
    let documents = documents_of(&run);
    assert_eq!(documents[0], "valid-xrechnung-ubl.xml", "{}", run.stderr);
    assert_eq!(documents.len(), 2, "{}", run.stderr);
    assert!(documents[1].starts_with(&path), "{}", run.stdout);
    let line = run.stderr.lines().find(|line| line.contains(&shown(&path)));
    let line = line.unwrap_or_else(|| panic!("{path}: {}", run.stderr));
    assert!(line.starts_with("notar: "), "{line}");
    for name in named {
        assert!(line.contains(name), "{name}: {line}");
    }
    line.to_owned()
}

/// One deflated member `big.xml` of 1 MiB that is not well-formed XML.
fn big_member_archive() -> Vec<u8> {
    archive_of(&[("big.xml", &vec![b'x'; 1 << 20])])
}

/// `big_member_archive` whose headers claim an uncompressed size of 10 bytes.
fn claimed_ten_bytes_archive() -> Vec<u8> {
    let mut bytes = big_member_archive();
    // The uncompressed size sits at offset 22 of the local header and at 24 of the central entry.
    let central = bytes
        .windows(4)
        .position(|window| window == b"PK\x01\x02")
        .expect("a central directory");
    for offset in [22, central + 24] {
        bytes[offset..offset + 4].copy_from_slice(&10u32.to_le_bytes());
    }
    bytes
}

#[test]
fn zip_limit_header_claim_is_not_trusted() {
    failing_archive(
        "claims-ten.zip",
        &claimed_ten_bytes_archive(),
        &[],
        &["big.xml", "cannot read the member"],
    );
}

#[test]
fn zip_limit_member_bytes_counted_while_reading() {
    let bytes = big_member_archive();
    let line = failing_archive(
        "large-member.zip",
        &bytes,
        &["--max-member-bytes", "4096"],
        &["big.xml", "decompresses to more than 4096 bytes"],
    );
    assert!(line.contains("!/big.xml"), "{line}");

    let path = saved("large-member-allowed.zip", &bytes);
    let run = notar(&["check", "--max-member-bytes", "2000000", &path]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert_documents(&run, &[&format!("{path}!/big.xml")]);
}

#[test]
fn zip_limit_members() {
    let valid = input_bytes("valid-xrechnung-ubl.xml");
    let bytes = archive_of(&[("a.xml", &valid), ("b.xml", &valid), ("c.xml", &valid)]);
    failing_archive(
        "three-members.zip",
        &bytes,
        &["--max-members", "2"],
        &["more than 2 members"],
    );
    let path = saved("three-members-allowed.zip", &bytes);
    let run = notar(&["check", "--max-members", "3", &path]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_eq!(documents_of(&run).len(), 3, "{}", run.stdout);
}

#[test]
fn zip_limit_truncated_archive() {
    let bytes = archive_of(&[("a.xml", &input_bytes("valid-xrechnung-ubl.xml"))]);
    failing_archive(
        "truncated.zip",
        &bytes[..bytes.len() / 2],
        &[],
        &["not a readable ZIP archive"],
    );
}

#[test]
fn archive_limit_options_refuse_out_of_bound_values() {
    for (option, bound) in [
        ("--max-members", 100_000u64),
        ("--max-member-bytes", 67_108_864),
    ] {
        let range = format!("a number from 1 to {bound}");
        let missing = notar(&["check", "valid-xrechnung-ubl.xml", option]);
        assert_failed(&missing, &[&format!("{option} needs a value: {range}")]);
        for value in ["0", "x", "-1", &(bound + 1).to_string()] {
            let named = format!("{option} {value:?} is not {range}");
            let run = notar(&["check", option, value, "valid-xrechnung-ubl.xml"]);
            assert_failed(&run, &[&named]);
            let joined = format!("{option}={value}");
            let run = notar(&["check", &joined, "valid-xrechnung-ubl.xml"]);
            assert_failed(&run, &[&named]);
        }
        let run = notar(&[
            "check",
            option,
            &bound.to_string(),
            "valid-xrechnung-ubl.xml",
        ]);
        assert_eq!(run.code, Some(0), "{option}: {}", run.stderr);
    }
}

const INPUT_LIMIT: u64 = 67_108_864;

/// Feeds `prefix`, then filler, in 1 MiB chunks to the standard input of `notar` with
/// `arguments` until a write fails or four times the input limit is written. Whether a write failed
/// and the run.
fn notar_endless_stdin(arguments: &[&str], prefix: &[u8]) -> (bool, Run) {
    let mut child = command()
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the binary runs");
    let mut stdin = child.stdin.take().expect("a pipe");
    let mut chunk = vec![b' '; 1 << 20];
    chunk[..prefix.len()].copy_from_slice(prefix);
    let (mut written, mut broken) = (0, false);
    while written < 4 * INPUT_LIMIT && !broken {
        broken = stdin.write_all(&chunk).is_err();
        chunk[..prefix.len()].fill(b' ');
        written += chunk.len() as u64;
    }
    drop(stdin);
    (
        broken,
        finished(child.wait_with_output().expect("the binary ends")),
    )
}

#[test]
fn stdin_over_the_input_limit_is_refused_while_reading() {
    let limit = format!("input exceeds the limit of {INPUT_LIMIT} bytes");
    for (prefix, named) in [(&b"<"[..], ""), (&b"PK\x03\x04"[..], "\"-\": ")] {
        let (broken, run) = notar_endless_stdin(&["check", "-"], prefix);
        assert!(broken, "the whole stream was read");
        assert_eq!(run.code, Some(2), "{}", run.stderr);
        assert_eq!(run.stderr.trim_end(), format!("notar: {named}{limit}"));
    }
}

#[test]
fn file_over_the_input_limit_is_refused_while_reading() {
    let limit = format!("input exceeds the limit of {INPUT_LIMIT} bytes");
    let path = fresh_directory("sparse-input").join("big.xml");
    let file = std::fs::File::create(&path).expect("a writable test directory");
    file.set_len(4 * INPUT_LIMIT).expect("a sparse file");
    let run = notar(&[OsStr::new("check"), path.as_os_str()]);
    assert_eq!(run.code, Some(2), "{}", run.stderr);
    assert_eq!(run.stderr.trim_end(), format!("notar: {limit}"));

    #[cfg(unix)]
    {
        let (broken, run) = notar_endless_stdin(&["check", "/dev/stdin"], b"<");
        assert!(broken, "the whole stream was read");
        assert_eq!(run.code, Some(2), "{}", run.stderr);
        assert_eq!(run.stderr.trim_end(), format!("notar: {limit}"));
    }
}

#[test]
fn version_names_the_program_and_its_version() {
    for option in ["--version", "-V"] {
        let run = notar(&[option]);
        assert_eq!(run.code, Some(0), "{}", run.stderr);
        assert_eq!(
            run.stdout,
            concat!("notar ", env!("CARGO_PKG_VERSION"), "\n")
        );
    }
}

#[test]
fn macos_resource_forks_are_no_documents() {
    let tree = fresh_directory("resource-forks");
    let valid = input_bytes("valid-xrechnung-ubl.xml");
    std::fs::write(tree.join("a.xml"), &valid).expect("writable");
    std::fs::write(tree.join("._a.xml"), b"\x00\x05\x16\x07").expect("writable");
    let directory = tree.to_str().expect("a UTF-8 path");
    let run = notar(&["check", directory]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_documents(&run, &[&format!("{directory}/a.xml")]);
    assert!(
        run.stderr.contains("a macOS resource fork"),
        "{}",
        run.stderr
    );

    let path = saved(
        "resource-forks.zip",
        &archive_of(&[
            ("a.xml", &valid),
            ("__MACOSX/a.xml", b"\x00\x05\x16\x07"),
            ("sub/._b.xml", b"\x00\x05\x16\x07"),
        ]),
    );
    let run = notar(&["check", &path]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert_documents(&run, &[&format!("{path}!/a.xml")]);
    assert_eq!(run.stderr.lines().count(), 2, "{}", run.stderr);
}
