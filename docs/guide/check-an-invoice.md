# Check an invoice

Install the `notar` command as the [README](../../README.md#install) describes, or build it from
the repository root:

```bash
cargo build --release -p notar-cli
```

The examples write `notar`; for a build from source that is `target/release/notar`. Give it
one XML file:

```bash
notar check invoice.xml
```

## Read the result

| `verdict` | meaning | exit code |
|---|---|---|
| `valid` | accepted | 0 |
| `valid_with_warnings` | accepted, with at least one warning | 0 |
| `invalid` | rejected, or not an invoice the [rule sets](../reference/rule-sets.md) cover | 1 |

Exit code 2 means the run failed: a single document then has no report, and a document of a batch that
failed to run is listed as `invalid` with one `fatal` finding `RUN-FAILED` that gives the reason. See
[Command line](../reference/command-line.md).

Notar checks the XML schema first. A document that breaks it is `invalid`, and the report holds the
schema findings only: severity `fatal`, a `cvc-` code, and the line and column. Fix those and run
again to get the business rules.

Each business rule finding names a rule, its severity, the place in the document, the rule's text and the business terms (BT/BG) the text names:

```json
{
  "rule": "BR-02",
  "severity": "error",
  "location": "/Q{urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100}CrossIndustryInvoice[1]",
  "text": "[BR-02]-An Invoice shall have an Invoice number (BT-1).",
  "message": "[BR-02]-An Invoice shall have an Invoice number (BT-1).",
  "business_terms": ["BT-1"]
}
```

## When `scenario` is `null`

Nothing was checked. Either no rule set matches what the file declares, in which case
`findings` is empty, or the file is not readable as XML, in which case one `fatal` finding says why:
`XML-WELL-FORMED` or `XML-DOCTYPE`.

## What a `valid` verdict covers

The XML schema and the Schematron business rules that [Rule sets](../reference/rule-sets.md) gives
for the invoice.

PDF files are not read. For a ZUGFeRD or Factur-X invoice, give `check` the XML itself.

## Get SVRL instead

```bash
notar check --format svrl invoice.xml > report.svrl
```

## Get another report format

`--format` also takes `kosit` (the KoSIT validator's report XML), `html` (a page for a person) and
`junit` (a test report for CI servers):

```bash
notar check --format html invoice.xml > report.html
```

## Read the messages in German

Each finding carries `message` in the language `--lang` names, `en` by default:

```bash
notar check --lang de invoice.xml
```

`text` keeps the rule's own wording. XML Schema messages stay English.

## Check many documents

Name several files, a directory, a ZIP archive, or `-` for standard input:

```bash
notar check invoices/ batch.zip
notar check - < invoice.xml
```

A directory is searched for `.xml` files at any depth; an archive has its `.xml` members checked,
each named `batch.zip!/<member>`. Files that are not `.xml`, symbolic links and macOS resource forks are skipped and named on standard error, and a directory or archive without an `.xml` file fails the run with exit code 2; [Command line](../reference/command-line.md#input) lists them. JSON output is then one line per document, `junit` and `html` one
report for all, and the exit code is the highest of any document. A document that cannot be read or
checked stays in the output as a failed entry; the run exits with 2 and names it on standard error. `--max-members` and
`--max-member-bytes` bound an archive; see [Command line](../reference/command-line.md#input). `--format svrl` and `--format kosit` take one document and refuse a directory or an archive.

## Choose the rules

A CII invoice that both the KoSIT rules and the Factur-X rules could judge goes to the KoSIT rules.
`--rules facturx` sends it to the Factur-X rules. `--scenario <name>` runs the named scenario
whatever the invoice declares:

```bash
notar check --rules facturx invoice.xml
```
