#!/usr/bin/env bash
# Release files of the `notar` command.
#   assets.sh package VERSION BIN_DIR OUT_DIR  BIN_DIR holds bin-<target>/notar[.exe]
#       for every target below; writes OUT_DIR/dist/ (archives, SHA256SUMS) and
#       OUT_DIR/image/<arch>/ (container image tree per Linux target). Needs cargo-about.
#   assets.sh check DIR VERSION  the one SHA256SUMS below DIR must sit beside exactly
#       the archives of VERSION, and every checksum must match.
set -euo pipefail
here=$PWD
usage=$(sed -n '2,7p' "$0")
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
abs() { case $1 in /*) echo "$1" ;; *) echo "$here/$1" ;; esac; }

TARGETS="x86_64-unknown-linux-musl aarch64-unknown-linux-musl aarch64-apple-darwin x86_64-apple-darwin x86_64-pc-windows-msvc aarch64-pc-windows-msvc"

archive() {  # archive VERSION TARGET -> file name
  case $2 in
    *windows*) echo "notar-$1-$2.zip" ;;
    *) echo "notar-$1-$2.tar.gz" ;;
  esac
}

package() {
  local v=$1 bins=$2 out=$3 work target name exe arch
  rm -rf "$out/dist" "$out/image"
  mkdir -p "$out/dist"
  work=$(mktemp -d)
  trap 'rm -rf "$work"' RETURN

  # Documents, licence texts and notices every archive and image carries.
  local docs=$work/docs
  mkdir -p "$docs/THIRD-PARTY/rules"
  cp LICENSE README.md CONTRIBUTING.md CLA.md "$docs/"
  cp -R docs "$docs/docs"
  cp crates/notar-xpath/LICENSE-UNICODE "$docs/THIRD-PARTY/"
  for pack in crates/notar-rules/packs/*/; do
    name=$(basename "$pack")
    mkdir -p "$docs/THIRD-PARTY/rules/$name"
    cp -R "$pack/NOTICE" "$pack/LICENSES" "$docs/THIRD-PARTY/rules/$name/"
  done
  cargo about generate --locked -c tools/release/about.toml \
    -o "$docs/THIRD-PARTY/THIRD-PARTY-LICENSES.md" tools/release/about.hbs

  for target in $TARGETS; do
    exe=notar
    case $target in *windows*) exe=notar.exe ;; esac
    [ -f "$bins/bin-$target/$exe" ] || { echo "missing $bins/bin-$target/$exe" >&2; exit 1; }
    name=notar-$v-$target
    mkdir -p "$work/$name"
    cp -R "$docs/." "$work/$name/"
    install -m 0755 "$bins/bin-$target/$exe" "$work/$name/$exe"
    case $target in
      *windows*) (cd "$work" && zip -qr "$out/dist/$(archive "$v" "$target")" "$name") ;;
      *) tar -C "$work" --owner=0 --group=0 --numeric-owner -czf "$out/dist/$(archive "$v" "$target")" "$name" ;;
    esac
    case $target in
      x86_64-unknown-linux-musl) arch=amd64 ;;
      aarch64-unknown-linux-musl) arch=arm64 ;;
      *) continue ;;
    esac
    mkdir -p "$out/image/$arch/usr/local/bin" "$out/image/$arch/usr/share/doc/notar"
    install -m 0755 "$bins/bin-$target/$exe" "$out/image/$arch/usr/local/bin/notar"
    cp -R "$docs/." "$out/image/$arch/usr/share/doc/notar/"
  done
  (cd "$out/dist" && sha256sum -- notar-* > SHA256SUMS)
  echo "wrote $out/dist and $out/image"
}

check() {
  local dir=$1 v=$2 sums expected actual target
  sums=$(find "$dir" -name SHA256SUMS)
  [ "$(printf '%s\n' "$sums" | grep -c .)" = 1 ] || { echo "expected one SHA256SUMS below $dir, found: ${sums:-none}" >&2; exit 1; }
  dir=$(dirname "$sums")
  expected=$(for target in $TARGETS; do archive "$v" "$target"; done | sort)
  actual=$(find "$dir" -mindepth 1 -maxdepth 1 ! -name SHA256SUMS -printf '%f\n' | sort)
  [ "$actual" = "$expected" ] || { printf 'files differ from the expected archives of %s:\n' "$v" >&2; diff <(echo "$expected") <(echo "$actual") >&2; exit 1; }
  [ "$(awk '{print $2}' "$sums" | sed 's/^\*//' | sort)" = "$expected" ] || { echo "SHA256SUMS does not list exactly the expected archives" >&2; exit 1; }
  (cd "$dir" && sha256sum --quiet -c SHA256SUMS)
  echo "ok: $(echo "$expected" | wc -l) archives of $v, checksums match"
}

case "${1:-}" in
  package) [ $# = 4 ] || { echo "$usage" >&2; exit 2; }; package "$2" "$(abs "$3")" "$(abs "$4")" ;;
  check) [ $# = 3 ] || { echo "$usage" >&2; exit 2; }; check "$(abs "$2")" "$3" ;;
  *) echo "$usage" >&2; exit 2 ;;
esac
