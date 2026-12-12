#!/usr/bin/env python3
"""Record what the Mustang validator says about every XML sample.

Usage: mustang.py [--corpus DIR] [--out DIR] [--documents DIR [--claiming PACKS]]
                    [--release ID]
       mustang.py --self-test

DIR for --corpus is the fetched corpus (default: $NOTAR_CORPUS). The Mustang command-line jar of
../corpus/manifest.json validates every XML file of the sample corpus and every example of the
ZUGFeRD archive, with its default options and one JVM per file, the files dealt over half the logical CPUs (at most 16)
containers that run at once, inside the container the manifest
pins by image digest, with the documents mounted read-only and no network. --out (default:
<corpus>/expectations) receives mustang/<document key>.json: the verdict, the profile or null, and
per message its rule, severity, location and message type. Every input is verified against the
manifest before a container starts, and mustang/ is replaced only after every report was read.
Exit status: 0 recorded, 1 failure, 2 usage error.

--documents DIR replaces the samples by DIR's *.xml files, keyed <name of DIR>/<path below DIR>,
and only mustang/<name of DIR>/ is replaced. --out then defaults to <corpus>/expectations/documents,
and <corpus>/expectations itself is refused: its mustang/ holds the sample recordings.

--release ID records the sample corpora bound to the reference ID (entries of kind `release sample
corpus` whose `reference` is ID), keyed <entry id>/<member>, with that reference's jar and image. --out
then defaults to <corpus>/expectations/releases/<ID> and <corpus>/expectations is refused. A run
without --release leaves those entries out. With --documents, --release records DIR with that
reference's jar and image into <corpus>/expectations/releases/<ID>/documents by default; the corpus
recordings and releases/<ID> themselves are refused as --out.

A recording made through --documents also holds document_sha256, the SHA-256 of the document's bytes.
--claiming PACKS (comma separated, with --documents) keeps the files whose entry in index.json beside
DIR claims one of the packs.
"""
import concurrent.futures
import contextlib
import io
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "..", "corpus"))
sys.path.insert(0, os.path.join(HERE, "..", "construct-inventory"))
import fetch  # noqa: E402
import inventory  # noqa: E402
import saxon  # noqa: E402
from saxon import RecordError, _raises  # noqa: E402

REFERENCE_ID = "mustang-2.26.0"
FERD_ID = "facturx-zugferd-2.5.2"
RELEASE_KIND = "release sample corpus"
MAIN_CLASS = "org.mustangproject.commandline.Main"
REPORT_RE = re.compile(r"<validation[\s>].*</validation>", re.S)
# Mustang appends the assert id to a Schematron message; a schema message names its code and position.
ASSERT_ID_RE = re.compile(r" \[ID ([^\]]*)\]")
SCHEMA_CODE_RE = re.compile(r"\bcvc-[A-Za-z-]+(?:\.[A-Za-z0-9-]+)*")
POSITION_RE = re.compile(r"lineNumber: (-?\d+); columnNumber: (-?\d+)")


# --- inputs ------------------------------------------------------------------


def bound_samples(manifest):
    """Every sample corpus bound to a reference, each checked: kind `release sample corpus` and a
    reference that is one of the manifest's references."""
    entries = [e for e in manifest["artefacts"] if isinstance(e, dict)]
    references = {r.get("id") for r in manifest["references"] if isinstance(r, dict)}
    bound = [e for e in entries if "reference" in e or e.get("kind") == RELEASE_KIND]
    for entry in bound:
        if entry.get("kind") != RELEASE_KIND:
            raise RecordError("%s: names a reference, but its kind is %r, not %r"
                              % (entry["id"], entry.get("kind"), RELEASE_KIND))
        if entry.get("reference") not in references:
            raise RecordError("%s: reference %r is not a manifest reference" % (entry["id"], entry.get("reference")))
    return bound


def release_samples(manifest, release):
    """The sample corpora bound to the reference of that id."""
    found = [e for e in bound_samples(manifest) if e["reference"] == release]
    if not found:
        raise RecordError("%s: no sample corpus is bound to this reference" % release)
    return found


def samples(root, manifest, release=None):
    """(key, bytes) of every .xml of the sample corpus entries and of the FeRD examples, or with release
    of every .xml of the sample corpora bound to that reference."""
    if release is not None:
        selected = [(entry, ["**/*"]) for entry in release_samples(manifest, release)]
    else:
        selected = [(e, ["**/*"] if e.get("kind") == "sample corpus" else ["Examples/**/*"])
                    for e in manifest["artefacts"] if e.get("kind") == "sample corpus" or e["id"] == FERD_ID]
    for entry, globs in selected:
        for member, data in inventory.members(entry, globs, root):
            if member.lower().endswith(".xml"):
                yield saxon.check_key("%s/%s" % (entry["id"], member)), data


def check_version(manifest, root, jar):
    """Refuse a jar whose own version is not the one its manifest entry records."""
    # The jar's directory is named by its artefact id. `--action help` prints an unfilled placeholder.
    entry = saxon.artefact_file(manifest, root, os.path.basename(os.path.dirname(jar)))[0]
    try:
        with zipfile.ZipFile(jar) as z:
            text = z.read("META-INF/MANIFEST.MF").decode("utf-8", "replace")
    except (zipfile.BadZipFile, KeyError) as e:
        raise RecordError("%s: no jar manifest: %s" % (entry["id"], e)) from None
    found = re.search(r"^Implementation-Version: *(\S+)", text, re.M)
    if not found or found.group(1) != entry["version"]:
        raise RecordError("%s: the jar states version %s, the manifest records %s"
                          % (entry["id"], found.group(1) if found else "none", entry["version"]))


# --- container -----------------------------------------------------------------


def slices(names, count):
    """names dealt round-robin into at most count slices, none empty."""
    return [names[i::count] for i in range(min(count, len(names)))]


def slice_count():
    """Containers at once: half the logical CPUs, at most 16 (a JVM per file, one container per slice)."""
    return max(1, min(16, (os.cpu_count() or 2) // 2))


def run_mustang(image, jars, indir, out, count=None):
    """Validate every indir/NNNNN.xml in a JVM of its own, the files dealt over count containers (default
    slice_count()) that run at once; leaves NNNNN.out and .err in out. Mustang's exit status says whether
    the file is valid, so it is not read."""
    java = " ".join(shlex.quote(a) for a in saxon.java_command(jars))
    names = sorted(f[:-4] for f in os.listdir(indir) if f.endswith(".xml"))

    def run(chunk):
        script = ('for n in %s; do %s %s --action validate --source "/w/in/$n.xml" '
                  '>"/out/$n.out" 2>"/out/$n.err"; done; true' % (" ".join(chunk), java, MAIN_CLASS))
        return saxon.container(image, jars, [(indir, "/w/in", "ro"), (out, "/out", "rw")], ["sh", "-c", script])

    chunks = slices(names, count or slice_count())
    if chunks:
        with concurrent.futures.ThreadPoolExecutor(len(chunks)) as pool:
            for done in pool.map(run, chunks):
                if done.returncode != 0:
                    raise RecordError("container exited %d: %s" % (done.returncode, done.stderr.strip()[:300]))


# --- normalization ---------------------------------------------------------------


def normalize(stdout, key):
    """{verdict, profile, findings sorted} of the report on Mustang's standard output."""
    found = REPORT_RE.search(stdout)
    if not found:
        raise RecordError("%s: no <validation> element in Mustang's output" % key)
    try:
        report = ET.fromstring(found.group(0))
    except ET.ParseError as e:
        raise RecordError("%s: not a Mustang report: %s" % (key, e)) from None
    # The last summary in document order is the one over the whole file.
    status = [s.get("status") for s in report.iter("summary")]
    if not status or status[-1] not in ("valid", "invalid"):
        raise RecordError("%s: no summary status valid or invalid" % key)
    findings = []
    for messages in report.iter("messages"):
        for m in messages:
            text = "".join(m.itertext())
            ids, code, position = ASSERT_ID_RE.findall(text), SCHEMA_CODE_RE.search(text), POSITION_RE.search(text)
            findings.append({"rule": ids[-1] if ids else code.group(0) if code else "", "severity": m.tag,
                             "location": m.get("location") or ("%s:%s" % position.groups() if position else ""),
                             "type": m.get("type", "")})
    findings.sort(key=lambda f: (f["rule"], f["location"], f["severity"], f["type"]))
    return {"verdict": status[-1], "profile": report.findtext(".//info/profile"), "findings": findings}


# --- recording ---------------------------------------------------------------------


def record(root, manifest, out, manifest_sha256, documents=None, release=None, claiming=None):
    """Record every sample into out/mustang, the samples bound to the reference release with that
    reference's jar and image, or the *.xml files of the directory documents (those claiming one of the
    packs claiming, if given; with release, that reference's jar and image) into out/mustang/<its name>
    with each recording's document_sha256; returns (documents, valid, invalid)."""
    try:
        bound_samples(manifest)
        image, jars = saxon.reference(manifest, root, release or REFERENCE_ID)
        check_version(manifest, root, jars[0])
        docs = sorted(samples(root, manifest, release) if documents is None else saxon.directory_documents(documents, claiming))
    except inventory.InventoryError as e:
        raise RecordError(str(e)) from None
    if not docs:
        raise RecordError("%s: no *.xml documents to record" % (release or root if documents is None else documents))
    saxon.ensure_image(image)
    part = os.path.join(out, ".mustang.part")
    shutil.rmtree(part, ignore_errors=True)
    counts = {"valid": 0, "invalid": 0}
    try:
        with tempfile.TemporaryDirectory() as tmp:
            indir, reports = os.path.join(tmp, "in"), os.path.join(tmp, "out")
            os.makedirs(indir)
            os.makedirs(reports)
            for n, (_, data) in enumerate(docs):
                with open(os.path.join(indir, "%05d.xml" % n), "wb") as f:
                    f.write(data)
            run_mustang(image, jars, indir, reports)
            for n, (key, data) in enumerate(docs):
                name = os.path.join(reports, "%05d.out" % n)
                if not os.path.isfile(name):
                    raise RecordError("%s: the container left no %05d.out" % (key, n))
                with open(name, encoding="utf-8", errors="replace") as f:
                    result = normalize(f.read(), key)
                counts[result["verdict"]] += 1
                record_json = dict({"format_version": saxon.FORMAT_VERSION, "reference": "mustang", "document": key,
                                    "manifest_sha256": manifest_sha256}, **saxon.digest(documents, data), **result)
                path = os.path.join(part, saxon.check_key(key + ".json"))
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, "w", encoding="utf-8") as f:
                    f.write(json.dumps(record_json, indent=2, ensure_ascii=False) + "\n")
        if documents is None:
            saxon.publish(out, "mustang", part)
        else:
            saxon.publish_documents(out, "mustang", docs[0][0].split("/")[0], part)
    except BaseException:
        shutil.rmtree(part, ignore_errors=True)
        raise
    return len(docs), counts["valid"], counts["invalid"]


# --- command line ------------------------------------------------------------------


def main(argv):
    return saxon.documents_main(argv, "mustang.py", "Record the Mustang validator's reports.", record,
                                "%d documents: %d valid, %d invalid", self_test, releases=True)


# --- self-test ---------------------------------------------------------------


def _report(body, status="invalid", info="<info><version>2</version><profile>urn:factur-x.eu:1p0:minimum</profile>"
            '<validator version="2.26.0"/><duration unit="ms">479</duration></info>'):
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n\n<validation filename="00000.xml" datetime="2026-12-08 14:14:22">\n'
        "  <xml>%s%s<summary status=\"%s\"/></xml>\n  <messages></messages>\n  <summary status=\"%s\"/>\n</validation>\n"
        % (info, body, status, status)
    )


def _refusal(message):
    """A report of a file Mustang does not read: no xml part, the message beside the summary."""
    return ('<?xml version="1.0" encoding="UTF-8"?>\n\n<validation filename="00000.xml" datetime="2026-12-08 14:14:22">\n'
            '  <messages>\n    %s \n  </messages>\n  <summary status="invalid"/>\n</validation>\n' % message)


# Listed out of sorted order: a schema message (line and column only in the text), a Schematron
# failed assert, a notice of the XRechnung rules and an arithmetic warning.
FINDINGS = _report(
    "<messages>"
    '<error type="18">schema validation fails:org.xml.sax.SAXParseException; lineNumber: 93; columnNumber: 18; '
    "cvc-complex-type.2.4.a: Invalid content was found.</error>"
    '<notice type="27" location="/*:Invoice[1]/*:Note[1]" criterion="x">[BR-DE-21]-secret text [ID BR-DE-21] '
    "from /xslt/x.xslt)</notice>"
    '<warning type="10">The calculated total differs, secret sum</warning>'
    '<error type="4" location="/*:Invoice[1]" criterion="y">[BR-CO-15]-secret text [ID BR-CO-15] from '
    "/xslt/y.xslt)</error>"
    "</messages>")
VALID = _report("", "valid")
NO_PROFILE = _report("", "valid", "")
# What Mustang prints for a DOCTYPE or a file that is not well-formed, a short file and another root.
UNREADABLE = _refusal('<exception type="8">File does not look like PDF nor XML (contains neither %PDF nor &lt;?xml)'
                      "</exception>")
TOO_SMALL = _refusal('<error type="5">File too small</error>')
OTHER_ROOT = _report('<messages><error type="3">Unsupported root element</error></messages>', info="")


IMAGE = "example.invalid/jre@sha256:" + "a" * 64
RELEASE_IMAGE = "example.invalid/jre@sha256:" + "c" * 64
HASH = "b" * 64
FERD_KEY = "facturx-zugferd-2.5.2/Examples/1. BASIC WL/a b.xml"


def _jar(path, version):
    saxon._zip(path, {"META-INF/MANIFEST.MF": "Manifest-Version: 1.0\r\nImplementation-Version: %s\r\n" % version})


def _checkout(root, name, files, kind, **fields):
    """A git checkout of files below root/name and its manifest entry (path_in_repo res/)."""
    checkout = os.path.join(root, name)
    for member, text in files.items():
        os.makedirs(os.path.dirname(os.path.join(checkout, member)), exist_ok=True)
        with open(os.path.join(checkout, member), "w") as f:
            f.write(text)
    for args in (["init", "-q"], ["add", "-A"]):
        subprocess.run(["git", "-C", checkout] + args, check=True, capture_output=True)
    return dict({"id": name, "kind": kind, "access": "git-commit", "path_in_repo": "res/",
                 "sha256": fetch.tree_hash(os.path.join(checkout, "res"))}, **fields)


def _fixture(tmp, jar_version="2.26.0", release_jar_version="2.20.0"):
    """A corpus root and manifest: a sample checkout, the FeRD archive, the validator jar, and a second jar
    with a checkout of release samples bound to its reference."""
    root = os.path.join(tmp, "corpus")
    os.makedirs(root)
    samples_entry = _checkout(root, "samples", {"res/UP.XML": "<up/>", "res/sub/a.xml": "<a/>", "res/a.pdf": "%PDF",
                                                "out.xml": "<o/>"}, "sample corpus")
    release_entry = _checkout(root, "relsamples", {"res/RU.XML": "<ru/>", "res/sub/b.xml": "<rb/>", "res/b.pdf": "%PDF",
                                                   "out.xml": "<o/>"}, "release sample corpus", reference="mustang-2.20.0")
    for d in ("facturx-zugferd-2.5.2", "jar", "jar220"):
        os.makedirs(os.path.join(root, d))
    ferd = os.path.join(root, "facturx-zugferd-2.5.2", "ferd.zip")
    saxon._zip(ferd, {FERD_KEY.split("/", 1)[1]: "<f/>", "Examples/1. BASIC WL/a.pdf": "%PDF", "Schema/s.xml": "<s/>"})
    jars = []
    for d, name, jar_id, version, stated in (("jar", "mustang.jar", "jar", jar_version, "2.26.0"),
                                             ("jar220", "mustang220.jar", "jar220", release_jar_version, "2.20.0")):
        jar = os.path.join(root, d, name)
        _jar(jar, version)
        jars.append({"id": jar_id, "kind": "reference tool", "access": "direct", "version": stated,
                     "url": "https://example.invalid/" + name, "sha256": saxon._sha(jar)})
    artefacts = [
        samples_entry, release_entry,
        {"id": "facturx-zugferd-2.5.2", "kind": "rule artefact", "access": "form", "file": "ferd.zip",
         "sha256": saxon._sha(ferd)},
    ] + jars
    return root, {"artefacts": artefacts, "references": [{"id": "mustang-2.26.0", "image": IMAGE, "jar": "jar"},
                                                         {"id": "mustang-2.20.0", "image": RELEASE_IMAGE, "jar": "jar220"}]}


class _Stub:
    """Stands in for the container: a staged document's output is chosen by its content."""

    def __init__(self, reports=None):
        self.reports = reports or {b"<up/>": VALID, b"<a/>": FINDINGS, b"<f/>": VALID, b"<!DOCTYPE a><a/>": UNREADABLE,
                                   b"<ru/>": VALID, b"<rb/>": FINDINGS}
        self.calls = []

    def __call__(self, image, jars, indir, out):
        self.calls.append((image, os.path.basename(jars[0]), sorted(os.listdir(indir))))
        for name in os.listdir(indir):
            with open(os.path.join(indir, name), "rb") as f, open(os.path.join(out, name[:-3] + "out"), "w") as g:
                g.write(self.reports[f.read()])


def _stubbed(stub, fn):
    """fn() with stub in place of the container and no image check."""
    global run_mustang
    saved, saved_image = run_mustang, saxon.ensure_image
    run_mustang, saxon.ensure_image = stub, lambda image: None
    try:
        return fn()
    finally:
        run_mustang, saxon.ensure_image = saved, saved_image


def _record(root, manifest, out, stub, documents=None, release=None):
    return _stubbed(stub, lambda: record(root, manifest, out, HASH, documents, release))


def _self_test(tmp):
    one = normalize(FINDINGS, "docs/a.xml")
    assert list(one) == ["verdict", "profile", "findings"], list(one)
    assert (one["verdict"], one["profile"]) == ("invalid", "urn:factur-x.eu:1p0:minimum"), one
    assert one["findings"] == [
        {"rule": "", "severity": "warning", "location": "", "type": "10"},
        {"rule": "BR-CO-15", "severity": "error", "location": "/*:Invoice[1]", "type": "4"},
        {"rule": "BR-DE-21", "severity": "notice", "location": "/*:Invoice[1]/*:Note[1]", "type": "27"},
        {"rule": "cvc-complex-type.2.4.a", "severity": "error", "location": "93:18", "type": "18"},
    ], one["findings"]
    text = json.dumps(one)
    for leak in ("2026-12-08", "00000", "secret", "SAXParseException", "xslt"):
        assert leak not in text, leak
    # log lines around the report
    assert normalize("[main] INFO a <b>\n" + FINDINGS + "[main] ERROR after </x>\n", "docs/a.xml") == one
    assert normalize(VALID, "k") == {"verdict": "valid", "profile": "urn:factur-x.eu:1p0:minimum", "findings": []}
    assert normalize(NO_PROFILE, "k") == {"verdict": "valid", "profile": None, "findings": []}
    for report, finding in ((UNREADABLE, ("exception", "8")), (TOO_SMALL, ("error", "5")), (OTHER_ROOT, ("error", "3"))):
        got = normalize(report, "k")
        assert (got["verdict"], got["profile"]) == ("invalid", None), got
        assert got["findings"] == [{"rule": "", "severity": finding[0], "location": "", "type": finding[1]}], got
    _raises("docs/a.xml: no <validation>", normalize, "[main] ERROR java.lang.OutOfMemoryError\n", "docs/a.xml")
    _raises("docs/a.xml: no <validation>", normalize, "<validation><xml>", "docs/a.xml")
    _raises("docs/a.xml: not a Mustang report", normalize, "<validation><a></validation>", "docs/a.xml")
    _raises("docs/a.xml: no summary", normalize, "<validation></validation>", "docs/a.xml")
    _raises("docs/a.xml: no summary", normalize, VALID.replace('"valid"', '"maybe"'), "docs/a.xml")

    # a recording: every .xml of the sample corpus in either case and the FeRD examples, keys as they are
    root, manifest = _fixture(tmp)
    out_a, out_b = os.path.join(tmp, "a"), os.path.join(tmp, "b")
    stub = _Stub()
    assert _record(root, manifest, out_a, stub) == (3, 2, 1)
    assert stub.calls == [(IMAGE, "mustang.jar", ["00000.xml", "00001.xml", "00002.xml"])], stub.calls
    tree = saxon._tree(os.path.join(out_a, "mustang"))
    assert sorted(tree) == [FERD_KEY + ".json", "samples/UP.XML.json", "samples/sub/a.xml.json"], sorted(tree)
    doc = json.loads(tree["samples/sub/a.xml.json"])
    assert list(doc) == ["format_version", "reference", "document", "manifest_sha256", "verdict", "profile",
                         "findings"], list(doc)
    assert (doc["format_version"], doc["reference"], doc["document"], doc["manifest_sha256"]) == (
        "1.0", "mustang", "samples/sub/a.xml", HASH)
    assert doc["findings"] == one["findings"]
    assert tree["samples/sub/a.xml.json"].endswith(b"}\n")
    assert os.listdir(out_a) == ["mustang"], os.listdir(out_a)
    _record(root, manifest, out_b, _Stub())
    assert saxon._tree(out_a) == saxon._tree(out_b), "two recordings differ"

    # refused runs leave the recorded tree as it was
    marker = os.path.join(out_a, "mustang", "marker.txt")
    with open(marker, "w") as f:
        f.write("old")
    before = saxon._tree(out_a)
    silent = _Stub({b"<up/>": VALID, b"<a/>": "Exception in thread main\n", b"<f/>": VALID})
    _raises("samples/sub/a.xml: no <validation>", _record, root, manifest, out_a, silent)
    _raises("00000.out", _record, root, manifest, out_a, lambda *a: None)
    old_root, old_manifest = _fixture(os.path.join(tmp, "old"), "2.25.0")
    stub = _Stub()
    _raises("2.25.0", _record, old_root, old_manifest, out_a, stub)
    assert not stub.calls, "a sample ran on a jar of another version"
    for path in ("samples/res/sub/a.xml", "facturx-zugferd-2.5.2/ferd.zip", "jar/mustang.jar"):
        with open(os.path.join(root, path), "rb") as f:
            data = f.read()
        with open(os.path.join(root, path), "wb") as f:
            f.write(data[:-1] + bytes([data[-1] ^ 1]))
        stub = _Stub()
        _raises(path.split("/")[0], _record, root, manifest, out_a, stub)
        assert not stub.calls, path
        with open(os.path.join(root, path), "wb") as f:
            f.write(data)
    _raises("mustang-2.26.0", _record, root, dict(manifest, references=manifest["references"][1:]), out_a, _Stub())
    assert saxon._tree(out_a) == before, "a refused recording touched the tree"

    # --documents DIR replaces only mustang/<name of DIR>/
    extra = os.path.join(tmp, "extra")
    os.makedirs(extra)
    with open(os.path.join(extra, "d.xml"), "w") as f:
        f.write("<!DOCTYPE a><a/>")
    expectations = os.path.join(root, "expectations")
    _record(root, manifest, expectations, _Stub())
    corpus_tree = saxon._tree(os.path.join(expectations, "mustang"))
    documents = os.path.join(expectations, "documents")
    os.makedirs(os.path.join(documents, "mustang", "kept"))
    with open(os.path.join(documents, "mustang", "kept", "k.json"), "w") as f:
        f.write("{}")
    saved = fetch.load_manifest
    fetch.load_manifest = lambda path: manifest
    try:
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            assert _stubbed(_Stub(), lambda: main(["--corpus", root, "--documents", extra])) == 0
            assert _stubbed(_Stub(), lambda: main(["--corpus", root, "--out", out_b])) == 0
        assert printed.getvalue() == "1 documents: 0 valid, 1 invalid\n3 documents: 2 valid, 1 invalid\n", printed.getvalue()
    finally:
        fetch.load_manifest = saved
    assert sorted(saxon._tree(os.path.join(documents, "mustang"))) == ["extra/d.xml.json", "kept/k.json"]
    assert os.listdir(documents) == ["mustang"], os.listdir(documents)
    assert saxon._tree(os.path.join(expectations, "mustang")) == corpus_tree, "the corpus recordings changed"
    assert not any(key.startswith("relsamples/") for key in corpus_tree), "a release sample is in the corpus tree"

    # --release with --documents records the directory with that reference's image and jar
    stub = _Stub()
    assert _record(root, manifest, os.path.join(tmp, "rel-d"), stub, documents=extra, release="mustang-2.20.0") == (1, 0, 1)
    assert stub.calls == [(RELEASE_IMAGE, "mustang220.jar", ["00000.xml"])], stub.calls
    assert json.loads(saxon._tree(os.path.join(tmp, "rel-d", "mustang"))["extra/d.xml.json"])["document_sha256"] == \
        saxon.sha256(b"<!DOCTYPE a><a/>")

    # --release ID records the bound entries alone, with that reference's image and jar
    release = "mustang-2.20.0"
    rel_a, rel_b = os.path.join(tmp, "rel-a"), os.path.join(tmp, "rel-b")
    stub = _Stub()
    assert _record(root, manifest, rel_a, stub, release=release) == (2, 1, 1)
    assert stub.calls == [(RELEASE_IMAGE, "mustang220.jar", ["00000.xml", "00001.xml"])], stub.calls
    assert sorted(saxon._tree(os.path.join(rel_a, "mustang"))) == ["relsamples/RU.XML.json", "relsamples/sub/b.xml.json"]
    _record(root, manifest, rel_b, _Stub(), release=release)
    assert saxon._tree(rel_a) == saxon._tree(rel_b), "two release recordings differ"
    # the CLI default is <corpus>/expectations/releases/<ID>; the corpus tree stays as it is
    target = os.path.join(expectations, "releases", release)
    saved = fetch.load_manifest
    fetch.load_manifest = lambda path: manifest
    try:
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            assert _stubbed(_Stub(), lambda: main(["--corpus", root, "--release", release])) == 0
        assert printed.getvalue() == "2 documents: 1 valid, 1 invalid\n", printed.getvalue()
    finally:
        fetch.load_manifest = saved
    assert sorted(saxon._tree(os.path.join(target, "mustang"))) == ["relsamples/RU.XML.json", "relsamples/sub/b.xml.json"]
    assert os.listdir(target) == ["mustang"], os.listdir(target)
    assert saxon._tree(os.path.join(expectations, "mustang")) == corpus_tree, "a release run changed the corpus tree"

    # refused: no container, no tree touched
    def refused(message, bad_root, bad_manifest, bad_release=release):
        before = (saxon._tree(rel_a), saxon._tree(out_a))
        stub = _Stub()
        _raises(message, _record, bad_root, bad_manifest, rel_a, stub, release=bad_release)
        assert not stub.calls, message
        assert (saxon._tree(rel_a), saxon._tree(out_a)) == before, message

    def changed(**fields):
        """The manifest with fields set on relsamples (None removes one)."""
        entries = [dict(e, **fields) if e["id"] == "relsamples" else e for e in manifest["artefacts"]]
        return dict(manifest, artefacts=[{k: v for k, v in e.items() if v is not None} for e in entries])

    old_root, old_manifest = _fixture(os.path.join(tmp, "older"), release_jar_version="2.19.0")
    refused("jar220: the jar states version 2.19.0, the manifest records 2.20.0", old_root, old_manifest)
    refused("mustang-2.26.0: no sample corpus is bound to this reference", root, manifest, "mustang-2.26.0")
    refused("relsamples: reference 'mustang-9.9.9' is not a manifest reference", root, changed(reference="mustang-9.9.9"))
    refused("relsamples: reference None is not a manifest reference", root, changed(reference=None))
    refused("relsamples: names a reference, but its kind is 'sample corpus'", root, changed(kind="sample corpus"))
    plain = dict(manifest, artefacts=[dict(e, reference=release) if e["id"] == "samples" else e
                                      for e in manifest["artefacts"]])
    refused("samples: names a reference, but its kind is 'sample corpus'", root, plain)
    # a refused binding is refused on a recording of the corpus samples as well
    _raises("relsamples: reference 'mustang-9.9.9'", _record, root, changed(reference="mustang-9.9.9"), out_a, _Stub())
    # bound entries that hold no .xml
    pdf_only = _checkout(root, "pdfonly", {"res/a.pdf": "%PDF"}, "release sample corpus", reference=release)
    only_pdf = dict(manifest, artefacts=[e for e in manifest["artefacts"] if e["id"] != "relsamples"] + [pdf_only])
    refused("mustang-2.20.0: no *.xml documents to record", root, only_pdf)

    # the container starts by digest with no network and the inputs read-only, one JVM per sample
    staged, produced = os.path.join(tmp, "staged"), os.path.join(tmp, "produced")
    os.makedirs(staged)
    os.makedirs(produced)
    for n in range(7):
        with open(os.path.join(staged, "%05d.xml" % n), "w") as f:
            f.write("<x/>")
    seen = []
    saved = saxon._docker
    saxon._docker = lambda args, image: seen.append(args) or subprocess.CompletedProcess(args, 0, "", "")
    try:
        run_mustang(IMAGE, [os.path.join(root, "jar", "mustang.jar")], staged, produced, 1)
    finally:
        saxon._docker = saved
    (args,) = seen
    assert args[0] == "run" and args.count(IMAGE) == 1 and args[args.index("--network") + 1] == "none", args
    assert "type=bind,src=%s,dst=/w/in,readonly" % staged in args, args
    assert "type=bind,src=%s,dst=/out" % produced in args, args
    script = args[-1]
    assert "for n in 00000 00001 00002 00003 00004 00005 00006;" in script and "-Duser.language=en" in script, script
    assert "org.mustangproject.commandline.Main --action validate --source" in script, script

    # the samples run over slices: every file in exactly one, a container each, none more than there are files
    assert slices(["a", "b", "c", "d", "e", "f", "g"], 3) == [["a", "d", "g"], ["b", "e"], ["c", "f"]]
    assert slices(["a", "b"], 5) == [["a"], ["b"]] and slices([], 3) == []
    for cpus, want in ((None, 1), (1, 1), (6, 3), (32, 16), (128, 16)):
        saved_cpus, os.cpu_count = os.cpu_count, lambda cpus=cpus: cpus
        try:
            assert slice_count() == want, (cpus, slice_count())
        finally:
            os.cpu_count = saved_cpus
    commands = []

    def containers(image, jars, mounts, command):
        commands.append(command[-1])
        target = next(src for src, dst, _ in mounts if dst == "/out")
        for name in re.search(r"for n in ([0-9 ]+);", command[-1]).group(1).split():
            with open(os.path.join(target, name + ".out"), "w") as f:
                f.write(VALID)
        return subprocess.CompletedProcess(command, 0, "", "")

    saved_container = saxon.container
    saxon.container = containers
    try:
        run_mustang(IMAGE, [os.path.join(root, "jar", "mustang.jar")], staged, produced, 3)
        names = sorted(n for c in commands for n in re.search(r"for n in ([0-9 ]+);", c).group(1).split())
        assert len(commands) == 3 and names == ["%05d" % n for n in range(7)], commands
        assert sorted(os.listdir(produced)) == ["%05d.out" % n for n in range(7)]
        # a slice that fails is an error naming its status
        saxon.container = lambda *a: subprocess.CompletedProcess(a, 3, "", "boom")
        _raises("container exited 3: boom", run_mustang, IMAGE, [os.path.join(root, "jar", "mustang.jar")], staged,
                produced, 3)
        # the whole recording over slices: recordings in key order, each with the digest of its document
        many = os.path.join(tmp, "many")
        os.makedirs(many)
        for n in (3, 1, 6, 0, 5, 2, 4):
            with open(os.path.join(many, "d%d.xml" % n), "w") as f:
                f.write("<up/>" if n % 2 else "<d%d/>" % n)
        saxon.container = containers
        saved_cpus, os.cpu_count = os.cpu_count, lambda: 6
        commands.clear()
        try:
            _stubbed(run_mustang, lambda: record(root, manifest, os.path.join(tmp, "sliced"), HASH, many))
        finally:
            os.cpu_count = saved_cpus
        assert len(commands) == 3, commands
        tree = saxon._tree(os.path.join(tmp, "sliced", "mustang", "many"))
    finally:
        saxon.container = saved_container
    assert sorted(tree) == ["d%d.xml.json" % n for n in range(7)], sorted(tree)
    for name, text in tree.items():
        one = json.loads(text)
        with open(os.path.join(many, name[:-5]), "rb") as f:
            assert one["document_sha256"] == saxon.sha256(f.read()), name

    # an unset root is a usage error, a missing docker an error naming the image
    saved = os.environ.pop("NOTAR_CORPUS", None)
    try:
        with contextlib.redirect_stderr(io.StringIO()):
            assert main([]) == 2 and main(["--bogus"]) == 2
    finally:
        if saved is not None:
            os.environ["NOTAR_CORPUS"] = saved
    # git reads the sample checkout before docker is asked for, so the PATH keeps git alone
    tools = os.path.join(tmp, "git-only")
    os.makedirs(tools)
    os.symlink(shutil.which("git"), os.path.join(tools, "git"))
    saved_path = os.environ["PATH"]
    os.environ["PATH"] = tools
    try:
        _raises(IMAGE, record, root, manifest, os.path.join(tmp, "c"), HASH)
    finally:
        os.environ["PATH"] = saved_path
    assert not os.path.exists(os.path.join(tmp, "c")), "a refused run created the output"


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        _self_test(tmp)
    print("self-test ok")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
