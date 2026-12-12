#!/usr/bin/env python3
"""Record Saxon-HE's canonical SVRL for every pinned compiled stylesheet and its documents.

Usage: saxon.py [--corpus DIR] [--out DIR] [--documents DIR [--stylesheets ID:GLOB ...]]
       saxon.py [--corpus DIR] --version
       saxon.py --self-test

DIR for --corpus is the fetched corpus (default: $NOTAR_CORPUS). Each stylesheet named
by ../construct-inventory/selection.json (a glob ending in .xsl or .xslt) runs over the
test-corpus documents of its syntax, UBL or CII by root namespace, in one Saxon-HE 12.9
JVM inside the container that ../corpus/manifest.json pins by image digest, with the
KoSIT validator jar mounted read-only. Documents with a DOCTYPE are refused by the parser
settings the KoSIT validator uses (DOCTYPE disallowed, no external DTD loading) and
recorded as a refusal; so is a document a stylesheet stops on with a dynamic error, with
that error's code. The container has no network. Saxon runs with indentation off. A
selected stylesheet without a document of its syntax is a failure.

--out (default: <corpus>/expectations) receives saxon/<stylesheet key>/<document key>.json.
Every input is verified against the manifest before a container starts, and saxon/ is
replaced only after every run finished.

--documents DIR replaces the corpus documents by DIR's *.xml files, keyed
<name of DIR>/<path below DIR>, each recording with the SHA-256 of its document. --out
then defaults to <corpus>/expectations/documents, and only saxon/<stylesheet key>/<name of
DIR> is replaced: another directory's recordings and every other stylesheet's stay.
--stylesheets ID:GLOB (repeatable, with --documents) records the stylesheets of artefact
ID matching GLOB, a glob ending in .xsl or .xslt, in place of the selection. --out equal to
<corpus>/expectations is refused with --documents.
Exit status: 0 recorded, 1 failure, 2 usage error.
"""
import argparse
import collections
import contextlib
import hashlib
import io
import json
import os
import platform
import posixpath
import re
import shutil
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
import zipfile
from xml.parsers import expat
from xml.sax.saxutils import escape

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(HERE, "..", "corpus"))
sys.path.insert(0, os.path.join(HERE, "..", "construct-inventory"))
import fetch  # noqa: E402
import inventory  # noqa: E402

REFERENCE_ID = "saxon-he-12.9"
FORMAT_VERSION = "1.0"
NS_SVRL = "http://purl.oclc.org/dsdl/svrl"
UBL_NAMESPACES = (
    "urn:oasis:names:specification:ubl:schema:xsd:Invoice-2",
    "urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2",
)
CII_NAMESPACE = "urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100"
# The parser settings of the KoSIT validator: a DOCTYPE is refused and no external DTD is loaded.
PARSER_OPTIONS = (
    "--parserFeature?uri=http%3A//apache.org/xml/features/disallow-doctype-decl:true",
    "--parserFeature?uri=http%3A//apache.org/xml/features/nonvalidating/load-external-dtd:false",
)
STAGED_URI = "file:/w/in/"
FAILED_RE = re.compile(r"^While processing (\d{5}\.xml): (.*)$", re.M)
# An error block names its code first on a line of its own, indented: `  XPTY0004  A sequence ...`.
BLOCK_CODE_RE = re.compile(r"^\s+([A-Z]{4}\d{4})\b", re.M)
CODE_RE = re.compile(r"[A-Z]{4}\d{4}\Z")
FORBIDDEN_IN_SVRL = ("<svrl:metadata", "file:", 'document="/', 'documents="/')

Report = collections.namedtuple("Report", "files skipped lines")


class RecordError(Exception):
    """A recording could not be made; the message names the entry or cause."""


# --- inputs ------------------------------------------------------------------


def reference(manifest, root, reference_id=REFERENCE_ID):
    """A Java runtime of the manifest's references as (image, jar paths in classpath order), every jar's
    SHA-256 verified."""
    refs = [r for r in manifest["references"] if isinstance(r, dict) and r.get("id") == reference_id]
    if len(refs) != 1:
        raise RecordError("%s: not in the manifest's references" % reference_id)
    image = refs[0].get("image")
    if not (isinstance(image, str) and fetch.IMAGE_RE.match(image)):
        raise RecordError("%s: malformed image digest %s" % (reference_id, image))
    ids = refs[0]["classpath"] if "classpath" in refs[0] else [refs[0].get("jar")]
    return image, [artefact_file(manifest, root, i)[1] for i in ids]


def artefact_file(manifest, root, artefact_id):
    """(manifest entry, path) of an artefact's file, direct or placed by hand, its SHA-256 verified."""
    found = [e for e in manifest["artefacts"] if isinstance(e, dict) and e.get("id") == artefact_id]
    if len(found) != 1:
        raise RecordError("%s: artefact not in the manifest" % artefact_id)
    entry = found[0]
    label = "%s/%s" % (entry["id"], entry["file"] if entry["access"] == "form" else fetch.direct_name(entry))
    path = os.path.join(root, label)
    if not os.path.isfile(path):
        raise RecordError("%s: file not found" % label)
    actual = fetch.sha256_file(path)
    if actual != entry["sha256"]:
        raise RecordError("%s: SHA-256 %s differs from the pin %s" % (label, actual, entry["sha256"]))
    return entry, path


def check_key(key):
    segments = key.split("/")
    if key.startswith("/") or "\\" in key or ":" in segments[0] or any(s in ("", ".", "..") for s in segments):
        raise RecordError("%s: not a relative, /-separated key" % key)
    return key


def stylesheets(root, manifest, selection):
    """[(key, member name, {file name: bytes} of the stylesheet's directory, syntax)], sorted by key."""
    entries = {e["id"]: e for e in manifest["artefacts"]}
    found = []
    for art_id in sorted(selection):
        globs = [g for g in selection[art_id] if g.endswith((".xsl", ".xslt"))]
        if not globs:
            continue
        if art_id not in entries:
            raise RecordError("%s: not in the manifest" % art_id)
        sheets = dict(inventory.members(entries[art_id], globs, root))
        dirs = sorted({posixpath.dirname(m) for m in sheets})
        beside = dict(inventory.members(entries[art_id], [posixpath.join(d, "*") for d in dirs], root))
        for member, data in sorted(sheets.items()):
            d = posixpath.dirname(member)
            files = {posixpath.basename(n): b for n, b in beside.items() if posixpath.dirname(n) == d}
            key = check_key("%s/%s" % (art_id, member))
            found.append((key, posixpath.basename(member), files, stylesheet_syntax(key, data)))
    return found


def stylesheet_syntax(key, data):
    ubl = UBL_NAMESPACES[0].encode() in data
    cii = CII_NAMESPACE.encode() in data
    if ubl and cii:
        raise RecordError("%s: stylesheet names both the UBL and the CII namespace" % key)
    if not (ubl or cii):
        raise RecordError("%s: stylesheet names neither the UBL nor the CII namespace" % key)
    return "ubl" if ubl else "cii"


class _Root(Exception):
    pass


def document_syntax(data):
    """`ubl` or `cii` by the namespace of the root element, else None. Nothing past the first start tag is read."""
    parser = expat.ParserCreate(namespace_separator=" ")

    def start(name, attributes):
        raise _Root(name.split(" ")[0])

    parser.StartElementHandler = start
    try:
        parser.Parse(data, True)
    except _Root as root:
        namespace = root.args[0]
    except expat.ExpatError:
        return None
    else:
        return None
    if namespace in UBL_NAMESPACES:
        return "ubl"
    return "cii" if namespace == CII_NAMESPACE else None


def suite_documents(root, entries):
    """(key, bytes) of every *.xml member of the test suites entries, keyed <suite id>/<member>."""
    for entry in entries:
        for member, data in inventory.members(entry, ["**/*.xml"], root):
            yield check_key("%s/%s" % (entry["id"], member)), data


def corpus_documents(root, manifest):
    return suite_documents(root, [e for e in manifest["artefacts"] if e.get("kind") == "test corpus"])


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def digest(documents, data):
    """The digest field of a recording of a documents directory; none for the corpus documents."""
    return {} if documents is None else {"document_sha256": sha256(data)}


def claimed_keys(directory, packs):
    """The keys of the documents of directory whose entry in ../index.json claims one of packs."""
    path = os.path.join(os.path.dirname(os.path.abspath(directory)), "index.json")
    try:
        with open(path, encoding="utf-8") as f:
            index = json.load(f)
    except (OSError, ValueError) as e:
        raise RecordError("--claiming needs %s: %s" % (path, e)) from None
    base = os.path.basename(os.path.abspath(directory)) + "/"
    return {e["key"] for e in index if e["key"].startswith(base) and any(pack in packs for pack, _ in e["claims"])}


def directory_documents(directory, claiming=None):
    """(key, bytes) of the *.xml files below directory, keyed <directory name>/<path>; with claiming
    (pack ids) only those the index beside the directory says claim one of the packs."""
    base = os.path.basename(os.path.abspath(directory))
    wanted = None if claiming is None else claimed_keys(directory, claiming)
    found = set()
    for d, _, files in os.walk(directory):
        for f in files:
            if f.endswith(".xml"):
                path = os.path.join(d, f)
                key = check_key("%s/%s" % (base, os.path.relpath(path, directory).replace(os.sep, "/")))
                if wanted is None or key in wanted:
                    found.add(key)
                    with open(path, "rb") as fh:
                        yield key, fh.read()
    if wanted is not None and wanted != found:
        raise RecordError("%s: the index lists %s without a file" % (directory, ", ".join(sorted(wanted - found)[:3])))


def pair(documents):
    """({syntax: [(key, bytes)] sorted by key}, number of documents of neither syntax)."""
    paired, skipped = {"ubl": [], "cii": []}, 0
    for key, data in sorted(documents):
        syntax = document_syntax(data)
        if syntax:
            paired[syntax].append((key, data))
        else:
            skipped += 1
    return paired, skipped


# --- container -----------------------------------------------------------------


def _docker(args, image):
    try:
        return subprocess.run(["docker"] + args, capture_output=True, text=True, errors="replace")
    except FileNotFoundError:
        raise RecordError("docker not found; it is needed for image %s" % image)


def ensure_image(image):
    if _docker(["image", "inspect", image], image).returncode == 0:
        return
    pulled = _docker(["pull", image], image)
    if pulled.returncode != 0:
        raise RecordError("image %s unavailable: %s" % (image, pulled.stderr.strip()[:300]))


def java_command(jars):
    """The JVM invocation inside the container, locale fixed to English so messages are stable."""
    return ["java", "-Duser.language=en", "-Duser.country=US", "-XX:+UseSerialGC", "-XX:TieredStopAtLevel=1",
            "-Dstdout.encoding=UTF-8", "-Dstderr.encoding=UTF-8", "-cp",
            ":".join("/opt/saxon/" + os.path.basename(j) for j in jars)]


def container(image, jars, mounts, command):
    """Run command in the pinned image with no network and each jar mounted read-only at /opt/saxon/<file name>."""
    names = [os.path.basename(j) for j in jars]
    for name in names:
        if names.count(name) > 1:
            raise RecordError("%s: two classpath jars of this file name" % name)
    cmd = ["run", "--rm", "--network", "none", "--user", "%d:%d" % (os.getuid(), os.getgid())]
    for src, dst, mode in [(j, "/opt/saxon/" + n, "ro") for j, n in zip(jars, names)] + mounts:
        cmd += ["--mount", "type=bind,src=%s,dst=%s%s" % (os.path.abspath(src), dst, ",readonly" if mode == "ro" else "")]
    return _docker(cmd + [image] + command, image)


def _java(image, jars, mounts, args):
    return container(image, jars, mounts, java_command(jars) + args)


def run_saxon(image, jars, stage, out, member):
    """Run one stylesheet over stage/in; returns (exit status, stderr)."""
    done = _java(image, jars, [(stage, "/w", "ro"), (out, "/out", "rw")],
                 # "!indent=no" overrides xsl:output: indentation is the serializer's text, not the stylesheet's.
                 ["net.sf.saxon.Transform", *PARSER_OPTIONS, "!indent=no", "-xsl:/w/xsl/" + member, "-s:/w/in",
                  "-o:/out"])
    return done.returncode, done.stderr


def saxon_version(image, jars):
    done = _java(image, jars, [], ["net.sf.saxon.Version"])
    lines = [l for l in (done.stdout + done.stderr).splitlines() if l.startswith(("SAXON", "Saxon"))]
    if done.returncode != 0 or not lines:
        raise RecordError("Saxon version unavailable (exit %d): %s" % (done.returncode, done.stderr.strip()[:300]))
    return lines[0]


# --- normalization ---------------------------------------------------------------


def normalize(raw, staged, key):
    """Canonical SVRL (C14N 2.0, no comments, no svrl:metadata, the staged URI replaced by the
    document key) and the findings, sorted."""
    text = raw.replace(STAGED_URI + staged, escape(key, {'"': "&quot;"}))
    svrl = ET.canonicalize(xml_data=text, exclude_tags={"{%s}metadata" % NS_SVRL})
    for bad in FORBIDDEN_IN_SVRL:
        if bad in svrl:
            raise RecordError("%s: canonical SVRL still holds %r" % (key, bad))
    found = []
    for element in ET.fromstring(svrl).iter():
        if element.tag in ("{%s}failed-assert" % NS_SVRL, "{%s}successful-report" % NS_SVRL):
            found.append({"rule": element.get("id", ""), "severity": element.get("flag", ""),
                          "location": element.get("location", "")})
    return svrl, sorted(found, key=lambda f: (f["rule"], f["location"], f["severity"]))


def failures(stderr):
    """{staged file name: Saxon error code} of the documents Saxon stopped on. A parser refusal carries its
    code on the `While processing` line; a dynamic error of the stylesheet in the error block above it."""
    found, start = {}, 0
    for m in FAILED_RE.finditer(stderr):
        name, message = m.groups()
        first = message.split(None, 1)[0] if message.strip() else ""
        block = BLOCK_CODE_RE.search(stderr, start, m.start())
        if CODE_RE.match(first):
            found[name] = first
        elif block:
            found[name] = block.group(1)
        else:
            raise RecordError("%s: Saxon failed with no error code: %s" % (name, message.strip()[:200]))
        start = m.end()
    return found


def _record_stylesheet(image, jars, key, member, files, docs, manifest_sha256, part, documents=None):
    """Writes one file per paired document under part; returns the number of refusals. With documents
    (a directory) every file carries the SHA-256 of its document."""
    with tempfile.TemporaryDirectory() as tmp:
        stage, out = os.path.join(tmp, "stage"), os.path.join(tmp, "out")
        for d in ("xsl", "in"):
            os.makedirs(os.path.join(stage, d))
        os.makedirs(out)
        for name, data in files.items():
            with open(os.path.join(stage, "xsl", name), "wb") as f:
                f.write(data)
        for i, (_, data) in enumerate(docs):
            with open(os.path.join(stage, "in", "%05d.xml" % i), "wb") as f:
                f.write(data)
        status, stderr = run_saxon(image, jars, stage, out, member)
        failed = failures(stderr)
        refused = 0
        for i, (doc_key, data) in enumerate(docs):
            staged = "%05d.xml" % i
            produced = os.path.join(out, staged)
            record = {"format_version": FORMAT_VERSION, "reference": "saxon", "document": doc_key,
                      "manifest_sha256": manifest_sha256, "stylesheet": key, "python": platform.python_version()}
            record.update(digest(documents, data))
            code = failed.get(staged)
            if code is not None:
                refused += 1
                record.update(findings=[], refusal=code)
            elif os.path.exists(produced):
                with open(produced, encoding="utf-8") as f:
                    svrl, findings = normalize(f.read(), staged, doc_key)
                record.update(findings=findings, svrl=svrl)
            else:
                raise RecordError("%s over %s: Saxon exited %d, no error report and no SVRL: %s"
                                  % (key, doc_key, status, stderr.strip()[:300]))
            path = os.path.join(part, key, doc_key + ".json")
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "w", encoding="utf-8") as f:
                f.write(json.dumps(record, indent=2, ensure_ascii=False) + "\n")
        if status != 0 and not refused:
            raise RecordError("%s: Saxon exited %d: %s" % (key, status, stderr.strip()[:300]))
        return refused


def publish(out, name, part):
    """Replace out/<name> by part; on failure out/<name> stays as it was."""
    final, old = os.path.join(out, name), os.path.join(out, ".%s.old" % name)
    shutil.rmtree(old, ignore_errors=True)
    if os.path.exists(final):
        os.rename(final, old)
    try:
        os.rename(part, final)
    except OSError:
        if os.path.exists(old):
            os.rename(old, final)
        raise
    shutil.rmtree(old, ignore_errors=True)


def publish_documents(out, reference_name, directory, part):
    """Replace out/<reference_name>/<directory> alone by part/<directory> and remove part."""
    tree = os.path.join(out, reference_name)
    os.makedirs(tree, exist_ok=True)
    publish(tree, directory, os.path.join(part, directory))
    os.rmdir(part)


def publish_stylesheets(out, directory, keys, part):
    """Replace out/saxon/<key>/<directory> alone, for every key, by part/<key>/<directory>; remove part."""
    for key in keys:
        tree = os.path.join(out, "saxon", key)
        os.makedirs(tree, exist_ok=True)
        publish(tree, directory, os.path.join(part, key, directory))
    shutil.rmtree(part)


def record(root, manifest, selection, out, manifest_sha256, documents=None):
    """Record every stylesheet of selection over its documents into out/saxon, which this replaces; with
    documents (a directory) only out/saxon/<stylesheet key>/<directory name> is replaced. Returns a Report."""
    try:
        image, jars = reference(manifest, root)
        sheets = stylesheets(root, manifest, selection)
        docs = list(directory_documents(documents) if documents else corpus_documents(root, manifest))
    except inventory.InventoryError as e:
        raise RecordError(str(e)) from None
    paired, skipped = pair(docs)
    for key, _, _, syntax in sheets:
        if not paired[syntax]:
            raise RecordError("%s: no %s document to record it over" % (key, syntax.upper()))
    ensure_image(image)
    part = os.path.join(out, ".saxon.part")
    shutil.rmtree(part, ignore_errors=True)
    lines, total = [], 0
    try:
        for key, member, files, syntax in sheets:
            n = len(paired[syntax])
            refused = _record_stylesheet(image, jars, key, member, files, paired[syntax], manifest_sha256, part,
                                         documents)
            total += n
            lines.append("%s: paired %d, recorded %d, refused %d" % (key, n, n - refused, refused))
        os.makedirs(part, exist_ok=True)
        if documents is None:
            publish(out, "saxon", part)
        else:
            publish_stylesheets(out, os.path.basename(os.path.abspath(documents)), [s[0] for s in sheets], part)
    except BaseException:
        shutil.rmtree(part, ignore_errors=True)
        raise
    return Report(total, skipped, lines)


# --- command line ------------------------------------------------------------------


def stylesheet_choice(values):
    """{artefact id: [globs]} of ID:GLOB values; ValueError names a value that is not one, or whose
    glob does not end in .xsl or .xslt."""
    choice = {}
    for value in values:
        art_id, _, glob = value.partition(":")
        if not (art_id and glob):
            raise ValueError("--stylesheets %r is not ID:GLOB" % value)
        if not glob.endswith((".xsl", ".xslt")):
            raise ValueError("--stylesheets %r: the glob does not end in .xsl or .xslt" % value)
        choice.setdefault(art_id, []).append(glob)
    return choice


def main(argv):
    parser = argparse.ArgumentParser(prog="saxon.py", description="Record Saxon-HE's canonical SVRL.")
    parser.add_argument("--corpus", help="fetched corpus (default: $NOTAR_CORPUS)")
    parser.add_argument("--out", help="expectation directory (default: <corpus>/expectations, with --documents "
                                      "<corpus>/expectations/documents)")
    parser.add_argument("--documents", help="record this directory's *.xml instead of the corpus documents")
    parser.add_argument("--stylesheets", action="append", metavar="ID:GLOB",
                        help="with --documents: record only the stylesheets of artefact ID matching GLOB (repeatable)")
    parser.add_argument("--version", action="store_true", help="print the Saxon version of the pinned container")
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
    expectations = os.path.join(root, "expectations")
    out = args.out or (expectations if args.documents is None else os.path.join(expectations, "documents"))
    try:
        if args.stylesheets and args.documents is None:
            raise ValueError("--stylesheets needs --documents")
        choice = stylesheet_choice(args.stylesheets or [])
    except ValueError as e:
        print("usage: %s" % e, file=sys.stderr)
        return 2
    if args.documents is not None and os.path.realpath(out) == os.path.realpath(expectations):
        print("usage: --documents with --out %s would replace the corpus recordings" % out, file=sys.stderr)
        return 2
    try:
        manifest = fetch.load_manifest(fetch.MANIFEST)
        with open(os.path.join(HERE, "..", "construct-inventory", "selection.json"), encoding="utf-8") as f:
            selection = choice or json.load(f)
        if args.version:
            image, jars = reference(manifest, root)
            ensure_image(image)
            print(saxon_version(image, jars))
            return 0
        report = record(root, manifest, selection, out, fetch.manifest_sha256(), args.documents)
    except (RecordError, OSError, ValueError) as e:
        print("error: %s" % e, file=sys.stderr)
        return 1
    print("\n".join(report.lines))
    print("total %d files, %d documents of neither syntax skipped" % (report.files, report.skipped))
    return 0


def documents_main(argv, prog, description, record, totals, self_test, releases=False):
    """The command line of a validator recorder with --documents; record(root, manifest, out,
    manifest_sha256, documents) returns the numbers that totals formats. With releases, --release ID
    is added, record takes it as a last argument, and its default out is
    <corpus>/expectations/releases/<ID>."""
    parser = argparse.ArgumentParser(prog=prog, description=description)
    parser.add_argument("--corpus", help="fetched corpus (default: $NOTAR_CORPUS)")
    parser.add_argument("--out", help="expectation directory (default: <corpus>/expectations, with --documents "
                                      "<corpus>/expectations/documents)")
    parser.add_argument("--documents", help="record this directory's *.xml instead of the corpus documents")
    parser.add_argument("--claiming", help="with --documents: only the files whose entry in the index beside "
                                           "the directory claims one of these comma-separated packs")
    if releases:
        parser.add_argument("--release", help="record the documents bound to this release "
                                              "(default out: <corpus>/expectations/releases/<ID>)")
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
    release = getattr(args, "release", None)
    claiming = None if args.claiming is None else [p for p in args.claiming.split(",") if p]
    if args.claiming is not None and (args.documents is None or not claiming):
        print("usage: --claiming takes packs and needs --documents", file=sys.stderr)
        return 2
    expectations = os.path.join(root, "expectations")
    tree = os.path.join(expectations, "releases", release) if release is not None else expectations
    out = args.out or (os.path.join(tree, "documents") if args.documents is not None else tree)
    held = [expectations, tree] if args.documents is not None else [expectations] if release is not None else []
    if os.path.realpath(out) in {os.path.realpath(p) for p in held}:
        print("usage: --%s with --out %s would replace the recordings of the corpus or the release"
              % ("documents" if args.documents is not None else "release", out), file=sys.stderr)
        return 2
    try:
        manifest = fetch.load_manifest(fetch.MANIFEST)
        extra = (release,) if releases else ()
        counts = record(root, manifest, out, fetch.manifest_sha256(), args.documents, *extra,
                        claiming=claiming)
    except (RecordError, OSError, ValueError) as e:
        print("error: %s" % e, file=sys.stderr)
        return 1
    print(totals % counts)
    return 0


# --- self-test ---------------------------------------------------------------

SCHXSLT_SVRL = (
    '<svrl:schematron-output xmlns:svrl="%s" xmlns:dct="http://purl.org/dc/terms/" '
    'documents="file:/w/in/00000.xml"><svrl:metadata><dct:creator>SAXON/HE 12.9</dct:creator>'
    "<dct:created>2026-01-01T00:00:00Z</dct:created></svrl:metadata>"
    '<svrl:active-pattern document="file:/w/in/00000.xml"/>'
    '<svrl:failed-assert id="BR-01" flag="fatal" location="/b"><svrl:text>x</svrl:text></svrl:failed-assert>'
    '<svrl:successful-report id="BR-02" flag="warning" location="/a"/>'
    "</svrl:schematron-output>" % NS_SVRL
)
ISO_SVRL = (
    '<?xml version="1.0"?><!-- generated -->\n<svrl:schematron-output xmlns:svrl="%s" '
    'xmlns:xs="http://www.w3.org/2001/XMLSchema" title="" schemaVersion="">'
    '<svrl:active-pattern document="" id="p" name="p"/>'
    '<svrl:failed-assert test="t" location="/c"><svrl:text>y</svrl:text></svrl:failed-assert>'
    "</svrl:schematron-output>" % NS_SVRL
)


def _zip(path, members):
    with zipfile.ZipFile(path, "w") as z:
        for name, data in members.items():
            z.writestr(name, data)


def _sha(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def _tree(path):
    return {
        os.path.relpath(os.path.join(d, f), path): open(os.path.join(d, f), "rb").read()
        for d, _, fs in os.walk(path)
        for f in fs
    }


def _raises(fragment, fn, *args, **kw):
    try:
        fn(*args, **kw)
    except RecordError as e:
        assert fragment in str(e), "%r not in %r" % (fragment, str(e))
        return
    raise AssertionError("no error, wanted %r" % fragment)


def _fixture(tmp):
    UBL, CII = UBL_NAMESPACES[0], CII_NAMESPACE
    root = os.path.join(tmp, "corpus")
    os.makedirs(root)
    xsl = '<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="2.0" xmlns:u="%s"/>'
    inv = '<Invoice xmlns="%s"/>' % UBL
    entries = []

    def archive(id, members, **kw):
        os.makedirs(os.path.join(root, id))
        path = os.path.join(root, id, id + ".zip")
        _zip(path, members)
        e = {"id": id, "url": "https://example.invalid/%s.zip" % id, "version": "1", "access": "direct",
             "sha256": _sha(path), "licence_stated": "x", "licence_verdict": "embed", "kind": "rule artefact"}
        e.update(kw)
        entries.append(e)

    archive("ss-ubl", {"x/xsl/ubl.xsl": xsl % UBL, "x/xsl/data.xml": "<d/>", "x/other/skip.xsl": xsl % UBL})
    archive("ss-cii", {"cii.xsl": xsl % CII})
    archive("ss-both", {"both.xsl": xsl % (UBL + " " + CII)})
    archive("ss-none", {"none.xsl": xsl % "urn:x"})
    archive("docs", {
        "a.xml": '<CreditNote xmlns="urn:oasis:names:specification:ubl:schema:xsd:CreditNote-2"/>',
        "b.xml": '<rsm:CrossIndustryInvoice xmlns:rsm="%s"/>' % CII,
        "w.xml": '<testSet xmlns="urn:x"><test/></testSet>',
        "sub/c.xml": inv,
        "sub/d.txt": "not xml",
    }, kind="test corpus")
    archive("docs-old", {"old.xml": inv}, kind="release test corpus", configuration="ss-ubl")
    jar_dir = os.path.join(root, "jar")
    os.makedirs(jar_dir)
    with open(os.path.join(jar_dir, "saxon.jar"), "wb") as f:
        f.write(b"jar")
    entries.append({"id": "jar", "url": "https://example.invalid/saxon.jar", "version": "1", "access": "direct",
                    "sha256": _sha(os.path.join(jar_dir, "saxon.jar")), "licence_stated": "x",
                    "licence_verdict": "fetch only", "kind": "reference tool"})
    image = "example.invalid/jre@sha256:" + "a" * 64
    manifest = {"artefacts": entries, "references": [{"id": "saxon-he-12.9", "image": image, "jar": "jar"}]}
    selection = {"ss-ubl": ["x/xsl/*.xsl"], "ss-cii": ["*.xsl"]}
    return root, manifest, selection


class _Stub:
    """Stands in for the container: DOCTYPE files are refused, the rest get canned SVRL."""

    def __init__(self, svrl=SCHXSLT_SVRL, code="SXXP0003"):
        self.svrl, self.code, self.calls = svrl, code, []

    def __call__(self, image, jars, stage, out, member):
        names = sorted(os.listdir(os.path.join(stage, "in")))
        self.calls.append((member, names))
        stderr = ""
        for n in names:
            with open(os.path.join(stage, "in", n), "rb") as f:
                body = f.read()
            if b"<!DOCTYPE" in body:
                stderr += "While processing %s: %s DOCTYPE is disallowed\n" % (n, self.code)
                continue
            dynamic = re.search(rb"<!-- dynamic(?: (\w+))? -->", body)
            if dynamic:  # a dynamic error: its block names the code, the output file stays half written
                if dynamic.group(1):
                    stderr += ("Type error at char 82 in expression in xsl:when/@test on line 3 of x.xsl:\n"
                               "  %s  A sequence of more than one item\nDuring lazy evaluation of y on line 3\n"
                               % dynamic.group(1).decode())
                stderr += "While processing %s: A sequence of more than one item is not allowed\n" % n
                with open(os.path.join(out, n), "w") as f:
                    f.write("<svrl:schematron-output")
                continue
            with open(os.path.join(out, n), "w") as f:
                f.write(self.svrl.replace("00000.xml", n))
        return (2 if stderr else 0), stderr


def _record(root, manifest, selection, out, stub, **kw):
    global run_saxon, ensure_image
    saved = run_saxon, ensure_image
    run_saxon, ensure_image = stub, lambda image: None
    try:
        return record(root, manifest, selection, out, manifest_sha256="b" * 64, **kw)
    finally:
        run_saxon, ensure_image = saved


def _main(manifest, argv, stub):
    """(status, stderr) of main(argv) over the fixture manifest, the container replaced by stub."""
    global run_saxon, ensure_image
    saved = run_saxon, ensure_image, fetch.load_manifest
    run_saxon, ensure_image, fetch.load_manifest = stub, lambda image: None, lambda path: manifest
    try:
        with contextlib.redirect_stderr(io.StringIO()) as err, contextlib.redirect_stdout(io.StringIO()):
            status = main(argv)
        return status, err.getvalue()
    finally:
        run_saxon, ensure_image, fetch.load_manifest = saved


CANONICAL_FIXTURES = os.path.join(HERE, "..", "..", "crates", "notar-conformance", "tests", "data",
                                  "canonical-svrl.json")


def _self_test(tmp):
    root, manifest, selection = _fixture(tmp)
    ubl_ss, cii_ss = "ss-ubl/x/xsl/ubl.xsl", "ss-cii/cii.xsl"

    # canonical SVRL: metadata gone, staged URI replaced by the document key, prefix kept
    key = "docs/a&b/c.xml"
    want = (
        '<svrl:schematron-output xmlns:svrl="%s" documents="%s">'
        '<svrl:active-pattern document="%s"></svrl:active-pattern>'
        '<svrl:failed-assert flag="fatal" id="BR-01" location="/b"><svrl:text>x</svrl:text></svrl:failed-assert>'
        '<svrl:successful-report flag="warning" id="BR-02" location="/a"></svrl:successful-report>'
        "</svrl:schematron-output>"
    ) % (NS_SVRL, "docs/a&amp;b/c.xml", "docs/a&amp;b/c.xml")
    svrl, findings = normalize(SCHXSLT_SVRL, "00000.xml", key)
    assert svrl == want, svrl
    assert findings == [{"rule": "BR-01", "severity": "fatal", "location": "/b"},
                        {"rule": "BR-02", "severity": "warning", "location": "/a"}], findings
    assert normalize(svrl, "00000.xml", key)[0] == svrl, "canonical form not idempotent"
    svrl, findings = normalize(ISO_SVRL, "00000.xml", "docs/a.xml")
    assert svrl == (
        '<svrl:schematron-output xmlns:svrl="%s" schemaVersion="" title="">'
        '<svrl:active-pattern document="" id="p" name="p"></svrl:active-pattern>'
        '<svrl:failed-assert location="/c" test="t"><svrl:text>y</svrl:text></svrl:failed-assert>'
        "</svrl:schematron-output>" % NS_SVRL
    ), svrl
    assert findings == [{"rule": "", "severity": "", "location": "/c"}], findings
    _raises("file:", normalize, SCHXSLT_SVRL.replace("</svrl:text>", "file:/w/xsl/x</svrl:text>"), "00000.xml", "k")
    _raises('document="/', normalize, ISO_SVRL.replace('document=""', 'document="/x"'), "00000.xml", "k")
    with open(CANONICAL_FIXTURES, encoding="utf-8") as f:
        for case in json.load(f):
            args = (case["raw"], "00000.xml", case["name"])
            if "refused" in case:
                _raises(case["refused"], normalize, *args)
            else:
                got = normalize(*args)[0]
                assert got == case["canonical"], (case["name"], got)

    # Saxon is told not to indent, whatever the stylesheet's xsl:output asks for
    global _java
    saved_java, seen = _java, []
    _java = lambda image, jars, mounts, args: seen.append(args) or subprocess.CompletedProcess(args, 0, "", "")
    try:
        run_saxon("image", ["jar"], tmp, tmp, "a.xsl")
    finally:
        _java = saved_java
    assert "!indent=no" in seen[0], seen

    # the version line is spelled "SAXON-J-HE" by one release line and "SaxonJ-HE" by the next
    for line in ("SAXON-J-HE 12.9 from Saxonica (build 1)", "SaxonJ-HE 13.1 from Saxonica (build 2)"):
        _java = lambda *a, line=line: subprocess.CompletedProcess(a, 0, "", "warning\n%s\n" % line)
        try:
            assert saxon_version("image", ["jar"]) == line
        finally:
            _java = saved_java

    # a recording: pairing, refusal versus SVRL, deterministic tree
    out_a, out_b = os.path.join(tmp, "a"), os.path.join(tmp, "b")
    doctype_root = os.path.join(tmp, "dt")
    os.makedirs(doctype_root)
    stub = _Stub()
    # a test suite bound to a configuration release is not a corpus document
    assert sorted(k for k, _ in corpus_documents(root, manifest)) == [
        "docs/a.xml", "docs/b.xml", "docs/sub/c.xml", "docs/w.xml"], "a release test corpus is a corpus document"
    report = _record(root, manifest, selection, out_a, stub)
    paired = {m: n for m, n in stub.calls}
    assert paired == {"ubl.xsl": ["00000.xml", "00001.xml"], "cii.xsl": ["00000.xml"]}, stub.calls
    assert report.files == 3 and report.skipped == 1, (report.files, report.skipped)
    tree = _tree(os.path.join(out_a, "saxon"))
    assert sorted(tree) == sorted([
        "%s/docs/a.xml.json" % ubl_ss, "%s/docs/sub/c.xml.json" % ubl_ss, "%s/docs/b.xml.json" % cii_ss,
    ]), sorted(tree)
    one = json.loads(tree["%s/docs/sub/c.xml.json" % ubl_ss])
    assert list(one) == ["format_version", "reference", "document", "manifest_sha256", "stylesheet", "python",
                         "findings", "svrl"], list(one)
    assert one["python"] == platform.python_version(), one["python"]
    assert one["document"] == "docs/sub/c.xml" and one["stylesheet"] == ubl_ss and one["manifest_sha256"] == "b" * 64
    assert 'documents="docs/sub/c.xml"' in one["svrl"], one["svrl"]
    assert not os.path.exists(os.path.join(out_a, ".saxon.part"))
    _record(root, manifest, selection, out_b, _Stub())
    assert _tree(out_a) == _tree(out_b), "two recordings differ"

    # a DOCTYPE next to a plain document: refusal recorded, plain one keeps its SVRL, no entity value written
    os.makedirs(os.path.join(doctype_root, "d"))
    for n, body in {"plain.xml": "<Invoice xmlns='%s'/>" % UBL_NAMESPACES[0],
                    "ent.xml": "<!DOCTYPE Invoice [<!ENTITY secret 'MARKER'>]><Invoice xmlns='%s'>&secret;</Invoice>" % UBL_NAMESPACES[0],
                    "bare.xml": "<!DOCTYPE Invoice><Invoice xmlns='%s'/>" % UBL_NAMESPACES[0]}.items():
        with open(os.path.join(doctype_root, "d", n), "w") as f:
            f.write(body)
    out_d = os.path.join(tmp, "d")
    ubl_only = {"ss-ubl": selection["ss-ubl"]}
    _record(root, manifest, ubl_only, out_d, _Stub(), documents=os.path.join(doctype_root, "d"))
    got = {k: json.loads(v) for k, v in _tree(os.path.join(out_d, "saxon")).items() if k.startswith(ubl_ss)}
    assert sorted(got) == ["%s/d/%s.json" % (ubl_ss, n) for n in ("bare.xml", "ent.xml", "plain.xml")], sorted(got)
    for n in ("bare.xml", "ent.xml"):
        r = got["%s/d/%s.json" % (ubl_ss, n)]
        assert r["refusal"] == "SXXP0003" and r["findings"] == [] and "svrl" not in r, r
    assert "svrl" in got["%s/d/plain.xml.json" % ubl_ss]
    assert b"MARKER" not in b"".join(_tree(out_d).values())

    # --documents with --stylesheets records only the named stylesheets, below <out>/saxon/<stylesheet>/<DIR name>,
    # by default into <corpus>/expectations/documents; the corpus recordings and every other tree stay
    expectations = os.path.join(root, "expectations")
    os.makedirs(os.path.join(expectations, "saxon"))
    with open(os.path.join(expectations, "saxon", "marker.txt"), "w") as f:
        f.write("corpus")
    recorded = os.path.join(expectations, "documents", "saxon")
    cii_dir = os.path.join(tmp, "dirs", "f")
    other_dir = os.path.join(tmp, "dirs", "e")
    for d, name, body in ((cii_dir, "c.xml", "<rsm:CrossIndustryInvoice xmlns:rsm='%s'/>" % CII_NAMESPACE),
                          (other_dir, "p.xml", "<Invoice xmlns='%s'/>" % UBL_NAMESPACES[0])):
        os.makedirs(d)
        with open(os.path.join(d, name), "w") as f:
            f.write(body)
    plain_dir = os.path.join(doctype_root, "d")

    def named(*choice):
        return [a for c in choice for a in ("--stylesheets", c)]

    def recording(*argv):
        status, err = _main(manifest, ["--corpus", root] + list(argv), _Stub())
        assert status == 0, (argv, status, err)

    recording("--documents", plain_dir, *named("ss-ubl:x/xsl/ubl.xsl"))
    tree = _tree(recorded)
    assert sorted(tree) == sorted("%s/d/%s.json" % (ubl_ss, n) for n in ("bare.xml", "ent.xml", "plain.xml")), sorted(tree)
    for n, text in (("bare.xml", "<!DOCTYPE Invoice><Invoice xmlns='%s'/>" % UBL_NAMESPACES[0]),
                    ("plain.xml", "<Invoice xmlns='%s'/>" % UBL_NAMESPACES[0])):
        got = json.loads(tree["%s/d/%s.json" % (ubl_ss, n)])
        assert got["document_sha256"] == sha256(text.encode()), got
        assert list(got)[:5] == ["format_version", "reference", "document", "manifest_sha256", "stylesheet"], list(got)
    assert not os.path.exists(os.path.join(expectations, "documents", "saxon", ".saxon.part")) and not os.path.exists(
        os.path.join(expectations, "documents", ".saxon.part")), "the part directory stayed"
    assert _tree(os.path.join(expectations, "saxon")) == {"marker.txt": b"corpus"}, "the corpus recordings were touched"
    first = _tree(recorded)
    recording("--documents", other_dir, *named("ss-ubl:x/xsl/ubl.xsl"))
    recording("--documents", cii_dir, *named("ss-cii:*.xsl"))
    both = _tree(recorded)
    assert sorted(set(both) - set(first)) == sorted(["%s/e/p.xml.json" % ubl_ss, "%s/f/c.xml.json" % cii_ss]), sorted(both)
    assert all(both[k] == v for k, v in first.items()), "a second directory changed the first"
    os.remove(os.path.join(plain_dir, "bare.xml"))
    recording("--documents", plain_dir, *named("ss-ubl:x/xsl/ubl.xsl"))
    again = _tree(recorded)
    assert sorted(set(both) - set(again)) == ["%s/d/bare.xml.json" % ubl_ss], "a record of a directory keeps a gone document"
    assert all(again[k] == v for k, v in both.items() if k in again), "another directory or stylesheet changed"
    with open(os.path.join(plain_dir, "bare.xml"), "w") as f:
        f.write("<!DOCTYPE Invoice><Invoice xmlns='%s'/>" % UBL_NAMESPACES[0])
    recording("--documents", plain_dir, *named("ss-ubl:x/xsl/ubl.xsl"))
    assert _tree(recorded) == both
    # --stylesheets repeats, and --out names the directory that receives saxon/
    both_dir = os.path.join(tmp, "dirs", "g")
    os.makedirs(both_dir)
    for name, body in (("u.xml", "<Invoice xmlns='%s'/>" % UBL_NAMESPACES[0]),
                       ("c.xml", "<rsm:CrossIndustryInvoice xmlns:rsm='%s'/>" % CII_NAMESPACE)):
        with open(os.path.join(both_dir, name), "w") as f:
            f.write(body)
    recording("--documents", both_dir, "--out", os.path.join(tmp, "two"), *named("ss-ubl:x/xsl/ubl.xsl", "ss-cii:*.xsl"))
    assert sorted(_tree(os.path.join(tmp, "two"))) == sorted(["saxon/%s/g/u.xml.json" % ubl_ss, "saxon/%s/g/c.xml.json" % cii_ss])
    # a refused invocation changes nothing
    standing = _tree(expectations)
    for argv, status, fragment in (
        (named("ss-ubl:x/xsl/ubl.xsl"), 2, "--stylesheets"),
        (["--documents", plain_dir, "--stylesheets", "ss-ubl"], 2, "ID:GLOB"),
        (["--documents", plain_dir] + named("ss-ubl:x/xsl/data.xml"), 2, ".xsl"),
        (["--documents", plain_dir] + named("ss-ubl:"), 2, "ID:GLOB"),
        (["--documents", plain_dir] + named(":x/xsl/ubl.xsl"), 2, "ID:GLOB"),
        (["--documents", plain_dir, "--out", expectations] + named("ss-ubl:x/xsl/ubl.xsl"), 2, "would replace"),
        (["--documents", plain_dir] + named("nope:x/xsl/ubl.xsl"), 1, "nope"),
        (["--documents", plain_dir] + named("ss-ubl:x/xsl/none.xsl"), 1, "matches nothing"),
    ):
        got, err = _main(manifest, ["--corpus", root] + argv, _Stub())
        assert got == status and fragment in err, (argv, got, err)
        assert _tree(expectations) == standing, argv

    # failures leave the recorded tree as it was
    marker = os.path.join(out_a, "saxon", "marker.txt")
    with open(marker, "w") as f:
        f.write("old")
    before = _tree(out_a)
    dynamic = os.path.join(doctype_root, "dyn")
    os.makedirs(dynamic)
    for n, body in {"a.xml": "", "b.xml": "<!-- dynamic XPTY0004 -->", "c.xml": "<!-- dynamic FORG0001 -->",
                    "d.xml": ""}.items():
        with open(os.path.join(dynamic, n), "w") as f:
            f.write("<Invoice xmlns='%s'>%s</Invoice>" % (UBL_NAMESPACES[0], body))
    out_e = os.path.join(tmp, "e")
    report = _record(root, manifest, ubl_only, out_e, _Stub(), documents=dynamic)
    assert report.lines == ["%s: paired 4, recorded 2, refused 2" % ubl_ss], report.lines
    got = {n: json.loads(_tree(os.path.join(out_e, "saxon"))["%s/dyn/%s.xml.json" % (ubl_ss, n)]) for n in "abcd"}
    assert [got[n].get("refusal") for n in "abcd"] == [None, "XPTY0004", "FORG0001", None], got
    assert all("svrl" not in got[n] and got[n]["findings"] == [] for n in "bc"), got
    assert all("svrl" in got[n] for n in "ad"), "a document after a dynamic error keeps its SVRL"
    # an error without a code anywhere is a failure, not a recording
    os.makedirs(os.path.join(doctype_root, "nocode"))
    with open(os.path.join(doctype_root, "nocode", "x.xml"), "w") as f:
        f.write("<Invoice xmlns='%s'><!-- dynamic --></Invoice>" % UBL_NAMESPACES[0])
    _raises("no error code", _record, root, manifest, ubl_only, out_a, _Stub(), documents=os.path.join(doctype_root, "nocode"))
    _raises("no error report", _record, root, manifest, selection, out_a, lambda *a: (0, ""))
    _raises("exited 1", _record, root, manifest, selection, out_a, lambda *a: (1, ""))
    assert _tree(out_a) == before, "a failed recording touched the tree"

    # every selected stylesheet is recorded: no document of its syntax, or no stylesheet at all, is an error
    stub = _Stub()
    _raises(cii_ss, _record, root, manifest, selection, out_a, stub, documents=os.path.join(doctype_root, "d"))
    assert not stub.calls, "a container ran before the pairing was checked"
    _raises("ss-cii", _record, root, manifest, {"ss-cii": ["*.xslt"]}, out_a, _Stub())
    assert _tree(out_a) == before

    # syntax of a stylesheet: both or neither namespace
    for id, fragment in (("ss-both", "both"), ("ss-none", "neither")):
        _raises(id, _record, root, manifest, {id: ["*.xsl"]}, out_a, _Stub())
        _raises(fragment, _record, root, manifest, {id: ["*.xsl"]}, out_a, _Stub())

    # inputs: tampered archive, document source and jar; no reference
    for id, name in (("ss-ubl", "ss-ubl.zip"), ("docs", "docs.zip"), ("jar", "saxon.jar")):
        path = os.path.join(root, id, name)
        with open(path, "rb") as f:
            data = f.read()
        with open(path, "wb") as f:
            f.write(data[:-1] + bytes([data[-1] ^ 1]))
        _raises(id, _record, root, manifest, selection, out_a, _Stub())
        with open(path, "wb") as f:
            f.write(data)
    assert _tree(out_a) == before
    _raises("saxon-he-12.9", _record, root, dict(manifest, references=[]), selection, out_a, _Stub())
    # a reference is looked up by its id
    image2 = "example.invalid/jre@sha256:" + "c" * 64
    two = dict(manifest, references=manifest["references"] + [{"id": "other-1", "image": image2, "jar": "jar"}])
    assert reference(two, root, "other-1") == (image2, [os.path.join(root, "jar", "saxon.jar")])
    assert reference(two, root)[0] == manifest["references"][0]["image"]
    _raises("nope-1", reference, two, root, "nope-1")

    # a classpath reference gives every jar, in order and verified, each mounted as a file of its own
    os.makedirs(os.path.join(root, "jar2"))
    with open(os.path.join(root, "jar2", "other.jar"), "wb") as f:
        f.write(b"jar2")
    jar = next(e for e in manifest["artefacts"] if e["id"] == "jar")
    other = dict(jar, id="jar2", url="https://example.invalid/other.jar", sha256=_sha(os.path.join(root, "jar2", "other.jar")))
    path = {"artefacts": manifest["artefacts"] + [other],
            "references": [{"id": "path-1", "image": image2, "classpath": ["jar2", "jar"]}]}
    jars = [os.path.join(root, "jar2", "other.jar"), os.path.join(root, "jar", "saxon.jar")]
    assert reference(path, root, "path-1") == (image2, jars)
    assert java_command(jars)[-2:] == ["-cp", "/opt/saxon/other.jar:/opt/saxon/saxon.jar"], java_command(jars)
    _raises("jar2", reference, dict(path, artefacts=manifest["artefacts"] + [dict(other, sha256="0" * 64)]), root, "path-1")
    global _docker
    saved_docker, seen = _docker, []
    _docker = lambda args, image: seen.append(args) or subprocess.CompletedProcess(args, 0, "", "")
    try:
        container(image2, jars, [], ["true"])
        _raises("saxon.jar", container, image2, jars + [os.path.join(tmp, "saxon.jar")], [], ["true"])
    finally:
        _docker = saved_docker
    (args,) = seen
    assert [a for a in args if a.startswith("type=bind")] == [
        "type=bind,src=%s,dst=/opt/saxon/other.jar,readonly" % jars[0],
        "type=bind,src=%s,dst=/opt/saxon/saxon.jar,readonly" % jars[1]], args

    # the shared jar lookup names the artefact; publish takes the subdirectory name
    assert artefact_file(manifest, root, "jar")[1] == os.path.join(root, "jar", "saxon.jar")
    _raises("nope", artefact_file, manifest, root, "nope")
    # a form pin's file is named by `file`, not by its url
    jar = next(e for e in manifest["artefacts"] if e["id"] == "jar")
    placed = dict(jar, access="form", file="saxon.jar", url="https://example.invalid/downloads")
    assert artefact_file({"artefacts": [placed]}, root, "jar")[1] == os.path.join(root, "jar", "saxon.jar")
    part = os.path.join(out_a, ".other.part")
    os.makedirs(part)
    publish(out_a, "other", part)
    assert os.path.isdir(os.path.join(out_a, "other")) and not os.path.exists(part)
    assert os.path.isdir(os.path.join(out_a, "saxon")), "publish replaced another subdirectory"

    # --claiming keeps the documents whose index entry claims one of the packs; no index, or a listed key
    # without its file, is an error
    mutants = os.path.join(tmp, "mutants")
    kept = os.path.join(mutants, "mutants-x")
    os.makedirs(os.path.join(kept, "s"))
    for name in ("a.xml", "s/b.xml", "c.xml"):
        with open(os.path.join(kept, name), "w") as f:
            f.write("<%s/>" % name[-5])
    claims = {"a.xml": [["p1", "CII"]], "s/b.xml": [["p1", "UBL"], ["p2", "UBL"]], "c.xml": []}
    index = [{"key": "mutants-x/" + k, "claims": c} for k, c in claims.items()]
    index.append({"key": "mutants-y/z.xml", "claims": [["p1", "CII"]]})
    _raises("index.json", lambda: list(directory_documents(kept, ["p1"])))
    with open(os.path.join(mutants, "index.json"), "w") as f:
        json.dump(index, f)
    pick = lambda packs: sorted(k for k, _ in directory_documents(kept, packs))
    assert pick(["p1"]) == ["mutants-x/a.xml", "mutants-x/s/b.xml"], pick(["p1"])
    assert pick(["p2"]) == ["mutants-x/s/b.xml"] and pick(["p1", "p2"]) == pick(["p1"]) and pick(["p3"]) == []
    assert pick(None) == ["mutants-x/a.xml", "mutants-x/c.xml", "mutants-x/s/b.xml"], pick(None)
    os.remove(os.path.join(kept, "a.xml"))
    _raises("mutants-x/a.xml", lambda: list(directory_documents(kept, ["p1"])))
    assert sha256(b"<a/>") == hashlib.sha256(b"<a/>").hexdigest()

    # documents_main: --claiming needs --documents; --release with --documents records below
    # releases/<ID>/documents and never into the corpus recordings or the release's own tree
    seen = []

    def stub(root, manifest, out, manifest_sha256, documents=None, release=None, claiming=None):
        seen.append((out, documents, release, claiming))
        return (1,)

    saved_manifest = fetch.load_manifest
    fetch.load_manifest = lambda path: {}
    try:
        def run(*argv):
            with contextlib.redirect_stderr(io.StringIO()) as err, contextlib.redirect_stdout(io.StringIO()):
                status = documents_main(["--corpus", tmp] + list(argv), "t.py", "t", stub, "%d docs", lambda: None,
                                        releases=True)
            return status, err.getvalue()

        expectations = os.path.join(tmp, "expectations")
        assert run("--documents", kept, "--release", "r1", "--claiming", "p1,p2")[0] == 0
        assert seen == [(os.path.join(expectations, "releases", "r1", "documents"), kept, "r1", ["p1", "p2"])], seen
        assert run("--documents", kept)[0] == 0 and seen[-1] == (
            os.path.join(expectations, "documents"), kept, None, None), seen[-1]
        seen.clear()
        for argv in (["--claiming", "p1"], ["--documents", kept, "--claiming", ","]):
            status, err = run(*argv)
            assert status == 2 and "--claiming" in err, (argv, status, err)
        for out in (expectations, expectations + os.sep, os.path.join(expectations, "releases", "r1")):
            status, err = run("--documents", kept, "--release", "r1", "--out", out)
            assert status == 2 and "would replace" in err, (out, status, err)
        assert not seen, "a refused route ran"
        assert run("--release", "r1", "--out", os.path.join(expectations, "releases", "r1"))[0] == 0
    finally:
        fetch.load_manifest = saved_manifest

    # an unset root is a usage error, a missing docker an error naming the image
    saved = os.environ.pop("NOTAR_CORPUS", None)
    try:
        with contextlib.redirect_stderr(io.StringIO()):
            assert main([]) == 2
            assert main(["--bogus"]) == 2
    finally:
        if saved is not None:
            os.environ["NOTAR_CORPUS"] = saved
    saved_path = os.environ["PATH"]
    os.environ["PATH"] = os.path.join(tmp, "no-docker")
    try:
        _raises("example.invalid/jre@sha256:", ensure_image, manifest["references"][0]["image"])
    finally:
        os.environ["PATH"] = saved_path


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        _self_test(tmp)
    print("self-test ok")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
