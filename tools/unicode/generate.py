#!/usr/bin/env python3
"""Generate the Unicode tables of notar-xpath's regular expression engine.

Usage: generate.py [--corpus DIR]
       generate.py --self-test

Reads the two pinned Unicode Character Database files `ucd-unicodedata-6.2.0` and
`ucd-blocks-6.0.0` of ../corpus/manifest.json from DIR (default: $NOTAR_CORPUS), refuses a file
whose SHA-256 differs from its pin, and prints the Rust source of
crates/notar-xpath/src/regex/tables.rs: the general category of every codepoint as runs, the
block names with the four legacy XSD block names added, and the case variants of the F&O 3.1
rule over the simple case mappings. Exit status: 0 printed, 1 failure, 2 usage error.
"""
import argparse
import contextlib
import io
import os
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(HERE, ".."))
sys.path.insert(0, os.path.join(HERE, "..", "record"))
sys.path.insert(0, os.path.join(HERE, "..", "corpus"))
import fetch  # noqa: E402
import saxon  # noqa: E402
from saxon import RecordError  # noqa: E402

UNICODE_DATA_ID = "ucd-unicodedata-6.2.0"
BLOCKS_ID = "ucd-blocks-6.0.0"
LAST_CODEPOINT = 0x10FFFF
# XSD 1.0 block names that no Blocks.txt edition carries, with the ranges its block table gives.
LEGACY_BLOCKS = [
    ("Greek", 0x0370, 0x03FF),
    ("CombiningMarksforSymbols", 0x20D0, 0x20FF),
    ("CyrillicSupplementary", 0x0500, 0x052F),
    ("PrivateUse", 0xE000, 0xF8FF),
    ("PrivateUse", 0xF0000, 0xFFFFF),
    ("PrivateUse", 0x100000, 0x10FFFF),
]
# Saxon's data does not pair these two, which the F&O rule does.
NOT_CASE_VARIANTS = {(0xDF, 0x1E9E), (0x1E9E, 0xDF)}


# --- parsing ---------------------------------------------------------------------


def parse_unicode_data(text):
    """(categories, lower, upper): the category of every listed codepoint and the simple case mappings."""
    categories, lower, upper = {}, {}, {}
    first = None
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip():
            continue
        fields = line.split(";")
        if len(fields) != 15:
            raise RecordError("UnicodeData.txt:%d: expected 15 fields, found %d" % (number, len(fields)))
        code, name, category = int(fields[0], 16), fields[1], fields[2]
        if name.endswith(", First>"):
            first = code
        elif name.endswith(", Last>"):
            if first is None:
                raise RecordError("UnicodeData.txt:%d: a Last> row without a First> row" % number)
            categories.update((c, category) for c in range(first, code + 1))
            first = None
        else:
            categories[code] = category
            if fields[12]:
                upper[code] = int(fields[12], 16)
            if fields[13]:
                lower[code] = int(fields[13], 16)
    return categories, lower, upper


def parse_blocks(text):
    """[(name without spaces, first, last)] in file order."""
    blocks = []
    for number, line in enumerate(text.splitlines(), 1):
        line = line.split("#")[0].strip()
        if not line:
            continue
        try:
            span, name = [part.strip() for part in line.split(";")]
            first, last = (int(c, 16) for c in span.split(".."))
        except ValueError:
            raise RecordError("Blocks.txt:%d: not `first..last; name`" % number) from None
        blocks.append((name.replace(" ", ""), first, last))
    return blocks


# --- tables ----------------------------------------------------------------------


def category_runs(categories):
    """[(first, last, category)] over 0..=10FFFF, unlisted codepoints `Cn`, equal neighbours merged."""
    runs = []
    for code in range(LAST_CODEPOINT + 1):
        category = categories.get(code, "Cn")
        if runs and runs[-1][2] == category and runs[-1][1] == code - 1:
            runs[-1][1] = code
        else:
            runs.append([code, code, category])
    return [tuple(run) for run in runs]


def case_variant_pairs(lower, upper):
    """Sorted (codepoint, variant) pairs: C2 is a variant of C1 when lower(C1) = lower(C2) or upper(C1) = upper(C2)."""
    by_lower, by_upper = {}, {}
    for code in set(lower) | set(upper):
        by_lower.setdefault(lower.get(code, code), set()).add(code)
        by_upper.setdefault(upper.get(code, code), set()).add(code)
    # a mapping target without a mapping of its own maps to itself and belongs to its group
    for target in list(by_lower):
        if target not in lower and target not in upper:
            by_lower[target].add(target)
    for target in list(by_upper):
        if target not in lower and target not in upper:
            by_upper[target].add(target)
    pairs = set()
    for group in list(by_lower.values()) + list(by_upper.values()):
        pairs.update((a, b) for a in group for b in group if a != b)
    return sorted(pairs - NOT_CASE_VARIANTS)


def render(unicode_data, blocks_text):
    """The Rust source of tables.rs."""
    categories, lower, upper = parse_unicode_data(unicode_data)
    blocks = parse_blocks(blocks_text) + LEGACY_BLOCKS
    out = [
        "// Generated by tools/unicode/generate.py from UnicodeData.txt 6.2.0 and Blocks.txt 6.0.0.",
        "",
        "/// The general category of every codepoint as `(first, last, category)` runs in order.",
        "pub(super) static CATEGORIES: &[(u32, u32, [u8; 2])] = &[",
    ]
    out += ['    (0x%04X, 0x%04X, *b"%s"),' % run for run in category_runs(categories)]
    out += [
        "];",
        "",
        "/// Block names without spaces and their ranges; a name may hold several ranges.",
        "pub(super) static BLOCKS: &[(&str, u32, u32)] = &[",
    ]
    out += ['    ("%s", 0x%04X, 0x%04X),' % block for block in blocks]
    out += [
        "];",
        "",
        "/// `(codepoint, variant)` pairs sorted by codepoint: every case variant of every character that has one.",
        "pub(super) static CASE_VARIANTS: &[(u32, u32)] = &[",
    ]
    out += ["    (0x%04X, 0x%04X)," % pair for pair in case_variant_pairs(lower, upper)]
    out += ["];", ""]
    return "\n".join(out)


def generate(root, manifest):
    """tables.rs from the pinned files below root; a file that differs from its pin is refused."""
    texts = []
    for artefact_id in (UNICODE_DATA_ID, BLOCKS_ID):
        _, path = saxon.artefact_file(manifest, root, artefact_id)
        with open(path, encoding="utf-8") as f:
            texts.append(f.read())
    return render(*texts)


# --- command line ------------------------------------------------------------------


def main(argv):
    parser = argparse.ArgumentParser(prog="generate.py", description="Generate the regex engine's Unicode tables.")
    parser.add_argument("--corpus", help="fetched corpus (default: $NOTAR_CORPUS)")
    parser.add_argument("--self-test", action="store_true")
    try:
        args = parser.parse_args(argv)
    except SystemExit as e:
        return e.code
    if args.self_test:
        self_test()
        return 0
    root = args.corpus or os.environ.get("NOTAR_CORPUS")
    if not root:
        print("usage: NOTAR_CORPUS is not set and --corpus is not given", file=sys.stderr)
        return 2
    try:
        text = generate(root, fetch.load_manifest(fetch.MANIFEST))
    except (RecordError, OSError, ValueError) as e:
        print("error: %s" % e, file=sys.stderr)
        return 1
    sys.stdout.write(text)
    return 0


# --- self-test ---------------------------------------------------------------

UNICODE_DATA = "\n".join([
    "0041;LATIN CAPITAL LETTER A;Lu;0;L;;;;;N;;;;0061;",
    "0061;LATIN SMALL LETTER A;Ll;0;L;;;;;N;;;0041;;0041",
    "004B;LATIN CAPITAL LETTER K;Lu;0;L;;;;;N;;;;006B;",
    "006B;LATIN SMALL LETTER K;Ll;0;L;;;;;N;;;004B;;004B",
    "00DF;LATIN SMALL LETTER SHARP S;Ll;0;L;;;;;N;;;;;",
    "212A;KELVIN SIGN;Lu;0;L;004B;;;;N;DEGREES KELVIN;;;006B;",
    "1E9E;LATIN CAPITAL LETTER SHARP S;Lu;0;L;;;;;N;;;;00DF;",
    "4E00;<CJK Ideograph, First>;Lo;0;L;;;;;N;;;;;",
    "4E02;<CJK Ideograph, Last>;Lo;0;L;;;;;N;;;;;",
    "",
])
BLOCKS = "# comment\n\n0000..007F; Basic Latin\n0080..00FF; Latin-1 Supplement\n0370..03FF; Greek and Coptic\n"


def _raises(fragment, fn, *args):
    try:
        fn(*args)
    except RecordError as e:
        assert fragment in str(e), "%r not in %r" % (fragment, str(e))
        return
    raise AssertionError("no error, wanted %r" % fragment)


def _fixture(tmp):
    root = os.path.join(tmp, "corpus")
    entries = []
    for artefact_id, name, text in ((UNICODE_DATA_ID, "UnicodeData.txt", UNICODE_DATA), (BLOCKS_ID, "Blocks.txt", BLOCKS)):
        os.makedirs(os.path.join(root, artefact_id))
        path = os.path.join(root, artefact_id, name)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)
        entries.append({"id": artefact_id, "url": "https://example.invalid/" + name, "version": "1", "access": "direct",
                        "sha256": fetch.sha256_file(path), "licence_stated": "x", "licence_verdict": "redistributable",
                        "kind": "unicode data"})
    return root, {"artefacts": entries, "references": []}


def _self_test(tmp):
    categories, lower, upper = parse_unicode_data(UNICODE_DATA)
    assert categories[0x41] == "Lu" and categories[0x4E01] == "Lo" and 0x4E03 not in categories
    assert lower[0x41] == 0x61 and upper[0x61] == 0x41 and 0xDF not in lower and 0xDF not in upper

    runs = category_runs(categories)
    assert runs[0] == (0, 0x40, "Cn") and runs[1] == (0x41, 0x41, "Lu") and (0x4E00, 0x4E02, "Lo") in runs
    assert runs[-1] == (0x4E03, LAST_CODEPOINT, "Cn")
    assert all(a[1] + 1 == b[0] and a[2] != b[2] for a, b in zip(runs, runs[1:]))

    # the k set is reached from each of its members; U+00DF and U+1E9E are kept apart
    pairs = case_variant_pairs(lower, upper)
    assert pairs == sorted(pairs)
    for a, b in ((0x41, 0x61), (0x4B, 0x6B), (0x4B, 0x212A), (0x6B, 0x212A), (0x212A, 0x4B), (0x212A, 0x6B)):
        assert (a, b) in pairs, (a, b)
    assert not any(0xDF in pair or 0x1E9E in pair for pair in pairs)

    assert parse_blocks(BLOCKS) == [("BasicLatin", 0, 0x7F), ("Latin-1Supplement", 0x80, 0xFF), ("GreekandCoptic", 0x370, 0x3FF)]
    _raises("Blocks.txt:1:", parse_blocks, "0000-007F; Basic Latin\n")
    _raises("UnicodeData.txt:1: expected 15 fields", parse_unicode_data, "0041;A\n")
    _raises("without a First>", parse_unicode_data, "4E02;<CJK Ideograph, Last>;Lo;0;L;;;;;N;;;;;\n")

    root, manifest = _fixture(tmp)
    text = generate(root, manifest)
    assert text == generate(root, manifest) == render(UNICODE_DATA, BLOCKS)
    assert text.startswith("// Generated by tools/unicode/generate.py")
    assert '    (0x0041, 0x0041, *b"Lu"),\n' in text and '    ("PrivateUse", 0xF0000, 0xFFFFF),\n' in text
    assert "    (0x004B, 0x212A),\n" in text and text.endswith("];\n")

    # a file with one changed byte is refused, naming the pin
    with open(os.path.join(root, BLOCKS_ID, "Blocks.txt"), "w", encoding="utf-8") as f:
        f.write(BLOCKS.replace("007F", "007E"))
    _raises("ucd-blocks-6.0.0/Blocks.txt: SHA-256", generate, root, manifest)
    _raises("not in the manifest", generate, root, dict(manifest, artefacts=manifest["artefacts"][:1]))

    # command line
    saved = os.environ.pop("NOTAR_CORPUS", None)
    try:
        with contextlib.redirect_stderr(io.StringIO()):
            assert main([]) == 2 and main(["--bogus"]) == 2
    finally:
        if saved is not None:
            os.environ["NOTAR_CORPUS"] = saved


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        _self_test(tmp)
    print("self-test ok")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
