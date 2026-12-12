Reader for recorded reference expectations, and the comparison against them.

Differential tests compare a result against what a reference implementation
(Saxon-HE, the KoSIT validator, Mustang) said about the same document. That answer is
recorded once in an expectation file; this crate reads those files into typed
values and refuses anything outside the format below. It starts no JVM or
container, and expectation files are never checked into the repository.

# Format, version 1

One UTF-8 JSON object per file, one file per reference and document (for
Saxon, per stylesheet and document).

| field | type | meaning |
|---|---|---|
| `format_version` | string | `"major.minor"`, currently `"1.0"` |
| `reference` | string | `"saxon"`, `"kosit"`, `"mustang"` or `"phive"` |
| `document` | string | document key |
| `manifest_sha256` | string | 64 lowercase hex digits, SHA-256 of `tools/corpus/manifest.json` in canonical JSON (sorted keys, no whitespace, UTF-8) without its `licence text`, `message texts` and `unicode data` artefacts, so editing only those leaves a recording current; [`manifest_sha256`](crate::manifest_sha256) computes it |
| `findings` | array | objects with the string fields `rule`, `severity`, `location` |
| `document_sha256` | string, optional | 64 lowercase hex digits, SHA-256 of the bytes of the document; written for recordings of documents outside the manifest (`expectations/documents/` and `expectations/releases/<id>/documents/`), absent from corpus recordings, whose bytes the manifest pins |

Saxon adds:

| field | type | meaning |
|---|---|---|
| `stylesheet` | string | stylesheet key, same form as a document key |
| `svrl` | string | canonical SVRL (see below) |
| `refusal` | string | the Saxon error code of a refused document or of a dynamic error of the stylesheet, for example `SXXP0003` or `XPTY0004`; `findings` is then empty |
| `python` | string | version of the Python whose canonicalizer wrote the recording, for example `3.14.4` |

Exactly one of `svrl` and `refusal` is present.

KoSIT adds:

| field | type | meaning |
|---|---|---|
| `verdict` | string | `"accept"` or `"reject"` |
| `scenario` | string or `null` | the matched scenario; a document no scenario matched is `"reject"` with `null` |
| `report` | string | the validator's report XML, normalized by the list in "The KoSIT report" below |

Mustang adds:

| field | type | meaning |
|---|---|---|
| `verdict` | string | `"valid"` or `"invalid"`, the status of Mustang's last summary |
| `profile` | string or `null` | the profile identifier Mustang reports; `null` when it reports none |

Every Mustang finding also has the string field `type`, Mustang's message type,
which tells the validation stage (`18` schema, `4` Factur-X rules, `24` CEN
rules, `27` XRechnung rules, `10` arithmetic, among others). Its `severity` is
Mustang's level (`error`, `warning`, `notice`, `exception`), its `rule` the
assert ID, the `cvc-*` code of a schema message or `""`, and its `location` the
XPath, `<line>:<column>` for a schema message, or `""`. Mustang runs with its
default options, so notices and arithmetic messages are recorded, and it reports
one error per schema.

phive adds:

| field | type | meaning |
|---|---|---|
| `verdict` | string | `"valid"` or `"invalid"`, phive's `success` for the whole validation execution set |
| `vesid` | string | the validation execution set that ran, for example `eu.peppol.bis3:creditnote:2026.5`: invoice or credit note by the document's root, the version by the Peppol release |

A phive finding is one item of one layer's result. Its `rule` is phive's
`errorID` (the Schematron assert ID) or `""`, its `severity` phive's
`errorLevel`, and its `location` the `errorFieldName` (an XPath), else
`<line>:<column>` of the error location (a schema message), else `""`. No
message text, date-time, duration or resource path is kept. phive runs with its
default settings, so a layer that stops on an error leaves the later layers out.

`severity` and `location` are kept as the reference reports them (SVRL
`@flag` and `@location`; the KoSIT level and XPath location). A location is
an XPath, not a file path; a KoSIT schema message has none and carries
`<line>:<column>` (for example `5:14`), and a message with neither has `""`.
The `rule` of a KoSIT schema finding is the Xerces `cvc-*` code, or
`generic-error` for a schema message without one.

Findings are addressed by document, rule and location, never by position: the
reader sorts them, and two files that differ only in finding order read equal.
A rule firing at two locations is two findings, and identical findings stay
separate.

## Versioning

A reader refuses a `format_version` whose major number it does not know. Changes
within a major version only add fields, so a reader ignores fields it does not
know. A missing or non-`major.minor` `format_version` is a malformed file.

## Document key

`<manifest entry id>/<path>`. For an archive entry `<path>` is the zip member
path, for a checkout it is the path below the entry's `path_in_repo`; the archive
file name and `path_in_repo` are not part of the key. A key is a relative,
`/`-separated path: no leading `/`, no `\`, no `:` in the first segment, and no
empty, `.` or `..` segment.

A phive recording of a `<test>` element of a Peppol test set has the key
`<test set key>/test-<n>`, with `n` counting the `<test>` elements of the file
from 1. Its document is the first child element of the `<test>` other than
`<assert>`, cut verbatim from its start tag to its end tag; a cut that is not
well-formed on its own is refused, so a fragment that uses a prefix declared on
the test set is a failure, not a recording.

## Layout

Below `$NOTAR_CORPUS`, outside every manifest entry directory:

- `expectations/kosit/<document>.json`
- `expectations/mustang/<document>.json`
- `expectations/phive/<document>.json`
- `expectations/saxon/<stylesheet>/<document>.json`
- `expectations/saxon-expressions.json`
- `expectations/mustang-expressions.json`
- `expectations/phive-expressions.json`
- `expectations/phoxtrot-expressions.json`
- `expectations/documents/kosit/<document>.json`: documents outside the manifest, whose key is
  `<directory name>/<path below it>`; each directory, such as `doctype/` or `schema-invalid/`,
  is recorded on its own
- `expectations/documents/mustang/<document>.json`: the same for Mustang
- `expectations/documents/phive/<document>.json`: the same for phive
- `expectations/documents/saxon/<stylesheet>/<document>.json`: a documents directory recorded with
  the stylesheets named on the command line; `<stylesheet>` is the stylesheet's key as in
  `expectations/saxon/`
- `expectations/releases/<id>/documents/<reference>/<document>.json`: documents outside the manifest,
  recorded with that earlier release's validator; the mutants that claim a pack of the release live here
- `expectations/releases/<configuration id>/kosit/<test suite id>/<member>.json`: the test suites of an
  earlier XRechnung configuration release, recorded with that release's own validator version; the
  corpus recordings in `expectations/kosit/` never hold them
- `expectations/releases/<reference id>/mustang/<sample corpus id>/<member>.json`: the samples bound to an
  earlier Mustang release, recorded with that release's jar; `expectations/mustang/` never holds them

## Expression table

`expectations/saxon-expressions.json` is one file for a whole list of XPath
expressions, each evaluated by Saxon-HE on its own. It has no `reference`,
`document` or `findings` field. `expectations/mustang-expressions.json` has the
same format and is evaluated by the Saxon inside the Mustang jar.
`expectations/phive-expressions.json` is evaluated by the Saxon-HE on phive's
classpath, and `expectations/phoxtrot-expressions.json`, with the same rows and
format, by the phoxtrot on that classpath, the engine phive's Peppol rules run
their Schematron with. Every row of the phoxtrot table is evaluated as XPath 3.1
with its numeric character references resolved, as XQuery does for the Saxon
tables.

| field | type | meaning |
|---|---|---|
| `format_version` | string | as above |
| `manifest_sha256` | string | as above |
| `image` | string | the container image, by digest, that evaluated the rows |
| `saxon_version` | string | the version line of the engine that evaluated the rows: Saxon's, or `phoxtrot <version>` |
| `rows` | array | one object per expression, in list order |

A row has the string fields `id` (unique in the file) and `expression`, and
exactly one of:

- `items`: an array of `{"value", "type"}` objects, empty for the empty sequence.
  `value` is the string value of the result; `type` is the local name of its primitive
  type in the XML Schema namespace (`integer` for every integer type, `decimal`,
  `string`, `QName`, ...) or `other` for a node or function.
- `error`: `{"code", "message"}`, the error code and the first line of its message.

The reader returns the rows keyed by `id`. It refuses a duplicate `id`, a row
with both or neither of `items` and `error`, an unknown major version and a
different manifest hash.

## Normalizations a recording already carries

- Paths are corpus-relative: keys follow the rule above and the canonical SVRL
  holds no `file:` URI and no `document="/..."` attribute.
- No timestamp, duration or processor identity: no SVRL timestamp, no
  `completed in <n>ms`, no JVM `WARNING:` lines, no JVM identity hashes, no console
  table, no `svrl:metadata`. A KoSIT recording's `report` holds a fixed timestamp
  instead (see "The KoSIT report").
- No Mustang file name, `datetime`, duration, stack trace or message text.

The reader checks the path rules, the SVRL substrings `<svrl:metadata`,
`file:`, `document="/` and `documents="/`, and that a KoSIT `report` holds no
`/w/in/`, the container path of the validated input; the other items are the
recorder's duty.

## The KoSIT report

The `report` string is the XML the validator wrote, as written: not parsed and
serialized again, so its whitespace, namespace declarations and the
`rep:explanation` HTML are the validator's. Exactly these values are replaced,
each at every place it occurs, in elements, attributes, message texts and
`rep:explanation` alike:

| value | replaced by |
|---|---|
| the text of `rep:timestamp`, and the same instant as `rep:explanation` prints it (`<day>.<month>.<year> <hour>:<minute>:<second>`, day, month and hour unpadded, in the timestamp's zone) | `1970-01-01T00:00:00Z`, and `1.1.1970 0:00:00` |
| the text of `rep:engine/rep:name`, `KoSIT Validator <version>` | `KoSIT Validator` |
| the text of `rep:documentReference`, the container path of the input | the document key, XML-escaped |
| the text of every message of a `val-xsd` or `val-xml` validation step, and that text with its whitespace collapsed | `[message text]` |

Nothing else changes: the document hash, the scenario, every rule code and
location, and the Schematron messages stay as the validator wrote them. The
stored report is therefore still a valid KoSIT report, and two recordings of one
document made at different times are byte-identical.

## Canonical SVRL

The `svrl` string is W3C Canonical XML 2.0 with comments dropped, applied after
the `svrl:metadata` element has been removed (its `dct:created` and
`dct:creator` differ per run and per engine). The recorder writes the `svrl`
prefix as the stylesheet emits it.

## Manifest hash

The caller passes the SHA-256 of the current manifest; a file recorded against a
different one is refused as stale instead of being compared.

## Exception list

[`compare()`] reports every difference between recordings and results under a
recording key and a rule. The recording key is the path below the reference
directory without `.json`: `<document>` for KoSIT and Mustang,
`<stylesheet>/<document>` for Saxon. The rule is a rule ID, when the severities of its findings differ, or
one of:

- `(none)`: the severities of the findings without a rule ID differ; they are
  compared together, so one entry covers all of them in that document
- `(svrl)`: the canonical SVRL texts of two Saxon results differ
- `document`: only one side has the recording key
- `verdict`: `accept`/`reject` differ, the Mustang `valid`/`invalid`, or the
  Saxon `svrl`/`refusal <code>`
- `scenario`: the matched scenarios differ, or the Mustang profiles

`exceptions.json`, beside this file, lists the differences that stand: a JSON
array of objects with the string fields `document` (a recording key), `rule`,
`reason` and `ticket` (the upstream ticket), and the optional `release`. An
entry without `release` serves every comparison that holds its document. An
entry with one serves only the comparison of that release (the label the test
prints), so one mutant can be listed for the releases that differ and not for
those that agree.

```json
[{"document": "corpus-a/inv/one.xml", "rule": "verdict",
  "reason": "...", "ticket": "https://..."}]
```

The reader refuses any other or missing field, an empty field, a `ticket` that
is not an `https://` URL (no whitespace, a host after the scheme), an empty
`release` and a second entry for the same `document`, `rule` and `release`. The
comparison fails on an entry that matches no difference.

`awaiting_ticket.json`, beside this file, lists differences whose upstream
ticket is still to be filed: a JSON array of objects with exactly the string
fields `document`, `rule`, `release` (the label of the comparison that reads
the line), `reason` and `draft` (the title of the ticket to file). The
comparison of that release treats the named differences as expected and prints
`N lines wait for an upstream ticket`. The reader refuses any other or missing
field (a `ticket` field too: a line with a ticket is an `exceptions.json`
entry), an empty field and a second line for the same `document`, `rule` and
`release`. A line whose document neither side holds is ignored. The comparison
fails on a line for a document it holds that matches no difference and on a
line that is also an exception entry. When the ticket exists the line becomes
an `exceptions.json` entry with the same `document`, `rule` and `release`, and
is deleted from this file.

`unreachable.json`, beside this file, lists the rules that no schema-valid
invoice makes fire: a JSON array of objects with exactly the string fields
`pack` (the pack version's name), `syntax` (`UBL` or `CII`), `rule` (a rule ID
the pack has in that syntax) and `reason`. The reason names the construct that
decides: a constant test, or the type and the element or attribute of the
scenario's XML schema that rules the violation out. A schema error ends
validation before any Schematron step, so a rule is listed only when every
assert or report that carries the ID, in every rule file of that syntax, is
such a constant, a test the schema decides for every scenario that uses the
file, sits under a context no element of the schema can match, or is a rule that
an earlier rule of the same pattern always takes (a compiled template of lower
priority, or a source rule further down, in the same mode and pattern, whose
context is one element name `N` or `//N` without predicate while every
alternative of this rule's context ends in the element step `N`), an assert
that reads only the value the scenario's match fixes to literals (`P = 'a' or
P = 'b'` under a context that is the document element, each literal accepted),
`normalize-space(P) != ''` where the schema requires `P` and gives it a date,
number or other type with no empty value, or `contains(' A B ', concat(' ',
normalize-space(.), ' '))` on the context element's own value where the schema
types every element the context matches as a string enumeration (not a list or
a union) whose codes all lie in the list; a rule that some input could still
fire is never listed.

```json
[{"pack": "en16931-1.3.16+kosit-2026-08-31", "syntax": "CII", "rule": "BR-CO-05",
  "reason": "the assert true() never fires: constant true() (EN16931-CII-validation.xsl)"}]
```

The reader refuses any other or missing field, an empty field, a syntax other
than `UBL` or `CII` and a second entry for the same `pack`, `syntax` and `rule`.
The coverage run fails on an entry that names no such pack version, a pack
with no rules in that syntax, no such rule, or a rule that fired. The file is
written by `tools/mutate/unreachable.py` from the packs' rule files and schemas;
`unreachable.py --check` regenerates it in memory and fails when it differs.

`unfired.json`, beside this file, lists the rules that no generated mutant fires
yet and that `unreachable.json` does not list, so no proof rules them out: the
same four fields as `unreachable.json`. A row is not a claim that some input
fires the rule, only that none is known and none is proven impossible. The
reason is either `no mutant reaches it` followed by what
the planners of `tools/mutate/mutate.py` found, `the perturb mutant that edits
<target> does not fire it` followed by the same, or `the <family> mutant <key>
claims it and it does not fire`. It is written by `mutate.py --unfired
<uncovered.tsv>` from the table of uncovered rows a coverage run writes, and read
by the same test. The coverage run fails on an entry of either list that names no
such rule or a rule that fired, on an unfired entry whose rule `unreachable.json`
also lists, and on any rule that fires in no document and is on neither list.

## Example

```
use std::path::Path;
use notar_conformance::{parse, Outcome, Verdict};

let manifest_sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
let json = r#"{
  "format_version": "1.0",
  "reference": "kosit",
  "document": "corpus-a/inv/one.xml",
  "manifest_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "verdict": "reject",
  "scenario": null,
  "findings": [
    {"rule": "BR-01", "severity": "error", "location": "/*:Invoice[1]/*:ID[1]"}
  ],
  "report": "<rep:report xmlns:rep=\"http://www.xoev.de/de/validator/varl/1\"/>"
}"#;

let path = Path::new("kosit/corpus-a/inv/one.xml.json");
let expectation = parse(path, json.as_bytes(), manifest_sha256)?;
assert_eq!(expectation.document, "corpus-a/inv/one.xml");
assert_eq!(
    expectation.outcome,
    Outcome::Kosit {
        verdict: Verdict::Reject,
        scenario: None,
        report: Some(r#"<rep:report xmlns:rep="http://www.xoev.de/de/validator/varl/1"/>"#.into()),
    }
);
assert_eq!(expectation.findings[0].rule, "BR-01");
# Ok::<(), notar_conformance::Error>(())
```
