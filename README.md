# Notar

Check European e-invoices against the EN 16931, XRechnung, Factur-X and Peppol BIS rules, in pure Rust.

Notar reads an invoice as XML (UBL or UN/CEFACT CII) and reports what breaks the XML schema or the
business rules, as a command and as a Rust library. Schemas and rules for EN 16931, XRechnung and
Factur-X are built in; Peppol and earlier releases load from rule pack files.

[![License: MPL-2.0](https://img.shields.io/badge/license-MPL--2.0-blue)](#license)

## Features

- Checks UBL invoices, UBL credit notes and CII invoices against EN 16931 and XRechnung 3.0
- Checks Factur-X 1.09.2 / ZUGFeRD 2.5.2 XML in the MINIMUM, BASIC WL, BASIC, EN 16931, EXTENDED and XRECHNUNG profiles
- Checks the XML schema first, then the business rules
- Checks Peppol BIS Billing 3.0 UBL invoices and credit notes with a rule pack you build once
- Picks the matching rules from what the invoice declares
- Judges an invoice by the rule version that applied on its issue date, or on a date you give, and warns when that version has ended
- Checks earlier XRechnung (2.1 to 2.3) and Factur-X / ZUGFeRD (2.1.1, 2.2, 2.3.3) releases from rule pack files
- Names the rule pack that judged the invoice
- Gives a verdict and, for each finding, its ID, severity, location, line and column, the business terms (BT/BG) it names, and a message in English or German
- Prints the report as JSON, SVRL, the KoSIT validator's report XML, an HTML page or JUnit XML, with an exit code for scripts
- Checks standard input, directories, ZIP archives and batches of files in one run
- Chooses the rule family for a CII invoice and runs a named scenario on request
- Verifies a detached cosign signature on a rule pack file offline, from Rust
- Needs no Java and no network access to check an invoice
- Refuses documents with a DOCTYPE and parses under size limits

ZUGFeRD 1.0 is not covered, and PDF files are not read. [Rule sets](docs/reference/rule-sets.md) lists the identifiers Notar accepts.

## Quick start

Notar builds from source with [rustup](https://rustup.rs); no crate or binary is published.

```bash
cargo build --release -p notar-cli
target/release/notar check crates/notar-cli/tests/data/valid-xrechnung-ubl.xml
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

A failing invoice lists its findings, each with the business terms the rule names and its message
(`--lang de` gives the German text):

```bash
target/release/notar check crates/notar-cli/tests/data/failing-rule-ubl.xml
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

The built-in schema and rule files keep their own licences and terms, as
[described here](docs/reference/rule-sets.md#licences).

Notar is an application of the EN 16931 and Factur-X publications. Reproduced with the permission of CEN and DIN as holders of the copyright.

Contributions require the [Contributor License Agreement](CLA.md).
