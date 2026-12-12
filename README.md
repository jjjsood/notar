# Notar

Check European e-invoices against the EN 16931, XRechnung, Factur-X and Peppol BIS rules, in pure Rust.

Notar reads an invoice as XML (UBL or UN/CEFACT CII) and reports what breaks the XML schema or the
business rules, as a command and as a Rust library. Schemas and rules for EN 16931, XRechnung and
Factur-X are embedded; Peppol, French CTC and earlier releases load from rule pack files.

[![License: MPL-2.0](https://img.shields.io/badge/license-MPL--2.0-blue)](#license)

## Features

- Checks UBL invoices, UBL credit notes and CII invoices against EN 16931 and XRechnung 3.0
- Checks Factur-X 1.09.2 / ZUGFeRD 2.5.2 XML in the MINIMUM, BASIC WL, BASIC, EN 16931, EXTENDED and XRECHNUNG profiles
- Checks the XML schema first, then the business rules
- Checks Peppol BIS Billing 3.0 UBL invoices and credit notes with a rule pack you build once
- Picks the matching rules from what the invoice declares
- Judges an invoice by the rule version that applied on its issue date, or on a date you give, and warns when that version has ended
- Checks earlier XRechnung (2.1 to 2.3) and Factur-X / ZUGFeRD (2.1.1, 2.2, 2.3.3) releases, and the French CTC extended profile (`EXTENDED-CTC-FR`), from rule pack files
- Names the rule pack that judged the invoice
- Gives a verdict and, for each finding, its ID, severity, location, line and column, the business terms (BT/BG) it names, and a message in English or German
- Prints the report as JSON, SVRL, the KoSIT validator's report XML, an HTML page or JUnit XML, with an exit code for scripts
- Checks standard input, directories, ZIP archives and batches of files in one run
- Chooses the rule family for a CII invoice and runs a named scenario on request
- Verifies a detached cosign signature on a rule pack file offline, from Rust
- Needs no Java and no network access to check an invoice
- Refuses documents with a DOCTYPE and parses under size limits

ZUGFeRD 1.0 is not covered, and PDF files are not read. [Rule sets](docs/reference/rule-sets.md) lists the identifiers Notar accepts.

## Install

Download the archive for your system from the
[releases](https://github.com/jjjsood/notar/releases): macOS (arm64, x86_64), Windows (x86_64,
arm64) or Linux (x86_64, arm64; static musl builds). Check it against `SHA256SUMS` from the same
release, unpack it and run `notar`:

```bash
sha256sum -c --ignore-missing SHA256SUMS
tar -xzf notar-<version>-x86_64-unknown-linux-musl.tar.gz   # a .zip on Windows
notar-<version>-x86_64-unknown-linux-musl/notar check invoice.xml
```

Each archive holds the `notar` command, this README, the [documentation](docs/README.md), the
licence and the licences of the bundled files (`THIRD-PARTY`). The archives carry build provenance
attestations; verify one with the [GitHub CLI](https://cli.github.com):

```bash
gh attestation verify notar-<version>-x86_64-unknown-linux-musl.tar.gz --repo jjjsood/notar
```

The container image `ghcr.io/jjjsood/notar` is tagged with the version. It runs as user 65532 with
`notar` as its entry point and `/work` as its working directory:

```bash
docker run --rm -v "$PWD":/work ghcr.io/jjjsood/notar:<version> check invoice.xml
```

Or build from source with [rustup](https://rustup.rs):

```bash
cargo build --release -p notar-cli
target/release/notar check invoice.xml
```

## Quick start

The examples use the files in `crates/notar-cli/tests/data` of the repository, and `notar` stands
for the command you installed or built (`target/release/notar`).

```bash
notar check crates/notar-cli/tests/data/valid-xrechnung-ubl.xml
```

```json
{
  "schema_version": "1.1",
  "verdict": "valid",
  "stage": "rules",
  "scenario": "EN16931 XRechnung (UBL Invoice)",
  "pack": {
    "name": "xrechnung-3.0.2+kosit-2026-08-31",
    "version": "2026-08-31"
  },
  "findings": []
}
```

A failing invoice lists its findings, each with the business terms the rule names. `text` is the
rule's own wording, here German, whatever `--lang` says; `message` is the same finding in the
language `--lang` chose (`en` by default, `--lang de` for German):

```bash
notar check crates/notar-cli/tests/data/failing-rule-ubl.xml
```

```json
{
  "rule": "BR-DE-15",
  "severity": "error",
  "location": "/Q{urn:oasis:names:specification:ubl:schema:xsd:Invoice-2}Invoice[1]",
  "text": "[BR-DE-15] Das Element \"Buyer reference\" (BT-10) muss übermittelt werden.",
  "message": "[BR-DE-15] The element \"Buyer reference\" (BT-10) must be provided.",
  "line": 2,
  "column": 1,
  "business_terms": ["BT-10"]
}
```

## Documentation

[The documentation](docs/README.md) shows how to check invoices, how to use rule packs and how to
call Notar from Rust, and describes the command, the report, the limits, the rule packs and their
files.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) covers building, testing and sending a change.

## License

This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of
the MPL was not distributed with this file, You can obtain one at <https://mozilla.org/MPL/2.0/>.
The full text is in [LICENSE](LICENSE).

The embedded schema and rule files keep their own licences and terms, as
[described here](docs/reference/rule-sets.md#licences).

Notar is an application of the EN 16931 and Factur-X publications. Reproduced with the permission of CEN and DIN as holders of the copyright.

Contributions require the [Contributor License Agreement](CLA.md).
