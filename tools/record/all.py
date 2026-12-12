#!/usr/bin/env python3
"""Fetch the corpus and record every reference result in one call.

Usage: all.py
       all.py --self-test

Runs ../corpus/fetch.py, saxon.py, expressions.py and kosit.py in that order, each without
arguments, then kosit.py --documents over the DOCTYPE and the schema-invalid test inputs, then
kosit.py --release for the configuration releases of XRechnung 2.3.1, 2.2.0 and 2.1.1, then
mustang.py, expressions.py with the Mustang reference, mustang.py --documents over the DOCTYPE
inputs and mustang.py --release for the references of Mustang 2.20.0, 2.13.0 and 2.4.0, then
phive.py, expressions.py with the phive reference (Saxon-HE, then phoxtrot with --engine) and
phive.py --documents over the DOCTYPE inputs, then mutate.py, which derives the mutants below
$NOTAR_CORPUS/mutants, and the recordings of the mutants: each mutant directory by its seed's reference
and, with --claiming, the mutants that claim a pack by that pack's reference and release (KoSIT for
the XRechnung and EN 16931 packs of its configuration releases, Mustang for the Factur-X packs,
phive for Peppol BIS 3 3.1.0), and last saxon.py --documents over the FNFE mutants with FNFE's two
compiled French stylesheets (--stylesheets); every one reads $NOTAR_CORPUS and writes to its default
place under it. A step's output is written through when it ends; the run closes with one
line per step giving its wall time and its count. The first failing step ends the run and the
finished steps stay in place.
Exit status: 0 recorded, the failing step's status, 2 usage error.
"""
import argparse
import contextlib
import io
import os
import re
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
STEPS = [("fetch", [sys.executable, os.path.join(HERE, "..", "corpus", "fetch.py")])] + [
    (name, [sys.executable, os.path.join(HERE, name + ".py")]) for name in ("saxon", "expressions", "kosit")
]
TEST_DATA = os.path.join(HERE, "..", "..", "crates", "notar-conformance", "tests", "data")
STEPS += [
    (name, [sys.executable, os.path.join(HERE, "kosit.py"), "--documents", os.path.join(TEST_DATA, name)])
    for name in ("doctype", "schema-invalid")
]
KOSIT = os.path.join(HERE, "kosit.py")
KOSIT_ARGV = [sys.executable, KOSIT]
STEPS += [
    ("kosit-" + version, [sys.executable, KOSIT, "--release", "xrechnung-config-" + date])
    for version, date in (("2.3.1", "2023-05-12"), ("2.2.0", "2022-11-15"), ("2.1.1", "2021-11-15"))
]
MUSTANG = [sys.executable, os.path.join(HERE, "mustang.py")]
STEPS += [
    ("mustang", MUSTANG),
    ("mustang-expressions", [sys.executable, os.path.join(HERE, "expressions.py"), "--reference", "mustang-2.26.0"]),
    ("mustang-doctype", MUSTANG + ["--documents", os.path.join(TEST_DATA, "doctype")]),
] + [("mustang-" + version, MUSTANG + ["--release", "mustang-" + version]) for version in ("2.20.0", "2.13.0", "2.4.0")]
PHIVE = [sys.executable, os.path.join(HERE, "phive.py")]
PHIVE_EXPRESSIONS = [sys.executable, os.path.join(HERE, "expressions.py"), "--reference", "phive-13.0.1"]
STEPS += [
    ("phive", PHIVE),
    ("phive-expressions", PHIVE_EXPRESSIONS),
    ("phoxtrot-expressions", PHIVE_EXPRESSIONS + ["--engine", "phoxtrot"]),
    ("phive-doctype", PHIVE + ["--documents", os.path.join(TEST_DATA, "doctype")]),
]


MUTANTS = "mutants"
KOSIT_PACKS = {  # configuration release date: the packs of its XRechnung and EN 16931 releases
    "2026-08-31": ("xrechnung-3.0.2+kosit-2026-08-31", "en16931-1.3.16+kosit-2026-08-31"),
    "2023-05-12": ("xrechnung-2.3.1+kosit-2023-05-12", "en16931-1.3.9+kosit-2023-05-12"),
    "2022-11-15": ("xrechnung-2.2.0+kosit-2022-11-15", "en16931-1.3.7+kosit-2022-11-15"),
    "2021-11-15": ("xrechnung-2.1.1+kosit-2021-11-15", "en16931-1.3.6a+kosit-2021-11-15"),
}
FACTURX_PACKS = {"2.20.0": "facturx-1.07.3", "2.13.0": "facturx-1.0.06", "2.4.0": "facturx-1.0.05"}


def mutant_steps(corpus):
    """The steps that derive the mutants below corpus and record them, after the corpus recordings."""
    def tree(name):
        return os.path.join(corpus, MUTANTS, "mutants-" + name)

    def documents(name, *packs):
        return ["--documents", tree(name)] + (["--claiming", ",".join(packs)] if packs else [])

    steps = [("mutate", [sys.executable, os.path.join(HERE, "..", "mutate", "mutate.py")]),
             ("kosit-mutants", KOSIT_ARGV + documents("kosit")),
             ("kosit-mutants-mustang", KOSIT_ARGV + documents("mustang", *KOSIT_PACKS["2026-08-31"]))]
    for version, date in (("2.3.1", "2023-05-12"), ("2.2.0", "2022-11-15"), ("2.1.1", "2021-11-15")):
        release = ["--release", "xrechnung-config-" + date]
        steps += [("kosit-%s-mutants%s" % (version, suffix), KOSIT_ARGV + release + documents(name, *KOSIT_PACKS[date]))
                  for suffix, name in (("", "kosit"), ("-mustang", "mustang"))]
    steps += [("mustang-mutants", MUSTANG + documents("mustang")),
              ("mustang-mutants-kosit", MUSTANG + documents("kosit", "facturx-1.09.2", "facturx-1.09.2-xrechnung-1.2-2.3"))]
    steps += [("mustang-%s-mutants" % version, MUSTANG + ["--release", "mustang-" + version]
               + documents("mustang", pack)) for version, pack in FACTURX_PACKS.items()]
    fnfe = "fr-ctc-france-rfe-1.4.0.04:FNFE_RFE_INVOICE/CII/EXTENDED-CTC-FR/2xslt/"
    return steps + [("phive-mutants", PHIVE + documents("phive")),
                    ("phive-mutants-mustang", PHIVE + documents("mustang", "peppol-bis3-3.1.0")),
                    ("saxon-mutants-fnfe", [sys.executable, os.path.join(HERE, "saxon.py"), "--documents", tree("fnfe")]
                     + [a for sheet in ("EXTENDED-CTC-FR-CII.xslt", "BR-FR-Flux2-Schematron-CII.xslt")
                        for a in ("--stylesheets", fnfe + sheet)])]


def run(steps):
    summary = []
    for name, argv in steps:
        start = time.monotonic()
        done = subprocess.run(argv, stdout=subprocess.PIPE, text=True)
        seconds = time.monotonic() - start
        sys.stdout.write(done.stdout)
        sys.stdout.flush()
        if done.returncode:
            for line in summary:
                print(line)
            sys.stdout.flush()
            print("error: %s failed with exit status %d" % (name, done.returncode), file=sys.stderr)
            return done.returncode
        lines = done.stdout.splitlines()
        # fetch prints one line per manifest entry, a recorder ends with its own totals
        count = "%d entries" % len(lines) if name == "fetch" else (lines or ["no output"])[-1]
        summary.append("%s: %.1f s, %s" % (name, seconds, count))
    for line in summary:
        print(line)
    return 0


# --- command line ------------------------------------------------------------------


def main(argv):
    parser = argparse.ArgumentParser(prog="all.py", description="Fetch the corpus and record every result.")
    parser.add_argument("--self-test", action="store_true")
    try:
        args = parser.parse_args(argv)
    except SystemExit as e:
        return e.code
    if args.self_test:
        self_test()
        return 0
    if not os.environ.get("NOTAR_CORPUS"):
        print("usage: NOTAR_CORPUS is not set", file=sys.stderr)
        return 2
    return run(STEPS + mutant_steps(os.environ["NOTAR_CORPUS"]))


# --- self-test ---------------------------------------------------------------


def _stub(log, name, lines, status=0):
    """A step that logs its name, arguments and corpus variable, prints lines and exits."""
    code = (
        "import os, sys\n"
        "with open(%r, 'a') as f: f.write('%%s %%d %%s\\n' %% (%r, len(sys.argv) - 1, os.environ.get('NOTAR_CORPUS')))\n"
        "for line in %r: print(line)\n"
        "sys.exit(%d)\n"
    ) % (log, name, lines, status)
    return name, [sys.executable, "-c", code]


def _run(steps):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        status = run(steps)
    return status, out.getvalue().splitlines(), err.getvalue()


NAMES = ["fetch", "saxon", "expressions", "kosit", "doctype", "schema-invalid", "kosit-2.3.1", "kosit-2.2.0",
         "kosit-2.1.1", "mustang", "mustang-expressions", "mustang-doctype", "mustang-2.20.0", "mustang-2.13.0",
         "mustang-2.4.0", "phive", "phive-expressions", "phoxtrot-expressions", "phive-doctype", "mutate",
         "kosit-mutants", "kosit-mutants-mustang", "kosit-2.3.1-mutants", "kosit-2.3.1-mutants-mustang",
         "kosit-2.2.0-mutants", "kosit-2.2.0-mutants-mustang", "kosit-2.1.1-mutants", "kosit-2.1.1-mutants-mustang",
         "mustang-mutants", "mustang-mutants-kosit", "mustang-2.20.0-mutants", "mustang-2.13.0-mutants",
         "mustang-2.4.0-mutants", "phive-mutants", "phive-mutants-mustang", "saxon-mutants-fnfe"]
PRINTED = [["a ok", "b ok", "c ok"]] + [["%s progress" % n, "%s total" % n] for n in NAMES[1:]]
COUNTS = ["3 entries"] + ["%s total" % n for n in NAMES[1:]]


def _self_test(tmp):
    global STEPS
    # the real steps, in order: the entry points without arguments, then the test inputs and the
    # Mustang and phive steps
    every = STEPS + mutant_steps("/c")
    assert [n for n, _ in every] == NAMES, every
    steps = dict(every)
    for name in ("fetch", "saxon", "expressions", "kosit", "mustang", "phive"):
        argv = steps[name]
        assert argv[0] == sys.executable and len(argv) == 2, argv
        assert os.path.basename(argv[1]) == name + ".py" and os.path.isfile(argv[1]), argv
    for name, recorder, directory in (("doctype", "kosit", "doctype"), ("schema-invalid", "kosit", "schema-invalid"),
                                      ("mustang-doctype", "mustang", "doctype"), ("phive-doctype", "phive", "doctype")):
        python, script, option, inputs = steps[name]
        assert (python, script, option) == (sys.executable, steps[recorder][1], "--documents"), steps[name]
        assert os.path.basename(inputs) == directory and any(n.endswith(".xml") for n in os.listdir(inputs)), inputs
    for name, release in (("kosit-2.3.1", "xrechnung-config-2023-05-12"), ("kosit-2.2.0", "xrechnung-config-2022-11-15"),
                          ("kosit-2.1.1", "xrechnung-config-2021-11-15")):
        assert steps[name] == steps["kosit"] + ["--release", release], steps[name]
    assert NAMES.index("kosit-2.3.1") == NAMES.index("schema-invalid") + 1, "the release steps follow schema-invalid"
    for version in ("2.20.0", "2.13.0", "2.4.0"):
        assert steps["mustang-" + version] == steps["mustang"] + ["--release", "mustang-" + version], version
    assert NAMES[NAMES.index("mustang-doctype") + 1:][:3] == ["mustang-2.20.0", "mustang-2.13.0", "mustang-2.4.0"], \
        "the release steps follow mustang-doctype"
    assert steps["mustang-expressions"] == steps["expressions"] + ["--reference", "mustang-2.26.0"], steps
    assert steps["phive-expressions"] == steps["expressions"] + ["--reference", "phive-13.0.1"], steps
    assert steps["phoxtrot-expressions"] == steps["phive-expressions"] + ["--engine", "phoxtrot"], steps

    # the mutants are derived after the corpus recordings and before any mutant is recorded; each mutant
    # step names its directory, its release and the packs it claims
    assert NAMES.index("mutate") == NAMES.index("phive-doctype") + 1 and NAMES.count("mutate") == 1
    assert steps["mutate"] == [sys.executable, os.path.join(HERE, "..", "mutate", "mutate.py")], steps["mutate"]
    assert os.path.isfile(steps["mutate"][1]), steps["mutate"]
    kosit, mustang, phive = steps["kosit"], steps["mustang"], steps["phive"]
    kosit_dates = {"2.3.1": "2023-05-12", "2.2.0": "2022-11-15", "2.1.1": "2021-11-15"}
    packs = lambda date: "xrechnung-%s+kosit-%s,en16931-%s+kosit-%s" % (
        {"2026-08-31": "3.0.2", "2023-05-12": "2.3.1", "2022-11-15": "2.2.0", "2021-11-15": "2.1.1"}[date], date,
        {"2026-08-31": "1.3.16", "2023-05-12": "1.3.9", "2022-11-15": "1.3.7", "2021-11-15": "1.3.6a"}[date], date)
    expected = {
        "kosit-mutants": kosit + ["--documents", "/c/mutants/mutants-kosit"],
        "kosit-mutants-mustang": kosit + ["--documents", "/c/mutants/mutants-mustang", "--claiming", packs("2026-08-31")],
        "mustang-mutants": mustang + ["--documents", "/c/mutants/mutants-mustang"],
        "mustang-mutants-kosit": mustang + ["--documents", "/c/mutants/mutants-kosit", "--claiming",
                                            "facturx-1.09.2,facturx-1.09.2-xrechnung-1.2-2.3"],
        "phive-mutants": phive + ["--documents", "/c/mutants/mutants-phive"],
        "phive-mutants-mustang": phive + ["--documents", "/c/mutants/mutants-mustang", "--claiming",
                                          "peppol-bis3-3.1.0"],
    }
    for version, date in kosit_dates.items():
        for suffix, directory in (("", "kosit"), ("-mustang", "mustang")):
            expected["kosit-%s-mutants%s" % (version, suffix)] = kosit + [
                "--release", "xrechnung-config-" + date, "--documents", "/c/mutants/mutants-" + directory,
                "--claiming", packs(date)]
    for version, pack in (("2.20.0", "facturx-1.07.3"), ("2.13.0", "facturx-1.0.06"), ("2.4.0", "facturx-1.0.05")):
        expected["mustang-%s-mutants" % version] = mustang + [
            "--release", "mustang-" + version, "--documents", "/c/mutants/mutants-mustang", "--claiming", pack]
    fnfe = "fr-ctc-france-rfe-1.4.0.04:FNFE_RFE_INVOICE/CII/EXTENDED-CTC-FR/2xslt/"
    expected["saxon-mutants-fnfe"] = steps["saxon"] + [
        "--documents", "/c/mutants/mutants-fnfe", "--stylesheets", fnfe + "EXTENDED-CTC-FR-CII.xslt",
        "--stylesheets", fnfe + "BR-FR-Flux2-Schematron-CII.xslt"]
    assert NAMES[-1] == "saxon-mutants-fnfe", "the FNFE recording is the last step"
    mutant_names = NAMES[NAMES.index("mutate") + 1:]
    assert sorted(mutant_names) == sorted(expected), mutant_names
    for name in mutant_names:
        assert steps[name] == expected[name], (name, steps[name])
    # mutants are recorded by the path of the corpus the run reads, never a fixed one
    assert dict(mutant_steps("/other"))["kosit-mutants"][-1] == "/other/mutants/mutants-kosit"
    assert dict(mutant_steps("/other"))["saxon-mutants-fnfe"][3] == "/other/mutants/mutants-fnfe"

    # all succeed: order, environment, output written through, one summary line per step
    log = os.path.join(tmp, "log")
    os.environ["NOTAR_CORPUS"] = tmp
    status, out, err = _run([_stub(log, n, p) for n, p in zip(NAMES, PRINTED)])
    assert status == 0 and err == "", (status, err)
    with open(log) as f:
        assert f.read().splitlines() == ["%s 0 %s" % (n, tmp) for n in NAMES]
    assert out[:-len(NAMES)] == sum(PRINTED, []), out
    for line, name, count in zip(out[-len(NAMES):], NAMES, COUNTS):
        assert re.fullmatch(r"%s: \d+\.\d s, %s" % (name, count), line), line

    # a failure at each position: its status, no later step, summaries of the finished ones only
    for k, status in enumerate([1 + i % 2 for i in range(len(NAMES))]):
        os.remove(log)
        got, out, err = _run([_stub(log, n, p, status if i == k else 0) for i, (n, p) in enumerate(zip(NAMES, PRINTED))])
        assert got == status, (k, got)
        assert err == "error: %s failed with exit status %d\n" % (NAMES[k], status), err
        with open(log) as f:
            assert [line.split()[0] for line in f] == NAMES[:k + 1], k
        printed = sum(PRINTED[:k + 1], [])
        assert out[:len(printed)] == printed, out
        assert [line.split(":")[0] for line in out[len(printed):]] == NAMES[:k], out

    # an unset or empty variable and an unknown argument are usage errors that run nothing
    saved, STEPS = STEPS, [_stub(log, "fetch", [])]
    os.remove(log)
    try:
        for value in (None, ""):
            os.environ.pop("NOTAR_CORPUS", None)
            if value is not None:
                os.environ["NOTAR_CORPUS"] = value
            err = io.StringIO()
            with contextlib.redirect_stderr(err):
                assert main([]) == 2, value
            assert "NOTAR_CORPUS is not set" in err.getvalue(), err.getvalue()
        with contextlib.redirect_stderr(io.StringIO()):
            assert main(["--bogus"]) == 2
        assert not os.path.exists(log), "a usage error ran a step"
    finally:
        STEPS = saved


def self_test():
    saved = os.environ.get("NOTAR_CORPUS")
    try:
        with tempfile.TemporaryDirectory() as tmp:
            _self_test(tmp)
    finally:
        os.environ.pop("NOTAR_CORPUS", None)
        if saved is not None:
            os.environ["NOTAR_CORPUS"] = saved
    print("self-test ok")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
