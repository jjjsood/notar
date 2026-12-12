#!/usr/bin/env python3
"""Fetch the pinned rule artefacts, schema sets and test corpora and verify every hash.

Usage: fetch.py [DEST_DIR]   (default: $NOTAR_CORPUS)
       fetch.py --self-test

manifest.json beside this script lists the entries. DEST_DIR receives <id>/<file>
for a `direct` download and <id>/ for a `git-commit` checkout; a `form` entry
is never requested, its file is placed by hand at <id>/<file>. What is already
present is hashed, not fetched again. One line per entry goes to stdout; the
exit status is 1 if any entry failed, 2 for a usage or manifest error. Only
<id>/ directories are written to; anything else under DEST_DIR is left alone.
"""
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import urllib.request

MANIFEST = os.path.join(os.path.dirname(os.path.abspath(__file__)), "manifest.json")
VERDICTS = ("embed", "load only", "redistributable", "fetch only")
ACCESS = ("direct", "git-commit", "form")
ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
HEX40_RE = re.compile(r"^[0-9a-f]{40}$")
IMAGE_RE = re.compile(r"^[a-z0-9][a-z0-9._/:-]*@sha256:[0-9a-f]{64}$")


class EntryError(Exception):
    """One entry failed; the message is its report line after `<id>: `."""


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


# Entries no recording depends on; editing one leaves the manifest hash unchanged.
UNRECORDED_KINDS = ("licence text", "message texts", "unicode data")


def manifest_sha256(path=None):
    """SHA-256 of the manifest in canonical JSON (sorted keys, no whitespace, UTF-8) without its
    `licence text`, `message texts` and `unicode data` artefacts.

    The Rust reader `notar_conformance::manifest_sha256` computes the same digest.
    """
    with open(path or MANIFEST, encoding="utf-8") as f:
        data = json.load(f)
    data["artefacts"] = [a for a in data["artefacts"] if a.get("kind") not in UNRECORDED_KINDS]
    text = json.dumps(data, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def tree_hash(directory):
    """SHA-256 over `<hex>  <name>\\n` of every tracked file, names sorted bytewise.

    Equals `git ls-files -z | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum` run in
    `directory`.
    """
    listing = subprocess.run(["git", "-C", directory, "ls-files", "-z"], capture_output=True)
    if listing.returncode != 0:
        raise EntryError("git ls-files failed: %s" % listing.stderr.decode(errors="replace").strip())
    text = hashlib.sha256()
    for name in sorted(n for n in listing.stdout.split(b"\0") if n):
        if re.search(rb"[\\\n\r]", name):
            raise EntryError("path not hashable: %s" % name.decode(errors="replace"))
        try:
            digest = sha256_file(os.path.join(directory.encode(), name))
        except OSError as e:
            raise EntryError("unreadable file %s: %s" % (name.decode(errors="replace"), e.strerror))
        text.update(digest.encode() + b"  " + name + b"\n")
    return text.hexdigest()


def download(url, target):
    """Download `url` to `target` through `<target>.part`; no file is left on failure."""
    part = target + ".part"
    request = urllib.request.Request(url, headers={"User-Agent": "notar-corpus-fetch"})
    try:
        with urllib.request.urlopen(request, timeout=120) as response, open(part, "wb") as out:
            shutil.copyfileobj(response, out)
        os.replace(part, target)
    except BaseException:
        if os.path.exists(part):
            os.remove(part)
        raise


def _git_checkout(entry, target):
    part = target + ".part"
    shutil.rmtree(part, ignore_errors=True)
    steps = [
        ["git", "init", "-q", part],
        ["git", "-C", part, "fetch", "-q", "--depth", "1", entry["url"], entry["commit"]],
        ["git", "-C", part, "-c", "core.autocrlf=false", "-c", "core.eol=lf", "checkout", "-q", "FETCH_HEAD"],
    ]
    try:
        for cmd in steps:
            done = subprocess.run(cmd, capture_output=True, env=dict(os.environ, GIT_TERMINAL_PROMPT="0"))
            if done.returncode != 0:
                what = cmd[3] if cmd[1] == "-C" else cmd[1]
                raise EntryError("git %s failed: %s" % (what, done.stderr.decode(errors="replace").strip()))
        os.rename(part, target)
    except BaseException:
        shutil.rmtree(part, ignore_errors=True)
        raise


def _validate(entry):
    if not isinstance(entry, dict):
        raise EntryError("malformed entry: not an object")
    bad = []
    if not (isinstance(entry.get("id"), str) and ID_RE.match(entry["id"])):
        bad.append("id")
    for key in ("url", "version", "licence_stated"):
        if not (isinstance(entry.get(key), str) and entry[key]):
            bad.append(key)
    if entry.get("access") not in ACCESS:
        bad.append("access")
    if entry.get("licence_verdict") not in VERDICTS:
        bad.append("licence_verdict")
    if not (isinstance(entry.get("sha256"), str) and HEX64_RE.match(entry["sha256"])):
        bad.append("sha256")
    if entry.get("access") == "git-commit" and not (
        isinstance(entry.get("commit"), str) and HEX40_RE.match(entry["commit"])
    ):
        bad.append("commit")
    if entry.get("access") == "form":
        f = entry.get("file")
        if not (isinstance(f, str) and f and f == os.path.basename(f) and f not in (".", "..")):
            bad.append("file")
    if bad:
        raise EntryError("malformed entry: missing or invalid " + ", ".join(bad))


def direct_name(entry):
    name = os.path.basename(urllib.parse.unquote(urllib.parse.urlparse(entry["url"]).path))
    if not name:
        raise EntryError("malformed entry: url has no file name")
    return name


def _process(entry, dest):
    _validate(entry)
    target = os.path.join(dest, entry["id"])
    if entry["access"] == "form":
        path = os.path.join(target, entry["file"])
        if not os.path.isfile(path):
            raise EntryError("place by hand: download from %s, save as %s" % (entry["url"], os.path.abspath(path)))
        return _compare(entry["sha256"], sha256_file(path))
    if entry["access"] == "direct":
        path = os.path.join(target, direct_name(entry))
        if not os.path.isfile(path):
            os.makedirs(target, exist_ok=True)
            try:
                download(entry["url"], path)
            except Exception as e:
                try:
                    os.rmdir(target)
                except OSError:
                    pass
                raise EntryError("download failed: %s" % (getattr(e, "reason", None) or e))
        return _compare(entry["sha256"], sha256_file(path))
    if not os.path.isdir(target):
        _git_checkout(entry, target)
    if not os.path.exists(os.path.join(target, ".git")):
        raise EntryError("not a git checkout")
    head = subprocess.run(["git", "-C", target, "rev-parse", "HEAD"], capture_output=True, text=True)
    if head.returncode != 0 or head.stdout.strip() != entry["commit"]:
        raise EntryError("checkout is at %s, pinned %s" % (head.stdout.strip() or "unknown", entry["commit"]))
    subdir = os.path.join(target, entry.get("path_in_repo", ""))
    if not os.path.isdir(subdir):
        raise EntryError("path_in_repo %s missing in checkout" % entry.get("path_in_repo"))
    return _compare(entry["sha256"], tree_hash(subdir))


def _compare(expected, actual):
    if expected != actual:
        raise EntryError("hash mismatch (expected %s, got %s)" % (expected, actual))
    return "ok"


def _process_reference(entry, artefacts):
    if not (isinstance(entry, dict) and isinstance(entry.get("id"), str) and ID_RE.match(entry["id"])):
        raise EntryError("malformed entry: missing or invalid id")
    image = entry.get("image")
    if not (isinstance(image, str) and IMAGE_RE.match(image)):
        raise EntryError("malformed image digest %s" % image)
    if ("jar" in entry) == ("classpath" in entry):
        raise EntryError("malformed entry: needs exactly one of jar and classpath")
    jars = entry.get("classpath", [entry.get("jar")])
    if not (isinstance(jars, list) and jars):
        raise EntryError("malformed entry: classpath is not a list of artefact ids")
    for named in [*jars, *entry.get("vesids", {})]:
        if named not in artefacts:
            raise EntryError("%s: not an artefact of the manifest" % named)
    return "ok (image, not fetched)"


def check_all(manifest, dest):
    """Check every entry of the manifest data under `dest`; return (report lines, failure count)."""
    entries = [(e, False) for e in manifest["artefacts"]] + [(e, True) for e in manifest["references"]]
    ids = [e["id"] for e, _ in entries if isinstance(e, dict) and isinstance(e.get("id"), str)]
    artefacts = [e.get("id") for e, is_ref in entries if not is_ref and isinstance(e, dict)]
    lines, failed = [], 0
    for n, (entry, is_ref) in enumerate(entries):
        label = entry["id"] if isinstance(entry, dict) and isinstance(entry.get("id"), str) else "entry #%d" % n
        try:
            if ids.count(label) > 1:
                raise EntryError("malformed entry: duplicate id")
            lines.append("%s: %s" % (label, _process_reference(entry, artefacts) if is_ref else _process(entry, dest)))
        except EntryError as e:
            failed += 1
            lines.append("%s: %s" % (label, e))
    return lines, failed


def load_manifest(path):
    try:
        with open(path, encoding="utf-8") as f:
            data = json.load(f)
    except (OSError, ValueError) as e:
        raise ValueError(getattr(e, "strerror", None) or e)
    if not (isinstance(data, dict) and all(isinstance(data.get(k), list) for k in ("artefacts", "references"))):
        raise ValueError("not an object with `artefacts` and `references` arrays")
    return data


def main(argv, manifest=MANIFEST):
    if argv[1:] == ["--self-test"]:
        self_test()
        return 0
    dest = argv[1] if len(argv) > 1 else os.environ.get("NOTAR_CORPUS")
    if not dest or len(argv) > 2:
        print("usage: fetch.py [DEST_DIR] | --self-test  (default dir: $NOTAR_CORPUS)", file=sys.stderr)
        return 2
    try:
        data = load_manifest(manifest)
    except ValueError as e:
        print("error: %s: %s" % (manifest, e), file=sys.stderr)
        return 2
    os.makedirs(dest, exist_ok=True)
    lines, failed = check_all(data, dest)
    print("\n".join(lines))
    return 1 if failed else 0


# --- self-test ---------------------------------------------------------------


def _git(cwd, *args):
    cmd = ["git", "-c", "user.name=t", "-c", "user.email=t@example.org", "-C", cwd] + list(args)
    return subprocess.run(cmd, check=True, capture_output=True).stdout


def _shell_tree_hash(path):
    script = "git ls-files -z | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum"
    out = subprocess.run(["sh", "-c", script], cwd=path, check=True, capture_output=True).stdout
    return out.split()[0].decode("ascii")


def _files_under(path):
    return sorted(os.path.join(d, f) for d, _, fs in os.walk(path) for f in fs)


def _by_id(lines):
    return {line.split(":", 1)[0]: line for line in lines}


def self_test():
    global download
    real_download = download
    with tempfile.TemporaryDirectory() as tmp:
        try:
            _self_test(tmp)
        finally:
            download = real_download
    print("self-test ok")


def _self_test(tmp):
    global download
    # fixture: a payload file, and a source repository with two commits and a sub/ directory
    payload = os.path.join(tmp, "payload.bin")
    with open(payload, "wb") as f:
        f.write(b"payload")
    payload_sha = hashlib.sha256(b"payload").hexdigest()
    src = os.path.join(tmp, "src")
    os.makedirs(os.path.join(src, "sub"))
    _git(src, "init", "-q")
    _git(src, "config", "uploadpack.allowAnySHA1InWant", "true")
    with open(os.path.join(src, "sub", "a b.xml"), "w") as f:
        f.write("one")
    _git(src, "add", "-A")
    _git(src, "commit", "-q", "-m", "one")
    c1 = _git(src, "rev-parse", "HEAD").decode().strip()
    with open(os.path.join(src, "sub", "ä.xml"), "w") as f:
        f.write("two")
    with open(os.path.join(src, "sub", "Z.xml"), "w") as f:
        f.write("three")
    _git(src, "add", "-A")
    _git(src, "commit", "-q", "-m", "two")
    c2 = _git(src, "rev-parse", "HEAD").decode().strip()
    tree = _shell_tree_hash(os.path.join(src, "sub"))
    assert tree_hash(os.path.join(src, "sub")) == tree, "tree hash differs from the shell pipeline"
    src_url = "file://" + src

    def entry(id, access, **kw):
        e = {"id": id, "url": "file://" + payload, "version": "1", "access": access, "sha256": payload_sha,
             "licence_stated": "x", "licence_verdict": "embed"}
        e.update(kw)
        return e

    def git_entry(id, commit, **kw):
        return entry(id, "git-commit", url=src_url, commit=commit, path_in_repo="sub/", sha256=tree, **kw)

    form_url = "https://example.invalid/form"
    calls = []

    def recording_download(url, target):
        calls.append(url)
        assert url != form_url, "form entry requested"
        return real_download(url, target)

    def refusing_download(url, target):
        raise AssertionError("downloaded " + url)

    real_download = download
    download = recording_download
    dest = os.path.join(tmp, "dest")
    os.makedirs(os.path.join(dest, "foreign-dir"))
    foreign = {os.path.join(dest, "foreign.txt"): b"keep", os.path.join(dest, "foreign-dir", "x"): b"keep too"}
    for p, b in foreign.items():
        with open(p, "wb") as f:
            f.write(b)
    manifest = {"artefacts": [
        entry("d-ok", "direct", url="file://" + payload),
        entry("d-bad", "direct", sha256="0" * 64),
        git_entry("g-ok", c2),
        entry("f-1", "form", url=form_url, file="f.zip"),
    ], "references": []}

    # first run: form file absent, altered download named, rest still checked
    lines, failed = check_all(manifest, dest)
    got = _by_id(lines)
    assert failed == 2, lines
    assert got["d-ok"] == "d-ok: ok" and got["g-ok"] == "g-ok: ok", lines
    assert got["d-bad"] == "d-bad: hash mismatch (expected %s, got %s)" % ("0" * 64, payload_sha), lines
    want = "f-1: place by hand: download from %s, save as %s" % (form_url, os.path.abspath(os.path.join(dest, "f-1", "f.zip")))
    assert got["f-1"] == want, lines
    assert form_url not in calls and len(calls) == 2, calls
    assert not os.path.exists(os.path.join(dest, "f-1")), "form entry created a directory"

    # second run over the filled directory: nothing is downloaded again
    os.makedirs(os.path.join(dest, "f-1"))
    with open(os.path.join(dest, "f-1", "f.zip"), "wb") as f:
        f.write(b"payload")
    download = refusing_download
    lines, failed = check_all(manifest, dest)
    got = _by_id(lines)
    assert failed == 1 and got["f-1"] == "f-1: ok" and got["d-ok"] == "d-ok: ok" and got["g-ok"] == "g-ok: ok", lines

    # altered download, altered checkout file, checkout at another commit
    with open(os.path.join(dest, "d-ok", "payload.bin"), "ab") as f:
        f.write(b"x")
    with open(os.path.join(dest, "g-ok", "sub", "Z.xml"), "ab") as f:
        f.write(b"x")
    shutil.copytree(os.path.join(dest, "g-ok"), os.path.join(dest, "g-old"))
    manifest["artefacts"].append(git_entry("g-old", c1))
    lines, failed = check_all(manifest, dest)
    got = _by_id(lines)
    altered = hashlib.sha256(b"payloadx").hexdigest()
    assert got["d-ok"] == "d-ok: hash mismatch (expected %s, got %s)" % (payload_sha, altered), lines
    assert got["g-ok"].startswith("g-ok: hash mismatch (expected %s, got " % tree), lines
    assert got["g-old"] == "g-old: checkout is at %s, pinned %s" % (c2, c1), lines
    assert got["f-1"] == "f-1: ok" and failed == 4, lines
    shutil.rmtree(os.path.join(dest, "g-old"))

    # malformed entries fail by entry, the rest pass
    download = recording_download
    bad = {"artefacts": [
        entry("ok-1", "direct"),
        {k: v for k, v in entry("no-sha", "direct").items() if k != "sha256"},
        entry("short-sha", "direct", sha256="a" * 63),
        entry("odd-access", "ftp"),
        entry("no-commit", "git-commit", url=src_url),
        entry("no-file", "form"),
        entry("bad-verdict", "direct", licence_verdict="maybe"),
        entry("ok-1", "direct"),
        entry("../escape", "direct"),
    ], "references": []}
    lines, failed = check_all(bad, os.path.join(tmp, "dest-bad"))
    assert failed == 9, lines
    assert all("ok-1: ok" not in l for l in lines), lines
    got = _by_id(lines)
    for id in ("no-sha", "short-sha", "odd-access", "no-commit", "no-file", "bad-verdict", "../escape"):
        assert got[id].startswith(id + ": malformed entry"), lines
    lines, failed = check_all({"artefacts": [entry("fine", "direct"), entry("odd-access", "ftp")], "references": []},
                              os.path.join(tmp, "dest-bad"))
    assert failed == 1 and lines[0] == "fine: ok", lines

    # a plain directory inside another repository is not a checkout of its own
    dest3 = os.path.join(src, "inside")
    os.makedirs(os.path.join(dest3, "g-plain", "sub"))
    lines, failed = check_all({"artefacts": [git_entry("g-plain", c2)], "references": []}, dest3)
    assert failed == 1 and lines == ["g-plain: not a git checkout"], lines

    # failed downloads leave no file and no .part
    dest2 = os.path.join(tmp, "dest2")
    miss = {"artefacts": [
        entry("d-missing", "direct", url="file://" + os.path.join(tmp, "absent.bin")),
        git_entry("g-unknown", "0" * 39 + "1"),
    ], "references": []}
    lines, failed = check_all(miss, dest2)
    got = _by_id(lines)
    assert failed == 2, lines
    assert got["d-missing"].startswith("d-missing: download failed"), lines
    assert got["g-unknown"].startswith("g-unknown: git fetch failed"), lines
    assert os.listdir(dest2) == [], os.listdir(dest2)

    # the destination's foreign content is untouched
    for p, b in foreign.items():
        with open(p, "rb") as f:
            assert f.read() == b, p

    # references: one valid and two malformed image digests, never fetched
    digest = "a" * 64
    refs = {"artefacts": [entry("j-1", "direct"), entry("j-2", "direct")], "references": [
        {"id": "r-ok", "image": "ghcr.io/example/saxon@sha256:" + digest, "jar": "j-1"},
        {"id": "r-short", "image": "ghcr.io/example/saxon@sha256:" + digest[:63], "jar": "j-1"},
        {"id": "r-tag", "image": "ghcr.io/example/saxon:12", "jar": "j-1"},
        {"id": "r-ok"},
    ]}
    lines, failed = check_all(refs, os.path.join(tmp, "dest-refs"))
    assert failed == 4 and not os.path.exists(os.path.join(tmp, "dest-refs", "r-ok")), lines
    refs["references"].pop()
    lines, failed = check_all(refs, os.path.join(tmp, "dest-refs"))
    got = _by_id(lines)
    assert failed == 2 and got["r-ok"] == "r-ok: ok (image, not fetched)", lines
    assert got["r-short"] == "r-short: malformed image digest ghcr.io/example/saxon@sha256:" + digest[:63], lines
    assert got["r-tag"] == "r-tag: malformed image digest ghcr.io/example/saxon:12", lines

    # references name one jar or a classpath, and every id they name is an artefact
    def ref(id, **kw):
        return dict(id=id, image="ghcr.io/example/saxon@sha256:" + digest, **kw)

    refs["references"] = [
        ref("r-path", classpath=["j-1", "j-2"], vesids={"j-2": "1"}),
        ref("r-both", jar="j-1", classpath=["j-2"]),
        ref("r-neither"),
        ref("r-empty", classpath=[]),
        ref("r-string", classpath="j-1"),
        ref("r-jar", jar="nope"),
        ref("r-entry", classpath=["j-1", "r-path"]),
        ref("r-vesid", jar="j-1", vesids={"nope": "1"}),
    ]
    lines, failed = check_all(refs, os.path.join(tmp, "dest-refs"))
    got = _by_id(lines)
    assert failed == 7 and got["r-path"] == "r-path: ok (image, not fetched)", lines
    for id in ("r-both", "r-neither"):
        assert got[id] == id + ": malformed entry: needs exactly one of jar and classpath", lines
    for id in ("r-empty", "r-string"):
        assert got[id] == id + ": malformed entry: classpath is not a list of artefact ids", lines
    for id, named in (("r-jar", "nope"), ("r-entry", "r-path"), ("r-vesid", "nope")):
        assert got[id] == "%s: %s: not an artefact of the manifest" % (id, named), lines

    # main: usage, unreadable manifest, exit status
    notjson = os.path.join(tmp, "notjson.json")
    with open(notjson, "w") as f:
        f.write("not json")
    saved = os.environ.pop("NOTAR_CORPUS", None)
    try:
        assert main(["fetch.py"], manifest=notjson) == 2
        assert main(["fetch.py", "a", "b"], manifest=notjson) == 2
        assert main(["fetch.py", os.path.join(tmp, "m")], manifest=notjson) == 2
        good = os.path.join(tmp, "good.json")
        with open(good, "w") as f:
            json.dump({"artefacts": [entry("ok-1", "direct")], "references": []}, f)
        assert main(["fetch.py", os.path.join(tmp, "m")], manifest=good) == 0
        os.environ["NOTAR_CORPUS"] = os.path.join(tmp, "m")
        assert main(["fetch.py"], manifest=good) == 0
        with open(good, "w") as f:
            json.dump({"artefacts": []}, f)
        assert main(["fetch.py"], manifest=good) == 2
    finally:
        os.environ.pop("NOTAR_CORPUS", None)
        if saved is not None:
            os.environ["NOTAR_CORPUS"] = saved
    _manifest_hash_self_test(tmp)


# The same text and digest sit in the `manifest_sha256` unit test of crates/notar-conformance/src/expectation.rs.
_HASH_VECTOR = r'''{"references":[{"id":"r","image":"img@sha256:aa"}],"artefacts":[
{"kind":"licence text","id":"l","note":"x"},{"kind":"message texts","id":"m"},{"kind":"unicode data","id":"u"},
{"z":1,"kind":"test corpus","id":"t","a":"Gr\u00f6\u00dfe \u20ac \"q\" \\ / \u0001 \n \t \u007f","n":[1,-2,true,null]}]}'''
_HASH_VECTOR_SHA256 = "766fe27f5c072e936684fcde150f1dd3e5e99d59bb16b006a6fb6f67e2ce8618"


def _manifest_hash_self_test(tmp):
    def hash_of(text):
        path = os.path.join(tmp, "vector.json")
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)
        return manifest_sha256(path)

    base = hash_of(_HASH_VECTOR)
    assert base == _HASH_VECTOR_SHA256, base
    for old, new in (('"note":"x"', '"note":"y"'), ('"kind":"message texts","id":"m"', '"kind":"message texts","id":"m2"'),
                     ('{"kind":"unicode data","id":"u"},', "")):
        assert old in _HASH_VECTOR and hash_of(_HASH_VECTOR.replace(old, new)) == base, old
    for old, new in (("img@sha256:aa", "img@sha256:ab"), ('"id":"t"', '"id":"t2"')):
        assert hash_of(_HASH_VECTOR.replace(old, new)) != base, old


if __name__ == "__main__":
    sys.exit(main(sys.argv))
