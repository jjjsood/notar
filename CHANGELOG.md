# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and the project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.1] - 2026-12-17

### Fixed

- Documents that declare windows-1252 or ISO-8859-15 are validated; before, both were refused as unsupported encodings.

## [0.1.0] - 2026-12-12

### Added

- Pure-Rust engine: XML parser with limits (no DOCTYPE, no external entities), XPath 3.1 subset, XSLT subset, Schematron and XSD validation.
- Validation of EN 16931 e-invoices (XRechnung, ZUGFeRD/Factur-X, Peppol BIS 3, French CTC) with the official XSD and Schematron artefacts, run unchanged.
- Rule packs embedded per specification behind cargo features, loadable from pack files with optional cosign signature verification; the pack version is chosen by the invoice date.
- `notar check` command: files, directories, standard input and ZIP archives in one run, validated in parallel.
- Reports as JSON (schema 1.1), SVRL, KoSIT validator report, HTML and JUnit XML, with line and column of each finding and the business terms of the violated rule.
- German and English message texts for the rules, selectable per run.
- Choice of the KoSIT or Factur-X rule family by the caller.
- Conformance suite against recorded KoSIT, Mustang, phive and Saxon results, with mutation testing of every rule.
- `notar --version` (`-V`) prints the version.
- Release archives for macOS (arm64, x86_64), Windows (x86_64, arm64) and Linux (x86_64, arm64; static musl builds), with a `SHA256SUMS` file and build provenance attestations.
- Container image `ghcr.io/jjjsood/notar`, tagged with the version.
