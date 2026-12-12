# Command line

```text
notar check [--format json|svrl|kosit|html|junit] [--pack <file>]... [--as-of <date>] [--lang en|de]
            [--rules kosit|facturx] [--scenario <name>] [--max-members <n>]
            [--max-member-bytes <n>] <file>...
notar --version
```

| argument | meaning |
|---|---|
| `<file>` | an XML file, `-` for standard input, or a directory; one or more |
| `--format <format>` | the form of the report: `json` (default), `svrl`, `kosit`, `html` or `junit` |
| `--pack <file>` | a [rule pack file](pack-files.md) to validate with besides the embedded packs; may be repeated |
| `--as-of <date>` | the day `YYYY-MM-DD` whose rules apply, instead of the invoice's issue date |
| `--lang <lang>` | the language of the `message` of each finding: `en` (default) or `de`; see [Language](#language) |
| `--rules <rules>` | whose rules judge a CII invoice that both could: `kosit` (default), the KoSIT validator's, or `facturx`, the Factur-X rules |
| `--scenario <name>` | the scenario to run, whatever the invoice matches |
| `--max-members <n>` | the most members an archive may hold: 1 to 100000, default 10000 |
| `--max-member-bytes <n>` | the most bytes a member may decompress to: 1 to 67108864, default 67108864; an archive may decompress to 536870912 bytes in all |
| `-h`, `--help` | print the help |
| `-V`, `--version` | print `notar <version>` and exit with code 0; without `check`, as the only argument |

The report goes to standard output. Rules that compare with today's date use the system clock, in
UTC; `--as-of` does not change it. After `--`, every argument is a file; `--name=value` is
`--name value`. [Use rule packs](../guide/use-rule-packs.md) shows `--pack` and `--as-of` at work.

## Input

| `<file>` | what is checked |
|---|---|
| a path | that XML file |
| `-` | standard input; the document is named `-` |
| a directory | every `.xml` file at any depth |
| a ZIP archive, told by its content | every `.xml` member, named `<archive>!/<member>`; other members are skipped |

An archive counts as several documents. A member over `--max-member-bytes` fails as a document of
its own. The input size limit of [Limits](#limits) applies to an archive file as it does to an XML
file and to standard input: a file over it is refused. A scenario name that no loaded pack has ends
the run with exit code 2.

A directory is searched in sorted path order, and files and directories whose names start with a
dot are searched too. The extension `.xml` is matched in any case. These are skipped, and each is
named on standard error as `notar: skipped "<path>": <reason>`:

| skipped | reason |
|---|---|
| a symbolic link, in a directory or in a ZIP archive; it is not followed | `a symbolic link` |
| a file or member whose name does not end in `.xml` | `not an .xml file` |
| a macOS resource fork: a file whose name starts with `._`, as macOS writes them beside a file and under `__MACOSX/` in a ZIP archive | `a macOS resource fork` |
| in a directory, anything that is no regular file, such as a socket or a device | `not a regular file` |

A directory holding no `.xml` file, and a ZIP archive holding no `.xml` member, is a failed input:
the run exits with code 2.

With several documents, `json` prints [JSON Lines](#json-lines-output), `junit` one test report and
`html` one page. `svrl` and `kosit` take one document: they refuse a directory or a ZIP archive,
even one that holds a single `.xml` file or member, as each counts as several documents; the run
exits with code 2. The exit code is the highest of any
document. A document that failed to run is still listed, with verdict `invalid`, stage
`well_formedness` and one `fatal` finding `RUN-FAILED` whose text gives the reason; the run exits
with code 2 and names the document on standard error.

## Exit codes

| code | meaning |
|---|---|
| 0 | the invoice is valid, with or without warnings |
| 1 | the invoice is invalid, or the file is no invoice the rules cover |
| 2 | the run failed: bad arguments, an unreadable file or pack, an exceeded limit or a defective rule pack |

With code 2, a message starting `notar:` goes to standard error. A single document that fails to run
prints no report; in a batch, it is listed as a failed entry.

## JSON output

The default. [report.schema.json](../../crates/notar-report/report.schema.json) is its JSON Schema; version 1.1 is also kept unchanged as [report-1.1.schema.json](../../crates/notar-report/report-1.1.schema.json).

| key | value |
|---|---|
| `schema_version` | `"1.1"` |
| `verdict` | `valid`, `valid_with_warnings` or `invalid` |
| `stage` | where the run stopped: `well_formedness` (the input is not a readable document), `scenario` (no scenario matched), `schema` (a schema error ended the run) or `rules` (the Schematron steps ran) |
| `scenario` | name of the matched scenario, or `null` |
| `pack` | the rule pack that judged the document, `{"name": ..., "version": ...}`, or `null` when no scenario matched |
| `findings` | list, in the order the checks produced them |

Each finding:

| key | value |
|---|---|
| `rule` | rule ID or schema code (`cvc-...`), or `null` for a rule without one |
| `severity` | `fatal`, `error`, `warning` or `information`: the level that counts, after the scenario's `customLevel` |
| `rule_severity` | the level the rule itself gave; present only when a `customLevel` changed it |
| `location` | XPath of the place in the document; empty when there is none |
| `text` | the original text of the rule, in its own wording, whatever `--lang` says |
| `message` | the text in the language `--lang` chose; the text of the rule where no translation exists |
| `cause` | present only when rules could not be evaluated: what went wrong |
| `line`, `column` | position in the file of the node the location addresses; absent when it addresses none |
| `business_terms` | list of the business terms and groups (`BT-10`, `BG-4`) the rule's text names, in the order it names them; absent when it names none |
| `role` | the `role` of the Schematron assertion; absent when it has none (an empty `role` is `""`) |
| `phase` | the named phase of the step that produced the finding; absent when the step ran no named phase |
| `diagnostics` | list of `{"id": ..., "text": ...}`, the diagnostics the assertion names in its order; absent when empty |
| `properties` | list of `{"id": ..., "role": ..., "scheme": ..., "text": ...}`, the properties the assertion names; `role` and `scheme` are absent when not set, and the list when empty |

A finding with rule `PROCESSING_ERROR` means a rule step failed to run. A finding with rule
`RUN-FAILED` stands for a document of a batch that could not be checked at all: its text is the
reason. A finding with rule
`PACK-EXPIRED` is a warning: the pack that judged the document applies until a day before the date
the document was judged on, and no later version of its family is loaded. A document dated before
the first version of its family is judged by that version, without this warning. The verdict follows
the acceptance rule of the matched scenario.

### JSON Lines output

Several documents print one JSON object per line: `{"document": <name>, "report": <report>}`.

## Schema findings

A schema error ends the check: the verdict is `invalid`, every schema finding is `fatal`, and no
business rule runs. The list ends with the finding `XSD-TRUNCATED` when it would hold more than
10,000 schema findings, when their messages would reach 4 MiB, or when their locations would
exceed 8 MiB together; the findings after that are not listed.

## SVRL output

`--format svrl` prints one `svrl:schematron-output` document holding the results of all rule steps
of the scenario, in order. When no scenario matched, the element is empty and carries no verdict;
use the exit code or the JSON output. The same empty element is printed for input that is not
well-formed XML, for a document with a DOCTYPE and when the schema check fails, each with the
exit code 1 of an invalid document. Only after a schema failure does a note on standard error say
that no Schematron step ran and point to `--format json` for the findings.

`svrl` takes one document; see [Input](#input).

## KoSIT, HTML and JUnit output

- `--format kosit` prints the report XML of the KoSIT validator (`rep:report`), with the document's
  SHA-256, the matched scenario, the result of each step and the assessment. It takes one document.
  It embeds the time of the run, so two runs on the same input differ in those timestamps. Every
  other format is byte for byte the same on the same input, with the same packs, options and day.
- `--format html` prints one page for a person to read: the verdict, the pack and a table of findings.
- `--format junit` prints one JUnit XML test report for CI servers: one test case per finding, named
  by its rule, and one `verdict` test case for each document. Findings of severity `fatal` and
  `error`, and an `invalid` verdict, are failures; a `warning` such as `PACK-EXPIRED` and an
  `information` finding are passing test cases. `errors` and `skipped` are always 0.

### Language

`--lang de` sets the `message` of the findings in German where Notar or the rule pack has a
translation: the findings of the rules, and `XML-WELL-FORMED`, `XML-DOCTYPE`, `PACK-EXPIRED`,
`PROCESSING_ERROR` and `XSD-TRUNCATED`. The `message` of XML Schema findings (`cvc-...`) and of
`RUN-FAILED` stays English, and `text` keeps the rule's own wording. The `html` page is German too:
`<html lang="de">`, its headings and the labels of verdict, stage and severity. The `junit` report
carries the German `message`; its other labels stay English.

## Limits

| limit | value |
|---|---|
| input size | 64 MiB |
| element nesting depth | 256 |
| nodes in a tree | 4,000,000 |
| attributes on an element | 1,024 |
| evaluation steps per invoice | 100,000,000 |
| nested rule calls | 100 |

The command uses these values. In the library they are the defaults of `Options`.

A document needs at most 100,000,000 evaluation steps for all its rules together, and the rules
may nest calls 100 deep. The text the rules build counts too, one step for every 16 bytes, so the
budget also bounds the memory of a run. A very large invoice, with several thousand invoice
lines, can exceed the step budget. The run then fails with exit code 2 and the message `notar: the validation exceeds
the step budget of 100000000` (in a batch, the message starts with the quoted document name).

## Windows

`cmd.exe` and PowerShell do not expand `*.xml`; `notar check *.xml` looks for a file of that name.
Pass a directory instead: `notar check invoices\`.

Windows PowerShell 5.1 re-encodes the output of a native command with the console code page when
it redirects or pipes it, which damages the German umlauts of `--lang de` and of the rules' own
wording. Use PowerShell 7, or set UTF-8 first:

```powershell
chcp 65001
[Console]::OutputEncoding = [Text.Encoding]::UTF8
```
