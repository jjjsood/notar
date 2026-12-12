#!/usr/bin/env python3
"""Record what phive says about every UBL Invoice and CreditNote test file of the Peppol BIS 3 releases.

Usage: phive.py [--corpus DIR] [--out DIR] [--documents DIR [--claiming PACKS]]
       phive.py --self-test

DIR for --corpus is the fetched corpus (default: $NOTAR_CORPUS). Every pinned Peppol BIS 3 release
contributes its whole documents (rules/examples, rules/national-examples, rules/snippets) and every
<test> fragment of its rules/unit-UBL-* test sets. A file or fragment whose root is neither Invoice
nor CreditNote is skipped and counted. phive's Peppol validation execution set of the release
(the VESID comes from the reference's `vesids` in ../corpus/manifest.json) runs over each document
with its default settings, in one JVM inside the container the manifest pins by image digest, with
the documents mounted read-only and no network. --out (default: <corpus>/expectations) receives
phive/<document key>.json: the VESID, the verdict, and per finding its rule, severity and location.
A fragment's key is <test set key>/test-<n>. Every input is verified against the manifest before a
container starts, and phive/ is replaced only after every result was read.
Exit status: 0 recorded, 1 failure, 2 usage error.

--documents DIR replaces the test files by DIR's *.xml files, keyed <name of DIR>/<path below DIR>,
run with the release the manifest marks latest, and only phive/<name of DIR>/ is replaced. --out then
defaults to <corpus>/expectations/documents, and <corpus>/expectations itself is refused: its phive/
holds the test file recordings. Each such recording also holds document_sha256, the SHA-256 of the
document's bytes. --claiming PACKS (comma separated, with --documents) keeps the files whose entry in
index.json beside DIR claims one of the packs.
"""
import contextlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from xml.parsers import expat

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "..", "corpus"))
sys.path.insert(0, os.path.join(HERE, "..", "construct-inventory"))
import fetch  # noqa: E402
import inventory  # noqa: E402
import saxon  # noqa: E402
from saxon import RecordError, _raises  # noqa: E402

REFERENCE_ID = "phive-13.0.1"
FAMILY = "peppol-bis3"
# Whole documents and the test sets of the UBL rules; every glob has to match in every release.
GLOBS = ["rules/examples/**/*.xml", "rules/national-examples/**/*.xml", "rules/snippets/**/*.xml",
         "rules/unit-UBL-*/**/*.xml"]
UNIT_PREFIX = "rules/unit-UBL-"
DRIVER = os.path.join(HERE, "PhiveRecord.java")
ROOTS = {(saxon.UBL_NAMESPACES[0], "Invoice"): "invoice", (saxon.UBL_NAMESPACES[1], "CreditNote"): "creditnote"}
TEST, ASSERT = "http://difi.no/xsd/vefa/validator/1.0 test", "http://difi.no/xsd/vefa/validator/1.0 assert"
# The only exception phive attaches to a finding of the document itself; any other is its own failure.
DOCUMENT_ERROR = "org.xml.sax.SAXParseException"
# A Saxon dynamic error (code and colon) in a Schematron stylesheet aborts that stylesheet's run; phive reports it
# as items of its own, which are recorded by their error code.
TRANSFORM_ERROR = "javax.xml.transform.TransformerException"
DYNAMIC_ERROR_RE = re.compile(r"([A-Z]{4}[0-9]{4}):")


# --- inputs ------------------------------------------------------------------


class _Stop(Exception):
    pass


def root_kind(data):
    """`invoice` or `creditnote` by the root element's namespace and name, else None."""
    parser = expat.ParserCreate(namespace_separator=" ")

    def start(name, attributes):
        raise _Stop(name)

    parser.StartElementHandler = start
    try:
        parser.Parse(data, True)
    except _Stop as found:
        namespace, _, local = found.args[0].rpartition(" ")
        return ROOTS.get((namespace, local))
    except expat.ExpatError:
        pass
    return None


def _tag_end(data, start):
    """Index after the `>` that closes the tag starting at start; a `>` in a quoted value does not."""
    quote = None
    for i in range(start, len(data)):
        c = data[i:i + 1]
        if quote:
            quote = None if c == quote else quote
        elif c in (b'"', b"'"):
            quote = c
        elif c == b">":
            return i + 1
    raise RecordError("tag at byte %d is not closed" % start)


def fragments(set_key, data):
    """[(key, bytes)] of a test set: the first element after <assert> of every <test>, cut verbatim from its
    start tag to its end tag and keyed <set_key>/test-<n>; one that is not well-formed on its own is refused."""
    parser = expat.ParserCreate(namespace_separator=" ")
    state = {"depth": 0, "tests": 0, "cut": None, "done": False}
    cuts = []

    def start(name, attributes):
        state["depth"] += 1
        if state["depth"] == 2 and name == TEST:
            state["tests"], state["cut"], state["done"] = state["tests"] + 1, None, False
        elif state["depth"] == 3 and state["tests"] and not state["done"] and name != ASSERT:
            first = parser.CurrentByteIndex
            opened = _tag_end(data, first)
            # An empty-element tag ends the element; its end event carries no tag position of its own.
            state["cut"], state["done"] = (first, opened if data[opened - 2:opened] == b"/>" else None), True

    def end(name):
        if state["depth"] == 3 and state["cut"] is not None:
            first, last = state["cut"]
            cuts.append((state["tests"], first, last or _tag_end(data, parser.CurrentByteIndex)))
            state["cut"] = None
        elif state["depth"] == 2 and name == TEST and not state["done"]:
            raise RecordError("%s/test-%d: no fragment element after <assert>" % (set_key, state["tests"]))
        state["depth"] -= 1

    parser.StartElementHandler, parser.EndElementHandler = start, end
    try:
        parser.Parse(data, True)
    except expat.ExpatError as e:
        raise RecordError("%s: not well-formed: %s" % (set_key, e)) from None
    found = []
    for number, first, last in cuts:
        key, piece = "%s/test-%d" % (set_key, number), data[first:last]
        try:
            expat.ParserCreate(namespace_separator=" ").Parse(piece, True)
        except expat.ExpatError as e:
            raise RecordError("%s: the fragment does not parse on its own: %s" % (key, e)) from None
        found.append((key, piece))
    return found


def reference_vesids(manifest):
    (ref,) = [r for r in manifest["references"] if isinstance(r, dict) and r.get("id") == REFERENCE_ID]
    return ref.get("vesids", {})


def releases(manifest):
    """The pinned Peppol releases: the artefacts the reference names a VESID for."""
    vesids = reference_vesids(manifest)
    return [e for e in manifest["artefacts"] if e.get("id") in vesids]


def peppol_documents(root, manifest):
    """(release id, key, bytes) of every whole document and fragment of the pinned Peppol releases."""
    for entry in releases(manifest):
        for member, data in inventory.members(entry, GLOBS, root):
            key = saxon.check_key("%s/%s" % (entry["id"], member))
            if member.startswith(UNIT_PREFIX):
                for fragment_key, piece in fragments(key, data):
                    yield entry["id"], fragment_key, piece
            else:
                yield entry["id"], key, data


def latest_release(manifest):
    latest = [e["id"] for e in releases(manifest) if e.get("version_basis") == "latest"]
    if len(latest) != 1:
        raise RecordError("%s: expected one release marked latest, found %d" % (FAMILY, len(latest)))
    return latest[0]


# --- container -----------------------------------------------------------------


def run_phive(image, jars, indir, tasks, out):
    """Run the driver over indir/NNNNN.xml as the tasks file says; leaves NNNNN.json in out."""
    driver = "/w/driver/PhiveRecord.java"
    mounts = [(indir, "/w/in", "ro"), (tasks, "/w/tasks.tsv", "ro"), (DRIVER, driver, "ro"), (out, "/out", "rw")]
    done = saxon.container(image, jars, mounts, saxon.java_command(jars) + [driver, "/w/tasks.tsv"])
    if done.returncode != 0:
        raise RecordError("container exited %d: %s" % (done.returncode, done.stderr.strip()[-300:]))


# --- normalization ---------------------------------------------------------------


def normalize(text, key, vesid):
    """{verdict, findings sorted} of phive's JSON result; no message, date-time, duration or path is kept."""
    try:
        result = json.loads(text)
    except ValueError:
        result = None
    if not isinstance(result, dict):
        raise RecordError("%s: not phive's JSON result" % key)
    if not isinstance(result.get("success"), bool):
        raise RecordError("%s: no success in phive's JSON result" % key)
    if not isinstance(result.get("results"), list):
        raise RecordError("%s: no results in phive's JSON result" % key)
    ran = (result.get("ves") or {}).get("vesid")
    if ran != vesid:
        raise RecordError("%s: phive ran %s, not %s" % (key, ran, vesid))
    findings = []
    for layer in result["results"]:
        for item in layer.get("items", []):
            failure = (item.get("exception") or {}).get("class")
            dynamic = DYNAMIC_ERROR_RE.match((item.get("exception") or {}).get("message") or "")
            if failure == TRANSFORM_ERROR and dynamic:
                findings.append({"rule": dynamic.group(1), "severity": item.get("errorLevel") or "", "location": ""})
                continue
            if failure and failure != DOCUMENT_ERROR:
                raise RecordError("%s: phive reports %s: %s" % (key, failure, str(item.get("errorText"))[:200]))
            where = item.get("errorLocation") or {}
            position = "%s:%s" % (where["line"], where["col"]) if "line" in where and "col" in where else ""
            findings.append({"rule": item.get("errorID") or "", "severity": item.get("errorLevel") or "",
                             "location": item.get("errorFieldName") or position})
    findings.sort(key=lambda f: (f["rule"], f["location"], f["severity"]))
    return {"verdict": "valid" if result["success"] else "invalid", "findings": findings}


# --- recording ---------------------------------------------------------------------


def record(root, manifest, out, manifest_sha256, documents=None, claiming=None):
    """Record every Peppol test file into out/phive, or the *.xml files of the directory documents (those
    claiming one of the packs claiming, if given) into out/phive/<its name> with each recording's
    document_sha256; returns (documents, valid, invalid, skipped)."""
    try:
        image, jars = saxon.reference(manifest, root, REFERENCE_ID)
        vesids = reference_vesids(manifest)
        if documents is None:
            docs = sorted(peppol_documents(root, manifest))
        else:
            release = latest_release(manifest)
            docs = sorted((release, key, data) for key, data in saxon.directory_documents(documents, claiming))
        if not docs:
            raise RecordError("%s: no *.xml documents to record" % (root if documents is None else documents))
        tasks, skipped = [], 0
        for release, key, data in docs:
            kind = root_kind(data)
            if kind is None:
                skipped += 1
            else:
                tasks.append((key, data, "eu.peppol.bis3:%s:%s" % (kind, vesids[release])))
    except inventory.InventoryError as e:
        raise RecordError(str(e)) from None
    if not tasks:
        raise RecordError("%s: no Invoice or CreditNote document to record" % (root if documents is None else documents))
    saxon.ensure_image(image)
    part = os.path.join(out, ".phive.part")
    shutil.rmtree(part, ignore_errors=True)
    counts = {"valid": 0, "invalid": 0}
    try:
        with tempfile.TemporaryDirectory() as tmp:
            indir, results, listing = os.path.join(tmp, "in"), os.path.join(tmp, "out"), os.path.join(tmp, "tasks.tsv")
            os.makedirs(indir)
            os.makedirs(results)
            with open(listing, "w", encoding="utf-8") as f:
                for n, (_, data, vesid) in enumerate(tasks):
                    with open(os.path.join(indir, "%05d.xml" % n), "wb") as g:
                        g.write(data)
                    f.write("%05d.xml\t%s\n" % (n, vesid))
            run_phive(image, jars, indir, listing, results)
            for n, (key, data, vesid) in enumerate(tasks):
                name = os.path.join(results, "%05d.json" % n)
                if not os.path.isfile(name):
                    raise RecordError("%s: the container left no %05d.json" % (key, n))
                with open(name, encoding="utf-8") as f:
                    result = normalize(f.read(), key, vesid)
                counts[result["verdict"]] += 1
                record_json = dict({"format_version": saxon.FORMAT_VERSION, "reference": "phive", "document": key,
                                    "manifest_sha256": manifest_sha256, "vesid": vesid},
                                   **saxon.digest(documents, data), **result)
                path = os.path.join(part, saxon.check_key(key + ".json"))
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, "w", encoding="utf-8") as f:
                    f.write(json.dumps(record_json, indent=2, ensure_ascii=False) + "\n")
        if documents is None:
            saxon.publish(out, "phive", part)
        else:
            saxon.publish_documents(out, "phive", tasks[0][0].split("/")[0], part)
    except BaseException:
        shutil.rmtree(part, ignore_errors=True)
        raise
    return len(tasks), counts["valid"], counts["invalid"], skipped


# --- command line ------------------------------------------------------------------


def main(argv):
    return saxon.documents_main(argv, "phive.py", "Record phive's results on the Peppol test files.", record,
                                "%d documents: %d valid, %d invalid, %d skipped", self_test)


# --- self-test ---------------------------------------------------------------

IMAGE = "example.invalid/jre@sha256:" + "a" * 64
HASH = "b" * 64
OLD, NEW = "peppol-bis3-3.0.22", "peppol-bis3-3.1.0"
INVOICE, CREDIT = saxon.UBL_NAMESPACES
ORDER = "urn:oasis:names:specification:ubl:schema:xsd:Order-2"
TESTSET = "http://difi.no/xsd/vefa/validator/1.0"


def _ubl(root, namespace, marker):
    return '<%s xmlns="%s"><%s/></%s>' % (root, namespace, marker, root)


def _items():
    """Out of sorted order: a Schematron error, a warning and an XSD error placed only by line and column."""
    return [
        {"errorLevel": "WARN", "errorID": "PEPPOL-R002", "errorFieldName": "/:Invoice[1]",
         "errorLocation": {"resource": "/w/in/00000.xml"}, "test": "secret test", "errorText": "secret text"},
        {"errorLevel": "ERROR", "errorLocation": {"resource": "file:///w/in/00000.xml", "line": 3, "col": 74},
         "errorText": "[SAX] secret", "exception": {"class": "org.xml.sax.SAXParseException", "message": "secret"}},
        {"errorLevel": "ERROR", "errorID": "PEPPOL-R001", "errorFieldName": "/:Invoice[1]/cbc:ID[1]",
         "errorLocation": {"resource": "/w/in/00000.xml"}, "errorText": "secret text"},
    ]


def _result(success, items, vesid="eu.peppol.bis3:invoice:2026.11"):
    return json.dumps({
        "formatVersion": "2.0", "validationDateTime": "2026-12-09T07:29:17.589Z",
        "validationSource": {"sourceTypeID": "xml", "systemID": "/w/in/00000.xml"},
        "ves": {"vesid": vesid, "name": "secret name", "status": {"type": "notyetactive", "validFrom": "2027-02-22T00:00:00Z"}},
        "validity": "valid" if success else "invalid", "success": success, "interrupted": False,
        "mostSevereErrorLevel": "ERROR",
        "results": [{"validity": "valid", "artifactType": "xsd", "artifactPath": "external/secret.xsd", "items": items,
                     "durationMS": 123}, {"validity": "valid", "artifactType": "schematron-xslt2", "items": []}],
        "durationMS": 944})


def _testset(*fragments, outer=""):
    tests = "".join("<test><assert><success>X</success></assert>%s</test>" % f for f in fragments)
    return '<?xml version="1.0"?>\n<testSet xmlns="%s"%s><assert><scope>X</scope></assert>%s</testSet>\n' % (TESTSET, outer, tests)


def _checkout(root, entry_id, files):
    checkout = os.path.join(root, entry_id)
    for name, text in files.items():
        os.makedirs(os.path.dirname(os.path.join(checkout, name)), exist_ok=True)
        with open(os.path.join(checkout, name), "w") as f:
            f.write(text)
    for args in (["init", "-q"], ["add", "-A"]):
        subprocess.run(["git", "-C", checkout] + args, check=True, capture_output=True)
    return {"id": entry_id, "family": "peppol-bis3", "kind": "rule artefact", "access": "git-commit",
            "version_basis": "latest" if entry_id == NEW else "in-force", "sha256": fetch.tree_hash(checkout)}


def _fixture(tmp, vesids=None):
    """A corpus root and manifest: two Peppol checkouts and a two-jar phive classpath."""
    root = os.path.join(tmp, "corpus")
    ok, bad = "<ok/>", "<bad/>"
    old = _checkout(root, OLD, {
        "rules/examples/inv.xml": _ubl("Invoice", INVOICE, "ok"),
        "rules/national-examples/NO/cn.xml": _ubl("CreditNote", CREDIT, "bad"),
        "rules/snippets/order.xml": _ubl("Order", ORDER, "ok"),
        "rules/sch/ignored.xml": _ubl("Invoice", INVOICE, "ok"),
        "rules/unit-CII-X/c.xml": _testset("<a/>"),
        "rules/unit-UBL-X/set.xml": _testset(_ubl("Invoice", INVOICE, "ok"), _ubl("CreditNote", CREDIT, "bad"),
                                             '<Order xmlns="%s"><ok/></Order>' % ORDER),
    })
    new = _checkout(root, NEW, {
        "rules/examples/inv.xml": _ubl("Invoice", INVOICE, "bad"),
        "rules/national-examples/n.xml": _ubl("Order", ORDER, "ok"),
        "rules/snippets/s.xml": _ubl("Order", ORDER, "ok"),
        "rules/unit-UBL-Y/set.xml": _testset(_ubl("CreditNote", CREDIT, "ok")),
    })
    texts = {"id": "peppol-bis3-texts", "family": FAMILY, "kind": "message texts", "access": "form",
             "version": "3.1.0", "version_basis": "latest", "file": "messages-de.xml"}
    artefacts = [old, new, texts]
    for jar_id in ("jar-a", "jar-b"):
        os.makedirs(os.path.join(root, jar_id))
        path = os.path.join(root, jar_id, jar_id + ".jar")
        with open(path, "wb") as f:
            f.write(jar_id.encode())
        artefacts.append({"id": jar_id, "kind": "reference tool", "access": "direct", "version": "1",
                          "url": "https://example.invalid/%s.jar" % jar_id, "sha256": saxon._sha(path)})
    ref = {"id": "phive-13.0.1", "image": IMAGE, "classpath": ["jar-a", "jar-b"],
           "vesids": vesids if vesids is not None else {OLD: "2026.5", NEW: "2026.11"}}
    return root, {"artefacts": artefacts, "references": [ref]}


class _Stub:
    """Stands in for the container: a staged document is valid when it holds <ok/>, else invalid with
    findings; the result names the VESID the task asked for."""

    def __init__(self, status=0, drop=None, vesid=None):
        self.calls, self.status, self.drop, self.vesid = [], status, drop, vesid

    def __call__(self, image, jars, indir, tasks, out):
        with open(tasks, encoding="utf-8") as f:
            rows = [line.split("\t") for line in f.read().splitlines()]
        self.calls.append((image, [os.path.basename(j) for j in jars], rows))
        if self.status:
            raise RecordError("container exited %d: unknown VESID %s" % (self.status, rows[0][1]))
        for name, vesid in rows:
            if name == self.drop:
                continue
            with open(os.path.join(indir, name), "rb") as f:
                ok = b"<ok/>" in f.read()
            with open(os.path.join(out, name[:-3] + "json"), "w") as f:
                f.write(_result(ok, [] if ok else _items(), self.vesid or vesid))


def _stubbed(stub, fn):
    """fn() with stub in place of the container and no image check."""
    global run_phive
    saved, saved_image = run_phive, saxon.ensure_image
    run_phive, saxon.ensure_image = stub, lambda image: None
    try:
        return fn()
    finally:
        run_phive, saxon.ensure_image = saved, saved_image


def _record(root, manifest, out, stub, documents=None):
    return _stubbed(stub, lambda: record(root, manifest, out, HASH, documents))


def _self_test(tmp):
    # normalization: sorted, location from the field name else line and column, nothing else survives
    expected = [{"rule": "", "severity": "ERROR", "location": "3:74"},
                {"rule": "PEPPOL-R001", "severity": "ERROR", "location": "/:Invoice[1]/cbc:ID[1]"},
                {"rule": "PEPPOL-R002", "severity": "WARN", "location": "/:Invoice[1]"}]
    vesid = "eu.peppol.bis3:invoice:2026.11"
    one = normalize(_result(False, _items()), "k", vesid)
    assert one == {"verdict": "invalid", "findings": expected}, one
    for leak in ("secret", "2026", "/w/in", "durationMS", "xsd"):
        assert leak not in json.dumps(one), leak
    assert normalize(_result(True, []), "k", vesid) == {"verdict": "valid", "findings": []}
    # a warning alone does not invalidate: the verdict is phive's `success`
    assert normalize(_result(True, _items()[:1]), "k", vesid)["verdict"] == "valid"
    for text, fragment in (("not json", "k: not phive's JSON"), ("[]", "k: not phive's JSON"),
                           (json.dumps({"results": []}), "k: no success"),
                           (json.dumps({"success": True}), "k: no results"),
                           (_result(True, [], "eu.peppol.bis3:creditnote:2026.11"), "k: phive ran eu.peppol.bis3:creditnote"),
                           (_result(False, [{"errorLevel": "ERROR", "exception": {"class": "java.lang.IllegalArgumentException"}}]),
                            "k: phive reports java.lang.IllegalArgumentException")):
        _raises(fragment, normalize, text, "k", vesid)
    # a Saxon dynamic error inside the Schematron XSLT is a finding named by its error code, once per item
    dynamic = {"errorLevel": "ERROR", "errorText": "Transformation fatal error",
               "exception": {"class": "javax.xml.transform.TransformerException",
                             "message": "XPTY0004: fn:normalize-space, argument 1: Required type is xs:string?"}}
    got = normalize(_result(False, [dynamic, dict(dynamic, errorText="Internal error"), _items()[0]]), "k", vesid)
    assert [f["rule"] for f in got["findings"]].count("XPTY0004") == 2, got
    assert got["verdict"] == "invalid" and "normalize-space" not in json.dumps(got), got
    other = dict(dynamic, exception={"class": "javax.xml.transform.TransformerException", "message": "no code"})
    _raises("k: phive reports javax.xml.transform.TransformerException", normalize, _result(False, [other]), "k", vesid)

    # fragments: the first element after <assert> of every <test>, cut verbatim, keyed test-<n>
    inv, cn = _ubl("Invoice", INVOICE, "ok"), _ubl("CreditNote", CREDIT, "bad")
    cut = list(fragments("set.xml", _testset(inv, '<a b=">"/>', cn).encode()))
    assert cut == [("set.xml/test-1", inv.encode()), ("set.xml/test-2", b'<a b=">"/>'), ("set.xml/test-3", cn.encode())], cut
    assert list(fragments("e.xml", b'<testSet xmlns="%s"/>' % TESTSET.encode())) == []
    _raises("set.xml/test-2", lambda: list(fragments("set.xml", _testset(inv, "<p:a/>", cn, outer=' xmlns:p="urn:x"').encode())))
    _raises("set.xml/test-1: no fragment", lambda: list(fragments("set.xml", _testset("").encode())))
    _raises("set.xml: not well-formed", lambda: list(fragments("set.xml", b"<testSet")))
    assert root_kind(inv.encode()) == "invoice" and root_kind(cn.encode()) == "creditnote"
    assert root_kind(_ubl("Order", ORDER, "ok").encode()) is None
    assert root_kind(_ubl("Invoice", ORDER, "ok").encode()) is None and root_kind(b"<Invoice") is None

    # a recording: both releases' whole documents and fragments, the VESID by release and root
    root, manifest = _fixture(tmp)
    out_a, out_b = os.path.join(tmp, "a"), os.path.join(tmp, "b")
    stub = _Stub()
    assert _record(root, manifest, out_a, stub) == (6, 3, 3, 4), "documents, valid, invalid, skipped"
    (call,) = stub.calls
    assert call[:2] == (IMAGE, ["jar-a.jar", "jar-b.jar"]), call
    assert [r[1] for r in call[2]] == ["eu.peppol.bis3:invoice:2026.5", "eu.peppol.bis3:creditnote:2026.5",
                                       "eu.peppol.bis3:invoice:2026.5", "eu.peppol.bis3:creditnote:2026.5",
                                       "eu.peppol.bis3:invoice:2026.11", "eu.peppol.bis3:creditnote:2026.11"], call
    tree = saxon._tree(os.path.join(out_a, "phive"))
    fragment = OLD + "/rules/unit-UBL-X/set.xml/test-"
    assert sorted(tree) == sorted(k + ".json" for k in [
        OLD + "/rules/examples/inv.xml", OLD + "/rules/national-examples/NO/cn.xml", fragment + "1", fragment + "2",
        NEW + "/rules/examples/inv.xml", NEW + "/rules/unit-UBL-Y/set.xml/test-1"]), sorted(tree)
    doc = json.loads(tree[OLD + "/rules/national-examples/NO/cn.xml.json"])
    assert list(doc) == ["format_version", "reference", "document", "manifest_sha256", "vesid", "verdict",
                         "findings"], list(doc)
    assert (doc["format_version"], doc["reference"], doc["document"], doc["manifest_sha256"], doc["vesid"],
            doc["verdict"], doc["findings"]) == ("1.0", "phive", OLD + "/rules/national-examples/NO/cn.xml", HASH,
                                                 "eu.peppol.bis3:creditnote:2026.5", "invalid", expected), doc
    assert json.loads(tree[fragment + "1.json"])["vesid"] == "eu.peppol.bis3:invoice:2026.5"
    assert json.loads(tree[NEW + "/rules/unit-UBL-Y/set.xml/test-1.json"])["vesid"] == "eu.peppol.bis3:creditnote:2026.11"
    assert tree[OLD + "/rules/examples/inv.xml.json"].endswith(b"}\n") and os.listdir(out_a) == ["phive"]
    _record(root, manifest, out_b, _Stub())
    assert saxon._tree(out_a) == saxon._tree(out_b), "two recordings differ"

    # refused runs leave the recorded tree as it was
    marker = os.path.join(out_a, "phive", "marker.txt")
    with open(marker, "w") as f:
        f.write("old")
    before = saxon._tree(out_a)
    _raises("unknown VESID eu.peppol.bis3:invoice:2026.5", _record, root, manifest, out_a, _Stub(status=3))
    _raises("00001.json", _record, root, manifest, out_a, _Stub(drop="00001.xml"))
    _raises("creditnote", _record, root, manifest, out_a, _Stub(vesid="eu.peppol.bis3:creditnote:2026.5"))
    _raises(OLD + "/rules/unit-UBL-X/set.xml/test-2", _bad_fragment, tmp, out_a)
    _raises("phive-13.0.1", _record, root, dict(manifest, references=[]), out_a, _Stub())
    for path in (NEW + "/rules/examples/inv.xml", "jar-b/jar-b.jar"):
        with open(os.path.join(root, path), "rb") as f:
            data = f.read()
        with open(os.path.join(root, path), "wb") as f:
            f.write(data[:-1] + bytes([data[-1] ^ 1]))
        stub = _Stub()
        _raises(path.split("/")[0], _record, root, manifest, out_a, stub)
        assert not stub.calls, path
        with open(os.path.join(root, path), "wb") as f:
            f.write(data)
    _raises("no *.xml documents", _record, root, manifest, out_a, _Stub(), os.path.join(tmp, "nothing"))
    assert saxon._tree(out_a) == before, "a refused recording touched the tree"

    # a release is an artefact the reference names a VESID for: the message-text pin and a release
    # dropped from vesids are not, and the recorder records none of their documents
    assert [e["id"] for e in releases(manifest)] == [OLD, NEW]
    root_c, manifest_c = _fixture(os.path.join(tmp, "v"), {OLD: "2026.5"})
    assert [e["id"] for e in releases(manifest_c)] == [OLD]
    out_c = os.path.join(tmp, "one-release")
    assert _record(root_c, manifest_c, out_c, _Stub()) == (4, 2, 2, 2), "only the release with a VESID"
    assert not [k for k in saxon._tree(os.path.join(out_c, "phive")) if k.startswith(NEW + "/")]
    assert [e["id"] for e in releases(fetch.load_manifest(fetch.MANIFEST))] == ["peppol-bis3-3.0.22", "peppol-bis3-3.1.0"]

    # --documents DIR: the latest release's invoice VESID, only phive/<name of DIR>/ replaced
    extra = os.path.join(tmp, "extra")
    os.makedirs(extra)
    for name, text in (("d.xml", '<!DOCTYPE Invoice><Invoice xmlns="%s"><ok/></Invoice>' % INVOICE),
                       ("o.xml", _ubl("Order", ORDER, "ok")), ("n.txt", "x")):
        with open(os.path.join(extra, name), "w") as f:
            f.write(text)
    expectations = os.path.join(root, "expectations")
    _record(root, manifest, expectations, _Stub())
    corpus_tree = saxon._tree(os.path.join(expectations, "phive"))
    documents = os.path.join(expectations, "documents")
    os.makedirs(os.path.join(documents, "phive", "kept"))
    with open(os.path.join(documents, "phive", "kept", "k.json"), "w") as f:
        f.write("{}")
    saved = fetch.load_manifest
    fetch.load_manifest = lambda path: manifest
    try:
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            stub = _Stub()
            assert _stubbed(stub, lambda: main(["--corpus", root, "--documents", extra])) == 0
            assert _stubbed(_Stub(), lambda: main(["--corpus", root, "--out", out_b])) == 0
        assert printed.getvalue() == ("1 documents: 1 valid, 0 invalid, 1 skipped\n"
                                      "6 documents: 3 valid, 3 invalid, 4 skipped\n"), printed.getvalue()
        assert stub.calls[0][2] == [["00000.xml", "eu.peppol.bis3:invoice:2026.11"]], stub.calls
        with contextlib.redirect_stderr(io.StringIO()) as err:
            assert main(["--corpus", root, "--documents", extra, "--out", expectations]) == 2
            assert main(["--corpus", root, "--out", os.path.join(tmp, "e"), "--bogus"]) == 2
    finally:
        fetch.load_manifest = saved
    assert sorted(saxon._tree(os.path.join(documents, "phive"))) == ["extra/d.xml.json", "kept/k.json"]
    assert os.listdir(documents) == ["phive"] and saxon._tree(os.path.join(expectations, "phive")) == corpus_tree
    assert json.loads(saxon._tree(os.path.join(documents, "phive"))["extra/d.xml.json"])["vesid"] == \
        "eu.peppol.bis3:invoice:2026.11"
    with open(os.path.join(extra, "d.xml"), "rb") as f:
        assert json.loads(saxon._tree(os.path.join(documents, "phive"))["extra/d.xml.json"])["document_sha256"] == \
            saxon.sha256(f.read())
    assert "document_sha256" not in json.loads(next(iter(corpus_tree.values()))), "a corpus recording has a digest"

    # the container starts by digest with no network and the inputs read-only, the driver file read-only
    seen = []
    saved = saxon._docker
    saxon._docker = lambda args, image: seen.append(args) or subprocess.CompletedProcess(args, 0, "", "")
    jars = [os.path.join(root, "jar-a", "jar-a.jar"), os.path.join(root, "jar-b", "jar-b.jar")]
    try:
        run_phive(IMAGE, jars, "/s", "/t/tasks.tsv", "/o")
    finally:
        saxon._docker = saved
    (args,) = seen
    assert args[0] == "run" and args.count(IMAGE) == 1 and args[args.index("--network") + 1] == "none", args
    mounts = [a for a in args if a.startswith("type=bind")]
    assert sum(",dst=/opt/saxon/" in m and m.endswith(",readonly") for m in mounts) == 2, mounts
    for mount in ("type=bind,src=/s,dst=/w/in,readonly", "type=bind,src=/t/tasks.tsv,dst=/w/tasks.tsv,readonly",
                  "type=bind,src=/o,dst=/out"):
        assert mount in mounts, mounts
    driver = [m for m in mounts if m.endswith("dst=/w/driver/PhiveRecord.java,readonly")]
    assert len(driver) == 1 and driver[0].startswith("type=bind,src=%s" % os.path.join(HERE, "PhiveRecord.java")), mounts
    assert args[args.index(IMAGE) + 1] == "java" and args[-2:] == ["/w/driver/PhiveRecord.java", "/w/tasks.tsv"], args
    assert args.index("-cp") < args.index("/w/driver/PhiveRecord.java")
    assert args[args.index("-cp") + 1] == "/opt/saxon/jar-a.jar:/opt/saxon/jar-b.jar", args

    # an unset root is a usage error, a missing docker an error naming the image
    saved = os.environ.pop("NOTAR_CORPUS", None)
    try:
        with contextlib.redirect_stderr(io.StringIO()):
            assert main([]) == 2 and main(["--bogus"]) == 2
    finally:
        if saved is not None:
            os.environ["NOTAR_CORPUS"] = saved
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


def _bad_fragment(tmp, out):
    """A release whose second fragment uses a prefix declared only on the test set."""
    root, manifest = _fixture(os.path.join(tmp, "p"))
    path = os.path.join(root, OLD, "rules", "unit-UBL-X", "set.xml")
    text = _testset(_ubl("Invoice", INVOICE, "ok"), "<p:a/>", outer=' xmlns:p="urn:x"')
    with open(path, "w") as f:
        f.write(text)
    subprocess.run(["git", "-C", os.path.join(root, OLD), "add", "-A"], check=True, capture_output=True)
    manifest["artefacts"][0]["sha256"] = fetch.tree_hash(os.path.join(root, OLD))
    return _record(root, manifest, out, _Stub())


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        _self_test(tmp)
    print("self-test ok")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
