# Rule sets

A rule pack holds the XML schemas, the business rules and the scenarios that choose between them
for one release of a specification. Three packs are built into Notar; the others are loaded from
[pack files](pack-files.md).

## Built-in packs

| rule pack | contents | applies from |
|---|---|---|
| `en16931-1.3.16+kosit-2026-08-31` | EN 16931 rules, release 1.3.16, with UBL 2.1 and CII D16B schemas | 2026-08-31 |
| `xrechnung-3.0.2+kosit-2026-08-31` | EN 16931 and XRechnung 3.0.2 rules, with the same schemas | 2026-08-31 |
| `facturx-1.09.2` | Factur-X 1.09.2 / ZUGFeRD 2.5.2 schemas and rules for each profile | 2026-09-01 |

The first two come from the KoSIT validator configuration for XRechnung, release 2026-08-31; the
third from the Factur-X / ZUGFeRD archive of FeRD, with some files from that KoSIT configuration.
The schemas and stylesheets are unchanged copies.

The Rust library embeds them through the features `rules-en16931`, `rules-xrechnung` and
`rules-facturx`, all on by default. `rules-peppol` embeds nothing: Peppol packs are always loaded.

## Packs loaded from files

[Build them](../guide/use-rule-packs.md) once, then name them with `--pack` or hand them to the
library. A pack applies on the days of its validity period; several versions of one family sit side
by side and the one that covers the invoice's date judges it.

| rule pack | family | applies |
|---|---|---|
| `peppol-bis3-3.0.22` | `peppol-bis3` | 2026-10-28 to 2027-02-21 |
| `peppol-bis3-3.1.0` | `peppol-bis3` | from 2027-02-22 |
| `xrechnung-2.3.1+kosit-2023-05-12`, `en16931-1.3.9+kosit-2023-05-12` | `xrechnung-2.3`, `en16931` | 2023-08-01 to 2024-01-31 |
| `xrechnung-2.2.0+kosit-2022-11-15`, `en16931-1.3.7+kosit-2022-11-15` | `xrechnung-2.2`, `en16931` | 2022-11-15 to 2023-07-31 |
| `xrechnung-2.1.1+kosit-2021-11-15`, `en16931-1.3.6a+kosit-2021-11-15` | `xrechnung-2.1`, `en16931` | 2022-02-01 to 2022-07-31 |
| `facturx-1.07.3` (ZUGFeRD 2.3.3) | `facturx` | 2024-09-18 to 2026-01-14 |
| `facturx-1.0.06` (ZUGFeRD 2.2) | `facturx` | 2022-03-01 to 2024-09-17 |
| `facturx-1.0.05` (ZUGFeRD 2.1.1) | `facturx` | 2020-03-24 to 2022-02-28 |
| `facturx-1.09.2-xrechnung-1.2-2.3` | `facturx-xrechnung` | from 2026-09-01 |
| `fr-ctc-1.4.0.04` | `fr-ctc` | from 2026-09-01 |

Each earlier XRechnung release comes with the EN 16931 release its stylesheets are generated from.

## Which invoices are covered

The checks (the `scenario` of the report) are chosen by the document type and by its specification
identifier: `cbc:CustomizationID` in UBL, the guideline ID in CII.

### EN 16931 and XRechnung

| identifier | rules |
|---|---|
| `urn:cen.eu:en16931:2017` | EN 16931 |
| `urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0` | XRechnung |
| `urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0#conformant#urn:xeinkauf.de:kosit:extension:xrechnung_3.0` | XRechnung Extension |
| `urn:cen.eu:en16931:2017#compliant#urn:xeinkauf.de:kosit:xrechnung_3.0#compliant#urn:xeinkauf.de:kosit:xrechnung:cvd_0.9` | XRechnung CVD |

Document types: UBL 2.1 `Invoice` and `CreditNote`, and `CrossIndustryInvoice` (CII). The
XRechnung Extension applies to UBL invoices and CII, not to UBL credit notes.

### Factur-X and ZUGFeRD profiles

CII documents only.

| profile | identifier |
|---|---|
| MINIMUM | `urn:factur-x.eu:1p0:minimum`, `urn:zugferd.de:2p0:minimum` |
| BASIC WL | `urn:factur-x.eu:1p0:basicwl`, `urn:zugferd.de:2p0:basicwl` |
| BASIC | `urn:cen.eu:en16931:2017#compliant#urn:factur-x.eu:1p0:basic`, `urn:cen.eu:en16931:2017#compliant#urn:zugferd.de:2p0:basic` |
| EXTENDED | `urn:cen.eu:en16931:2017#conformant#urn:factur-x.eu:1p0:extended`, `urn:cen.eu:en16931:2017#conformant#urn:zugferd.de:2p0:extended` |

The EN 16931 and XRECHNUNG profiles carry the EN 16931 and XRechnung identifiers of the first table.
The built-in validator checks them with the KoSIT schemas and rules.

### Peppol BIS Billing 3.0

With a loaded `peppol-bis3` pack. UBL 2.1 `Invoice` and `CreditNote` whose `cbc:CustomizationID` is
`urn:cen.eu:en16931:2017#compliant#urn:fdc:peppol.eu:2017:poacc:billing:3.0`. The scenarios are
`Peppol BIS Billing 3.0 UBL Invoice` and `Peppol BIS Billing 3.0 UBL CreditNote`. Each checks the
UBL 2.1 schema, then the CEN EN 16931 rules, then the Peppol rules (`PEPPOL-EN16931-*`). Peppol CII
documents and the SBDH envelope are not checked.

### Earlier releases and extensions

A loaded pack judges the invoices of its own release: the XRechnung 2.1, 2.2 and 2.3 packs those of
their versions, the earlier Factur-X / ZUGFeRD packs the profiles of their ZUGFeRD release.
`facturx-1.09.2-xrechnung-1.2-2.3` adds the CII identifiers of XRechnung 1.2, 2.0, 2.1, 2.2 and 2.3
(`urn:cen.eu:en16931:2017#compliant#urn:xoev-de:kosit:standard:xrechnung_<version>`), and
`fr-ctc-1.4.0.04` the profile `EXTENDED-CTC-FR`
(`urn:cen.eu:en16931:2017#conformant#urn.cpro.gouv.fr:1p0:extended-ctc-fr`).

### Everything else

Any other document gets the verdict `invalid` with `scenario` set to `null`. This includes ZUGFeRD
1.0 and releases whose pack is not loaded.

## Licences

The schema and rule files are not under Notar's licence.

| files | terms |
|---|---|
| KoSIT configuration, Factur-X / ZUGFeRD schemas and stylesheets | Apache-2.0 |
| Peppol BIS Billing 3.0 rules | the publisher states no licence; Notar builds the pack on your machine and does not distribute it |
| EN 16931 stylesheets, generated from the Schematron of CEN | EUPL-1.2 |
| UBL 2.1 schemas | OASIS notices; UN/CEFACT and W3C terms for some files; no licence is stated for the two ETSI XAdES schemas |
| CII D16B schemas | the UN/CEFACT notice in each file |

Each pack directory under [crates/notar-rules/packs](../../crates/notar-rules/packs) holds a
`NOTICE` with the terms of its files, and the licence texts.
