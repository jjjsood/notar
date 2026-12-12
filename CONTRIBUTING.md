# Contributing

Contributions require the [Contributor License Agreement](CLA.md).

## Toolchain

- Rust 1.94 with `rustfmt`, `clippy` and the `wasm32-unknown-unknown` target, all selected by
  `rust-toolchain.toml`
- [`cargo-deny`](https://github.com/EmbarkStudios/cargo-deny) and
  [`cargo-vet`](https://github.com/mozilla/cargo-vet) 0.10 for the full check
- A nightly toolchain and `cargo-fuzz` for [fuzzing](#fuzzing)
- Python 3 and Git for the scripts under `tools/`
- Docker for recording reference results
- [`cosign`](https://github.com/sigstore/cosign) 3 for `tools/packs/sign.py`, only to sign pack files

## Repository layout

| path | content |
|---|---|
| `crates/notar-xsd` | XML Schema 1.0: loads a schema set into a component model and validates a document against it |
| `crates/notar-xml` | XML 1.0 parser, immutable tree and serializer, with parse limits |
| `crates/notar-xpath` | XPath 3.1 data model, decimal, date, time and duration values, parser, evaluator, the built-in function library with its registry, and a regular expression engine; the Unicode tables of the engine are generated, and `LICENSE-UNICODE` carries their notice |
| `crates/notar-xslt` | compiler and executor for the XSLT subset that compiled Schematron rule sets use |
| `crates/notar-schematron` | SVRL as data, read and written; loads an ISO Schematron `.sch` source into a compiled schema and runs it into SVRL |
| `crates/notar-report` | the report model, its JSON (`report.schema.json`) and SVRL output |
| `crates/notar-rules` | rule pack loader (from files and from bytes, with checksums and signature checks), scenario reader, validity periods, and the embedded packs under `packs` |
| `crates/notar` | the library with `Validator`, the choice of pack version by date and the `rules-*` features; its benchmark is under `benches` |
| `crates/notar-cli` | the `notar` command |
| `crates/notar-conformance` | compares results with recorded reference results; runs the engine over the W3C suites and the test corpora |
| `fuzz` | the `parse_round_trip`, `expression_compile`, `expression_evaluate`, `regex_match` and `schema_validate` fuzz targets and their seed inputs, a Cargo workspace of its own |
| `tools/packs` | `build.py`, which builds `crates/notar-rules/packs` from the pinned KoSIT configuration, schema publications and FeRD archive, and writes the loadable pack files; `sign.py`, which signs pack files with cosign |
| `tools/corpus` | `manifest.json`, which pins every artefact, corpus and test suite, and `fetch.py` |
| `tools/release` | `assets.sh`, which packs the release archives and the container image tree from the built commands, with the licence texts and the documentation |
| `tools/unicode` | `generate.py`, which prints `crates/notar-xpath/src/regex/tables.rs` from the pinned Unicode data files |
| `tools/record` | records what Saxon-HE, the KoSIT validator, Mustang and phive report |
| `tools/mutate` | `mutate.py` derives one-edit invalid variants of the corpus invoices the references call valid, in the layout the recorders' `--documents` option reads; `unreachable.py` writes the list of rules no schema-valid invoice can fire |
| `tools/construct-inventory` | lists the XPath, XSLT, Schematron and XSD constructs the rule artefacts use |
| `supply-chain` | `cargo-vet` audits, exemptions and imports for the dependencies |
| `tools/check-all.sh` | the check to run before sending a change |

## Checks

```bash
tools/check-all.sh            # static checks, all tests, licences, dependency audits
tools/check-all.sh --quick    # static checks, library tests
tools/check-all.sh --static   # static checks only
```

The static checks are the script self-tests, format and lint of the workspace and of `fuzz`, and a
`wasm32-unknown-unknown` build of every library crate, plus a build and lint of `notar` without
default features and with every combination of the `rules-*` features. The full check also tests
`notar` without default features and with the three embedded-pack features. The library crates do no I/O.

With `NOTAR_CORPUS` set, each mode also compares the construct inventory of the fetched artefacts
with `tools/construct-inventory/inventory.txt`, the output of `tools/unicode/generate.py` with
`crates/notar-xpath/src/regex/tables.rs`, and freshly built rule packs with
`crates/notar-rules/packs`, and the pack files `build.py --check` rebuilds with those it writes. The
full check also writes the loadable packs and the mutants below `NOTAR_CORPUS`. The tests that need the corpus or recorded results run in the full
check. Without `NOTAR_CORPUS`, all of these are skipped.

Dependencies carry a licence that `deny.toml` allows, and each one is covered by an audit or an
exemption under `supply-chain`.

## Tests

- `crates/notar-xml/tests`: parsing, serializing, encodings and limits
- `crates/notar-xpath/tests`: parsing, evaluation, paths, operators, casts, type expressions,
  decimal and temporal arithmetic, and the function library and registry. `inventory.rs` checks
  that every function the rule artefacts call resolves, or is excluded with a reason. The regular
  expression engine has unit tests in `crates/notar-xpath/src/regex/tests.rs`
- `crates/notar-conformance/tests/xml_conformance.rs`: the W3C XML suite, and parsing and round
  trip of every XML document in the test corpora. The suite tests that are skipped, each with its
  reason, are listed in `tests/data/w3c-xml-skipped.txt` of that crate
- `crates/notar-conformance/tests/qt3_conformance.rs`: the W3C QT3 test sets named in
  `tests/data/qt3-sets.txt`. Every skipped test case is listed with its reason in
  `tests/data/qt3-skipped.txt`; when the computed list differs, the test fails and prints where it
  wrote the new one
- `crates/notar-conformance/tests/xpath_artefacts.rs`: parsing of the XPath expressions in the rule
  artefacts, and the syntax-error outcomes of the QT3 tests
- `crates/notar-conformance/tests/recorded.rs`: reading and comparing the recorded reference
  results, and `notar-xpath` against Saxon-HE on the recorded expressions it supports
- `crates/notar-conformance/tests/xslt30_conformance.rs`: the W3C XSLT 3.0 test sets named in
  `tests/data/xslt30-sets.txt`, with skipped cases listed in `tests/data/xslt30-skipped.txt`
- `crates/notar-conformance/tests/xslt_artefacts.rs` and `inventory.rs`: the pinned stylesheets
  compile, and the functions they call resolve or are excluded with a reason
- `crates/notar-conformance/tests/svrl_parity.rs`: SVRL against Saxon-HE's recordings
- `crates/notar-conformance/tests/kosit_parity.rs`: reports of the embedded and the earlier
  XRechnung packs against the KoSIT validator's recordings, for the schema and Schematron
  stages, and on the mutants
- `crates/notar-conformance/tests/mustang_parity.rs`: verdict, profile and XML findings of the
  embedded and the earlier Factur-X packs against the recordings of the Mustang release that
  bundles each, on the XML samples and on the mutants
- `crates/notar-conformance/tests/peppol_parity.rs`: the Peppol packs against phive's recordings
  on the Peppol test files and on the mutants
- `crates/notar-conformance/tests/en16931_source_route.rs` and `facturx_source_route.rs`: the
  `.sch` sources give the same findings as the compiled stylesheets of the same release
- `crates/notar-conformance/tests/schematron_sources.rs` and `load_only_identifiers.rs`: the
  `.sch` sources load, and the loaded packs serve the identifiers they claim
- `crates/notar-conformance/tests/rule_coverage.rs`: every rule of every pack version fires on
  the public corpora plus the mutants, or is on a list in `crates/notar-conformance`:
  `unreachable.json` (no schema-valid invoice can fire it) or `unfired.json`. A stale entry fails
  the test
- `crates/notar-conformance/tests/xsd_conformance.rs`: the W3C XML Schema test sets named in
  `tests/data/xsd-sets.txt`, with skipped cases listed in `tests/data/xsd-skipped.txt`
- `crates/notar-conformance/tests/xsd_schema_sets.rs` and `xsd_structure.rs`: the corpus schema
  sets load, and schema findings against KoSIT's recordings
- `crates/notar-xsd/tests`: schema loading, constraints and validation
- `crates/notar-xslt/tests`: running compiled stylesheets
- `crates/notar-report`: the report model and its output, and findings against recorded SVRL
- `crates/notar-schematron/tests`: loading and running `.sch` sources
- `crates/notar-rules/tests`: pack loading, validity periods, checksums, signatures (with the signed fixtures in `tests/signed`) and the scenario reader
- `crates/notar/tests` and `crates/notar-cli/tests`: the library, and the built command on
  checked-in inputs

### Rule coverage and mutants

The coverage test needs the loadable packs and the mutants below `NOTAR_CORPUS`:

```bash
python3 tools/packs/build.py --load-only
python3 tools/mutate/mutate.py
cargo test -p notar-conformance --test rule_coverage -- --nocapture
```

It prints one row per pack version and syntax (rules, fired, unreachable, unfired, uncovered) and
fails on an uncovered rule or a stale list entry. `python3 tools/mutate/unreachable.py` rewrites
`unreachable.json` from the packs; `--check` fails when it differs. The parity tests read the
recordings of the mutants (see [Reference results](#reference-results)); a difference from a
reference is fixed in Notar, or is an entry of `exceptions.json` with an upstream ticket. The
format of the lists and exceptions is in
[FORMAT.md](crates/notar-conformance/FORMAT.md).

## Benchmark

```bash
cargo bench -p notar --bench validate
```

It times parsing and validation over inputs from the [corpus](#corpus), so it needs `NOTAR_CORPUS`.
The numbers of the reference machine are in `crates/notar/benches/baseline.txt`.

## Fuzzing

Five targets, each with its own seed directory under `fuzz/seeds`:

- `parse_round_trip` feeds arbitrary bytes to the XML parser, then checks that a parsed document
  serializes and parses back to the same tree.
- `expression_compile` compiles arbitrary UTF-8 text as an XPath expression under the default
  static context. It fails on a panic, and on an error whose span is outside the text or off a
  character boundary, or that has neither a spec error code nor one of the kinds that have none
  by design (unsupported construct, depth limit, digit-limit literal).
- `expression_evaluate` compiles arbitrary text and evaluates it against a fixed document under a
  step budget of 10,000; a first line `now` supplies the date and timezone. It fails on a panic,
  and on an error without a spec error code other than a missing clock or the digit limit.
- `regex_match` splits UTF-8 text at its first two newlines into pattern, flags and input, and
  runs `fn:matches`, `fn:tokenize` and `fn:replace` over them under a step budget of 100,000. It
  fails on a panic, and on any error other than `FORX0001`, `FORX0002`, `FORX0003` or `XPDY0130`.
- `schema_validate` splits arbitrary bytes at the first NUL into a schema and a document, loads the
  one and validates the other. It fails on a panic, on a refused schema without a message, and on a
  finding without a `cvc-` code and a message.

Install the tools once:

```bash
rustup toolchain install nightly-2026-12-01
cargo install cargo-fuzz --version 0.13.2 --locked
```

Run a target from the repository root, here `parse_round_trip`:

```bash
mkdir -p fuzz/corpus/parse_round_trip
cargo +nightly-2026-12-01 fuzz run --sanitizer none parse_round_trip \
  fuzz/corpus/parse_round_trip fuzz/seeds/parse_round_trip -- -max_total_time=60
```

The same with another target's name in place of `parse_round_trip` everywhere,
the `mkdir` included. New inputs go to the first directory, and `fuzz/seeds/<target>` supplies the
starting ones.
`-max_total_time` is in seconds; without it the run lasts until a failure. A failing input is saved
under `fuzz/artifacts/<target>`. Pass `-max_len=4096` to `expression_compile` if the 100,000-byte
`deep_parentheses` seed slows the run: libFuzzer grows inputs up to the largest seed.

`fuzz/seeds/expression_compile` holds the expressions of `tools/record/expressions.tsv` and a few
hostile inputs. With `NOTAR_CORPUS` set, more come from the rule artefacts:

```bash
python3 tools/construct-inventory/inventory.py --seeds fuzz/corpus/expression_compile
```

That writes each distinct expression and pattern the artefacts use to the corpus directory, one
file per text, and prints how many.

## Corpus

The artefacts, corpora and W3C test suites live outside the repository, in the directory that
`NOTAR_CORPUS` names. `tools/corpus/manifest.json` pins each one by hash.

```bash
export NOTAR_CORPUS=/path/to/corpus
python3 tools/corpus/fetch.py
```

Three entries are downloaded by hand: `cii-d16b`, `cii-d22b` and `facturx-zugferd-2.5.2`. For each
missing one, `fetch.py` prints the download page and the path to save the file to, and exits with
status 1.

## Reference results

```bash
python3 tools/record/all.py
```

This fetches the corpus, then records Saxon-HE's SVRL, Saxon-HE's results for the XPath
expressions in `tools/record/expressions.tsv`, the KoSIT validator's reports (also for the earlier
XRechnung configurations), Mustang's results (also for the earlier Mustang releases), phive's
results on the Peppol test files, and the results of each reference on the mutants, including those
for test inputs under `crates/notar-conformance/tests/data`. It takes long over a filled corpus and
stops at the first failing step. The recorders run in a
Docker image pinned by digest, without network access.

The results are written to `$NOTAR_CORPUS/expectations` and are not committed. Each one is bound
to the hash of `manifest.json`, so record again after changing the manifest. The file format, the
comparison and the exception list (`exceptions.json`) are described in
[FORMAT.md](crates/notar-conformance/FORMAT.md).
