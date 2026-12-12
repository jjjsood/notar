# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Pure-Rust engine: XML parser with limits (no DOCTYPE, no external entities), XPath 3.1 subset, XSLT subset, Schematron and XSD validation.
- Validation of EN 16931 e-invoices (XRechnung, ZUGFeRD/Factur-X, Peppol BIS 3, French CTC) with the official XSD and Schematron artefacts, run unchanged.
- Rule packs embedded per specification behind cargo features, loadable from pack files with optional cosign signature verification; the pack version is chosen by the invoice date.
- `notar check` command: files, directories, standard input and ZIP archives in one run, validated in parallel.
- Reports as JSON (schema 1.1), SVRL, KoSIT validator report, HTML and JUnit XML, with line and column of each finding and the business terms of the violated rule.
- German and English message texts for the rules, selectable per run.
- Choice of the KoSIT or Factur-X rule family by the caller.
- Conformance suite against recorded KoSIT, Mustang, phive and Saxon results, with mutation testing of every rule.

### Fixed

- Correct German and English message texts found in review.
- Batch runs list a document that could not be checked in every report format.
- Input limit applies to standard input and non-regular files.
- Pack paths that are not valid UTF-8 are accepted.
- A Peppol German texts pin that does not match the shipped pack file is refused.
