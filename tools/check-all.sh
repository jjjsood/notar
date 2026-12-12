#!/usr/bin/env bash
# Project gate. --static: format + lint. --quick: + library tests. Default: every test.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
mode="${1:-full}"
step() { echo ">>> $*"; "$@"; }
step python3 tools/corpus/fetch.py --self-test
step python3 tools/construct-inventory/inventory.py --self-test
step python3 tools/record/saxon.py --self-test
step python3 tools/record/expressions.py --self-test
step python3 tools/record/kosit.py --self-test
step python3 tools/record/mustang.py --self-test
step python3 tools/record/phive.py --self-test
step python3 tools/record/all.py --self-test
step python3 tools/mutate/mutate.py --self-test
step python3 tools/mutate/unreachable.py --self-test
step python3 tools/unicode/generate.py --self-test
step python3 tools/packs/build.py --self-test
step python3 tools/packs/sign.py --self-test
if [ -n "${NOTAR_CORPUS:-}" ]; then
  inventory_out="$(mktemp)"
  tables_out="$(mktemp)"
  packs_out="$(mktemp -d)"
  trap 'rm -rf "$inventory_out" "$tables_out" "$packs_out"' EXIT
  echo ">>> python3 tools/construct-inventory/inventory.py | diff -u inventory.txt"
  python3 tools/construct-inventory/inventory.py >"$inventory_out"
  diff -u tools/construct-inventory/inventory.txt "$inventory_out"
  echo ">>> python3 tools/unicode/generate.py | diff -u tables.rs"
  python3 tools/unicode/generate.py >"$tables_out"
  diff -u crates/notar-xpath/src/regex/tables.rs "$tables_out"
  step python3 tools/packs/build.py --out "$packs_out"
  step diff -r crates/notar-rules/packs "$packs_out/packs"
  step python3 tools/packs/build.py --pack-files "$packs_out/files"
  step python3 tools/packs/build.py --check "$packs_out"/files/*.pack
  # The packs that are not embedded (Peppol, earlier XRechnung and Factur-X releases) are only ever loaded:
  # written below the corpus, read by the facade tests.
  step python3 tools/packs/build.py --load-only
  # The list of rules no schema-valid invoice can fire, read from the packs just written.
  step python3 tools/mutate/unreachable.py --check
  # The mutants of the validated sample invoices, written below the corpus for the rule coverage run.
  step python3 tools/mutate/mutate.py
  step python3 tools/packs/build.py --check "$NOTAR_CORPUS"/packs/*.pack
else
  echo "NOTAR_CORPUS unset: skipping the construct inventory, Unicode table and rule pack checks"
fi
compgen -G 'crates/*/Cargo.toml' >/dev/null || { echo "no workspace members yet: nothing to check"; exit 0; }
step cargo fmt --all --check
step cargo clippy --workspace --all-targets -- -D warnings
step cargo fmt --manifest-path fuzz/Cargo.toml --check
step cargo clippy --manifest-path fuzz/Cargo.toml -- -D warnings
step cargo build -p notar-xml -p notar-xpath -p notar-xslt -p notar-schematron -p notar-report -p notar-rules -p notar -p notar-xsd --target wasm32-unknown-unknown
step cargo build -p notar --no-default-features --target wasm32-unknown-unknown
# Every combination of the rule pack features, alone and with the other facade features.
rules=(rules-en16931 rules-xrechnung rules-facturx rules-peppol)
for others in "" "xsd,rules-loader"; do
  for ((subset = 0; subset < 1 << ${#rules[@]}; subset++)); do
    features=""
    for i in "${!rules[@]}"; do
      if (((subset >> i) & 1)); then features+="${rules[i]},"; fi
    done
    features="${features}${others}"
    step cargo clippy -p notar --lib --target wasm32-unknown-unknown --no-default-features --features "${features%,}" -- -D warnings
  done
done
# Each message language alone.
for language in i18n-en i18n-de; do
  step cargo clippy -p notar --lib --no-default-features --features "rules-en16931,$language" -- -D warnings
done
step cargo clippy -p notar --no-default-features --all-targets -- -D warnings
[ "$mode" = --static ] && exit 0
if [ "$mode" = --quick ]; then step cargo test --workspace --lib; exit 0; fi
step cargo test --workspace
step cargo test -p notar --no-default-features
step cargo test -p notar --no-default-features --features rules-en16931,rules-xrechnung,rules-facturx
step cargo test -p notar --lib --no-default-features --features rules-facturx
if [ -f deny.toml ]; then step cargo deny check; fi
step cargo vet --locked
