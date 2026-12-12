#!/usr/bin/env python3
"""Record Saxon-HE's result for every XPath expression of a list.

Usage: expressions.py [--corpus DIR] [--list FILE] [--out FILE] [--reference ID]
       expressions.py --self-test

FILE for --list (default: expressions.tsv beside this script) holds `id<TAB>expression` rows
and `#` comment lines. Each expression is evaluated by its own Saxon-HE JVM inside the
container that the reference ID (default: saxon-he-12.9) of ../corpus/manifest.json pins by
image digest, with that reference's jars mounted read-only and no network. --out (default:
<corpus>/expectations/<ID up to its first '-'>-expressions.json) receives the Saxon version and
one record per row: its items, each a string value and a primitive type, or the error code and
message. Nothing is written unless every row was evaluated. Exit status: 0 recorded,
1 failure, 2 usage error.
"""
import argparse
import contextlib
import io
import json
import os
import re
import shlex
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "..", "corpus"))
import fetch  # noqa: E402
import saxon  # noqa: E402
from saxon import RecordError, _raises  # noqa: E402

FORMAT_VERSION = "1.0"
DEFAULT_LIST = os.path.join(HERE, "expressions.tsv")
DRIVER_NAME = "PhoxtrotExpressions.java"
DRIVER = os.path.join(HERE, DRIVER_NAME)
ID_RE = re.compile(r"^[A-Za-z0-9._-]+$")
# A recording must reproduce byte for byte.
CLOCK_RE = re.compile(r"current-date|current-time|current-dateTime|implicit-timezone")
# The message keeps its trailing whitespace: Saxon prints it that way and a comparison is exact.
ERROR_LINE_RE = re.compile(r"^ +([A-Z]+[0-9]{4}) +(.*)$")
# Derived types report their primitive type; integer is tested before decimal.
PRIMITIVES = ["untypedAtomic", "string", "boolean", "integer", "decimal", "float", "double", "duration",
              "dateTime", "time", "date", "gYearMonth", "gYear", "gMonthDay", "gDay", "gMonth", "hexBinary",
              "base64Binary", "anyURI", "QName", "NOTATION"]


# --- list ------------------------------------------------------------------------


def parse_list(text, name="list"):
    """[(id, expression)] of a list text; a malformed row is refused naming its line."""
    rows, seen = [], set()
    for number, line in enumerate(text.splitlines(), 1):
        if line.startswith("#"):
            continue
        where = "%s:%d" % (name, number)
        if line.count("\t") != 1:
            raise RecordError("%s: expected id<TAB>expression, found %d tabs" % (where, line.count("\t")))
        row_id, expression = line.split("\t")
        if not ID_RE.match(row_id):
            raise RecordError("%s: id %r is not [A-Za-z0-9._-]+" % (where, row_id))
        if row_id in seen:
            raise RecordError("%s: duplicate id %s" % (where, row_id))
        if not expression.strip():
            raise RecordError("%s: empty expression for %s" % (where, row_id))
        if CLOCK_RE.search(expression):
            raise RecordError("%s: %s depends on the clock or time zone" % (where, row_id))
        seen.add(row_id)
        rows.append((row_id, expression))
    return rows


def query(expression):
    """An XQuery returning [[string value, primitive type], ...] for every value the expression yields."""
    chain = " else ".join('if ($r instance of xs:%s) then "%s"' % (t, t) for t in PRIMITIVES)
    return "array { for $r in (%s) return [string($r), %s else \"other\"] }\n" % (expression, chain)


# --- container -------------------------------------------------------------------


def run_rows(image, jars, stage, out):
    """Evaluate stage/q/*.xq one JVM each; leaves NNNNN.out, .err and .rc in out."""
    java = " ".join(shlex.quote(a) for a in saxon.java_command(jars))
    script = ('for q in /w/q/*.xq; do n=$(basename "$q" .xq); %s net.sf.saxon.Query "!method=json" "-q:$q" '
              '>"/out/$n.out" 2>"/out/$n.err"; echo $? >"/out/$n.rc"; done' % java)
    done = saxon.container(image, jars, [(stage, "/w", "ro"), (out, "/out", "rw")], ["sh", "-c", script])
    if done.returncode != 0:
        raise RecordError("container exited %d: %s" % (done.returncode, done.stderr.strip()[:300]))


def resolve_references(expression):
    """expression with each numeric character reference replaced by its character: XQuery resolves them in
    a string literal, XPath does not. A reference that names no character stays as written."""
    def character(found):
        code = int(found.group(1), 16) if found.group(1) else int(found.group(2))
        return chr(code) if code <= 0x10FFFF and not 0xD800 <= code <= 0xDFFF else found.group(0)

    return re.sub(r"&#(?:x([0-9A-Fa-f]+)|([0-9]+));", character, expression)


def run_phoxtrot(image, jars, stage, out):
    """Evaluate stage/q/*.xq in one phoxtrot JVM; leaves NNNNN.out, .err and .rc in out."""
    mounts = [(os.path.join(stage, "q"), "/w/q", "ro"), (out, "/out", "rw"), (DRIVER, "/w/driver/" + DRIVER_NAME, "ro")]
    done = saxon.container(image, jars, mounts, saxon.java_command(jars) + ["/w/driver/" + DRIVER_NAME])
    if done.returncode != 0:
        raise RecordError("container exited %d: %s" % (done.returncode, done.stderr.strip()[:300]))


def phoxtrot_version(image, jars):
    done = saxon.container(image, jars, [(DRIVER, "/w/driver/" + DRIVER_NAME, "ro")],
                           saxon.java_command(jars) + ["/w/driver/" + DRIVER_NAME, "--version"])
    lines = [line for line in done.stdout.splitlines() if line.startswith("phoxtrot ")]
    if done.returncode != 0 or not lines:
        raise RecordError("phoxtrot version unavailable (exit %d): %s" % (done.returncode, done.stderr.strip()[:300]))
    return lines[0]


def row_result(row_id, out, number, engine="Saxon"):
    """{"items": [...]} or {"error": {...}} from the files one JVM left."""
    def read(suffix):
        path = os.path.join(out, "%05d.%s" % (number, suffix))
        if not os.path.isfile(path):
            raise RecordError("%s: the container left no %s" % (row_id, os.path.basename(path)))
        with open(path, encoding="utf-8") as f:
            return f.read()

    status = int(read("rc"))
    stderr = read("err")
    if status != 0:
        for line in stderr.splitlines():
            found = ERROR_LINE_RE.match(line)
            if found and not found.group(1).startswith("SXWN"):
                return {"error": {"code": found.group(1), "message": found.group(2)}}
        raise RecordError("%s: %s exited %d without an error code: %s"
                          % (row_id, engine, status, (stderr.strip().splitlines() or [""])[0]))
    try:
        pairs = json.loads(read("out"))
        return {"items": [{"value": value, "type": kind} for value, kind in pairs]}
    except (ValueError, TypeError) as e:
        raise RecordError("%s: unreadable %s output: %s" % (row_id, engine, e)) from None


def record(root, manifest, manifest_sha256, rows, out_path, reference_id=saxon.REFERENCE_ID, engine="saxon"):
    """Evaluate rows with the engine (saxon or phoxtrot) of the reference's classpath and write out_path
    atomically; returns (rows, item rows, error rows)."""
    image, jars = saxon.reference(manifest, root, reference_id)
    saxon.ensure_image(image)
    if engine == "phoxtrot":
        label, run, version = "phoxtrot", run_phoxtrot, phoxtrot_version(image, jars)
    else:
        label, run, version = "Saxon", run_rows, saxon.saxon_version(image, jars)
    with tempfile.TemporaryDirectory() as tmp:
        stage, out = os.path.join(tmp, "stage"), os.path.join(tmp, "out")
        os.makedirs(os.path.join(stage, "q"))
        os.makedirs(out)
        for number, (_, expression) in enumerate(rows):
            with open(os.path.join(stage, "q", "%05d.xq" % number), "w", encoding="utf-8") as f:
                f.write(query(resolve_references(expression) if engine == "phoxtrot" else expression))
        run(image, jars, stage, out)
        results = [dict(id=row_id, expression=expression, **row_result(row_id, out, number, label))
                   for number, (row_id, expression) in enumerate(rows)]
    text = json.dumps({"format_version": FORMAT_VERSION, "manifest_sha256": manifest_sha256, "image": image,
                       "saxon_version": version, "rows": results}, indent=2, ensure_ascii=False) + "\n"
    part = out_path + ".part"
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    try:
        with open(part, "w", encoding="utf-8") as f:
            f.write(text)
        os.replace(part, out_path)
    except BaseException:
        if os.path.exists(part):
            os.remove(part)
        raise
    errors = sum("error" in r for r in results)
    return len(results), len(results) - errors, errors


# --- command line ------------------------------------------------------------------


def main(argv):
    parser = argparse.ArgumentParser(prog="expressions.py", description="Record Saxon-HE's result per expression.")
    parser.add_argument("--corpus", help="fetched corpus (default: $NOTAR_CORPUS)")
    parser.add_argument("--list", default=DEFAULT_LIST, help="id<TAB>expression rows (default: expressions.tsv)")
    parser.add_argument("--out", help="expectation file (default: <corpus>/expectations/<reference>-expressions.json)")
    parser.add_argument("--reference", default=saxon.REFERENCE_ID, help="manifest reference whose Saxon evaluates")
    parser.add_argument("--engine", choices=["saxon", "phoxtrot"], default="saxon",
                        help="evaluate with the Saxon or the phoxtrot of the reference's classpath (default: saxon)")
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
    name = args.engine if args.engine == "phoxtrot" else args.reference.split("-")[0]
    out = args.out or os.path.join(root, "expectations", "%s-expressions.json" % name)
    try:
        with open(args.list, encoding="utf-8") as f:
            rows = parse_list(f.read(), args.list)
        manifest = fetch.load_manifest(fetch.MANIFEST)
        counts = record(root, manifest, fetch.manifest_sha256(), rows, out, args.reference, args.engine)
    except (RecordError, OSError, ValueError) as e:
        print("error: %s" % e, file=sys.stderr)
        return 1
    print("%d rows, %d with items, %d with errors" % counts)
    return 0


# --- self-test ---------------------------------------------------------------

IMAGE = "example.invalid/jre@sha256:" + "a" * 64


def _fixture(tmp):
    root = os.path.join(tmp, "corpus")
    os.makedirs(os.path.join(root, "jar"))
    jar = os.path.join(root, "jar", "saxon.jar")
    with open(jar, "wb") as f:
        f.write(b"jar")
    entry = {"id": "jar", "url": "https://example.invalid/saxon.jar", "version": "1", "access": "direct",
             "sha256": fetch.sha256_file(jar), "licence_stated": "x", "licence_verdict": "fetch only",
             "kind": "reference tool"}
    return root, {"artefacts": [entry], "references": [{"id": "saxon-he-12.9", "image": IMAGE, "jar": "jar"}]}


class _Stub:
    """Stands in for the container: row N gets canned (status, stdout, stderr) files."""

    def __init__(self, canned):
        self.canned, self.queries = canned, []

    def __call__(self, image, jars, stage, out):
        for number, (status, stdout, stderr) in enumerate(self.canned):
            with open(os.path.join(stage, "q", "%05d.xq" % number), encoding="utf-8") as f:
                self.queries.append(f.read())
            for suffix, data in (("out", stdout), ("err", stderr), ("rc", "%d\n" % status)):
                with open(os.path.join(out, "%05d.%s" % (number, suffix)), "w", encoding="utf-8") as f:
                    f.write(data)


def _stubbed(stub, fn):
    """fn() with stub in place of either container, no image check, the jar's name as Saxon version and
    `phoxtrot 0.5.1` as the other engine's."""
    global run_rows, run_phoxtrot, phoxtrot_version
    saved = saxon.ensure_image, saxon.saxon_version, run_rows, run_phoxtrot, phoxtrot_version
    saxon.ensure_image, run_rows, run_phoxtrot = lambda image: None, stub, stub
    saxon.saxon_version = lambda image, jars: "SAXON of " + os.path.basename(jars[0])
    phoxtrot_version = lambda image, jars: "phoxtrot 0.5.1"
    try:
        return fn()
    finally:
        saxon.ensure_image, saxon.saxon_version, run_rows, run_phoxtrot, phoxtrot_version = saved


def _record(root, manifest, rows, out_path, stub, *reference_id):
    return _stubbed(stub, lambda: record(root, manifest, "b" * 64, rows, out_path, *reference_id))


def _two_references(tmp, root, manifest):
    """A second reference with its own image and jar, selected by id on the command line."""
    other = os.path.join(root, "jar2", "other.jar")
    os.makedirs(os.path.dirname(other))
    with open(other, "wb") as f:
        f.write(b"jar2")
    image = "example.invalid/jre@sha256:" + "c" * 64
    two = {"artefacts": manifest["artefacts"] + [dict(manifest["artefacts"][0], id="jar2",
                                                      url="https://example.invalid/other.jar",
                                                      sha256=fetch.sha256_file(other))],
           "references": manifest["references"] + [{"id": "mustang-9", "image": image, "jar": "jar2"}]}
    lst = os.path.join(tmp, "one.tsv")
    with open(lst, "w") as f:
        f.write("a\t1\n")
    saved = fetch.load_manifest
    fetch.load_manifest = lambda path: two
    try:
        for argv, name, want_image, jar in (
                (["--reference", "mustang-9"], "mustang-expressions.json", image, "other.jar"),
                ([], "saxon-expressions.json", IMAGE, "saxon.jar")):
            stub = _Stub([(0, '[["1","integer"]]', "")])
            with contextlib.redirect_stdout(io.StringIO()):
                assert _stubbed(stub, lambda: main(["--corpus", root, "--list", lst] + argv)) == 0, argv
            with open(os.path.join(root, "expectations", name), encoding="utf-8") as f:
                doc = json.load(f)
            assert (doc["image"], doc["saxon_version"]) == (want_image, "SAXON of " + jar), doc
        with contextlib.redirect_stderr(io.StringIO()) as err:
            stub = _Stub([])
            assert _stubbed(stub, lambda: main(["--corpus", root, "--list", lst, "--reference", "nope-1"])) == 1
        assert "nope-1" in err.getvalue() and not stub.queries, err.getvalue()
        assert sorted(os.listdir(os.path.join(root, "expectations"))) == ["mustang-expressions.json",
                                                                         "saxon-expressions.json"]
    finally:
        fetch.load_manifest = saved


def _phoxtrot(tmp, root, manifest):
    """The phoxtrot engine: character references resolved, its own table beside Saxon's, its own failures."""
    assert resolve_references("'a&#xE9;&#x1F600;&#10;&#9 &#xD800; &#X41; &#x110000;'") == \
        "'aé\U0001f600\n&#9 &#xD800; &#X41; &#x110000;'"
    rows = [("ref", "'&#xE9;&#x1F600;&#9'"), ("err", "1 div 0")]
    canned = [(0, '[["é","string"]]', ""), (2, "", "  FOAR0001 Division by zero\n")]
    stub, a = _Stub(canned), os.path.join(tmp, "x.json")
    assert _stubbed(stub, lambda: record(root, manifest, "b" * 64, rows, a, saxon.REFERENCE_ID, "phoxtrot")) == (2, 1, 1)
    assert stub.queries[0] == query("'é\U0001f600&#9'"), stub.queries[0]
    with open(a, encoding="utf-8") as f:
        doc = json.load(f)
    assert doc["saxon_version"] == "phoxtrot 0.5.1" and doc["image"] == IMAGE, doc
    assert doc["rows"][1]["error"] == {"code": "FOAR0001", "message": "Division by zero"}, doc["rows"][1]
    # the saxon engine leaves the staged query and the table as they were
    stub, b, c = _Stub(canned), os.path.join(tmp, "y.json"), os.path.join(tmp, "z.json")
    _stubbed(stub, lambda: record(root, manifest, "b" * 64, rows, b, saxon.REFERENCE_ID, "saxon"))
    _record(root, manifest, rows, c, _Stub(canned))
    with open(b, "rb") as fb, open(c, "rb") as fc:
        assert fb.read() == fc.read()
    assert stub.queries[0] == query(rows[0][1])
    # a Java failure that is no XPath error names the row and writes nothing
    d = os.path.join(tmp, "d.json")
    _raises("ref: phoxtrot exited 1 without an error code: java.lang.StackOverflowError", _stubbed,
            _Stub([(1, "", "java.lang.StackOverflowError: \n")]),
            lambda: record(root, manifest, "b" * 64, rows[:1], d, saxon.REFERENCE_ID, "phoxtrot"))
    assert not os.path.exists(d) and not os.path.exists(d + ".part")

    # command line: the default name beside Saxon's table, an unknown engine is a usage error
    lst = os.path.join(tmp, "p.tsv")
    with open(lst, "w") as f:
        f.write("a\t1\n")
    saved = fetch.load_manifest
    fetch.load_manifest = lambda path: manifest
    try:
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            for argv in ([], ["--engine", "phoxtrot"]):
                stub = _Stub([(0, '[["1","integer"]]', "")])
                assert _stubbed(stub, lambda: main(["--corpus", root, "--list", lst] + argv)) == 0
            assert main(["--corpus", root, "--list", lst, "--engine", "nope"]) == 2
    finally:
        fetch.load_manifest = saved
    assert sorted(os.listdir(os.path.join(root, "expectations"))) == ["mustang-expressions.json",
                                                                     "phoxtrot-expressions.json",
                                                                     "saxon-expressions.json"]
    with open(os.path.join(root, "expectations", "phoxtrot-expressions.json"), encoding="utf-8") as f:
        assert json.load(f)["saxon_version"] == "phoxtrot 0.5.1"

    # the container: the driver file read-only, named after the classpath
    seen = []
    saved = saxon._docker
    saxon._docker = lambda args, image: seen.append(args) or subprocess.CompletedProcess(args, 0, "log\nphoxtrot 0.5.1\n", "")
    jar = os.path.join(root, "jar", "saxon.jar")
    try:
        run_phoxtrot(IMAGE, [jar], "/s", "/o")
        assert phoxtrot_version(IMAGE, [jar]) == "phoxtrot 0.5.1"
    finally:
        saxon._docker = saved
    run, version = seen
    assert run[-1] == "/w/driver/PhoxtrotExpressions.java" and run.index("-cp") < len(run) - 1, run
    assert "type=bind,src=/s/q,dst=/w/q,readonly" in run and "type=bind,src=/o,dst=/out" in run, run
    assert "type=bind,src=%s,dst=/w/driver/PhoxtrotExpressions.java,readonly" % DRIVER in run, run
    assert version[-2:] == ["/w/driver/PhoxtrotExpressions.java", "--version"], version


def _self_test(tmp):
    root, manifest = _fixture(tmp)

    # list validation names the line
    assert parse_list("# c\na\t1 + 1\nb.2-x\t()\n", "l") == [("a", "1 + 1"), ("b.2-x", "()")]
    for text, fragment in (("a 1\n", "l:1:"), ("# c\na\tb\tc\n", "l:2:"), ("a\t1\na\t2\n", "l:2: duplicate id a"),
                           ("a\tcurrent-date()\n", "l:1:"), ("a\timplicit-timezone()\n", "l:1:"),
                           ("a b\t1\n", "l:1:"), ("a\t \n", "l:1:")):
        _raises(fragment, parse_list, text, "l")

    # the query names every primitive type, integer before decimal
    q = query("1 div 3")
    assert q.startswith("array { for $r in (1 div 3) return [string($r), if ($r instance of xs:untypedAtomic)")
    assert q.index("xs:integer") < q.index("xs:decimal") and q.endswith('else "other"] }\n')

    # result mapping
    rows = [("item", "1 div 4"), ("empty", "()"), ("odd", "'x'"), ("err", "1 div 0"), ("warn", "xs:int('q')")]
    canned = [(0, '[["0.25","decimal"]]\n', ""), (0, "[]\n", ""), (0, '[["a\\\\c\\nzé","string"]]\n', ""),
              (2, "null\n", "Error on line 1\n  FOAR0001  Integer division by zero\n"),
              (2, "null\n", "  SXWN9000  a warning\n  FORG0001  Invalid integer value: \n  more\n")]
    stub, a, b = _Stub(canned), os.path.join(tmp, "a.json"), os.path.join(tmp, "b.json")
    assert _record(root, manifest, rows, a, stub) == (5, 3, 2)
    assert len(stub.queries) == 5 and stub.queries[0] == query("1 div 4")
    _record(root, manifest, rows, b, _Stub(canned))
    with open(a, "rb") as fa, open(b, "rb") as fb:
        assert fa.read() == fb.read(), "two recordings differ"
    with open(a, encoding="utf-8") as f:
        doc = json.load(f)
    assert list(doc) == ["format_version", "manifest_sha256", "image", "saxon_version", "rows"], list(doc)
    assert doc["saxon_version"] == "SAXON of saxon.jar", doc["saxon_version"]
    _two_references(tmp, root, manifest)
    _phoxtrot(tmp, root, manifest)
    assert (doc["format_version"], doc["manifest_sha256"], doc["image"]) == ("1.0", "b" * 64, IMAGE)
    assert [r["id"] for r in doc["rows"]] == [r[0] for r in rows]
    assert doc["rows"][0] == {"id": "item", "expression": "1 div 4", "items": [{"value": "0.25", "type": "decimal"}]}
    assert doc["rows"][1]["items"] == []
    assert doc["rows"][2]["items"] == [{"value": "a\\c\nzé", "type": "string"}]
    assert doc["rows"][3]["error"] == {"code": "FOAR0001", "message": "Integer division by zero"}
    assert doc["rows"][4]["error"] == {"code": "FORG0001", "message": "Invalid integer value: "}
    assert not os.path.exists(a + ".part")

    # a failure without an error code, unreadable output or a container failure writes nothing
    c = os.path.join(tmp, "c.json")
    _raises("nocode: Saxon exited 1 without an error code: Exception in thread", _record, root, manifest, [("nocode", "1")], c,
            _Stub([(1, "", "Exception in thread main\n")]))
    _raises("unreadable", _record, root, manifest, [("bad", "1")], c, _Stub([(0, "not json", "")]))

    def broken(image, jars, stage, out):
        raise RecordError("container exited 125: boom")

    _raises("boom", _record, root, manifest, rows, c, broken)
    assert not os.path.exists(c) and not os.path.exists(c + ".part")

    # a failed run leaves an earlier recording as it was
    with open(a, "rb") as f:
        before = f.read()
    _raises("nocode", _record, root, manifest, [("nocode", "1")], a, _Stub([(1, "", "x\n")]))
    with open(a, "rb") as f:
        assert f.read() == before

    # inputs: a tampered jar, no reference
    with open(os.path.join(root, "jar", "saxon.jar"), "wb") as f:
        f.write(b"jaR")
    _raises("jar", _record, root, manifest, rows, c, _Stub(canned))
    _raises("saxon-he-12.9", _record, root, dict(manifest, references=[]), rows, c, _Stub(canned))
    assert not os.path.exists(c) and not os.path.exists(c + ".part")

    # command line: an unset root is a usage error, a bad list row and a missing docker exit 1 with no output
    lst = os.path.join(tmp, "list.tsv")
    with open(lst, "w") as f:
        f.write("a\t1\nb 2\n")
    saved = os.environ.pop("NOTAR_CORPUS", None)
    try:
        with contextlib.redirect_stderr(io.StringIO()) as err:
            assert main([]) == 2 and main(["--bogus"]) == 2
            assert main(["--corpus", root, "--list", lst, "--out", c]) == 1
        assert "list.tsv:2:" in err.getvalue(), err.getvalue()
    finally:
        if saved is not None:
            os.environ["NOTAR_CORPUS"] = saved
    assert not os.path.exists(c) and not os.path.exists(c + ".part")
    _raises("example.invalid/jre@sha256:", _record_without_docker, tmp, root, manifest)


def _record_without_docker(tmp, root, manifest):
    with open(os.path.join(root, "jar", "saxon.jar"), "wb") as f:
        f.write(b"jar")
    saved_path = os.environ["PATH"]
    os.environ["PATH"] = os.path.join(tmp, "no-docker")
    try:
        record(root, manifest, "b" * 64, [("a", "1")], os.path.join(tmp, "d.json"))
    finally:
        os.environ["PATH"] = saved_path


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        _self_test(tmp)
    print("self-test ok")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
