# Command line

```text
notar check [--format json|svrl|kosit|html|junit] [--pack <file>]... [--as-of <date>] [--lang en|de]
            [--rules kosit|facturx] [--scenario <name>] [--max-members <n>]
            [--max-member-bytes <n>] <file>...
```

| argument | meaning |
|---|---|
| `<file>` | an XML file, `-` for standard input, or a directory; one or more |
| `--format <format>` | the form of the report: `json` (default), `svrl`, `kosit`, `html` or `junit` |
| `--pack <file>` | a [rule pack file](pack-files.md) to validate with besides the built-in packs; may be repeated |
| `--as-of <date>` | the day `YYYY-MM-DD` whose rules apply, instead of the invoice's issue date |
| `--lang <lang>` | the language of the `message` of each finding: `en` (default) or `de`; XML Schema messages stay English |
| `--rules <rules>` | whose rules judge a CII invoice that both could: `kosit` (default), the KoSIT validator's, or `facturx`, the Factur-X rules |
| `--scenario <name>` | the scenario to run, whatever the invoice matches |
| `--max-members <n>` | the most members an archive may hold: 1 to 100000, default 10000 |
| `--max-member-bytes <n>` | the most bytes a member may decompress to: 1 to 67108864, default 67108864; an archive may decompress to 536870912 bytes in all |
| `-h`, `--help` | print the help |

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
its own. An archive read from standard input or a pipe counts against the input size limit of
[Limits](#limits); an archive file does not. A scenario name that no loaded pack has ends the run
with exit code 2.

With several documents, `json` prints [JSON Lines](#json-lines-output), `junit` one test report and
`html` one page. `svrl` and `kosit` take one document. The exit code is the highest of any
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
the document was judged on, and no later version of its family is loaded. The verdict follows the
acceptance rule of the matched scenario.

### JSON Lines output

Several documents print one JSON object per line: `{"document": <name>, "report": <report>}`.

## Schema findings

A schema error ends the check: the verdict is `invalid`, every schema finding is `fatal`, and no
business rule runs. When the locations of the findings would exceed 8 MiB together, the list ends
with the finding `XSD-TRUNCATED`.

## SVRL output

`--format svrl` prints one `svrl:schematron-output` document holding the results of all rule steps
of the scenario, in order. When no scenario matched, the element is empty and carries no verdict;
use the exit code or the JSON output. The same empty element is printed when the schema check fails,
with a note on standard error.

## KoSIT, HTML and JUnit output

- `--format kosit` prints the report XML of the KoSIT validator (`rep:report`), with the document's
  SHA-256, the matched scenario, the result of each step and the assessment.
- `--format html` prints one page for a person to read: the verdict, the pack and a table of findings.
- `--format junit` prints one JUnit XML test report for CI servers: one test case per finding and one
  for the verdict of each document.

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
