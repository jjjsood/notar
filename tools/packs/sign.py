#!/usr/bin/env python3
"""Sign pack files with a cosign key pair.

Usage: sign.py --key COSIGN.KEY FILE...
       sign.py --self-test

For each FILE, runs `cosign signing-config create --out CONFIG` (an empty signing config, so no
transparency log or timestamp service is contacted) and then `cosign sign-blob --yes --key
COSIGN.KEY --signing-config CONFIG --bundle BUNDLE FILE` (cosign v3), and writes the base64
signature from BUNDLE's messageSignature to FILE.sig, one line. The key's password comes from
cosign's own prompt or from COSIGN_PASSWORD. A cosign failure writes no new FILE.sig, leaves an
existing one untouched and stops the run; signatures already written for earlier files stay.

Exit status: 0 all signed, 1 cosign failed or a file is unreadable, 2 usage error.
"""
import argparse
import json
import os
import stat
import subprocess
import sys
import tempfile


def _cosign(*arguments):
    try:
        done = subprocess.run(["cosign", *arguments], stdout=subprocess.DEVNULL, check=False)
    except FileNotFoundError:
        raise OSError("cosign is not on PATH")
    if done.returncode != 0:
        raise OSError("cosign %s exited with status %d" % (arguments[0], done.returncode))


def sign(key, path):
    """Writes path + '.sig' from the bundle cosign writes, atomically; raises OSError on failure."""
    if not os.path.isfile(path):
        raise OSError("%s is not a file" % path)
    with tempfile.TemporaryDirectory() as tmp:
        config = os.path.join(tmp, "signing-config.json")
        bundle = os.path.join(tmp, "bundle.json")
        _cosign("signing-config", "create", "--out", config)
        _cosign("sign-blob", "--yes", "--key", key, "--signing-config", config,
                "--bundle", bundle, path)
        try:
            with open(bundle, encoding="utf-8") as f:
                signature = json.load(f)["messageSignature"]["signature"]
        except (ValueError, KeyError, TypeError) as e:
            raise OSError("cosign wrote no signature for %s: %s" % (path, e))
    part = path + ".sig.part"
    with open(part, "w", encoding="ascii") as f:
        f.write(signature + "\n")
    os.replace(part, path + ".sig")


def _stub(directory):
    """A `cosign` that, like v3, prints nothing on stdout, refuses `sign-blob` without a signing
    config and `--bundle`, writes the signature into the bundle, and fails on demand."""
    script = os.path.join(directory, "cosign")
    with open(script, "w") as f:
        f.write('#!/bin/sh\n'
                'printf "%s\\n" "$@" >> "$STUB_ARGS"\n'
                '[ -n "$STUB_FAIL" ] && exit 3\n'
                'command=$1\n'
                'shift\n'
                'out= bundle= config=\n'
                'while [ $# -gt 0 ]; do\n'
                '  case $1 in\n'
                '    --out) out=$2; shift;;\n'
                '    --bundle) bundle=$2; shift;;\n'
                '    --signing-config) config=$2; shift;;\n'
                '  esac\n'
                '  shift\n'
                'done\n'
                'if [ "$command" = signing-config ]; then printf "{}" > "$out"; exit 0; fi\n'
                '[ -n "$bundle" ] && [ -f "$config" ] || exit 4\n'
                'printf \'{"messageSignature":{"signature":"c3R1YnNpZw=="}}\' > "$bundle"\n')
    os.chmod(script, os.stat(script).st_mode | stat.S_IXUSR)


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        bin_dir = os.path.join(tmp, "bin")
        os.mkdir(bin_dir)
        _stub(bin_dir)
        args = os.path.join(tmp, "args")
        os.environ["PATH"] = bin_dir + os.pathsep + os.environ["PATH"]
        os.environ["STUB_ARGS"] = args
        os.environ.pop("STUB_FAIL", None)
        pack = os.path.join(tmp, "a.pack")
        other = os.path.join(tmp, "b.pack")
        for p in (pack, other):
            with open(p, "wb") as f:
                f.write(b"bytes")

        assert main(["--key", "cosign.key", pack, other]) == 0
        for p in (pack, other):
            with open(p + ".sig", "rb") as f:
                assert f.read() == b"c3R1YnNpZw==\n", "the bundle's signature, one line"
        with open(args) as f:
            lines = f.read().split("\n")[:-1]
        sign_blob = lines[lines.index("sign-blob"):][:9]
        assert sign_blob[:4] == ["sign-blob", "--yes", "--key", "cosign.key"], sign_blob
        assert "--bundle" in sign_blob and "--signing-config" in sign_blob and other not in sign_blob
        assert lines.count("signing-config") == 2 and lines.count("sign-blob") == 2
        assert not [n for n in os.listdir(tmp) if n.endswith(".part")]

        os.environ["STUB_FAIL"] = "1"
        assert main(["--key", "cosign.key", pack]) == 1
        with open(pack + ".sig", "rb") as f:
            assert f.read() == b"c3R1YnNpZw==\n", "a failure leaves an existing signature as it is"
        os.remove(pack + ".sig")
        assert main(["--key", "cosign.key", pack]) == 1
        assert not os.path.exists(pack + ".sig"), "a failure leaves no signature"
        assert not os.path.exists(pack + ".sig.part")

        assert main(["--key", "cosign.key", os.path.join(tmp, "missing.pack")]) == 1
        os.environ["PATH"] = ""
        assert main(["--key", "cosign.key", pack]) == 1, "no cosign on PATH"
    print("self-test ok")


def main(argv):
    parser = argparse.ArgumentParser(prog="sign.py", description="Sign pack files with cosign.")
    parser.add_argument("--key", help="the cosign private key")
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("files", nargs="*", metavar="FILE")
    try:
        args = parser.parse_args(argv)
    except SystemExit as e:
        return e.code
    if args.self_test:
        self_test()
        return 0
    if not args.key or not args.files:
        print("usage: sign.py --key COSIGN.KEY FILE...", file=sys.stderr)
        return 2
    for path in args.files:
        try:
            sign(args.key, path)
        except OSError as e:
            print("error: %s" % e, file=sys.stderr)
            return 1
        print("%s.sig" % path)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
