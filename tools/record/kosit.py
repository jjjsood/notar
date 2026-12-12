#!/usr/bin/env python3
"""Record what the KoSIT validator says about every corpus document.

Usage: kosit.py [--corpus DIR] [--out DIR] [--documents DIR [--claiming PACKS]]
                  [--release ID]
       kosit.py --self-test

DIR for --corpus is the fetched corpus (default: $NOTAR_CORPUS). The validator version that
../corpus/manifest.json records for its current validator configuration release (the one no
test suite is bound to) runs over every test-corpus document in one JVM inside the container
the manifest pins by image digest, with the configuration and the documents mounted read-only
and no network. --out (default: <corpus>/expectations) receives kosit/<document key>.json: the
verdict, the matched scenario or null, per message its rule, severity and location, and the report
text. The report is stored as the validator wrote it, except that the timestamp (also as the
explanation prints it, D.M.YYYY H:mm:ss), the engine name, the document reference (as the document
key) and the text of val-xsd and val-xml messages (also with its whitespace collapsed) are replaced
at every occurrence by fixed tokens, so two recordings of one document are identical. Every
input is verified against the manifest before a container starts, and kosit/ is replaced only
after every report was read. Exit status: 0 recorded, 1 failure, 2 usage error.

--documents DIR replaces the corpus documents by DIR's *.xml files, keyed
<name of DIR>/<path below DIR>, and only kosit/<name of DIR>/ is replaced. --out then defaults
to <corpus>/expectations/documents, and <corpus>/expectations itself is refused: its kosit/
holds the corpus recordings.

--release ID records the test suites bound to the configuration release ID (entries of kind
`release test corpus` whose `configuration` is ID), keyed <suite id>/<member>, with that
release's validator version and the one reference whose jar is that validator's jar. --out
then defaults to <corpus>/expectations/releases/<ID> and <corpus>/expectations is refused. With
--documents, --release records DIR with that release's validator into
<corpus>/expectations/releases/<ID>/documents by default; the corpus recordings and releases/<ID>
themselves are refused as --out.

A recording made through --documents also holds document_sha256, the SHA-256 of the document's bytes.
--claiming PACKS (comma separated, with --documents) keeps the files whose entry in index.json beside
DIR claims one of the packs.
"""
import contextlib
import datetime
import io
import json
import os
import re
import shutil
import sys
import tempfile
import xml.etree.ElementTree as ET
from xml.sax.saxutils import escape

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "..", "corpus"))
sys.path.insert(0, os.path.join(HERE, "..", "construct-inventory"))
import fetch  # noqa: E402
import inventory  # noqa: E402
import saxon  # noqa: E402
from saxon import RecordError, _raises  # noqa: E402

FORMAT_VERSION = saxon.FORMAT_VERSION
MAIN_CLASS = "de.kosit.validationtool.cmd.CommandLineApplication"
ENGINE_PREFIX = "KoSIT Validator "
NS_REP = "http://www.xoev.de/de/validator/varl/1"
NS_SCENARIOS = "http://www.xoev.de/de/validator/framework/1/scenarios"


# --- inputs ------------------------------------------------------------------


def _entries(manifest):
    return [e for e in manifest["artefacts"] if isinstance(e, dict)]


def bound_suites(manifest):
    """Every test suite bound to a configuration release, each checked: kind `release test corpus` and a
    configuration that is an entry recording a validator_version."""
    entries = _entries(manifest)
    configs = {e["id"] for e in entries if "validator_version" in e}
    suites = [e for e in entries if "configuration" in e or e.get("kind") == "release test corpus"]
    for suite in suites:
        if suite.get("kind") != "release test corpus":
            raise RecordError("%s: names a configuration, but its kind is %r, not 'release test corpus'"
                              % (suite["id"], suite.get("kind")))
        if suite.get("configuration") not in configs:
            raise RecordError("%s: configuration %r is not a manifest entry that records a validator_version"
                              % (suite["id"], suite.get("configuration")))
    return suites


def configuration(manifest, release=None):
    """The entry of the configuration release that records a validator version: the one no test suite is
    bound to, or with release the entry of that id."""
    suites = bound_suites(manifest)
    found = [e for e in _entries(manifest) if "validator_version" in e]
    if release is not None:
        entry = [e for e in found if e["id"] == release]
        if not entry:
            raise RecordError("%s: not a manifest entry that records a validator_version" % release)
        return entry[0]
    bound = {s["configuration"] for s in suites}
    found = [e for e in found if e["id"] not in bound]
    if not found:
        raise RecordError("no manifest entry that no test suite is bound to records a validator_version")
    if len(found) > 1:
        raise RecordError("%s: more than one current configuration release records a validator_version; the "
                          "layout expectations/kosit/<document>.json holds one" % ", ".join(e["id"] for e in found))
    return found[0]


def release_suites(manifest, release):
    """The test suites bound to the configuration release of that id."""
    suites = [s for s in bound_suites(manifest) if s["configuration"] == release]
    if not suites:
        raise RecordError("%s: no test suite is bound to this configuration release" % release)
    return suites


def validator_jar_id(manifest, version):
    """The id of the kosit-validator artefact of that version."""
    jars = [e["id"] for e in _entries(manifest) if e.get("family") == "kosit-validator" and e.get("version") == version]
    if len(jars) != 1:
        raise RecordError("no kosit-validator artefact of version %s in the manifest" % version)
    return jars[0]


def runtime(manifest, root, jar_id, version):
    """(image, validator jar path) of the one reference whose jar is jar_id, the jar's SHA-256 verified."""
    refs = [r["id"] for r in manifest["references"] if isinstance(r, dict) and r.get("jar") == jar_id]
    if len(refs) != 1:
        raise RecordError("%s (validator %s): %d references name it as their jar, one is needed"
                          % (jar_id, version, len(refs)))
    image, jars = saxon.reference(manifest, root, refs[0])
    return image, jars[0]


def stage(directory, files):
    """Write {relative name: bytes} below directory."""
    for name, data in files:
        path = os.path.join(directory, saxon.check_key(name))
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)


# --- container -----------------------------------------------------------------


def run_validator(image, jar, cfg, indir, out, count):
    """Validate indir/00000.xml.. with the configuration in cfg; returns (exit status, stderr).
    The status is the number of rejected documents, not a failure signal."""
    done = saxon.container(
        image, [jar], [(cfg, "/w/cfg", "ro"), (indir, "/w/in", "ro"), (out, "/out", "rw")],
        saxon.java_command([jar]) + [MAIN_CLASS, "-s", "/w/cfg/scenarios.xml", "-r", "/w/cfg", "-o", "/out"]
        + ["/w/in/%05d.xml" % n for n in range(count)])
    return done.returncode, done.stderr


# --- normalization ---------------------------------------------------------------


TIMESTAMP_TOKEN = "1970-01-01T00:00:00Z"
ENGINE_TOKEN = "KoSIT Validator"
MESSAGE_TOKEN = "[message text]"
TEXT_STEPS = ("val-xsd", "val-xml")


def _local(timestamp, key):
    """How rep:timestamp is written in the explanation: day.month.year hour:minute:second, unpadded but for
    the minute and second, in the timestamp's own zone."""
    try:
        t = datetime.datetime.fromisoformat(timestamp)
    except ValueError:
        raise RecordError("%s: rep:timestamp %r is not an xs:dateTime" % (key, timestamp)) from None
    return "%d.%d.%d %d:%02d:%02d" % (t.day, t.month, t.year, t.hour, t.minute, t.second)


def _q(name):
    return "{%s}%s" % (NS_REP, name)


def _summary(report, key):
    """(verdict, scenario, findings sorted) of a parsed report."""
    assessment = report.find(_q("assessment"))
    verdicts = [c.tag.split("}")[1] for c in assessment] if assessment is not None else []
    if len(verdicts) != 1 or verdicts[0] not in ("accept", "reject"):
        raise RecordError("%s: report has no single accept or reject assessment" % key)
    scenario = report.findtext("{%s}scenarioMatched/{%s}scenario/{%s}name" % (NS_REP, NS_SCENARIOS, NS_SCENARIOS))
    findings = []
    for m in report.iter(_q("message")):
        if m.get("xpathLocation") is not None:
            location = m.get("xpathLocation")
        elif m.get("lineNumber") is not None and m.get("columnNumber") is not None:
            location = "%s:%s" % (m.get("lineNumber"), m.get("columnNumber"))
        else:
            location = ""
        findings.append({"rule": m.get("code", ""), "severity": m.get("level", ""), "location": location})
    findings.sort(key=lambda f: (f["rule"], f["location"], f["severity"]))
    return verdicts[0], scenario, findings


def _text_messages(text, report, key):
    """The raw content, as written in text, of every message of a val-xsd or val-xml step, and that content
    with its whitespace collapsed, which is how the explanation renders it."""
    raws = [m.group("content") for m in re.finditer(
        r"<(?P<p>[\w.-]+:)?message\b[^>]*?(?:/>|>(?P<content>.*?)</(?P=p)?message>)", text, re.DOTALL)]
    messages = list(report.iter(_q("message")))
    if len(raws) != len(messages):
        raise RecordError("%s: found %d message elements in the report text, %d when parsed"
                          % (key, len(raws), len(messages)))
    wanted = {id(m) for step in report.iter(_q("validationStepResult")) if step.get("id") in TEXT_STEPS
              for m in step.iter(_q("message"))}
    return {form for raw, m in zip(raws, messages) if id(m) in wanted and raw
            for form in (raw, re.sub(r"[ \t\r\n]+", " ", raw).strip(" \t\r\n"))}


def normalize(raw, key, version):
    """{verdict, scenario, findings sorted, report} of one report; refused when another validator version
    wrote it. The report is the text as written, with the timestamp (also as the explanation prints it), the
    engine name, the document reference (replaced by key) and the text of val-xsd and val-xml messages
    replaced at every occurrence."""
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as e:
        raise RecordError("%s: report is not UTF-8: %s" % (key, e)) from None
    try:
        report = ET.fromstring(raw)
    except ET.ParseError as e:
        raise RecordError("%s: not a KoSIT report: %s" % (key, e)) from None
    if report.tag != _q("report"):
        raise RecordError("%s: not a KoSIT report (root %s)" % (key, report.tag))
    values = {}
    for element, path in (("rep:timestamp", "timestamp"), ("rep:engine/rep:name", "engine/name"),
                          ("rep:documentReference", "documentIdentification/documentReference")):
        value = report.findtext("/".join(_q(part) for part in path.split("/")))
        if not value:
            raise RecordError("%s: report has no %s" % (key, element))
        values[element] = value
    engine = values["rep:engine/rep:name"]
    if engine != ENGINE_PREFIX + version:
        raise RecordError("%s: report from %r, the manifest records validator version %s" % (key, engine, version))
    verdict, scenario, findings = _summary(report, key)
    for message in sorted(_text_messages(text, report, key), key=len, reverse=True):
        text = text.replace(message, MESSAGE_TOKEN)
    text = text.replace(_local(values["rep:timestamp"], key), _local(TIMESTAMP_TOKEN, key))
    text = (text.replace(values["rep:timestamp"], TIMESTAMP_TOKEN).replace(engine, ENGINE_TOKEN)
            .replace(values["rep:documentReference"], escape(key, {'"': "&quot;"})))
    try:
        again = _summary(ET.fromstring(text.encode("utf-8")), key)
    except ET.ParseError as e:
        raise RecordError("%s: the normalized report does not parse: %s" % (key, e)) from None
    if again != (verdict, scenario, findings):
        raise RecordError("%s: normalizing changed the verdict, scenario or findings" % key)
    return {"verdict": verdict, "scenario": scenario, "findings": findings, "report": text}


# --- recording ---------------------------------------------------------------------


def record(root, manifest, out, manifest_sha256, documents=None, release=None, claiming=None):
    """Record every corpus document into out/kosit, or the *.xml files of the directory documents (those
    claiming one of the packs claiming, if given) into out/kosit/<its name> with each recording's
    document_sha256, or the test suites bound to the configuration release of that id; a release
    records with that release's validator and runtime; returns (documents, accepted, rejected)."""
    try:
        config = configuration(manifest, release)
        suites = None if release is None or documents is not None else release_suites(manifest, release)
        version = config["validator_version"]
        image, jar = runtime(manifest, root, validator_jar_id(manifest, version), version)
        members = list(inventory.members(config, ["**/*"], root))
        if suites is not None:
            docs = sorted(saxon.suite_documents(root, suites))
        else:
            docs = sorted(saxon.corpus_documents(root, manifest) if documents is None
                          else saxon.directory_documents(documents, claiming))
    except inventory.InventoryError as e:
        raise RecordError(str(e)) from None
    if not docs:
        raise RecordError("%s: no *.xml documents to record" % (release or (root if documents is None else documents)))
    saxon.ensure_image(image)
    part = os.path.join(out, ".kosit.part")
    shutil.rmtree(part, ignore_errors=True)
    counts = {"accept": 0, "reject": 0}
    try:
        with tempfile.TemporaryDirectory() as tmp:
            cfg, indir, reports = (os.path.join(tmp, d) for d in ("cfg", "in", "out"))
            for d in (cfg, indir, reports):
                os.makedirs(d)
            stage(cfg, members)
            stage(indir, (("%05d.xml" % n, data) for n, (_, data) in enumerate(docs)))
            status, stderr = run_validator(image, jar, cfg, indir, reports, len(docs))
            for n, (key, data) in enumerate(docs):
                name = os.path.join(reports, "%05d-report.xml" % n)
                if not os.path.isfile(name):
                    raise RecordError("validator exited %d, no report for %s (%05d-report.xml): %s"
                                      % (status, key, n, stderr.strip()[:300]))
                with open(name, "rb") as f:
                    result = normalize(f.read(), key, version)
                counts[result["verdict"]] += 1
                record_json = dict({"format_version": FORMAT_VERSION, "reference": "kosit", "document": key,
                                    "manifest_sha256": manifest_sha256}, **saxon.digest(documents, data), **result)
                path = os.path.join(part, saxon.check_key(key + ".json"))
                os.makedirs(os.path.dirname(path), exist_ok=True)
                with open(path, "w", encoding="utf-8") as f:
                    f.write(json.dumps(record_json, indent=2, ensure_ascii=False) + "\n")
        if documents is None:  # the corpus documents, or the suites of a release
            saxon.publish(out, "kosit", part)
        else:
            saxon.publish_documents(out, "kosit", docs[0][0].split("/")[0], part)
    except BaseException:
        shutil.rmtree(part, ignore_errors=True)
        raise
    return len(docs), counts["accept"], counts["reject"]


# --- command line ------------------------------------------------------------------


def main(argv):
    return saxon.documents_main(argv, "kosit.py", "Record the KoSIT validator's reports.", record,
                                "%d documents: %d accepted, %d rejected", self_test, releases=True)


# --- self-test ---------------------------------------------------------------

IMAGE = "example.invalid/jre@sha256:" + "a" * 64
IMAGE_OLD = "example.invalid/jre@sha256:" + "c" * 64
HASH = "b" * 64


def _report(engine, middle, assessment="<rep:accept><rep:explanation><p>secret text</p></rep:explanation></rep:accept>"):
    return (
        '<?xml version="1.0" encoding="UTF-8"?>'
        '<rep:report xmlns:rep="http://www.xoev.de/de/validator/varl/1" '
        'xmlns:s="http://www.xoev.de/de/validator/framework/1/scenarios" varlVersion="1.0.0" valid="false">'
        "<rep:engine><rep:name>%s</rep:name></rep:engine><rep:timestamp>2026-12-06T20:01:14.946Z</rep:timestamp>"
        "<rep:documentIdentification><rep:documentHash><rep:hashAlgorithm>SHA-256</rep:hashAlgorithm>"
        "<rep:hashValue>sQVknFWitFF4gCkganEsSlgKUOU2l2Clnnpi3c3X29Q=</rep:hashValue></rep:documentHash>"
        "<rep:documentReference>/w/in/00000.xml</rep:documentReference></rep:documentIdentification>"
        "%s<rep:assessment>%s</rep:assessment></rep:report>" % (engine, middle, assessment)
    ).encode()


ENGINE = "KoSIT Validator 1.6.3"
ENGINE_OLD = "KoSIT Validator 1.5.0"
# Two messages located by XPath, listed in reverse of their sorted order, and one located by line and column.
ACCEPTED = _report(ENGINE, (
    '<rep:scenarioMatched><s:scenario><s:name>EN16931 XRechnung (CII)</s:name></s:scenario>'
    '<rep:validationStepResult id="val-xsd" valid="false">'
    '<rep:message id="val-xsd.1" level="error" code="cvc-complex-type.2.4.a" lineNumber="5" columnNumber="14">'
    "Invalid content /w/in/00000.xml</rep:message></rep:validationStepResult>"
    '<rep:validationStepResult id="val-sch.1" valid="true">'
    '<rep:message id="val-sch.1.2" level="warning" code="CII-SR-475" xpathLocation="/Q{urn:x}Root[1]/b[1]">'
    "text two</rep:message>"
    '<rep:message id="val-sch.1.1" level="error" code="BR-01" xpathLocation="/Q{urn:x}Root[1]">text one</rep:message>'
    "</rep:validationStepResult></rep:scenarioMatched>"
))
DOCTYPE_REFUSED = _report(ENGINE, (
    '<rep:noScenarioMatched><rep:validationStepResult id="val-xml" valid="false">'
    '<rep:message id="val-xml.1" level="error" code="generic-error">DOCTYPE in /w/in/00001.xml</rep:message>'
    "</rep:validationStepResult></rep:noScenarioMatched>"
), "<rep:reject><rep:explanation><p>no</p></rep:explanation></rep:reject>")
UNMATCHED = _report(ENGINE, (
    '<rep:noScenarioMatched><rep:validationStepResult id="val-xml" valid="true"/></rep:noScenarioMatched>'
), "<rep:reject><rep:explanation><p>no</p></rep:explanation></rep:reject>")

ACCEPTED_OLD = ACCEPTED.replace(ENGINE.encode(), ENGINE_OLD.encode())
DOCTYPE_REFUSED_OLD = DOCTYPE_REFUSED.replace(ENGINE.encode(), ENGINE_OLD.encode())

# A document that fails the schema: two messages at one location, and no Schematron step.
SCHEMA_INVALID = _report(ENGINE, (
    '<rep:scenarioMatched><s:scenario><s:name>EN16931 XRechnung (CII)</s:name></s:scenario>'
    '<rep:validationStepResult id="val-xsd" valid="false">'
    '<rep:message id="val-xsd.1" level="warning" code="generic-error" lineNumber="3" columnNumber="5">'
    "text one</rep:message>"
    '<rep:message id="val-xsd.2" level="error" code="cvc-datatype-valid.1.2.1" lineNumber="7" columnNumber="31">'
    "text two</rep:message>"
    '<rep:message id="val-xsd.3" level="error" code="cvc-type.3.1.3" lineNumber="7" columnNumber="31">'
    "text three</rep:message>"
    '<rep:message id="val-xsd.4" level="error" code="cvc-complex-type.2.4.a" lineNumber="12" columnNumber="9">'
    "text four</rep:message></rep:validationStepResult></rep:scenarioMatched>"
), "<rep:reject><rep:explanation><p>no</p></rep:explanation></rep:reject>")


TIMESTAMP = "2026-12-06T20:01:14.946Z"
LATER = "2027-01-02T03:04:05.678Z"
LOCAL = {TIMESTAMP: "6.12.2026 20:01:14", LATER: "2.1.2027 3:04:05"}

# Every listed value occurs in an element, an attribute, a message text and rep:explanation.
TEMPLATE = (
    '<?xml version="1.0" encoding="UTF-8"?>\n'
    '<rep:report xmlns:rep="http://www.xoev.de/de/validator/varl/1" '
    'xmlns:s="http://www.xoev.de/de/validator/framework/1/scenarios" varlVersion="1.0.0" valid="false">\n'
    "<rep:engine><rep:name>%(engine)s</rep:name></rep:engine><rep:timestamp>%(ts)s</rep:timestamp>\n"
    "<rep:documentIdentification><rep:documentReference>%(ref)s</rep:documentReference></rep:documentIdentification>\n"
    "<rep:scenarioMatched><s:scenario><s:name>EN16931 XRechnung (CII)</s:name></s:scenario>\n"
    '<rep:validationStepResult id="val-xsd" valid="false">'
    '<rep:message id="val-xsd.1" level="error" code="cvc-complex-type.2.4.a" lineNumber="5" columnNumber="14">'
    "%(xsd)s</rep:message></rep:validationStepResult>\n"
    '<rep:validationStepResult id="val-sch.1" valid="false">'
    '<rep:message id="val-sch.1.1" level="error" code="BR-01" xpathLocation="/Q{urn:x}Root[1]">'
    "Checked %(ref)s at %(ts)s</rep:message></rep:validationStepResult></rep:scenarioMatched>\n"
    "<rep:assessment><rep:reject><rep:explanation>"
    '<p title="%(ref)s %(ts)s">%(engine)s ä ran on %(ref)s at %(ts)s: %(xsd)s</p>'
    "<dl><dt>Checked:</dt><dd>%(local)s</dd></dl><ul><li>%(collapsed)s</li></ul>"
    "</rep:explanation></rep:reject></rep:assessment></rep:report>\n"
)


def _filled(number, ts, engine, key):
    """TEMPLATE for document number as the validator wrote it (key None), or, with the document key, as
    it is stored."""
    ref = "/w/in/%05d.xml" % number if key is None else key
    xsd, collapsed = ("cvc-x: found &lt;x&gt; &amp;   y in %s" % ref, "cvc-x: found &lt;x&gt; &amp; y in %s" % ref) \
        if key is None else ("[message text]",) * 2
    local = LOCAL[ts] if key is None else "1.1.1970 0:00:00"
    return TEMPLATE % {"engine": engine, "ts": ts, "ref": ref, "xsd": xsd, "collapsed": collapsed, "local": local}


def _fixture(tmp, validator_version="1.6.3"):
    """A corpus root and manifest: a configuration archive, a test-corpus archive of three documents, a validator jar."""
    root = os.path.join(tmp, "corpus")
    entries = []

    def archive(id, members, **kw):
        os.makedirs(os.path.join(root, id))
        path = os.path.join(root, id, id + ".zip")
        saxon._zip(path, members)
        entries.append(dict({"id": id, "url": "https://example.invalid/%s.zip" % id, "version": "1", "access": "direct",
                             "sha256": saxon._sha(path), "licence_stated": "x", "licence_verdict": "embed"}, **kw))

    archive("cfg", {"scenarios.xml": "<scenarios/>", "res/a.xsl": "<xsl/>"}, kind="rule artefact",
            validator_version=validator_version)
    archive("docs", {"accepted.xml": "<a/>", "doctype.xml": "<!DOCTYPE a><a/>", "unmatched/u.xml": "<u/>"},
            kind="test corpus")
    archive("cfg-old", {"scenarios.xml": "<scenarios/>", "res/o.xsl": "<xsl/>"}, kind="rule artefact",
            validator_version="1.5.0")
    archive("docs-old", {"o.xml": "<o/>", "sub/p.xml": "<!DOCTYPE o><o/>"}, kind="release test corpus",
            configuration="cfg-old")
    for id, name, version in (("jar", "validator.jar", validator_version), ("jar-old", "validator-old.jar", "1.5.0")):
        os.makedirs(os.path.join(root, id))
        with open(os.path.join(root, id, name), "wb") as f:
            f.write(id.encode())
        entries.append({"id": id, "url": "https://example.invalid/" + name, "version": version,
                        "family": "kosit-validator", "access": "direct",
                        "sha256": saxon._sha(os.path.join(root, id, name)),
                        "licence_stated": "x", "licence_verdict": "fetch only", "kind": "reference tool"})
    return root, {"artefacts": entries, "references": [{"id": "saxon-he-12.9", "image": IMAGE, "jar": "jar"},
                                                       {"id": "kosit-1.5.0", "image": IMAGE_OLD, "jar": "jar-old"}]}


class _Stub:
    """Stands in for the container: a staged document's report is chosen by its content."""

    def __init__(self, reports=None, skip=()):
        self.reports = reports or {b"<a/>": ACCEPTED, b"<!DOCTYPE a><a/>": DOCTYPE_REFUSED, b"<u/>": UNMATCHED,
                                   b"<o/>": ACCEPTED_OLD, b"<!DOCTYPE o><o/>": DOCTYPE_REFUSED_OLD}
        self.skip, self.calls = skip, []

    def __call__(self, image, jar, cfg, stage, out, count):
        self.calls.append((image, os.path.basename(jar), sorted(os.listdir(cfg)), sorted(os.listdir(stage)), count))
        for n in range(count):
            if n in self.skip:
                continue
            with open(os.path.join(stage, "%05d.xml" % n), "rb") as f, open(os.path.join(out, "%05d-report.xml" % n), "wb") as g:
                g.write(self.reports[f.read()])
        return 1, ""


def _stubbed(stub, fn):
    """fn() with stub in place of the container and no image check."""
    global run_validator
    saved, saved_image = run_validator, saxon.ensure_image
    run_validator, saxon.ensure_image = stub, lambda image: None
    try:
        return fn()
    finally:
        run_validator, saxon.ensure_image = saved, saved_image


def _record(root, manifest, out, stub, documents=None, release=None):
    return _stubbed(stub, lambda: record(root, manifest, out, HASH, documents, release))


def _release_self_test(tmp, root, manifest, current):
    """An earlier release goes into a tree of its own, with its own validator and image; every refusal
    leaves that tree and the current one as they were."""
    before = saxon._tree(current)
    base = os.path.join(tmp, "releases")
    out = os.path.join(base, "cfg-old")
    stub = _Stub()
    assert _record(root, manifest, out, stub, release="cfg-old") == (2, 1, 1)
    assert stub.calls == [(IMAGE_OLD, "validator-old.jar", ["res", "scenarios.xml"], ["00000.xml", "00001.xml"], 2)], stub.calls
    tree = saxon._tree(out)
    assert sorted(tree) == ["kosit/docs-old/o.xml.json", "kosit/docs-old/sub/p.xml.json"], sorted(tree)
    doc = json.loads(tree["kosit/docs-old/o.xml.json"])
    assert list(doc) == ["format_version", "reference", "document", "manifest_sha256", "verdict", "scenario",
                         "findings", "report"], list(doc)
    assert (doc["reference"], doc["document"], doc["manifest_sha256"], doc["verdict"]) == (
        "kosit", "docs-old/o.xml", HASH, "accept"), doc
    assert json.loads(tree["kosit/docs-old/sub/p.xml.json"])["verdict"] == "reject"
    assert not os.path.exists(os.path.join(out, ".kosit.part"))
    again = os.path.join(base, "again")
    _record(root, manifest, again, _Stub(), release="cfg-old")
    assert saxon._tree(again) == tree, "two recordings of a release differ"
    assert saxon._tree(current) == before, "a release recording touched the current tree"

    # the current run, with no argument, leaves the bound suite out
    stub = _Stub()
    _record(root, manifest, os.path.join(tmp, "plain"), stub)
    assert [c[3] for c in stub.calls] == [["00000.xml", "00001.xml", "00002.xml"]] and stub.calls[0][:2] == (IMAGE, "validator.jar")

    # refusals leave both trees as they were
    held = saxon._tree(base)

    def changed(**by_id):
        return dict(manifest, artefacts=[dict(e, **by_id.get(e["id"], {})) for e in manifest["artefacts"]])

    for id, name in (("cfg-old", "cfg-old.zip"), ("docs-old", "docs-old.zip"), ("jar-old", "validator-old.jar")):
        path = os.path.join(root, id, name)
        with open(path, "rb") as f:
            data = f.read()
        with open(path, "wb") as f:
            f.write(data[:-1] + bytes([data[-1] ^ 1]))
        _raises(id, _record, root, manifest, out, _Stub(), release="cfg-old")
        with open(path, "wb") as f:
            f.write(data)
    assert saxon._tree(base) == held and saxon._tree(current) == before, "a tampered input touched a tree"
    wrong = _Stub({b"<o/>": ACCEPTED, b"<!DOCTYPE o><o/>": DOCTYPE_REFUSED_OLD})
    _raises("1.6.3", _record, root, manifest, out, wrong, release="cfg-old")
    _raises("1.5.0", _record, root, manifest, out, wrong, release="cfg-old")
    assert saxon._tree(base) == held, "a report of another validator touched the tree"
    _raises("exited 1", _record, root, manifest, out, lambda *a: (1, "boom"), release="cfg-old")
    _raises("00001-report.xml", _record, root, manifest, out, _Stub(skip=(1,)), release="cfg-old")
    assert saxon._tree(base) == held, "a failed run touched the tree"
    # a bound suite: its configuration absent, without a validator_version, or an entry of another kind
    for bad in ({"docs-old": {"configuration": "nope"}}, {"docs-old": {"configuration": "docs"}},
                {"docs-old": {"kind": "test corpus"}}):
        for release in ("cfg-old", None):
            _raises("docs-old", _record, root, changed(**bad), out if release else current, _Stub(), release=release)
    _raises("nope", _record, root, changed(**{"docs-old": {"configuration": "nope"}}), out, _Stub(), release="cfg-old")
    # --release names an entry without a validator_version, one with no suite bound, or one that does not exist
    for name in ("docs", "jar-old", "cfg", "absent"):
        _raises(name, _record, root, manifest, out, _Stub(), release=name)
    # a validator version with no jar, a jar with no reference
    _raises("9.9", _record, root, changed(**{"cfg-old": {"validator_version": "9.9"}}), out, _Stub(), release="cfg-old")
    _raises("jar-old (validator 1.5.0)", _record, root, dict(manifest, references=manifest["references"][:1]), out,
            _Stub(), release="cfg-old")
    assert saxon._tree(base) == held and saxon._tree(current) == before, "a refusal touched a tree"


def _self_test(tmp):
    # normalization: verdict, scenario, findings sorted; no timestamp, path, hash or text
    one = normalize(ACCEPTED, "docs/accepted.xml", "1.6.3")
    assert list(one) == ["verdict", "scenario", "findings", "report"], list(one)
    assert one["verdict"] == "accept" and one["scenario"] == "EN16931 XRechnung (CII)", one
    assert one["findings"] == [
        {"rule": "BR-01", "severity": "error", "location": "/Q{urn:x}Root[1]"},
        {"rule": "CII-SR-475", "severity": "warning", "location": "/Q{urn:x}Root[1]/b[1]"},
        {"rule": "cvc-complex-type.2.4.a", "severity": "error", "location": "5:14"},
    ], one["findings"]
    text = json.dumps({k: one[k] for k in ("verdict", "scenario", "findings")})
    for leak in ("2026-12-06", "/w/in", "sQVknFWi", "secret", "text one", "Invalid content"):
        assert leak not in text, leak
    refused = normalize(DOCTYPE_REFUSED, "docs/doctype.xml", "1.6.3")
    assert (refused["verdict"], refused["scenario"]) == ("reject", None), refused
    assert refused["findings"] == [{"rule": "generic-error", "severity": "error", "location": ""}], refused
    assert "/w/in" not in refused["report"] and "DOCTYPE in" not in refused["report"], refused["report"]
    unmatched = normalize(UNMATCHED, "docs/u.xml", "1.6.3")
    assert (unmatched["verdict"], unmatched["scenario"], unmatched["findings"]) == ("reject", None, []), unmatched
    invalid = normalize(SCHEMA_INVALID, "docs/invalid.xml", "1.6.3")
    assert (invalid["verdict"], invalid["scenario"]) == ("reject", "EN16931 XRechnung (CII)"), invalid
    assert invalid["findings"] == [
        {"rule": "cvc-complex-type.2.4.a", "severity": "error", "location": "12:9"},
        {"rule": "cvc-datatype-valid.1.2.1", "severity": "error", "location": "7:31"},
        {"rule": "cvc-type.3.1.3", "severity": "error", "location": "7:31"},
        {"rule": "generic-error", "severity": "warning", "location": "3:5"},
    ], invalid["findings"]
    assert "text " not in json.dumps(invalid["findings"]), invalid
    _raises("1.6.3", normalize, ACCEPTED, "docs/accepted.xml", "1.6.4")
    _raises("1.6.4", normalize, ACCEPTED, "docs/accepted.xml", "1.6.4")
    _raises("docs/accepted.xml", normalize, ACCEPTED, "docs/accepted.xml", "1.6.4")
    _raises("assessment", normalize, _report(ENGINE, "", ""), "k", "1.6.3")
    _raises("not a KoSIT report", normalize, b"<x/>", "k", "1.6.3")
    _raises("not a KoSIT report", normalize, b"<rep", "k", "1.6.3")

    # the stored report: the list's four values replaced everywhere, the rest as the validator wrote it
    for number, key, ts in ((0, "docs/a&b.xml", TIMESTAMP), (1, "docs/sub/c.xml", LATER)):
        stored = normalize(_filled(number, ts, ENGINE, None).encode(), key, "1.6.3")["report"]
        want = _filled(number, "1970-01-01T00:00:00Z", "KoSIT Validator", key.replace("&", "&amp;"))
        assert stored == want, "\n%s\n%s" % (stored, want)
    # each of the three elements is required, whether absent or empty; the error names key and element
    raw = _filled(0, TIMESTAMP, ENGINE, None)
    for element, value, tag in (("rep:timestamp", TIMESTAMP, "rep:timestamp"), ("rep:engine/rep:name", ENGINE, "rep:name"),
                                ("rep:documentReference", "/w/in/00000.xml", "rep:documentReference")):
        full = "<%s>%s</%s>" % (tag, value, tag)
        assert full in raw, full
        for replacement in ("", "<%s></%s>" % (tag, tag)):
            _raises("docs/a.xml: report has no " + element, normalize, raw.replace(full, replacement).encode(),
                    "docs/a.xml", "1.6.3")
    _raises("docs/a.xml: report is not UTF-8", normalize, raw.encode().replace(b"ran on", b"\xff"), "docs/a.xml", "1.6.3")
    # a message text that also occurs in markup would change the findings: refused
    clash = raw.replace("cvc-x: found &lt;x&gt; &amp;   y in /w/in/00000.xml", "level")
    _raises("docs/a.xml", normalize, clash.encode(), "docs/a.xml", "1.6.3")

    # a recording: one file per document, fixed field order, two recordings identical
    root, manifest = _fixture(tmp)
    out_a, out_b = os.path.join(tmp, "a"), os.path.join(tmp, "b")
    stub = _Stub()
    counts = _record(root, manifest, out_a, stub)
    assert counts == (3, 1, 2), counts
    assert stub.calls == [(IMAGE, "validator.jar", ["res", "scenarios.xml"], ["00000.xml", "00001.xml", "00002.xml"], 3)], stub.calls
    tree = saxon._tree(os.path.join(out_a, "kosit"))
    assert sorted(tree) == ["docs/accepted.xml.json", "docs/doctype.xml.json", "docs/unmatched/u.xml.json"], sorted(tree)
    doc = json.loads(tree["docs/accepted.xml.json"])
    assert list(doc) == ["format_version", "reference", "document", "manifest_sha256", "verdict", "scenario",
                         "findings", "report"], list(doc)
    assert (doc["format_version"], doc["reference"], doc["document"], doc["manifest_sha256"]) == (
        "1.0", "kosit", "docs/accepted.xml", HASH)
    assert doc["report"] == ACCEPTED.decode().replace(TIMESTAMP, "1970-01-01T00:00:00Z").replace(
        ENGINE, "KoSIT Validator").replace("/w/in/00000.xml", "docs/accepted.xml").replace(
        "Invalid content docs/accepted.xml", "[message text]"), doc["report"]
    assert tree["docs/accepted.xml.json"].endswith(b"}\n")
    assert json.loads(tree["docs/doctype.xml.json"])["verdict"] == "reject"
    assert not os.path.exists(os.path.join(out_a, ".kosit.part"))
    _record(root, manifest, out_b, _Stub())
    assert saxon._tree(out_a) == saxon._tree(out_b), "two recordings differ"
    # reports that differ only in their timestamp record the same tree
    later = {k: v.replace(TIMESTAMP.encode(), LATER.encode()) for k, v in _Stub().reports.items()}
    out_c = os.path.join(tmp, "later")
    _record(root, manifest, out_c, _Stub(later))
    assert saxon._tree(out_c) == saxon._tree(out_a), "a different timestamp changed the recording"

    # a failed run leaves the recorded tree as it was
    marker = os.path.join(out_a, "kosit", "marker.txt")
    with open(marker, "w") as f:
        f.write("old")
    before = saxon._tree(out_a)
    _raises("00001-report.xml", _record, root, manifest, out_a, _Stub(skip=(1,)))
    _raises("exited 1", _record, root, manifest, out_a, lambda *a: (1, "boom"))
    _raises("boom", _record, root, manifest, out_a, lambda *a: (1, "boom"))
    wrong = _Stub({b"<a/>": _report("KoSIT Validator 1.6.4", ""), b"<!DOCTYPE a><a/>": UNMATCHED, b"<u/>": UNMATCHED})
    _raises("1.6.4", _record, root, manifest, out_a, wrong)
    for element, whole in (("rep:timestamp", "<rep:timestamp>%s</rep:timestamp>" % TIMESTAMP),
                           ("rep:engine/rep:name", "<rep:engine><rep:name>%s</rep:name></rep:engine>" % ENGINE),
                           ("rep:documentReference", "<rep:documentReference>/w/in/00000.xml</rep:documentReference>")):
        bad = ACCEPTED.replace(whole.encode(), b"")
        _raises("docs/accepted.xml: report has no " + element, _record, root, manifest, out_a,
                _Stub({b"<a/>": bad, b"<!DOCTYPE a><a/>": UNMATCHED, b"<u/>": UNMATCHED}))
    binary = ACCEPTED.replace(b"secret text", b"\xff")
    _raises("docs/accepted.xml: report is not UTF-8", _record, root, manifest, out_a,
            _Stub({b"<a/>": binary, b"<!DOCTYPE a><a/>": UNMATCHED, b"<u/>": UNMATCHED}))
    assert saxon._tree(out_a) == before, "a failed recording touched the tree"

    # the recorded version is the manifest's: a mismatch with the report's engine names both
    root4, manifest4 = _fixture(os.path.join(tmp, "v4"), "1.6.4")
    _raises("1.6.3", _record, root4, manifest4, out_a, _Stub())
    _raises("1.6.4", _record, root4, manifest4, out_a, _Stub())
    # no jar of the recorded version, a second configuration release
    _raises("9.9", _record, root, {"artefacts": [dict(e, validator_version="9.9") if e["id"] == "cfg" else e
                                                 for e in manifest["artefacts"]], "references": manifest["references"]},
            out_a, _Stub())
    second = dict(manifest["artefacts"][0], id="cfg2")
    _raises("cfg2", _record, root, dict(manifest, artefacts=manifest["artefacts"] + [second]), out_a, _Stub())
    _raises("validator_version", _record, root, dict(manifest, artefacts=manifest["artefacts"][1:]), out_a, _Stub())
    assert saxon._tree(out_a) == before

    # inputs: a tampered configuration, corpus document archive and jar; the entry is named
    for id, name in (("cfg", "cfg.zip"), ("docs", "docs.zip"), ("jar", "validator.jar")):
        path = os.path.join(root, id, name)
        with open(path, "rb") as f:
            data = f.read()
        with open(path, "wb") as f:
            f.write(data[:-1] + bytes([data[-1] ^ 1]))
        _raises(id, _record, root, manifest, out_a, _Stub())
        with open(path, "wb") as f:
            f.write(data)
    assert saxon._tree(out_a) == before, "a refused input touched the tree"
    _release_self_test(tmp, root, manifest, out_a)

    # --documents DIR: DIR's *.xml keyed by DIR's name, by default apart from the corpus recordings
    extra = os.path.join(tmp, "extra")
    os.makedirs(os.path.join(extra, "sub"))
    for name, text in (("d.xml", "<!DOCTYPE a><a/>"), ("sub/a.xml", "<a/>"), ("notes.txt", "x")):
        with open(os.path.join(extra, name), "w") as f:
            f.write(text)
    expectations = os.path.join(root, "expectations")
    _record(root, manifest, expectations, _Stub())
    corpus_tree = saxon._tree(os.path.join(expectations, "kosit"))
    saved = fetch.load_manifest
    fetch.load_manifest = lambda path: manifest
    try:
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            assert _stubbed(_Stub(), lambda: main(["--corpus", root, "--documents", extra])) == 0
        assert printed.getvalue() == "2 documents: 1 accepted, 1 rejected\n", printed.getvalue()
        recorded = saxon._tree(os.path.join(expectations, "documents", "kosit"))
        assert sorted(recorded) == ["extra/d.xml.json", "extra/sub/a.xml.json"], sorted(recorded)
        assert json.loads(recorded["extra/d.xml.json"])["document"] == "extra/d.xml"
        one = json.loads(recorded["extra/sub/a.xml.json"])
        assert one["document_sha256"] == saxon.sha256(b"<a/>") and list(one)[3:5] == [
            "manifest_sha256", "document_sha256"], list(one)
        assert saxon._tree(os.path.join(expectations, "kosit")) == corpus_tree, "the corpus recordings changed"
        # each directory has its own subtree, whichever is recorded first
        more = os.path.join(tmp, "more")
        os.makedirs(more)
        with open(os.path.join(more, "u.xml"), "w") as f:
            f.write("<u/>")
        documents = os.path.join(expectations, "documents")
        _record(root, manifest, documents, _Stub(), more)
        both = saxon._tree(os.path.join(documents, "kosit"))
        assert sorted(both) == ["extra/d.xml.json", "extra/sub/a.xml.json", "more/u.xml.json"], sorted(both)
        _record(root, manifest, documents, _Stub(), extra)
        assert sorted(saxon._tree(os.path.join(documents, "kosit"))) == sorted(both), "a recording lost a directory"
        assert os.listdir(documents) == ["kosit"], os.listdir(documents)
        before = saxon._tree(documents)
        for directory in (extra, more):
            _raises("00000-report.xml", _record, root, manifest, documents, _Stub(skip=(0,)), directory)
        assert saxon._tree(documents) == before, "a failed recording touched the tree"
        before, stub = saxon._tree(expectations), _Stub()
        for out in (expectations, expectations + os.sep):
            with contextlib.redirect_stderr(io.StringIO()) as err:
                assert _stubbed(stub, lambda: main(["--corpus", root, "--documents", extra, "--out", out])) == 2
            assert "--documents" in err.getvalue(), err.getvalue()
        assert not stub.calls and saxon._tree(expectations) == before, "a refused --out ran"
        # --release records into <corpus>/expectations/releases/<id> and never beside the corpus recordings
        stub = _Stub()
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            assert _stubbed(stub, lambda: main(["--corpus", root, "--release", "cfg-old"])) == 0
        assert printed.getvalue() == "2 documents: 1 accepted, 1 rejected\n", printed.getvalue()
        released = os.path.join(expectations, "releases", "cfg-old")
        assert sorted(saxon._tree(released)) == ["kosit/docs-old/o.xml.json", "kosit/docs-old/sub/p.xml.json"]
        assert saxon._tree(os.path.join(expectations, "kosit")) == corpus_tree, "the corpus recordings changed"
        before, stub = saxon._tree(expectations), _Stub()
        for argv in (["--out", expectations], ["--out", expectations + os.sep]):
            with contextlib.redirect_stderr(io.StringIO()) as err:
                assert _stubbed(stub, lambda: main(["--corpus", root, "--release", "cfg-old"] + argv)) == 2
            assert "--release" in err.getvalue(), err.getvalue()
        with contextlib.redirect_stderr(io.StringIO()) as err:
            assert _stubbed(stub, lambda: main(["--corpus", root, "--release", "cfg"])) == 1
        assert "cfg" in err.getvalue(), err.getvalue()
        assert not stub.calls and saxon._tree(expectations) == before, "a refused --release ran"
        # --release with --documents: that release's validator over the directory, below releases/<id>/documents
        stub = _Stub({b"<u/>": UNMATCHED.replace(ENGINE.encode(), ENGINE_OLD.encode())})
        with contextlib.redirect_stdout(io.StringIO()) as printed, contextlib.redirect_stderr(io.StringIO()) as err:
            assert _stubbed(stub, lambda: main(["--corpus", root, "--release", "cfg-old", "--documents", more])) == 0, err.getvalue()
        assert stub.calls[0][:3] == (IMAGE_OLD, "validator-old.jar", ["res", "scenarios.xml"]), stub.calls
        mutant = os.path.join(released, "documents", "kosit")
        assert sorted(saxon._tree(mutant)) == ["more/u.xml.json"], sorted(saxon._tree(mutant))
        assert sorted(saxon._tree(released)) == ["documents/kosit/more/u.xml.json", "kosit/docs-old/o.xml.json",
                                                 "kosit/docs-old/sub/p.xml.json"], "the release recordings changed"
        assert json.loads(saxon._tree(mutant)["more/u.xml.json"])["document_sha256"] == saxon.sha256(b"<u/>")
        before, stub = saxon._tree(expectations), _Stub()
        for out in (expectations, released):
            with contextlib.redirect_stderr(io.StringIO()):
                assert _stubbed(stub, lambda: main(["--corpus", root, "--release", "cfg-old", "--documents", more,
                                                    "--out", out])) == 2
        with contextlib.redirect_stderr(io.StringIO()) as err:
            assert _stubbed(stub, lambda: main(["--corpus", root, "--documents", more, "--claiming", "p"])) == 1
        assert "index.json" in err.getvalue(), err.getvalue()
        assert not stub.calls and saxon._tree(expectations) == before, "a refused route ran"
        # a directory without documents is an error, not an empty tree
        empty = os.path.join(tmp, "empty")
        os.makedirs(empty)
        for directory in (empty, os.path.join(tmp, "absent"), ""):
            _raises("no *.xml", _record, root, manifest, os.path.join(expectations, "documents"), _Stub(), directory)
        assert saxon._tree(expectations) == before, "an empty directory replaced the recordings"
    finally:
        fetch.load_manifest = saved

    # the container starts by digest, the configuration and documents read-only, and the JVM runs the validator
    seen = []
    saved = saxon._docker
    saxon._docker = lambda args, image: seen.append(args) or type("R", (), {"returncode": 3, "stderr": "e"})()
    try:
        assert run_validator(IMAGE, os.path.join(root, "jar", "validator.jar"), "/c", "/s", "/o", 2) == (3, "e")
    finally:
        saxon._docker = saved
    (args,) = seen
    assert args[0] == "run" and args.count(IMAGE) == 1 and "@sha256:" in IMAGE and fetch.IMAGE_RE.match(IMAGE), args
    assert "type=bind,src=/c,dst=/w/cfg,readonly" in args and "type=bind,src=/s,dst=/w/in,readonly" in args, args
    assert "type=bind,src=/o,dst=/out" in args, args
    tail = args[args.index(IMAGE) + 1:]
    assert tail[0] == "java" and "de.kosit.validationtool.cmd.CommandLineApplication" in tail, tail
    assert tail[-2:] == ["/w/in/00000.xml", "/w/in/00001.xml"], tail

    # an unset root is a usage error, a missing docker an error naming the image
    saved = os.environ.pop("NOTAR_CORPUS", None)
    try:
        with contextlib.redirect_stderr(io.StringIO()):
            assert main([]) == 2 and main(["--bogus"]) == 2
    finally:
        if saved is not None:
            os.environ["NOTAR_CORPUS"] = saved
    saved_path = os.environ["PATH"]
    os.environ["PATH"] = os.path.join(tmp, "no-docker")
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
