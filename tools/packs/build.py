#!/usr/bin/env python3
"""Build the rule packs notar-rules embeds from the pinned KoSIT validator configuration and the
pinned Factur-X / ZUGFeRD archive of FeRD.

Usage: build.py [--out DIR] [--corpus DIR]   (default: the notar-rules crate, $NOTAR_CORPUS)
       build.py --pack-files DIR [--corpus DIR]
       build.py --load-only [DIR] [--corpus DIR]   (default DIR: $NOTAR_CORPUS/packs)
       build.py --check FILE... [--corpus DIR]
       build.py --self-test

DIR/packs is replaced as a whole: one directory per pack, each with its manifest.xml, and
embedded.rs, which includes every distinct file once, gated on the notar-rules features of the
packs that hold it. The archives, the licence texts and the publishers' schema sets are
verified against ../corpus/manifest.json before anything is written (a pin missing from the
corpus is fetched first; one that is placed by hand is refused with its URL and the path to save
it to), artefact files are copied byte for byte, each schema of the KoSIT packs must equal its
publisher's, and the same inputs give the same bytes. Each pack also gets a business-terms.xml
that lists, per Schematron artefact and rule, the BT and BG identifiers its message names, and a
messages.xml of the message texts as templates, a computed value written {1}, {2} and so on.

--pack-files DIR writes one DIR/<pack name>.pack per pack and prints `<sha256>  <file name>`
for each, the format `sha256sum -c` reads. --load-only writes the same for the Peppol BIS
Billing 3.0 packs, one per pinned release, for the XRechnung and EN 16931 packs of the
earlier XRechnung releases, one pair per pinned configuration, and for the Factur-X packs of
the earlier ZUGFeRD releases, one per Mustang checkout that bundles them, for the Factur-X
pack of the XRechnung 1.2 to 2.3 identifiers (facturx-1.09.2-xrechnung-1.2-2.3) and for FNFE-MPE's
French CTC rules (fr-ctc-1.4.0.04); none of them is ever embedded:
DIR must lie outside this repository (or be ignored by git), and a refused DIR is refused before
anything is read. --check rebuilds from the pins and compares each given pack file with the
rebuild of the pack its manifest.xml names, a load-only pack included, printing `<pack>:
identical` or `<pack>: differs from the rebuild`.

Exit status: 0 written or identical, 1 refused or different, 2 usage error.

Pack file layout. Every number is big-endian, and nothing is compressed, padded or counted:

    file    = magic entry*
    magic   = "notar-pack 1" LF                  (the format name and version)
    entry   = path_length path content_length content
    path_length    u32, the length of path in bytes
    path           UTF-8, `/`-separated, relative to the pack root
    content_length u64, the length of content in bytes
    content        the file's bytes, unchanged

The first entry is manifest.xml; the others follow in code-point order of their paths. A path
has no empty, `.` or `..` segment and occurs once. The file ends with its last entry. Its bytes
depend only on the pack's files, never on a clock, a user or the host.
"""
import argparse
import contextlib
import datetime
import hashlib
import html
import html.parser
import io
import json
import os
import posixpath
import re
import shutil
import sys
import struct
import subprocess
import tempfile
import time
import urllib.parse
import xml.etree.ElementTree as ET
import zipfile
from xml.parsers import expat
from xml.sax.saxutils import escape, quoteattr

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(HERE, "..", "corpus"))
sys.path.insert(0, os.path.join(HERE, "..", "record"))
sys.path.insert(0, os.path.join(HERE, "..", "construct-inventory"))
import fetch  # noqa: E402
import inventory  # noqa: E402
import saxon  # noqa: E402
from saxon import RecordError  # noqa: E402

CRATE = os.path.join(HERE, "..", "..", "crates", "notar-rules")
REPO = os.path.realpath(os.path.join(HERE, "..", ".."))

CONFIG_ID = "xrechnung-config-2026-08-31"
LICENCE_ID = "xrechnung-config-licence-2026-08-31"
NOTICE_ID = "xrechnung-config-notice-2026-08-31"
CEN_LICENCE_ID = "en16931-licence-1.3.16"
W3C_ID = "w3c-software-licence-19980720"
UBL_ID = "ubl-2.1"
GERMAN_ID = "peppol-bis3-messages-de"  # Notar's German texts of the Peppol rule messages, kept outside the repository
CII_ID = "cii-d16b"
FERD_ID = "facturx-zugferd-2.5.2"
FERD_PAGE_ID = "ferd-usage-rights-2026-12-08"
APACHE_ID = "apache-2.0-licence"

# The KoSIT configuration release, and the CEN release it bundles.
VERSION = "2026-08-31"
CURRENT = {"id": CONFIG_ID, "version": VERSION, "cen": "1.3.16", "cen_page": None}
XRECHNUNG = "xrechnung-3.0.2+kosit-2026-08-31"
EN16931 = "en16931-1.3.16+kosit-2026-08-31"

FACTURX = "facturx-1.09.2"
FACTURX_VERSION = "1.09.2"
# The order the embedded packs are asked in. The KoSIT packs come first, so the identifiers they
# share with the Factur-X pack go to them.
PACK_ORDER = (EN16931, XRECHNUNG, FACTURX)
# Per pack: its family (versions of one family differ only in their validity period) and its
# validity period, inclusive. The KoSIT bundles apply from the first day of the configuration
# release, no end announced: https://xeinkauf.de/xrechnung/versionen-und-bundles/ ; the
# Factur-X stylesheet headers state the effective date.
PACKS = {
    EN16931: {"family": "en16931", "start": "2026-08-31", "end": None},
    XRECHNUNG: {"family": "xrechnung", "start": "2026-08-31", "end": None},
    FACTURX: {"family": "facturx", "start": "2026-09-01", "end": None},
}
PACK_MAGIC = b"notar-pack 1\n"
# The release date the stylesheet headers state.
FACTURX_RELEASED = "2026-08-04"
DEFAULT_REPORT = "resources/default-report.xsl"
CEN_CII = "resources/cii/16b/xsl/EN16931-CII-validation.xsl"
XRECHNUNG_CII = "resources/xrechnung/3.0.2/xsl/XRechnung-CII-validation.xsl"
COMPLIANT = "urn:cen.eu:en16931:2017#compliant#"
CONFORMANT = "urn:cen.eu:en16931:2017#conformant#"
# Per profile: its directory under Schema/, its name, the guideline identifiers it admits (those
# of code list 1 of its codedb.xml) and the KoSIT stylesheets run after its own. FeRD ships no
# stylesheet and no code list for XRECHNUNG, which uses the EN16931 schema.
PROFILES = (
    ("0_Factur-X_1.09.2_MINIMUM", "MINIMUM", ("urn:factur-x.eu:1p0:minimum", "urn:zugferd.de:2p0:minimum"), ()),
    ("1_Factur-X_1.09.2_BASICWL", "BASIC-WL", ("urn:factur-x.eu:1p0:basicwl", "urn:zugferd.de:2p0:basicwl"), ()),
    ("2_Factur-X_1.09.2_BASIC", "BASIC",
     (COMPLIANT + "urn:factur-x.eu:1p0:basic", COMPLIANT + "urn:zugferd.de:2p0:basic"), ()),
    ("3_Factur-X_1.09.2_EN16931", "EN16931", ("urn:cen.eu:en16931:2017",), ()),
    ("4_Factur-X_1.09.2_EXTENDED", "EXTENDED",
     (CONFORMANT + "urn:factur-x.eu:1p0:extended", CONFORMANT + "urn:zugferd.de:2p0:extended"), ()),
    ("3_Factur-X_1.09.2_EN16931", "XRECHNUNG",
     (COMPLIANT + "urn:xeinkauf.de:kosit:xrechnung_3.0",), (CEN_CII, XRECHNUNG_CII)),
)
# Quoted from FeRD's usage-rights page, which is refused without them.
APACHE_SENTENCE = (
    "F\u00fcr die Nutzung der Technischen Artefakte (Schemata und Schematron) des ZUGFeRD-Standards "
    "gelten die Apache 2.0 Lizenzbedingungen."
)
CEN_DIN_CLAUSE = (
    "Das DIN hat bez\u00fcglich der Nutzung der Norm sowie zur Nutzung von Derivaten die folgenden "
    "Regelungen getroffen: Den Nutzern wird gestattet, diese Ver\u00f6ffentlichung zur Weiterentwicklung "
    "zu nutzen. Weiterentwickelte Anwendungen, die auf dieser Ver\u00f6ffentlichung beruhen oder "
    "Informationen aus dieser Ver\u00f6ffentlichung verwenden, m\u00fcssen eine Erkl\u00e4rung "
    "beinhalten, die den Nutzern sichtbar verdeutlicht, dass dies eine Anwendung der "
    "Ver\u00f6ffentlichung ist und die gleichzeitig aussagt, dass diese Wiedergabe mit der Erlaubnis des "
    "CEN und des DIN als Inhaber des Copyrights erfolgt."
)
CEN_DIN_STATEMENT = (
    "Notar is an application of the EN 16931 and Factur-X publications. Reproduced with the permission "
    "of CEN and DIN as holders of the copyright."
)

SCENARIOS = "scenarios.xml"
NS = "http://www.xoev.de/de/validator/framework/1/scenarios"
# Pack path of each licence text and notice, with its pin.
LICENCE_FILES = (
    ("LICENSES/Apache-2.0.txt", LICENCE_ID),
    ("LICENSES/EUPL-1.2.txt", CEN_LICENCE_ID),
    ("LICENSES/KoSIT-NOTICE", NOTICE_ID),
    ("LICENSES/W3C-19980720.html", W3C_ID),
)
OASIS_NOTICES = "LICENSES/OASIS-Notices.txt"
# The same for the Factur-X pack: the two licence texts first, then the notices.
FACTURX_LICENCE_FILES = (
    ("LICENSES/Apache-2.0.txt", APACHE_ID),
    ("LICENSES/EUPL-1.2.txt", CEN_LICENCE_ID),
    ("LICENSES/FeRD-usage-rights.html", FERD_PAGE_ID),
    ("LICENSES/KoSIT-NOTICE", NOTICE_ID),
)
UBL_PAGE = "UBL-2.1.html"
CII_ROOT = "resources/cii/16b/xsd/CrossIndustryInvoice_100pD16B.xsd"
XSD = "http://www.w3.org/2001/XMLSchema"

# The manifest's licence expression, and the file that holds each set of terms.
LICENCE_TEXTS = (
    ("Apache-2.0", "LICENSES/Apache-2.0.txt"),
    ("EUPL-1.2", "LICENSES/EUPL-1.2.txt"),
    ("W3C-19980720", "LICENSES/W3C-19980720.html"),
    ("LicenseRef-OASIS-Notices", OASIS_NOTICES),
    ("LicenseRef-UNCEFACT", CII_ROOT),  # the notice in the schema's header
    ("LicenseRef-ETSI-XAdES", "NOTICE"),  # which says that no licence is stated
)

OASIS_TERMS = "OASIS Notices (LICENSES/OASIS-Notices.txt)"
UNCEFACT_TERMS = "the UN/CEFACT notice in the file's header"
W3C_TERMS = "W3C-19980720 (LICENSES/W3C-19980720.html), as the file's header says"
ETSI_TERMS = "ETSI original, distributed unchanged as OASIS ships it in UBL 2.1; no licence is stated"
# Where each publisher ships the schemas the archive holds: (archive prefix, pin, zip within the
# pin's zip or None, prefix there, terms of the schemas).
ORIGINALS = (
    ("resources/ubl/2.1/xsd/", UBL_ID, None, "xsdrt/", OASIS_TERMS),
    ("resources/cii/16b/xsd/", CII_ID, "D16B SCRDM (Subset) CII/D16B SCRDM (Subset) CII uncoupled.zip",
     "D16B SCRDM (Subset) CII uncoupled/uncoupled clm/CII/uncefact/data/standard/", UNCEFACT_TERMS),
)
# Schemas that come with other terms than their set, by file name.
OWN_TERMS = {
    "CCTS_CCT_SchemaModule-2.1.xsd": UNCEFACT_TERMS,
    "UBL-xmldsig-core-schema-2.1.xsd": W3C_TERMS,
    "UBL-XAdESv132-2.1.xsd": ETSI_TERMS,
    "UBL-XAdESv141-2.1.xsd": ETSI_TERMS,
}

# The Peppol BIS Billing 3.0 packs, one per pinned release (the pin's id is the pack's name). They
# are written only outside this repository, by --load-only: the publisher states no licence for the
# Peppol rules, so nothing embeds or commits them. Validity period, inclusive, and the release
# date, from the release notes of each release.
PEPPOL = {
    "peppol-bis3-3.0.22": {"family": "peppol-bis3", "start": "2026-10-28", "end": "2027-02-21",
                           "released": "2026-10-28"},
    "peppol-bis3-3.1.0": {"family": "peppol-bis3", "start": "2027-02-22", "end": None,
                          "released": "2026-11-23"},
}
# The KoSIT configurations of the earlier XRechnung releases, by their pin: the configuration's date,
# the CEN release its stylesheets are generated from and that release's page (1.3.6a is a fork of
# CEN's rules that fixes BR-CO-15), and its two packs, the XRechnung pack first. Like the Peppol
# packs they are written only by --load-only, never embedded. Validity period, inclusive, from the
# bundle table of https://xeinkauf.de/xrechnung/versionen-und-bundles/ .
EARLIER = {
    "xrechnung-config-2023-05-12": {
        "version": "2023-05-12", "cen": "1.3.9",
        "cen_page": "https://github.com/ConnectingEurope/eInvoicing-EN16931/releases/tag/validation-1.3.9",
        "packs": {
            "xrechnung-2.3.1+kosit-2023-05-12": {"family": "xrechnung-2.3", "start": "2023-08-01", "end": "2024-01-31"},
            "en16931-1.3.9+kosit-2023-05-12": {"family": "en16931", "start": "2023-08-01", "end": "2024-01-31"},
        },
    },
    "xrechnung-config-2022-11-15": {
        "version": "2022-11-15", "cen": "1.3.7",
        "cen_page": "https://github.com/ConnectingEurope/eInvoicing-EN16931/releases/tag/validation-1.3.7",
        "packs": {
            "xrechnung-2.2.0+kosit-2022-11-15": {"family": "xrechnung-2.2", "start": "2022-11-15", "end": "2023-07-31"},
            "en16931-1.3.7+kosit-2022-11-15": {"family": "en16931", "start": "2022-11-15", "end": "2023-07-31"},
        },
    },
    "xrechnung-config-2021-11-15": {
        "version": "2021-11-15", "cen": "1.3.6a",
        "cen_page": "https://github.com/phax/eInvoicing-EN16931/releases/tag/validation-1.3.6a",
        "packs": {
            "xrechnung-2.1.1+kosit-2021-11-15": {"family": "xrechnung-2.1", "start": "2022-02-01", "end": "2022-07-31"},
            "en16931-1.3.6a+kosit-2021-11-15": {"family": "en16931", "start": "2022-02-01", "end": "2022-07-31"},
        },
    },
}
# The earlier Factur-X / ZUGFeRD releases by pack name: the pin of the Mustang checkout that bundles
# their files, the ZF_<n> directory, and the profiles that also run the CEN stylesheet after FeRD's.
# A period (inclusive) runs from the first publication of its line, as FeRD states no effective
# date, to the day before the next line's. Written only by --load-only.
FACTURX_EARLIER = {
    "facturx-1.07.3": {
        "pin": "facturx-zugferd-2.3.3", "version": "1.07.3", "zugferd": "2.3.3", "mustang": "2.20.0",
        "dir": "ZF_233", "released": "2025-05-07", "cen": (),
        "family": "facturx", "start": "2024-09-18", "end": "2026-01-14",
    },
    "facturx-1.0.06": {
        "pin": "facturx-zugferd-2.2", "version": "1.0.06", "zugferd": "2.2", "mustang": "2.13.0",
        "dir": "ZF_221", "released": "2022-03-01", "cen": ("BASIC", "EN16931"),
        "family": "facturx", "start": "2022-03-01", "end": "2024-09-17",
    },
    "facturx-1.0.05": {
        "pin": "facturx-zugferd-2.1.1", "version": "1.0.05", "zugferd": "2.1.1", "mustang": "2.4.0",
        "dir": "ZF_211", "released": "2020-07-01", "cen": ("EN16931",),
        "family": "facturx", "start": "2020-03-24", "end": "2022-02-28",
    },
}
# Where those pins hold the CEN stylesheet for CII invoices.
CEN_EARLIER = "xslt/cii16931schematron/EN16931-CII-validation.xslt"
# The XRechnung versions whose CII invoices the Factur-X EN16931 schema, CEN's CII stylesheet and KoSIT's
# XRechnung stylesheet of the version check together: the version in the CIUS identifier, the release of
# that stylesheet and the configuration pin that holds it.
XRECHNUNG_LEGACY = (
    ("1.2", "1.2.2", "xrechnung-config-2019-12-30"),
    ("2.0", "2.0.1", "xrechnung-config-2020-12-31"),
    ("2.1", "2.1.1", "xrechnung-config-2021-11-15"),
    ("2.2", "2.2.0", "xrechnung-config-2022-11-15"),
    ("2.3", "2.3.1", "xrechnung-config-2023-05-12"),
)
# The notice of the 1.2.2 configuration differs from the current one; the pack that holds its file ships both.
XRECHNUNG_LEGACY_NOTICE = ("LICENSES/KoSIT-NOTICE-2019-12-30", "xrechnung-config-notice-2019-12-30")
FACTURX_XRECHNUNG = {
    "name": "facturx-1.09.2-xrechnung-1.2-2.3", "version": FACTURX_VERSION, "released": FACTURX_RELEASED,
    "family": "facturx-xrechnung", "start": PACKS[FACTURX]["start"], "end": None,
    "profiles": tuple(
        ("3_Factur-X_1.09.2_EN16931", "XRECHNUNG " + version,
         (COMPLIANT + "urn:xoev-de:kosit:standard:xrechnung_" + version,),
         (CEN_CII, "resources/xrechnung/%s/xsl/XRechnung-CII-validation.xsl" % release))
        for version, release, _ in XRECHNUNG_LEGACY
    ),
    "notices": (XRECHNUNG_LEGACY_NOTICE,),
}
# FNFE-MPE's French CTC rules (France_RFE): the pin, the directory of the checkout the pack's paths are
# below, and the scenario of the EXTENDED-CTC-FR profile, which runs the D22B schema of FNFE and then its two
# stylesheets. The period starts with the 1.4.0 line. The two Schematron sources travel beside them.
FR_CTC_BASE = "FNFE_RFE_INVOICE/"
FR_CTC = {
    "name": "fr-ctc-1.4.0.04", "version": "1.4.0.04", "released": "2026-09-04", "label": "France CTC",
    "family": "fr-ctc", "start": "2026-09-01", "end": None, "pin": "fr-ctc-france-rfe-1.4.0.04",
    "scenarios": (
        ("EXTENDED-CTC-FR", (CONFORMANT + "urn.cpro.gouv.fr:1p0:extended-ctc-fr",),
         "CII/1xsd-CII_D22B_uncoupled/CrossIndustryInvoice_100pD22B.xsd",
         ["CII/EXTENDED-CTC-FR/2xslt/EXTENDED-CTC-FR-CII.xslt", "CII/EXTENDED-CTC-FR/2xslt/BR-FR-Flux2-Schematron-CII.xslt"]),
    ),
    "sources": ("CII/EXTENDED-CTC-FR/schematron/EXTENDED-CTC-FR-CII.sch",
                "CII/EXTENDED-CTC-FR/schematron/BR-FR-Flux2-Schematron-CII.sch"),
}
# The packs --load-only writes: those a --check rebuilds lazily.
LOAD_ONLY = {*PEPPOL, *(name for release in EARLIER.values() for name in release["packs"]), *FACTURX_EARLIER,
             FACTURX_XRECHNUNG["name"], FR_CTC["name"]}
PEPPOL_CUSTOMIZATION = "urn:cen.eu:en16931:2017#compliant#urn:fdc:peppol.eu:2017:poacc:billing:3.0"
# The UBL validation the release declares in rules/buildconfig.xml, per document root: the schema,
# then the two Schematron files in this order. A file's path in the checkout is "rules/" + its path
# in the pack.
PEPPOL_ROOTS = (("Invoice", "ubl-invoice-2.1", "UBL-Invoice-2.1.xsd"),
                ("CreditNote", "ubl-creditnote-2.1", "UBL-CreditNote-2.1.xsd"))
PEPPOL_RULES = (("peppolbis-en16931-cen-ubl", "sch/CEN-EN16931-UBL.sch", "CEN EN 16931 rules (UBL)"),
                ("peppolbis-en16931-base-3.0-ubl", "sch/PEPPOL-EN16931-UBL.sch", "Peppol BIS Billing 3.0 rules (UBL)"))
PEPPOL_CONFIG = "rules/buildconfig.xml"
PEPPOL_INTRODUCTION = "guide/bis/introduction.adoc"
PEPPOL_SENTENCE = (
    "OpenPeppol AISBL holds the copyright of this Peppol BIS, developed and published subject to the "
    "conditions of the agreement between the European Commission and CEN allowing derivate works to be "
    "developed and distributed with no additional licensing requirements."
)
VEFA = "{http://difi.no/xsd/vefa/validator/1.0}"
UBL_CCTS = "resources/ubl/2.1/xsd/common/CCTS_CCT_SchemaModule-2.1.xsd"
UBL_MAINDOC = "resources/ubl/2.1/xsd/maindoc/"
PEPPOL_LICENCE_TEXTS = (
    ("EUPL-1.2", "LICENSES/EUPL-1.2.txt"),
    ("Apache-2.0", "LICENSES/Apache-2.0.txt"),
    ("W3C-19980720", "LICENSES/W3C-19980720.html"),
    ("LicenseRef-OASIS-Notices", OASIS_NOTICES),
    ("LicenseRef-UNCEFACT", UBL_CCTS),  # the notice in the schema's header
    ("LicenseRef-ETSI-XAdES", "NOTICE"),  # which says that no licence is stated
    ("LicenseRef-OpenPeppol", "NOTICE"),  # which says that no licence was found
)


def pinned(corpus, manifest, artefact_id):
    """(manifest entry, content) of a pinned file, its SHA-256 verified. A file the corpus lacks is
    fetched first when its pin is direct; one placed by hand is refused with where to put it."""
    for entry in manifest["artefacts"]:
        if isinstance(entry, dict) and entry.get("id") == artefact_id and entry.get("access") in ("direct", "form"):
            name = entry["file"] if entry["access"] == "form" else fetch.direct_name(entry)
            if not os.path.isfile(os.path.join(corpus, artefact_id, name)):
                try:
                    fetch._process(entry, corpus)
                except fetch.EntryError as e:
                    raise RecordError("%s: %s" % (artefact_id, e))
    entry, path = saxon.artefact_file(manifest, corpus, artefact_id)
    with open(path, "rb") as f:
        return entry, f.read()


def read_member(archive, name, label):
    try:
        return archive.read(name)
    except KeyError:
        raise RecordError("%s: member not in the archive %s" % (name, label))


def locations(scenarios, tags=("validateWithSchematron", "createReport", "noScenarioReport")):
    """The members a scenario file runs or reports with, those of its `tags` elements."""
    found = set()
    root = ET.fromstring(scenarios)
    for tag in tags:
        for element in root.iter("{%s}%s" % (NS, tag)):
            for location in element.iter("{%s}location" % NS):
                found.add(saxon.check_key(" ".join((location.text or "").split())))
    return found


def schemas(scenarios, member):
    """{member name: content} of the schemas a scenario file names, and of all they include or import."""
    root = ET.fromstring(scenarios)
    pending = [
        saxon.check_key(" ".join((location.text or "").split()))
        for element in root.iter("{%s}validateWithXmlSchema" % NS)
        for location in element.iter("{%s}location" % NS)
    ]
    found = {}
    for name in pending:  # grows while it is walked
        if name in found:
            continue
        found[name] = member(name)
        for child in ET.fromstring(found[name]):
            location = child.get("schemaLocation")
            if location is None or child.tag not in ("{%s}include" % XSD, "{%s}import" % XSD):
                continue
            segments = location.split("/")
            target = posixpath.normpath(posixpath.join(posixpath.dirname(name), location))
            if "" in segments or ":" in segments[0] or target.split("/")[0] == "..":
                raise RecordError("schemaLocation %r of %s is not a path inside the archive" % (location, name))
            pending.append(target)
    return found


def check_originals(schema_files, publishers):
    """Refuses a schema that is not byte for byte what its publisher ships; `publishers` is {pin: zip}."""
    for name, data in sorted(schema_files.items()):
        for prefix, artefact_id, _, base, _ in ORIGINALS:
            if name.startswith(prefix):
                original = base + name[len(prefix):]
                if read_member(publishers[artefact_id], original, artefact_id) != data:
                    raise RecordError("%s: differs from the publisher original %s of %s" % (name, original, artefact_id))
                break
        else:
            raise RecordError("%s: no publisher original for this schema" % name)


def oasis_notices(page):
    """The text of the Notices section of the UBL specification, one paragraph per element."""
    paragraphs = []

    class Section(html.parser.HTMLParser):
        depth = None  # open divs within the section; negative once the enclosing div ends

        def inside(self):
            return self.depth is not None and self.depth >= 0

        def handle_starttag(self, tag, attributes):
            if self.depth is None and tag == "h2" and ("class", "notices-heading") in attributes:
                self.depth = 0
            if self.inside():
                self.depth += tag == "div"
                if tag in ("h2", "p"):
                    paragraphs.append("")

        def handle_endtag(self, tag):
            if self.inside():
                self.depth -= tag == "div"
                if tag in ("h2", "p"):
                    paragraphs.append("")

        def handle_data(self, data):
            if self.inside():
                paragraphs[-1] += data

    reader = Section()
    reader.feed(page.decode("iso-8859-1"))
    reader.close()
    if not paragraphs:
        raise RecordError("%s: no Notices section" % UBL_PAGE)
    collapsed = (" ".join(paragraph.split()) for paragraph in paragraphs)
    return ("\n\n".join(filter(None, collapsed)) + "\n").encode()


def schema_notice(schema_files, entries, config, originals=ORIGINALS):
    """The notice's section on the schemas of the archive `config` (a manifest entry): for each publisher
    of `originals`, every file and its terms."""
    section = (
        "The schemas are from the same archive:\n"
        "  %s\n"
        "  SHA-256 %s\n"
        "The schema files are unchanged, and each is byte for byte the file its publisher ships.\n"
        % (config["url"], config["sha256"])
    )
    for prefix, artefact_id, _, _, terms in originals:
        entry = entries[artefact_id]
        section += "\nAs published in %s:\n  %s\n  SHA-256 %s\n" % (artefact_id, entry["url"], entry["sha256"])
        for name in sorted(schema_files):
            if name.startswith(prefix):
                section += "  %s\n    Terms: %s\n" % (name, OWN_TERMS.get(posixpath.basename(name), terms))
    return section + (
        "\n%s is the text of the Notices section of\n%s in the %s archive above.\n"
        % (OASIS_NOTICES, UBL_PAGE, UBL_ID)
    )


def children(document):
    """The root's start tag, and (local name, bytes) of each child element, all as written."""
    parser = expat.ParserCreate(namespace_separator=" ")
    root, found, open_names = [], [], []

    def start(name, attributes):
        if len(open_names) < 2:
            open_names.append((name.split(" ")[-1], parser.CurrentByteIndex))
        else:
            open_names.append(None)
        if len(open_names) == 1:
            root.append(document[parser.CurrentByteIndex:document.index(b">", parser.CurrentByteIndex) + 1])

    def end(_):
        opened = open_names.pop()
        if len(open_names) == 1:
            name, begin = opened
            found.append((name, document[begin:document.index(b">", parser.CurrentByteIndex) + 1]))

    parser.StartElementHandler = start
    parser.EndElementHandler = end
    parser.Parse(document, True)
    return root[0], found


def en16931_scenarios(published, url, version):
    """A scenario file holding the `EN16931 (...)` scenarios of `published`, the file of the configuration
    release `version` at `url`, each unchanged."""
    tree = ET.fromstring(published)
    names = [" ".join(s.findtext("{%s}name" % NS, "").split()) for s in tree.findall("{%s}scenario" % NS)]
    start_tag, parts = children(published)
    scenarios = [part for name, part in parts if name == "scenario"]
    chosen = [part for name, part in zip(names, scenarios) if name.startswith("EN16931 (")]
    fallback = [part for name, part in parts if name == "noScenarioReport"]
    date = tree.findtext("{%s}date" % NS)
    if not (chosen and fallback and date):
        raise RecordError("%s: no EN16931 (...) scenario, noScenarioReport or date" % SCENARIOS)
    header = (
        "  <name>EN 16931 scenarios of the KoSIT validator configuration %s</name>\n"
        "  <date>%s</date>\n"
        "  <description>\n"
        "    <p>The EN 16931 scenarios of %s in %s, each unchanged.</p>\n"
        "  </description>\n" % (version, escape(date), SCENARIOS, escape(url))
    )
    elements = b"".join(b"  " + part + b"\n" for part in chosen + fallback)
    return b"".join([
        b'<?xml version="1.0" encoding="UTF-8"?>\n', start_tag, b"\n", header.encode(), elements, b"</scenarios>\n",
    ])


def notice(name, own_scenarios, entries, schema_files, release=CURRENT):
    """The pack's notice: where each file comes from and under which licence. `release` names the
    configuration, its CEN release and, unless it is CEN's own, where that release is published."""
    config = entries[release["id"]]
    texts = "".join(
        "  %s\n    %s\n    SHA-256 %s\n" % (path, entries[i]["url"], entries[i]["sha256"]) for path, i in LICENCE_FILES
    )
    unchanged = (
        "Apart from this notice, manifest.xml, business-terms.xml, messages.xml and %s,\n"
        "every file is an unchanged copy. business-terms.xml lists the business terms each rule's\n"
        "message names, messages.xml the text of each rule's message.\n" % OASIS_NOTICES
    )
    if own_scenarios:
        unchanged = (
            "Apart from this notice, manifest.xml, scenarios.xml, business-terms.xml, messages.xml and\n"
            "%s, every file is an unchanged copy. scenarios.xml was assembled from the scenario file\n"
            "of that archive and holds its EN 16931 scenarios, each unchanged. business-terms.xml lists\n"
            "the business terms each rule's message names, messages.xml the text of each rule's\n"
            "message.\n" % OASIS_NOTICES
        )
    return (
        "Rule pack %s\n\n"
        "The stylesheets and scenarios are from the KoSIT validator configuration for\n"
        "XRechnung, release %s:\n"
        "  %s\n"
        "  SHA-256 %s\n"
        "  Licence: Apache-2.0 (LICENSES/Apache-2.0.txt, notice in LICENSES/KoSIT-NOTICE)\n\n"
        "The EN16931-*-validation.xsl stylesheets in that archive are generated from the\n"
        "EN 16931 Schematron of CEN, release %s:\n"
        "%s"
        "  Licence: EUPL-1.2 (LICENSES/EUPL-1.2.txt)\n\n"
        "%s\n"
        "Licence texts and notice, as published:\n"
        "%s\n"
        "%s"
        % (name, release["version"], config["url"], config["sha256"], release["cen"],
           "" if release["cen_page"] is None else "  Published at %s\n" % release["cen_page"],
           schema_notice(schema_files, entries, config), texts, unchanged)
    ).encode()


# The report stylesheets the explanation of the KoSIT report follows: default-report.xsl and
# xrechnung-report.xsl of the 2026-08-31 configuration.
KNOWN_REPORT_SHA256 = {
    "b40e53d6d170a1c482aedf09cb5d88ebc2e916db096237d6b3341457cd50e2d1",
    "a2c9fa2272fb14667d70ed62f11c6ad6c7167f12f2abbe1b420915ccefd5af8c",
}


def report_stylesheet_warnings(name, files, known=KNOWN_REPORT_SHA256):
    """One warning per report stylesheet of the pack `name` that Notar does not render."""
    found = locations(files[SCENARIOS], ("createReport", "noScenarioReport"))
    return [
        "warning: %s: report stylesheet %s is not one Notar renders (sha256 %s); "
        "its explanation follows the 2026-08-31 layout" % (name, path, digest)
        for path in sorted(found & files.keys())
        for digest in [hashlib.sha256(files[path]).hexdigest()]
        if digest not in known
    ]


SVRL = "http://purl.oclc.org/dsdl/svrl"
SCHEMATRON = "http://purl.oclc.org/dsdl/schematron"
XSLT = "http://www.w3.org/1999/XSL/Transform"
BUSINESS_TERMS = "business-terms.xml"
MESSAGES = "messages.xml"
MESSAGES_GERMAN = "messages-de.xml"
TERM = re.compile(r"\bB[TG]-(?:(?:DEX|[Xx])-)?\d+(?:-\d+)?\b")


def message_template(body):
    """The text of an assertion as a template: each element child of `body` (a computed value:
    xsl:value-of, value-of, name) is `{1}`, `{2}` ..., a literal brace is doubled. Runs of the four XML
    white space characters collapse to one space and the ends are trimmed, as the engine does."""
    escape = lambda text: (text or "").replace("{", "{{").replace("}", "}}")
    parts = [escape(body.text)]
    for number, child in enumerate(body, 1):
        parts += ["{%d}" % number, escape(child.tail)]
    return " ".join(word for word in re.split(r"[ \t\r\n]+", "".join(parts)) if word)


def rule_texts(content):
    """(rule id or None, template) of each assertion of one Schematron artefact, in document order: a
    compiled stylesheet's svrl:failed-assert and svrl:successful-report (the id an attribute, or an
    xsl:attribute child), or a source's assert and report. The template is `message_template` of the text."""
    for element in ET.fromstring(content).iter():
        if element.tag in ("{%s}failed-assert" % SVRL, "{%s}successful-report" % SVRL):
            body = element.find("{%s}text" % SVRL)
            rule = element.get("id") or next(
                ("".join(child.itertext()).strip() for child in element.findall("{%s}attribute" % XSLT)
                 if child.get("name") == "id"), None)
        elif element.tag in ("{%s}assert" % SCHEMATRON, "{%s}report" % SCHEMATRON):
            body, rule = element, element.get("id")
        else:
            continue
        template = None if body is None else message_template(body)
        if template:  # an assertion with no text has nothing to translate
            yield rule or None, template


def business_terms(text):
    """The BT/BG identifiers a text names, in the order it first names them, `x` written as `X`."""
    return list(dict.fromkeys(term.replace("-x-", "-X-") for term in TERM.findall(text)))


def business_terms_file(files):
    """business-terms.xml: per Schematron artefact the scenarios run, the identifiers each rule's
    assertion texts name, for the rules that name any."""
    parts = ['<?xml version="1.0" encoding="UTF-8"?>\n<terms>\n']
    for location in sorted(locations(files[SCENARIOS], ("validateWithSchematron",))):
        if location not in files:
            raise RecordError("scenarios.xml runs %s, which the pack does not hold" % location)
        mapped = {}
        for rule, text in rule_texts(files[location]):
            if rule is None:
                continue
            terms = mapped.setdefault(rule, [])
            terms.extend(term for term in business_terms(text) if term not in terms)
        rules = "".join(
            "    <rule id=%s terms=%s/>\n" % (quoteattr(rule), quoteattr(" ".join(terms)))
            for rule, terms in mapped.items() if terms
        )
        parts.append("  <artefact location=%s%s" % (quoteattr(location), "/>\n" if not rules else ">\n%s  </artefact>\n" % rules))
    parts.append("</terms>\n")
    return "".join(parts).encode()


def messages_file(files):
    """messages.xml: one message per distinct (rule id, template) of the assertions of the Schematron
    artefacts the scenarios run, an assertion without an id keyed by its template alone, sorted."""
    messages = set()
    for location in locations(files[SCENARIOS], ("validateWithSchematron",)):
        if location not in files:
            raise RecordError("scenarios.xml runs %s, which the pack does not hold" % location)
        messages.update(rule_texts(files[location]))
    lines = "".join(
        "  <message%s text=%s/>\n" % ("" if rule is None else " rule=%s" % quoteattr(rule), quoteattr(text))
        for rule, text in sorted(messages, key=lambda message: (message[0] or "", message[1]))
    )
    return ('<?xml version="1.0" encoding="UTF-8"?>\n<messages>\n%s</messages>\n' % lines).encode()


def pack_manifest(name, version, definition, source, licence_texts, notices, origin, files, data=(), german=None):
    """manifest.xml over `files`, which gains business-terms.xml, messages.xml and, for `german` (the
    bytes of a catalogue of German texts), messages-de.xml; the paths in `data` are the files
    `document()` may read. A report stylesheet Notar does not render is warned of on stderr."""
    for warning in report_stylesheet_warnings(name, files):
        print(warning, file=sys.stderr)
    files[BUSINESS_TERMS] = business_terms_file(files)
    files[MESSAGES] = messages_file(files)
    if german is not None:
        files[MESSAGES_GERMAN] = german
    listed = "".join(
        "  <file path=%s sha256=%s%s/>\n"
        % (quoteattr(path), quoteattr(hashlib.sha256(files[path]).hexdigest()), ' kind="data"' if path in data else "")
        for path in sorted(files)
    )
    texts = "".join("    <text spdx=%s file=%s/>\n" % (quoteattr(spdx), quoteattr(path)) for spdx, path in licence_texts)
    texts += "".join("    <notice file=%s/>\n" % quoteattr(path) for path in notices)
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        "<pack name=%s version=%s family=%s>\n"
        "  <source url=%s sha256=%s/>\n"
        "  <validity start=%s%s/>\n"
        "  <licence expression=%s>\n"
        "%s"
        "  </licence>\n"
        "  <scenarios file=%s origin=%s/>\n"
        "  <terms file=%s/>\n"
        "  <messages file=%s%s/>\n"
        "  <precompiled/>\n"
        "%s</pack>\n"
        % (quoteattr(name), quoteattr(version), quoteattr(definition["family"]), quoteattr(source["url"]),
           quoteattr(source["sha256"]), quoteattr(definition["start"]),
           "" if definition["end"] is None else " end=%s" % quoteattr(definition["end"]),
           quoteattr(" AND ".join(spdx for spdx, _ in licence_texts)), texts,
           quoteattr(SCENARIOS), quoteattr(origin), quoteattr(BUSINESS_TERMS), quoteattr(MESSAGES),
           "" if german is None else " german=%s" % quoteattr(MESSAGES_GERMAN), listed)
    ).encode()


FACTURX_CURRENT = {"version": FACTURX_VERSION, "released": FACTURX_RELEASED, "sources": True}


def facturx_profiles(release):
    """[(token, identifiers, schema location, stylesheet locations)] of the profiles of a Factur-X release:
    the current archive's (or the rows `release` names), or the earlier release's from its Mustang checkout.
    XRECHNUNG is only in the former."""
    if "scenarios" in release:  # a pack of another publisher's rules: the rows are as the scenarios use them
        return list(release["scenarios"])
    if "dir" not in release:
        return [
            (token, identifiers, "Schema/%s/%s.xsd" % (directory, directory[2:]),
             ([] if token.startswith("XRECHNUNG") else ["Schema/%s/_XSLT_%s/FACTUR-X_%s.xslt" % (directory, token, token)])
             + list(kosit))
            for directory, token, identifiers, kosit in release.get("profiles", PROFILES)
        ]
    return [
        (token, identifiers, "schema/%s/%s/FACTUR-X_%s.xsd" % (release["dir"], token, token),
         ["xslt/%s/FACTUR-X_%s.xslt" % (release["dir"], token)] + ([CEN_EARLIER] if token in release["cen"] else []))
        for _, token, identifiers, _ in PROFILES if token != "XRECHNUNG"
    ]


def facturx_scenarios(url, release):
    """One scenario per profile, each matching the guideline identifiers the profile admits."""
    label = release.get("label", "Factur-X")
    scenarios = []
    for token, identifiers, schema, rules in facturx_profiles(release):
        rules = "".join(
            "    <validateWithSchematron><resource><name>Schematron rules</name>"
            "<location>%s</location></resource></validateWithSchematron>\n" % location
            for location in rules
        )
        scenarios.append(
            "  <scenario>\n"
            "    <name>%s %s %s</name>\n"
            '    <namespace prefix="rsm">urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100</namespace>\n'
            '    <namespace prefix="ram">urn:un:unece:uncefact:data:standard:'
            "ReusableAggregateBusinessInformationEntity:100</namespace>\n"
            "    <match>exists(/rsm:CrossIndustryInvoice[ rsm:ExchangedDocumentContext/"
            "ram:GuidelineSpecifiedDocumentContextParameter/ram:ID/text() = (%s)])</match>\n"
            "    <validateWithXmlSchema><resource><name>XML Schema</name><location>%s</location>"
            "</resource></validateWithXmlSchema>\n"
            "%s"
            "  </scenario>\n"
            % (label, release["version"], token, ", ".join("'%s'" % i for i in identifiers), schema, rules)
        )
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<scenarios xmlns="%s" frameworkVersion="1.0.0">\n'
        "  <name>%s %s profiles</name>\n"
        "  <date>%s</date>\n"
        "  <description>\n"
        "    <p>The profiles of %s, one scenario each.</p>\n"
        "  </description>\n"
        "%s"
        "  <noScenarioReport><resource><name>Default Report</name><location>%s</location></resource>"
        "</noScenarioReport>\n"
        "</scenarios>\n" % (NS, label, release["version"], release["released"], escape(url), "".join(scenarios), DEFAULT_REPORT)
    ).encode()


def data_files(location, stylesheet, member):
    """{member name: content} of the files beside `location` that its `document()` calls name."""
    found = {}
    for element in ET.fromstring(stylesheet).iter():
        for value in element.attrib.values():  # where a stylesheet holds its expressions
            for call in re.finditer(r"(?<![\w.-])document\s*\(", value):
                literal = re.match(r"""\s*(?:'([^'/:]+)'|"([^"/:]+)")\s*\)""", value[call.end():])
                said = value[call.start():].split(")")[0] + ")"
                if literal is None:
                    raise RecordError("%s: %s does not name a file beside the stylesheet" % (location, said))
                name = posixpath.join(posixpath.dirname(location), literal.group(1) or literal.group(2))
                try:
                    found[name] = member(name)
                except RecordError as e:
                    raise RecordError("%s: %s: %s" % (location, said, e))
    return found


def facturx_sources():
    """The `.sch` of each FeRD profile, by pack path: the sources of the stylesheets the scenarios run."""
    return ["Schema/%s/FACTUR-X_%s.sch" % (directory, token) for directory, token, *_ in PROFILES if token != "XRECHNUNG"]


def facturx_notice(entries, sources):
    """The notice of the Factur-X pack; `sources` maps each `.sch` copied to the code lists beside it."""
    config, ferd, page = entries[CONFIG_ID], entries[FERD_ID], entries[FERD_PAGE_ID]
    kept = "".join("  %s\n" % path for source, codedbs in sorted(sources.items()) for path in (source, *sorted(codedbs)))
    texts = "".join(
        "  %s\n    %s\n    SHA-256 %s\n" % (path, entries[i]["url"], entries[i]["sha256"])
        for path, i in FACTURX_LICENCE_FILES
    )
    return (
        "Rule pack %s\n\n"
        "The stylesheets, code lists and schemas are from the Factur-X %s / ZUGFeRD 2.5.2\n"
        "archive of FeRD:\n"
        "  %s\n"
        "  SHA-256 %s\n"
        "  Licence: Apache-2.0 (LICENSES/Apache-2.0.txt)\n\n"
        "FeRD states the licence at\n"
        "  %s\n"
        "(LICENSES/FeRD-usage-rights.html):\n"
        "  \"%s\"\n\n"
        "On the use of EN 16931, the same page says:\n"
        "  \"%s\"\n\n"
        "%s\n\n"
        "The Schematron sources of the stylesheets, and the code list beside each, are\n"
        "unchanged copies from the same archive. No scenario runs them:\n"
        "%s\n"
        "These files are from the KoSIT validator configuration for XRechnung,\n"
        "release %s:\n"
        "  %s\n"
        "  SHA-256 %s\n"
        "  %s\n"
        "    Licence: Apache-2.0 (LICENSES/Apache-2.0.txt, notice in LICENSES/KoSIT-NOTICE)\n"
        "  %s\n"
        "    Licence: EUPL-1.2 (LICENSES/EUPL-1.2.txt), generated from the EN 16931\n"
        "    Schematron of CEN, release 1.3.16\n"
        "  %s\n"
        "    Licence: Apache-2.0 (LICENSES/Apache-2.0.txt, notice in LICENSES/KoSIT-NOTICE)\n\n"
        "Licence texts and notices, as published:\n"
        "%s\n"
        "scenarios.xml, business-terms.xml and messages.xml are Notar's own work: scenarios.xml\n"
        "chooses the profile by the document's guideline identifier, business-terms.xml lists the\n"
        "business terms each rule's message names, messages.xml the text of each rule's message.\n"
        "Apart from this notice and manifest.xml, they are the only files Notar wrote; every\n"
        "other file is an unchanged copy.\n"
        % (FACTURX, FACTURX_VERSION, ferd["url"], ferd["sha256"], page["url"], APACHE_SENTENCE, CEN_DIN_CLAUSE,
           CEN_DIN_STATEMENT, kept, VERSION, config["url"], config["sha256"], DEFAULT_REPORT, CEN_CII, XRECHNUNG_CII,
           texts)
    ).encode()


def facturx_xrechnung_notice(name, release, entries):
    """The notice of the pack for the XRechnung 1.2 to 2.3 identifiers: FeRD's schema, CEN's stylesheet and
    one KoSIT stylesheet per version, from the configuration of that release."""
    ferd, page = entries[FERD_ID], entries[FERD_PAGE_ID]
    texts = "".join(
        "  %s\n    %s\n    SHA-256 %s\n" % (path, entries[i]["url"], entries[i]["sha256"])
        for path, i in (*FACTURX_LICENCE_FILES, *release["notices"])
    )
    notice_of = {pin: XRECHNUNG_LEGACY_NOTICE[0] if pin == XRECHNUNG_LEGACY[0][2] else "LICENSES/KoSIT-NOTICE"
                 for *_, pin in XRECHNUNG_LEGACY}
    configurations = "".join(
        "  %s\n  SHA-256 %s\n  resources/xrechnung/%s/xsl/XRechnung-CII-validation.xsl\n"
        "    Licence: Apache-2.0 (LICENSES/Apache-2.0.txt, notice in %s)\n"
        % (entries[pin]["url"], entries[pin]["sha256"], configured, notice_of[pin])
        for _, configured, pin in XRECHNUNG_LEGACY
    )
    return (
        "Rule pack %s\n\n"
        "The schema is from the Factur-X %s / ZUGFeRD 2.5.2 archive of FeRD:\n"
        "  %s\n"
        "  SHA-256 %s\n"
        "  Licence: Apache-2.0 (LICENSES/Apache-2.0.txt)\n\n"
        "FeRD states the licence at\n"
        "  %s\n"
        "(LICENSES/FeRD-usage-rights.html):\n"
        "  \"%s\"\n\n"
        "On the use of EN 16931, the same page says:\n"
        "  \"%s\"\n\n"
        "%s\n\n"
        "These files are from the KoSIT validator configuration for XRechnung,\n"
        "release %s:\n"
        "  %s\n"
        "  SHA-256 %s\n"
        "  %s\n"
        "    Licence: Apache-2.0 (LICENSES/Apache-2.0.txt, notice in LICENSES/KoSIT-NOTICE)\n"
        "  %s\n"
        "    Licence: EUPL-1.2 (LICENSES/EUPL-1.2.txt), generated from the EN 16931\n"
        "    Schematron of CEN, release 1.3.16\n\n"
        "The stylesheet of each XRechnung version is from the KoSIT validator configuration\n"
        "of its release:\n"
        "%s\n"
        "Licence texts and notices, as published:\n"
        "%s\n"
        "scenarios.xml, business-terms.xml and messages.xml are Notar's own work: scenarios.xml\n"
        "chooses the profile by the document's guideline identifier, business-terms.xml lists the\n"
        "business terms each rule's message names, messages.xml the text of each rule's message.\n"
        "Apart from this notice and manifest.xml, they are the only files Notar wrote; every\n"
        "other file is an unchanged copy.\n"
        % (name, release["version"], ferd["url"], ferd["sha256"], page["url"], APACHE_SENTENCE, CEN_DIN_CLAUSE,
           CEN_DIN_STATEMENT, VERSION, entries[CONFIG_ID]["url"], entries[CONFIG_ID]["sha256"], DEFAULT_REPORT, CEN_CII,
           configurations, texts)
    ).encode()


def facturx_licence_files(release):
    """The licence texts and notices a Factur-X pack holds; the EUPL-1.2 text only where the pack runs the
    CEN stylesheet."""
    return [(path, i) for path, i in FACTURX_LICENCE_FILES if i != CEN_LICENCE_ID or release.get("cen", True)]


def facturx_earlier_notice(name, release, entries):
    """The notice of an earlier Factur-X pack: where its files come from, under which licence, and where
    its validity period comes from."""
    pin, page, config = entries[release["pin"]], entries[FERD_PAGE_ID], entries[CONFIG_ID]
    texts = "".join(
        "  %s\n    %s\n    SHA-256 %s\n" % (path, entries[i]["url"], entries[i]["sha256"])
        for path, i in facturx_licence_files(release)
    )
    cen = "" if not release["cen"] else (
        "The scenarios of the %s profiles also run the stylesheet for the EN 16931 rules on CII invoices\n"
        "that Mustang %s runs after FeRD's:\n"
        "  %s\n"
        "    Licence: EUPL-1.2 (LICENSES/EUPL-1.2.txt), generated from the EN 16931\n"
        "    Schematron of CEN\n\n" % (", ".join(release["cen"]), release["mustang"], CEN_EARLIER)
    )
    return (
        "Rule pack %s\n\n"
        "The stylesheets, code lists and schemas are the ZUGFeRD %s / Factur-X %s files\n"
        "as Mustang %s bundles them, not the files of an archive of FeRD:\n"
        "  %s\n"
        "  commit %s\n"
        "  %s\n"
        "  SHA-256 %s (of the tracked files below that path)\n"
        "  Licence: Apache-2.0 (LICENSES/Apache-2.0.txt)\n\n"
        "FeRD states the licence at\n"
        "  %s\n"
        "(LICENSES/FeRD-usage-rights.html):\n"
        "  \"%s\"\n\n"
        "On the use of EN 16931, the same page says:\n"
        "  \"%s\"\n\n"
        "%s\n\n"
        "%s"
        "The report stylesheet is from the KoSIT validator configuration for XRechnung,\n"
        "release %s:\n"
        "  %s\n"
        "  SHA-256 %s\n"
        "  %s\n"
        "    Licence: Apache-2.0 (LICENSES/Apache-2.0.txt, notice in LICENSES/KoSIT-NOTICE)\n\n"
        "Validity: %s to %s. FeRD states no effective date for this release; the period\n"
        "follows FeRD's publications and ends the day before the next release takes effect.\n\n"
        "Licence texts and notices, as published:\n"
        "%s\n"
        "scenarios.xml, business-terms.xml and messages.xml are Notar's own work: scenarios.xml\n"
        "chooses the profile by the document's guideline identifier, business-terms.xml lists the\n"
        "business terms each rule's message names, messages.xml the text of each rule's message.\n"
        "Apart from this notice and manifest.xml, they are the only files Notar wrote; every\n"
        "other file is an unchanged copy.\n"
        % (name, release["zugferd"], release["version"], release["mustang"], pin["url"], pin["commit"],
           pin["path_in_repo"], pin["sha256"], page["url"], APACHE_SENTENCE, CEN_DIN_CLAUSE, CEN_DIN_STATEMENT, cen,
           VERSION, config["url"], config["sha256"], DEFAULT_REPORT, release["start"], release["end"], texts)
    ).encode()


def facturx_pack(name, release, entries, texts, kosit, member):
    """A Factur-X pack, its scenario file deciding what is copied: what lies under resources/ from the KoSIT
    archive, through `kosit`, and the rest through `member`, from the release's own source (FeRD's archive,
    or the Mustang checkout of an earlier release). `release` is FACTURX_CURRENT or a FACTURX_EARLIER row,
    with its period."""
    page = html.unescape(re.sub(r"<[^>]*>", " ", texts[FERD_PAGE_ID].decode("utf-8")))
    page = " ".join(page.split())
    for quote in (APACHE_SENTENCE, CEN_DIN_CLAUSE):
        if quote not in page:
            raise RecordError("%s: lacks the sentence %r" % (FERD_PAGE_ID, quote))

    earlier = "dir" in release
    source = entries[release["pin"] if earlier else FERD_ID]
    scenarios = facturx_scenarios(source["url"], release)
    data = {}
    files = schemas(scenarios, member)
    for location in sorted(locations(scenarios)):
        if location.startswith("resources/"):
            files[location] = kosit(location)
        else:
            files[location] = member(location)
            data.update(data_files(location, files[location], member))
    files.update(data)
    sources = {}
    for location in facturx_sources() if release.get("sources") else ():
        files[location] = member(location)
        sources[location] = data_files(location, files[location], member)  # listed, not `data`: no scenario runs them
        files.update(sources[location])
    files[SCENARIOS] = scenarios
    licence_files = facturx_licence_files(release)
    for path, artefact_id in licence_files:
        files[path] = texts[artefact_id]
    extra = release.get("notices", ())
    for path, artefact_id in extra:
        files[path] = texts[artefact_id]
    if earlier:
        files["NOTICE"] = facturx_earlier_notice(name, release, entries)
    elif "profiles" in release:
        files["NOTICE"] = facturx_xrechnung_notice(name, release, entries)
    else:
        files["NOTICE"] = facturx_notice(entries, sources)
    held = {path for path, _ in licence_files}
    files["manifest.xml"] = pack_manifest(
        name, release["version"], release, source, [text for text in LICENCE_TEXTS[:2] if text[1] in held],
        [path for path, _ in (*FACTURX_LICENCE_FILES[2:], *extra)] + ["NOTICE"], "notar", files, data,
    )
    return files


def pinned_checkout(corpus, manifest, name, wanted):
    """(manifest entry, {path below the pin's path_in_repo: content}) of the files of a git-commit pin that
    match the globs `wanted`. A checkout the corpus lacks is fetched first; its tracked files must hash to
    the pin."""
    found = [e for e in manifest["artefacts"] if isinstance(e, dict) and e.get("id") == name]
    if len(found) != 1:
        raise RecordError("%s: artefact not in the manifest" % name)
    entry = found[0]
    if not os.path.isdir(os.path.join(corpus, name)):
        try:
            fetch._process(entry, corpus)
        except fetch.EntryError as e:
            raise RecordError("%s: %s" % (name, e))
    try:
        return entry, dict(inventory.members(entry, wanted, corpus))
    except inventory.InventoryError as e:
        raise RecordError(str(e))


def check_peppol_checkout(name, checkout):
    """Refuses a checkout whose buildconfig.xml does not declare, for each UBL root, the schema and
    then the two Schematron files of the pack for the Peppol CustomizationID, or whose introduction
    lacks the sentence on redistribution."""
    try:
        root = ET.fromstring(checkout[PEPPOL_CONFIG])
    except ET.ParseError as e:
        raise RecordError("%s: %s: %s" % (name, PEPPOL_CONFIG, e))
    configurations = root.findall(VEFA + "configuration")
    files = {c.findtext(VEFA + "identifier"): [f.get("path") for f in c.findall(VEFA + "file")]
             for c in configurations}
    for identifier, path, _ in PEPPOL_RULES:
        if files.get(identifier) != [path]:
            raise RecordError("%s: %s: %s does not name the file %s" % (name, PEPPOL_CONFIG, identifier, path))
    wanted = [identifier for identifier, _, _ in PEPPOL_RULES]
    for kind, schema, _ in PEPPOL_ROOTS:
        declared = [
            [i.text for i in c.findall(VEFA + "inherit")]
            for c in configurations
            for d in c.findall(VEFA + "declaration")
            if d.get("type") == "xml.ubl" and (d.text or "").startswith(kind + "::")
            and (d.text or "").endswith("#" + PEPPOL_CUSTOMIZATION)
        ]
        if not declared:
            raise RecordError("%s: %s: no %s declaration for %s" % (name, PEPPOL_CONFIG, kind, PEPPOL_CUSTOMIZATION))
        if any(inherits[:3] != [schema] + wanted for inherits in declared):
            raise RecordError(
                "%s: %s: a %s declaration does not inherit %s in this order" % (
                    name, PEPPOL_CONFIG, kind, ", ".join([schema] + wanted)))
    page = " ".join(checkout[PEPPOL_INTRODUCTION].decode("utf-8", "replace").split())
    if PEPPOL_SENTENCE not in page:
        raise RecordError("%s: %s: lacks the sentence %r" % (name, PEPPOL_INTRODUCTION, PEPPOL_SENTENCE))


def peppol_scenarios(name, released, url):
    """One scenario per UBL root, matching the Peppol CustomizationID exactly, each naming its schema
    and then the two Schematron files in the order the release declares."""
    scenarios = []
    for kind, _, schema in PEPPOL_ROOTS:
        rules = "".join(
            "    <validateWithSchematron><resource><name>%s</name>"
            "<location>%s</location></resource></validateWithSchematron>\n" % (title, path)
            for _, path, title in PEPPOL_RULES
        )
        scenarios.append(
            "  <scenario>\n"
            "    <name>Peppol BIS Billing 3.0 UBL %s</name>\n"
            '    <namespace prefix="cbc">urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2</namespace>\n'
            '    <namespace prefix="ubl">urn:oasis:names:specification:ubl:schema:xsd:%s-2</namespace>\n'
            "    <match>exists(/ubl:%s[ cbc:CustomizationID/text() = '%s' ])</match>\n"
            "    <validateWithXmlSchema><resource><name>XML Schema</name><location>%s%s</location>"
            "</resource></validateWithXmlSchema>\n"
            "%s"
            "  </scenario>\n" % (kind, kind, kind, PEPPOL_CUSTOMIZATION, UBL_MAINDOC, schema, rules)
        )
    return (
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<scenarios xmlns="%s" frameworkVersion="1.0.0">\n'
        "  <name>%s</name>\n"
        "  <date>%s</date>\n"
        "  <description>\n"
        "    <p>The UBL Invoice and CreditNote validation of %s, one scenario each.</p>\n"
        "  </description>\n"
        "%s"
        "  <noScenarioReport><resource><name>Default Report</name><location>%s</location></resource>"
        "</noScenarioReport>\n"
        "</scenarios>\n" % (NS, escape(name), released, escape(url), "".join(scenarios), DEFAULT_REPORT)
    ).encode()


def peppol_notice(name, entry, rules, entries, schema_files):
    """The notice of a Peppol pack: where each file comes from, under which licence, and that the pack
    is only ever loaded."""
    config = entries[CONFIG_ID]
    texts = "".join(
        "  %s\n    %s\n    SHA-256 %s\n" % (path, entries[i]["url"], entries[i]["sha256"]) for path, i in LICENCE_FILES
    )
    sources = "".join(
        "  rules/%s\n    SHA-256 %s\n    Licence: %s\n" % (
            path, hashlib.sha256(rules[path]).hexdigest(),
            "EUPL-1.2 (LICENSES/EUPL-1.2.txt), as the file's header states" if "CEN-" in path
            else "none found: no licence file in the repository and none stated in the file")
        for _, path, _ in PEPPOL_RULES
    )
    return (
        "Rule pack %s\n\n"
        "This pack is only ever loaded at run time: no licence was found for the Peppol rules, so Notar\n"
        "neither embeds nor ships it.\n\n"
        "The Schematron files sch/CEN-EN16931-UBL.sch and sch/PEPPOL-EN16931-UBL.sch are unchanged files\n"
        "of the Peppol BIS Billing 3.0 release %s:\n"
        "  %s\n"
        "  commit %s\n"
        "  SHA-256 %s (of the tracked files of the checkout)\n"
        "%s\n"
        "OpenPeppol states in %s of that release:\n"
        "  \"%s\"\n\n"
        "The report stylesheet is from the KoSIT validator configuration for XRechnung, release %s:\n"
        "  %s\n"
        "  SHA-256 %s\n"
        "  %s\n"
        "    Licence: Apache-2.0 (LICENSES/Apache-2.0.txt, notice in LICENSES/KoSIT-NOTICE)\n\n"
        "%s\n"
        "Licence texts and notice, as published:\n"
        "%s\n"
        "scenarios.xml is Notar's own work: it chooses the UBL Invoice or CreditNote scenario by the\n"
        "document's CustomizationID, as the release's rules/buildconfig.xml declares. So is %s,\n"
        "the German rendering of the rule messages (%s, SHA-256 %s). Apart from this\n"
        "notice, manifest.xml, scenarios.xml, business-terms.xml, messages.xml, %s and %s, every\n"
        "file is an unchanged copy. business-terms.xml lists the business terms each rule's message\n"
        "names, messages.xml the text of each rule's message.\n"
        % (name, entry["version"], entry["url"], entry["commit"], entry["sha256"], sources,
           PEPPOL_INTRODUCTION, PEPPOL_SENTENCE, VERSION, config["url"], config["sha256"], DEFAULT_REPORT,
           schema_notice(schema_files, entries, config, ORIGINALS[:1]), texts, MESSAGES_GERMAN,
           GERMAN_ID, entries[GERMAN_ID]["sha256"], MESSAGES_GERMAN, OASIS_NOTICES)
    ).encode()


def peppol_pack(name, definition, corpus, manifest, entries, oasis, publishers, texts, kosit):
    """The load-only pack of one Peppol release: the two Schematron files of the checkout, the UBL
    schemas of the scenarios, KoSIT's default report, the licence texts and a scenario file."""
    wanted = [PEPPOL_CONFIG, PEPPOL_INTRODUCTION] + ["rules/" + path for _, path, _ in PEPPOL_RULES]
    entry, checkout = pinned_checkout(corpus, manifest, name, wanted)
    check_peppol_checkout(name, checkout)
    rules = {path: checkout["rules/" + path] for _, path, _ in PEPPOL_RULES}
    scenarios = peppol_scenarios(name, definition["released"], entry["url"])
    schema_files = schemas(scenarios, kosit)
    check_originals(schema_files, publishers)
    if UBL_CCTS not in schema_files:
        raise RecordError("%s: not among the schemas, and it holds the UN/CEFACT notice" % UBL_CCTS)
    files = dict(schema_files)
    files.update(rules)
    files[DEFAULT_REPORT] = kosit(DEFAULT_REPORT)
    files[SCENARIOS] = scenarios
    for path, artefact_id in LICENCE_FILES:
        files[path] = texts[artefact_id]
    files[OASIS_NOTICES] = oasis
    files["NOTICE"] = peppol_notice(name, entry, rules, entries, schema_files)
    files["manifest.xml"] = pack_manifest(
        name, entry["version"], definition, entry, PEPPOL_LICENCE_TEXTS, ("LICENSES/KoSIT-NOTICE", "NOTICE"),
        "notar", files, german=texts[GERMAN_ID],
    )
    return files


def assemble_load_only(corpus, manifest, definitions=PEPPOL):
    """Peppol pack name to (pack path to content), from the verified pins."""
    check_definitions(definitions, tuple(PEPPOL))
    entries, texts = {}, {}
    for artefact_id in (CONFIG_ID, LICENCE_ID, NOTICE_ID, CEN_LICENCE_ID, W3C_ID, UBL_ID, GERMAN_ID):
        entries[artefact_id], texts[artefact_id] = pinned(corpus, manifest, artefact_id)
    if entries[GERMAN_ID].get("file") != MESSAGES_GERMAN:
        raise RecordError(
            "%s: pins %s, but the packs ship the German texts as %s"
            % (GERMAN_ID, entries[GERMAN_ID].get("file"), MESSAGES_GERMAN)
        )
    ubl = zipfile.ZipFile(io.BytesIO(texts[UBL_ID]))
    oasis = oasis_notices(read_member(ubl, UBL_PAGE, UBL_ID))
    with zipfile.ZipFile(io.BytesIO(texts[CONFIG_ID])) as archive:

        def member(name):
            return read_member(archive, name, CONFIG_ID)

        return {
            name: peppol_pack(name, definitions[name], corpus, manifest, entries, oasis, {UBL_ID: ubl}, texts, member)
            for name in sorted(definitions)
        }


def outside_repository(directory, root=REPO):
    """Refuses a directory below the repository `root` that git does not ignore, resolving links and
    `..`: what lies there could be committed."""
    root = os.path.realpath(root)
    existing, rest = os.path.abspath(directory), []
    while not os.path.lexists(existing):
        existing, last = os.path.split(existing)
        rest.insert(0, last)
    resolved = os.path.join(os.path.realpath(existing), *rest)
    relative = os.path.relpath(resolved, root)
    if relative == ".." or relative.startswith(".." + os.sep):
        return
    ignored = subprocess.run(["git", "-C", root, "check-ignore", "-q", "--", relative], capture_output=True)
    if ignored.returncode != 0:
        raise RecordError("%s: lies inside the repository %s; a load-only pack is written outside it" % (directory, root))


def embedded(packs):
    """embedded.rs: the packs in PACK_ORDER, each distinct content included once.

    A pack entry is gated on its family's feature of notar-rules, a file on the features of every
    pack that holds it."""
    constants, includes, tables, holders = {}, [], [], {}
    for name in PACK_ORDER:
        for path in packs[name]:
            holders.setdefault(hashlib.sha256(packs[name][path]).hexdigest(), set()).add(PACKS[name]["family"])
    for name in PACK_ORDER:
        rows = []
        for path in sorted(packs[name]):
            digest = hashlib.sha256(packs[name][path]).hexdigest()
            if digest not in constants:
                constants[digest] = "FILE_%d" % len(constants)
                included = json.dumps("/packs/%s/%s" % (name, path), ensure_ascii=False)
                families = ['feature = "%s"' % family for family in sorted(holders[digest])]
                gate = families[0] if len(families) == 1 else "any(%s)" % ", ".join(families)
                includes.append(
                    "#[cfg(%s)]\nconst %s: &[u8] = include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), %s));\n"
                    % (gate, constants[digest], included)
                )
            rows.append("            (%s, %s),\n" % (json.dumps(path, ensure_ascii=False), constants[digest]))
        tables.append(
            "    #[cfg(feature = \"%s\")]\n    Embedded {\n        name: %s,\n        files: &[\n%s        ],\n    },\n"
            % (PACKS[name]["family"], json.dumps(name), "".join(rows))
        )
    return (
        "// Generated by tools/packs/build.py. Do not edit.\n\n"
        "%s\nconst PACKS: &[Embedded] = &[\n%s];\n" % ("".join(includes), "".join(tables))
    ).encode()


def check_definitions(definitions, names=PACK_ORDER):
    """Refuses a pack of `names` without a definition, and a family, start or end that is not usable."""
    for name in names:
        if name not in definitions:
            raise RecordError("%s: no definition" % name)
        definition = definitions[name]
        if not (isinstance(definition["family"], str) and definition["family"]):
            raise RecordError("%s: family %r is not a name" % (name, definition["family"]))
        for key in ("start", "end"):
            value = definition[key]
            if key == "end" and value is None:
                continue
            try:
                if not (isinstance(value, str) and re.fullmatch("[0-9]{4}-[0-9]{2}-[0-9]{2}", value)):
                    raise ValueError(value)
                datetime.date.fromisoformat(value)
            except ValueError:
                raise RecordError("%s: validity %s %r is not a date YYYY-MM-DD" % (name, key, value))
        if definition["end"] is not None and definition["end"] < definition["start"]:
            raise RecordError("%s: validity end %s is before the start %s" % (name, definition["end"], definition["start"]))
    for i, one in enumerate(names):
        for other in names[i + 1:]:
            a, b = definitions[one], definitions[other]
            if a["family"] == b["family"] and a["start"] <= (b["end"] or "9999-12-31") and b["start"] <= (a["end"] or "9999-12-31"):
                raise RecordError("%s and %s: the validity periods of family %s share a day (%s to %s, %s to %s)" % (
                    one, other, a["family"], a["start"], a["end"] or "open", b["start"], b["end"] or "open"))


def verified_pins(corpus, manifest, extra):
    """(entries, texts, publishers, oasis): the licence texts, the publishers' schema sets and the
    configuration archives `extra`, from the verified pins; `publishers` is {pin: zip} of what
    `check_originals` compares with, `oasis` the notices of the UBL specification."""
    entries, texts = {}, {}
    for artefact_id in (LICENCE_ID, NOTICE_ID, CEN_LICENCE_ID, W3C_ID, UBL_ID, CII_ID, *extra):
        entries[artefact_id], texts[artefact_id] = pinned(corpus, manifest, artefact_id)
    publishers = {}
    for _, artefact_id, nested, _, _ in ORIGINALS:
        publishers[artefact_id] = zipfile.ZipFile(io.BytesIO(texts[artefact_id]))
        if nested:
            inner = read_member(publishers[artefact_id], nested, artefact_id)
            publishers[artefact_id] = zipfile.ZipFile(io.BytesIO(inner))
    oasis = oasis_notices(read_member(publishers[UBL_ID], UBL_PAGE, UBL_ID))
    return entries, texts, publishers, oasis


def kosit_packs(release, definitions, entries, texts, publishers, oasis, member):
    """{pack name: files} of the XRechnung pack (published scenarios) and the EN 16931 pack (those of
    its scenarios named `EN16931 (...)`) of one KoSIT configuration; `definitions` holds the two, the
    XRechnung pack first, and `member` reads the configuration archive."""
    config = entries[release["id"]]
    published = member(SCENARIOS)
    packs = {}
    for name, definition in definitions.items():
        origin = "published" if name.startswith("xrechnung-") else "notar"
        scenarios = published if origin == "published" else en16931_scenarios(published, config["url"], release["version"])
        schema_files = schemas(scenarios, member)
        check_originals(schema_files, publishers)
        if CII_ROOT not in schema_files:
            raise RecordError("%s: not among the schemas, and it holds the UN/CEFACT notice" % CII_ROOT)
        files = {location: member(location) for location in locations(scenarios)}
        files.update(schema_files)
        files[SCENARIOS] = scenarios
        for path, artefact_id in LICENCE_FILES:
            files[path] = texts[artefact_id]
        files[OASIS_NOTICES] = oasis
        files["NOTICE"] = notice(name, origin == "notar", entries, schema_files, release)
        files["manifest.xml"] = pack_manifest(
            name, release["version"], definition, config, LICENCE_TEXTS,
            ("LICENSES/KoSIT-NOTICE", "NOTICE"), origin, files,
        )
        packs[name] = files
    return packs


def assemble(corpus, manifest, definitions=PACKS):
    """Pack name to (pack path to content), from the verified pins."""
    check_definitions(definitions)
    entries, texts, publishers, oasis = verified_pins(corpus, manifest, (CONFIG_ID, FERD_ID, FERD_PAGE_ID, APACHE_ID))
    with zipfile.ZipFile(io.BytesIO(texts[CONFIG_ID])) as archive, zipfile.ZipFile(io.BytesIO(texts[FERD_ID])) as ferd:

        def member(name):
            return read_member(archive, name, CONFIG_ID)

        def ferd_member(name):
            return read_member(ferd, name, FERD_ID)

        kosit = {name: definitions[name] for name in (XRECHNUNG, EN16931)}
        packs = kosit_packs(CURRENT, kosit, entries, texts, publishers, oasis, member)
        release = {**FACTURX_CURRENT, **definitions[FACTURX]}
        packs[FACTURX] = facturx_pack(FACTURX, release, entries, texts, member, ferd_member)
    return packs


def check_cen_release(release, published):
    """Refuses a scenario file whose description does not state the CEN release `release` names."""
    description = ET.fromstring(published).find("{%s}description" % NS)
    stated = " ".join("".join(description.itertext()).split()) if description is not None else ""
    if "version %s " % release["cen"] not in stated:
        raise RecordError("%s: %s does not state the CEN release %s" % (release["id"], SCENARIOS, release["cen"]))


def assemble_earlier(corpus, manifest, definitions=EARLIER):
    """Pack name to (pack path to content) of the earlier XRechnung releases `definitions` names, from the
    verified pins."""
    check_definitions({name: pack for release in definitions.values() for name, pack in release["packs"].items()},
                      tuple(name for release in definitions.values() for name in release["packs"]))
    entries, texts, publishers, oasis = verified_pins(corpus, manifest, tuple(definitions))
    packs = {}
    for config_id, definition in definitions.items():
        release = {"id": config_id, **definition}
        with zipfile.ZipFile(io.BytesIO(texts[config_id])) as archive:

            def member(name):
                return read_member(archive, name, config_id)

            check_cen_release(release, member(SCENARIOS))
            packs.update(kosit_packs(release, definition["packs"], entries, texts, publishers, oasis, member))
    return dict(sorted(packs.items()))


def assemble_facturx_earlier(corpus, manifest, definitions=FACTURX_EARLIER):
    """Pack name to (pack path to content) of the earlier Factur-X releases `definitions` names, from the
    verified pins; their periods must not share a day with each other or with the embedded Factur-X pack."""
    check_definitions({**definitions, FACTURX: PACKS[FACTURX]}, (*definitions, FACTURX))
    entries, texts, _, _ = verified_pins(corpus, manifest, (CONFIG_ID, FERD_PAGE_ID, APACHE_ID))
    packs = {}
    with zipfile.ZipFile(io.BytesIO(texts[CONFIG_ID])) as archive:

        def kosit(name):
            return read_member(archive, name, CONFIG_ID)

        for name in sorted(definitions):
            release = definitions[name]
            wanted = ["schema/%s/*/*.xsd" % release["dir"], "xslt/%s/*" % release["dir"]]
            if release["cen"]:
                wanted.append(CEN_EARLIER)
            entries[release["pin"]], checkout = pinned_checkout(corpus, manifest, release["pin"], wanted)

            def member(path, pin=release["pin"], checkout=checkout):
                if path not in checkout:
                    raise RecordError("%s: %s: not in the checkout" % (pin, path))
                return checkout[path]

            packs[name] = facturx_pack(name, release, entries, texts, kosit, member)
    return packs


def assemble_facturx_xrechnung(corpus, manifest, release=FACTURX_XRECHNUNG):
    """{pack name: pack path to content} of the Factur-X pack for the XRechnung 1.2 to 2.3 identifiers, from
    the verified pins. Each XRechnung stylesheet is read from the configuration that holds its release, every
    other KoSIT file from the current one."""
    name = release["name"]
    check_definitions({name: release}, (name,))
    pins = tuple(pin for *_, pin in XRECHNUNG_LEGACY)
    entries, texts, _, _ = verified_pins(
        corpus, manifest, (CONFIG_ID, FERD_ID, FERD_PAGE_ID, APACHE_ID, *pins, *(i for _, i in release["notices"])))
    holders = {release_dir: pin for _, release_dir, pin in XRECHNUNG_LEGACY}
    with contextlib.ExitStack() as stack, zipfile.ZipFile(io.BytesIO(texts[FERD_ID])) as ferd:
        archives = {pin: stack.enter_context(zipfile.ZipFile(io.BytesIO(texts[pin]))) for pin in (CONFIG_ID, *pins)}

        def kosit(path):
            held = re.match(r"resources/xrechnung/([^/]+)/", path)
            pin = holders.get(held.group(1), CONFIG_ID) if held else CONFIG_ID
            return read_member(archives[pin], path, pin)

        def member(path):
            return read_member(ferd, path, FERD_ID)

        return {name: facturx_pack(name, release, entries, texts, kosit, member)}


def fr_ctc_notice(name, release, entry, config, notice, copied):
    """The notice of the French CTC pack: where each file comes from and under which licence. `copied` holds
    the pack paths of FNFE's files; `config` and `notice` are the pins of KoSIT's report stylesheet and notice."""
    return (
        "Rule pack %s\n\n"
        "The schemas, stylesheets and Schematron sources are unchanged copies from FNFE-MPE's French\n"
        "CTC rules, release %s, below FNFE_RFE_INVOICE/ in:\n"
        "  %s\n"
        "  commit %s\n"
        "  SHA-256 %s (of the tracked files of the checkout)\n"
        "  Licence: Apache-2.0 (LICENSES/Apache-2.0.txt, the repository's LICENSE)\n"
        "%s\n"
        "The stylesheets run for the %s profile; the Schematron sources of both are kept beside them and\n"
        "no scenario runs them. The pack is valid from %s.\n\n"
        "The report stylesheet is from the KoSIT validator configuration for XRechnung,\n"
        "release %s:\n"
        "  %s\n"
        "  SHA-256 %s\n"
        "  %s\n"
        "    Licence: Apache-2.0 (LICENSES/Apache-2.0.txt, notice in LICENSES/KoSIT-NOTICE)\n\n"
        "The notice of that configuration, as published:\n"
        "  LICENSES/KoSIT-NOTICE\n"
        "    %s\n"
        "    SHA-256 %s\n\n"
        "scenarios.xml, business-terms.xml and messages.xml are Notar's own work: scenarios.xml\n"
        "chooses the profile by the document's guideline identifier, business-terms.xml lists the\n"
        "business terms each rule's message names, messages.xml the text of each rule's message.\n"
        "Apart from this notice and manifest.xml, they are the only files Notar wrote; every\n"
        "other file is an unchanged copy.\n"
        % (name, release["version"], entry["url"], entry["commit"], entry["sha256"],
           "".join("  %s\n" % path for path in sorted(copied)), release["scenarios"][0][0], release["start"],
           VERSION, config["url"], config["sha256"], DEFAULT_REPORT, notice["url"], notice["sha256"])
    ).encode()


def fr_ctc_pack(name, release, entry, checkout, config, notice, kosit, licence):
    """The load-only pack of FNFE's French CTC rules: the schemas the scenario's root imports, its two
    stylesheets and their Schematron sources from `checkout` ({path in the repository: content}), KoSIT's
    default report, the licence text and a scenario file."""
    pin = release["pin"]

    def member(path):
        if FR_CTC_BASE + path not in checkout:
            raise RecordError("%s: %s: not in the checkout" % (pin, path))
        return checkout[FR_CTC_BASE + path]

    scenarios = facturx_scenarios(entry["url"], release)
    files, data = schemas(scenarios, member), {}
    for location in sorted(locations(scenarios) - {DEFAULT_REPORT}):
        files[location] = member(location)
        data.update(data_files(location, files[location], member))
    files.update(data)
    for location in release["sources"]:
        files[location] = member(location)
    copied = list(files)
    files[DEFAULT_REPORT] = kosit(DEFAULT_REPORT)
    files[SCENARIOS] = scenarios
    files["LICENSES/Apache-2.0.txt"] = licence
    files["LICENSES/KoSIT-NOTICE"] = kosit("LICENSES/KoSIT-NOTICE")
    files["NOTICE"] = fr_ctc_notice(name, release, entry, config, notice, copied)
    files["manifest.xml"] = pack_manifest(
        name, release["version"], release, entry, LICENCE_TEXTS[:1], ("LICENSES/KoSIT-NOTICE", "NOTICE"), "notar", files, data)
    return files


def assemble_fr_ctc(corpus, manifest, release=FR_CTC):
    """{pack name: pack path to content} of the French CTC pack, from the verified pins."""
    name = release["name"]
    check_definitions({name: release}, (name,))
    wanted = ["LICENSE", *(FR_CTC_BASE + path for path in (*(p for s in release["scenarios"] for p in s[3]), *release["sources"])),
              FR_CTC_BASE + posixpath.dirname(release["scenarios"][0][2]) + "/*.xsd"]
    entry, checkout = pinned_checkout(corpus, manifest, release["pin"], wanted)
    config, config_text = pinned(corpus, manifest, CONFIG_ID)
    notice, notice_text = pinned(corpus, manifest, NOTICE_ID)
    with zipfile.ZipFile(io.BytesIO(config_text)) as archive:

        def kosit(path):
            return notice_text if path == "LICENSES/KoSIT-NOTICE" else read_member(archive, path, CONFIG_ID)

        return {name: fr_ctc_pack(name, release, entry, checkout, config, notice, kosit, checkout["LICENSE"])}


def load_only_packs(corpus, manifest):
    """The packs --load-only writes: the Peppol packs, the earlier XRechnung and Factur-X ones, the Factur-X
    pack for the XRechnung 1.2 to 2.3 identifiers and the French CTC pack."""
    return {**assemble_load_only(corpus, manifest), **assemble_earlier(corpus, manifest),
            **assemble_facturx_earlier(corpus, manifest), **assemble_facturx_xrechnung(corpus, manifest),
            **assemble_fr_ctc(corpus, manifest)}


def _entry(path, content):
    return struct.pack(">I", len(path.encode())) + path.encode() + struct.pack(">Q", len(content)) + content


def pack_file(files):
    """The pack file of a pack's {path: content}: manifest.xml, then the other paths sorted."""
    paths = ["manifest.xml"] + sorted(set(files) - {"manifest.xml"})
    return PACK_MAGIC + b"".join(_entry(path, files[path]) for path in paths)


def read_pack_file(data):
    """[(path, content)] of a pack file; ValueError when it is not a well-formed one."""
    if not data.startswith(PACK_MAGIC):
        raise ValueError("not a pack file: no %r first line" % PACK_MAGIC.decode().strip())
    entries, seen, at = [], set(), len(PACK_MAGIC)

    def take(count):
        nonlocal at
        if at + count > len(data):
            raise ValueError("cut short at byte %d" % len(data))
        at += count
        return data[at - count:at]

    while at < len(data):
        raw = take(struct.unpack(">I", take(4))[0])
        try:
            path = raw.decode("utf-8")
        except UnicodeDecodeError:
            raise ValueError("a path that is not UTF-8")
        if any(segment in ("", ".", "..") for segment in path.split("/")):
            raise ValueError("%r is not a pack-relative file path" % path)
        if path in seen:
            raise ValueError("a second entry for %r" % path)
        seen.add(path)
        entries.append((path, take(struct.unpack(">Q", take(8))[0])))
    return entries


def write_pack_files(packs, directory):
    """Writes directory/<pack name>.pack for each pack, other files untouched; [(file name, SHA-256)]."""
    os.makedirs(directory, exist_ok=True)
    written = []
    for name in sorted(packs):
        data = pack_file(packs[name])
        file = os.path.join(directory, name + ".pack")
        with open(file + ".part", "wb") as f:
            f.write(data)
        os.replace(file + ".part", file)
        written.append((name + ".pack", hashlib.sha256(data).hexdigest()))
    return written


def check_pack_files(packs, paths, load_only=dict):
    """Compares each pack file with the rebuilt pack its manifest names; 0 when all are identical.
    `load_only()` builds the load-only packs, which are rebuilt only when a file names one."""
    status = 0
    rebuilt = None
    for path in paths:
        with open(path, "rb") as f:
            data = f.read()
        try:
            manifest = dict(read_pack_file(data)).get("manifest.xml")
            if manifest is None:
                raise ValueError("no manifest.xml")
            name = ET.fromstring(manifest).get("name")
        except (ValueError, ET.ParseError) as e:
            print("error: %s: %s" % (path, e), file=sys.stderr)
            status = 1
            continue
        if name in LOAD_ONLY:
            rebuilt = rebuilt if rebuilt is not None else load_only()
            packs = {**packs, **rebuilt}
        if name not in packs:
            print("error: %s: no built pack is named %r" % (path, name), file=sys.stderr)
            status = 1
        elif pack_file(packs[name]) == data:
            print("%s: identical" % name)
        else:
            print("%s: differs from the rebuild" % name)
            status = 1
    return status


def build(corpus, manifest, out, definitions=PACKS):
    """Replaces out/packs; nothing below `out` changes unless every pack is complete."""
    packs = assemble(corpus, manifest, definitions)
    tree = {"%s/%s" % (name, path): data for name, files in packs.items() for path, data in files.items()}
    tree["embedded.rs"] = embedded(packs)
    os.makedirs(out, exist_ok=True)
    work = tempfile.mkdtemp(prefix=".packs-", dir=out)
    try:
        for path, data in sorted(tree.items()):
            file = os.path.join(work, "new", path)
            os.makedirs(os.path.dirname(file), exist_ok=True)
            with open(file, "wb") as f:
                f.write(data)
        target = os.path.join(out, "packs")
        if os.path.exists(target):
            os.rename(target, os.path.join(work, "old"))
        os.rename(os.path.join(work, "new"), target)
    finally:
        shutil.rmtree(work)


# --- command line ------------------------------------------------------------------


def main(argv):
    parser = argparse.ArgumentParser(prog="build.py", description="Build the embedded rule packs.")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--out", help="directory that receives packs/ (default: the notar-rules crate)")
    mode.add_argument("--pack-files", metavar="DIR", help="write one pack file per pack to DIR, not the crate")
    mode.add_argument("--load-only", nargs="?", const="", metavar="DIR",
                      help="write one pack file per load-only pack to DIR (default: $NOTAR_CORPUS/packs)")
    mode.add_argument("--check", nargs="+", metavar="FILE", help="compare pack files with a rebuild")
    parser.add_argument("--corpus", help="fetched corpus (default: $NOTAR_CORPUS)")
    parser.add_argument("--self-test", action="store_true")
    try:
        args = parser.parse_args(argv)
    except SystemExit as e:
        return e.code
    if args.self_test:
        self_test()
        return 0
    corpus = args.corpus or os.environ.get("NOTAR_CORPUS")
    directory = args.load_only or (os.path.join(corpus, "packs") if corpus else None)
    if args.load_only is not None and directory:
        try:
            outside_repository(directory)
        except RecordError as e:
            print("error: %s" % e, file=sys.stderr)
            return 1
    if not corpus:
        print("usage: NOTAR_CORPUS is not set and --corpus is not given", file=sys.stderr)
        return 2
    try:
        pins = fetch.load_manifest(fetch.MANIFEST)
        if args.load_only is not None:
            for name, digest in write_pack_files(load_only_packs(corpus, pins), directory):
                print("%s  %s" % (digest, name))
        elif args.pack_files:
            for name, digest in write_pack_files(assemble(corpus, pins), args.pack_files):
                print("%s  %s" % (digest, name))
        elif args.check:
            return check_pack_files(assemble(corpus, pins), args.check, lambda: load_only_packs(corpus, pins))
        else:
            build(corpus, pins, args.out or CRATE)
    except (RecordError, OSError, ValueError, zipfile.BadZipFile, ET.ParseError) as e:
        print("error: %s" % e, file=sys.stderr)
        return 1
    return 0


# --- self-test ---------------------------------------------------------------


FIXTURE_UBL = "resources/ubl/2.1/xsd/"
FIXTURE_UBL_ROOT = FIXTURE_UBL + "maindoc/UBL-Invoice-2.1.xsd"
FIXTURE_MODULE = FIXTURE_UBL + "maindoc/module.xsd"
FIXTURE_DSIG = FIXTURE_UBL + "common/UBL-xmldsig-core-schema-2.1.xsd"
FIXTURE_XADES = FIXTURE_UBL + "common/UBL-XAdESv132-2.1.xsd"
FIXTURE_CREDIT_ROOT = FIXTURE_UBL + "maindoc/UBL-CreditNote-2.1.xsd"
FIXTURE_CCTS = UBL_CCTS


def _schema(*references):
    """A schema with one (include or import, schemaLocation or None) element per reference."""
    body = "".join(
        '<xsd:%s namespace="urn:x"%s/>' % (tag, "" if location is None else ' schemaLocation="%s"' % location)
        for tag, location in references
    )
    return ('<xsd:schema xmlns:xsd="http://www.w3.org/2001/XMLSchema">\r\n%s</xsd:schema>' % body).encode()


FIXTURE_SCHEMAS = {
    FIXTURE_UBL_ROOT: _schema(("include", "module.xsd"), ("import", "../common/UBL-xmldsig-core-schema-2.1.xsd")),
    FIXTURE_MODULE: _schema(("import", None)),
    FIXTURE_DSIG: _schema(("import", "UBL-XAdESv132-2.1.xsd")),
    FIXTURE_XADES: _schema(("include", "./UBL-xmldsig-core-schema-2.1.xsd")),
    CII_ROOT: _schema(),
}
# The schemas only the Peppol packs reach: the CreditNote root, which imports the UN/CEFACT module.
FIXTURE_PEPPOL_SCHEMAS = {
    FIXTURE_CREDIT_ROOT: _schema(("import", "../common/CCTS_CCT_SchemaModule-2.1.xsd")),
    FIXTURE_CCTS: _schema(),
}
FIXTURE_PAGE = (
    b'<html><body><h2>Before</h2><div><hr><h2 class="notices-heading">Notices</h2><p>Copyright &copy;\n  O.</p>'
    b'<p>Kept <a href="u">as &#8220;is&#8221;</a>\n   here.</p></div><div><p>after</p></div></body></html>'
)
FIXTURE_NOTICES = "Notices\n\nCopyright \u00a9 O.\n\nKept as \u201cis\u201d here.\n".encode()


def _scenario(name, schematrons, match="/r"):
    body = "".join(
        "    <validateWithSchematron><resource><name>r</name><location>%s</location></resource>"
        "</validateWithSchematron>\n" % location
        for location in schematrons
    )
    return (
        "<scenario>\n    <name>%s</name>\n    <!-- kept -->\n    <match>%s</match>\n"
        "    <validateWithXmlSchema><resource><name>s</name><location>%s</location></resource>"
        "<resource><name>c</name><location>%s</location></resource></validateWithXmlSchema>\n%s"
        "    <createReport><resource><name>r</name><location>xsl/report.xsl</location></resource></createReport>\n"
        "  </scenario>" % (name, match, FIXTURE_UBL_ROOT, CII_ROOT, body)
    )


FIXTURE_OTHER = _scenario("EN16931 XRechnung (A)", ["xsl/shared.xsl", "xsl/extra.xsl"])
FIXTURE_EN = _scenario("EN16931 (B)", ["xsl/shared.xsl"])
FIXTURE_DEFAULT = (
    "<noScenarioReport><resource><name>d</name><location>resources/default-report.xsl</location></resource></noScenarioReport>"
)
FIXTURE_ROOT = '<scenarios xmlns="%s"\n  frameworkVersion="1.0.0">' % NS
FIXTURE_SCENARIOS = (
    '<?xml version="1.0" encoding="UTF-8"?>\n<!-- a <scenario> in a comment -->\n%s\n'
    "  <name>n</name>\n  <date>2026-09-02</date>\n  <description><p>d</p></description>\n"
    "  %s\n  %s\n  %s\n</scenarios>\n" % (FIXTURE_ROOT, FIXTURE_OTHER, FIXTURE_EN, FIXTURE_DEFAULT)
)
FIXTURE_MEMBERS = {
    SCENARIOS: FIXTURE_SCENARIOS.encode(),
    "xsl/shared.xsl": b"<shared/>\r\n",
    "xsl/extra.xsl": b"<extra/>",
    "xsl/report.xsl": b"<report/>",
    "resources/default-report.xsl": b"<default/>",
    CEN_CII: b"<cen-cii/>\r\n",
    XRECHNUNG_CII: b"<xrechnung-cii/>",
    "xsl/decoy.xsl": b"<decoy/>",
    FIXTURE_UBL + "maindoc/decoy.xsd": _schema(),
    **FIXTURE_SCHEMAS,
    **FIXTURE_PEPPOL_SCHEMAS,
}
FIXTURE_TEXTS = {LICENCE_ID: b"apache\n", NOTICE_ID: b"kosit notice\n", CEN_LICENCE_ID: b"eupl\n",
                 W3C_ID: b"<html>w3c</html>\n", APACHE_ID: b"canonical apache\n",
                 XRECHNUNG_LEGACY_NOTICE[1]: b"kosit notice 2019\n"}
FIXTURE_GERMAN = b'<?xml version="1.0" encoding="UTF-8"?>\n<messages>\n  <message rule="R" text="Text">Text</message>\n</messages>\n'
FIXTURE_FERD_PAGE = (
    "<html><body><p><strong>%s:</strong>&nbsp;%s<br> more</p>\n<p>%s</p></body></html>"
    % (*CEN_DIN_CLAUSE.split(": ", 1), APACHE_SENTENCE)
).encode()


def _earlier_members(config_id):
    """The members of an earlier configuration's archive: its own CustomizationID, date, CEN release
    and stylesheet bytes, the schemas and the other stylesheets those of the current fixture."""
    release = EARLIER[config_id]
    scenarios = FIXTURE_SCENARIOS.replace(
        "<date>2026-09-02</date>", "<date>%s</date>" % release["version"]
    ).replace("<description><p>d</p></description>", (
        "<description><p>It uses CEN Schematron rules in version %s from %s</p></description>"
        % (release["cen"], release["version"])
    )).replace("<match>/r</match>", "<match>/r[@id = 'xrechnung_%s']</match>" % release["version"])
    return {**FIXTURE_MEMBERS, SCENARIOS: scenarios.encode(), "xsl/shared.xsl": b"<shared v=\"%s\"/>" % release["version"].encode(),
            **_legacy_stylesheet(config_id)}


def _legacy_stylesheet(config_id):
    """{path: content} of the XRechnung CII stylesheet of the legacy release the configuration `config_id` holds."""
    for _, release, pin in XRECHNUNG_LEGACY:
        if pin == config_id:
            return {"resources/xrechnung/%s/xsl/XRechnung-CII-validation.xsl" % release: b"<xrechnung-cii v=\"%s\"/>\r\n" % release.encode()}
    return {}


def _stylesheet(call):
    return (
        '<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform">\r\n<xsl:template match="/">'
        '<o v="{%s/c}">a document (BG-24) and document($text)</o></xsl:template></xsl:stylesheet>' % call
    ).encode()


def _schematron(call):
    return (
        '<sch:schema xmlns:sch="http://purl.oclc.org/dsdl/schematron" queryBinding="xslt2"><sch:pattern>'
        '<sch:rule context="/"><sch:assert test="%s/c">a document (BG-24)</sch:assert></sch:rule></sch:pattern>'
        "</sch:schema>" % call
    ).encode()


def _ferd_members():
    """The profile members of the FeRD archive, with the members beside them that no pack holds."""
    members = {"Schema/5. CII D22B XSD/decoy.xsd": _schema()}
    for directory, token, *_ in PROFILES:
        if token == "XRECHNUNG":  # FeRD ships no stylesheet for it
            continue
        base = "Schema/%s" % directory
        stem = directory[2:]
        modules = ["%s_%s_100.xsd" % (stem, module) for module in ("Qualified", "Reusable", "Unqualified")]
        members["%s/%s.xsd" % (base, stem)] = _schema(*(("import", module) for module in modules))
        for module in modules:
            members["%s/%s" % (base, module)] = _schema()
        codedb = "FACTUR-X_%s_codedb.xml" % token
        members["%s/_XSLT_%s/FACTUR-X_%s.xslt" % (base, token, token)] = _stylesheet("document('%s')" % codedb)
        members["%s/_XSLT_%s/%s" % (base, token, codedb)] = b"<codedb/>"
        members["%s/%s" % (base, codedb)] = b"<codedb/>"
        members["%s/FACTUR-X_%s.sch" % (base, token)] = _schematron("document('%s')" % codedb)
        members["%s/%s.xlsx" % (base, stem)] = b"xlsx"
    return members


def _buildconfig():
    """A buildconfig.xml declaring the UBL validation of the Peppol packs, with a CII one beside it."""
    def declaration(kind, schema, profile):
        return (
            "<configuration><identifier>%s-%s</identifier>"
            '<declaration type="xml.ubl">%s::%s#%s</declaration>'
            "<inherit>%s</inherit><inherit>peppolbis-en16931-cen-ubl</inherit>"
            "<inherit>peppolbis-en16931-base-3.0-ubl</inherit>"
            "<inherit>peppolbis-en16931-stylesheet-3.0-ubl</inherit></configuration>\n"
            % (kind, profile[-2:], kind, profile, PEPPOL_CUSTOMIZATION, schema)
        )

    return (
        '<?xml version="1.0"?>\n<buildConfigurations xmlns="http://difi.no/xsd/vefa/validator/1.0">\n'
        "<configuration><identifier>peppolbis-en16931-cen-cii</identifier>"
        '<file path="sch/CEN-EN16931-CII.sch"/></configuration>\n'
        "<configuration><identifier>peppolbis-en16931-cen-ubl</identifier>"
        '<file path="sch/CEN-EN16931-UBL.sch" infoUrl="x"/></configuration>\n'
        "<configuration><identifier>peppolbis-en16931-base-3.0-ubl</identifier>"
        '<file path="sch/PEPPOL-EN16931-UBL.sch"/></configuration>\n'
        + declaration("Invoice", "ubl-invoice-2.1", "urn:fdc:peppol.eu:2017:poacc:billing:01:1.0")
        + declaration("CreditNote", "ubl-creditnote-2.1", "urn:fdc:peppol.eu:2017:poacc:billing:01:1.0")
        + declaration("Invoice", "ubl-invoice-2.1", "urn:peppol:bis:billing_with_response")
        + "</buildConfigurations>\n"
    )


def _peppol_files(release):
    """The files of a fixture checkout; the sentence on redistribution is broken across lines."""
    return {
        PEPPOL_CONFIG: _buildconfig(),
        PEPPOL_INTRODUCTION: "Intro.\n%s\nMore.\n" % PEPPOL_SENTENCE.replace("subject to", "subject\n  to"),
        "rules/sch/CEN-EN16931-UBL.sch": "<!-- cen %s -->\r\n<schema/>" % release,
        "rules/sch/PEPPOL-EN16931-UBL.sch": "<!-- peppol %s -->\n<schema/>" % release,
        "rules/sch/PEPPOL-EN16931-CII.sch": "<schema/>",
        "rules/examples/a.xml": "<Invoice/>",
    }


def _git_checkout(corpus, name, files, sub=""):
    """A git checkout of `files` (text or bytes) below corpus/name; the tree hash of its directory `sub`."""
    checkout = os.path.join(corpus, name)
    for path, content in files.items():
        os.makedirs(os.path.dirname(os.path.join(checkout, path)), exist_ok=True)
        with open(os.path.join(checkout, path), "wb") as f:
            f.write(content if isinstance(content, bytes) else content.encode())
    for args in (["init", "-q"], ["add", "-A"]):
        subprocess.run(["git", "-C", checkout] + args, check=True, capture_output=True)
    return fetch.tree_hash(os.path.join(checkout, sub))


def _peppol_checkout(corpus, name, files):
    """A git checkout of `files` below corpus/name and its manifest entry; the pin is its tree hash."""
    return {"id": name, "family": "peppol-bis3", "kind": "rule artefact", "url": "https://example.invalid/peppol",
            "version": name.rsplit("-", 1)[1], "sha256": _git_checkout(corpus, name, files), "access": "git-commit",
            "commit": "ab" * 20, "licence_stated": "fixture", "licence_verdict": "load only"}


FACTURX_FIXTURE_PATH = "validator/src/main/resources/"


def _facturx_files(release):
    """The files of an earlier Factur-X pin's `path_in_repo`, laid out as Mustang's resources: a schema set
    and a stylesheet with its code list per profile, the CEN stylesheet, and members no pack takes."""
    directory, files = release["dir"], {}
    mark = b"<!-- %s -->" % directory.encode()
    for _, token, *_ in PROFILES:
        if token == "XRECHNUNG":
            continue
        stem = "FACTUR-X_" + token
        base = "schema/%s/%s/" % (directory, token)
        modules = ["%s_%s_100.xsd" % (stem, module) for module in ("Qualified", "Reusable", "Unqualified")]
        files[base + stem + ".xsd"] = _schema(*(("import", module) for module in modules)) + mark
        for module in modules:
            files[base + module] = _schema() + mark
        files["xslt/%s/%s.xslt" % (directory, stem)] = _stylesheet("document('%s_codedb.xml')" % stem) + mark
        files["xslt/%s/%s_codedb.xml" % (directory, stem)] = b"<codedb/>" + mark
    files[CEN_EARLIER] = b"<cen-cii/>\r\n" + mark
    files["xslt/XR_30/FACTUR-X_BASIC.xslt"] = b"<xrechnung/>"  # members of other releases and rule sets
    files["schema/ZF_10/decoy.xsd"] = _schema()
    files["xslt/ZUGFeRD_1p0.xslt"] = b"<zugferd1/>"
    return {FACTURX_FIXTURE_PATH + path: content for path, content in files.items()}


def _facturx_checkout(corpus, release, changes):
    """The pin of an earlier Factur-X release as a fixture checkout, `changes` ({path below path_in_repo:
    content, or None to drop it}) applied before it is pinned."""
    files = {**_facturx_files(release), **{FACTURX_FIXTURE_PATH + k: v for k, v in changes.items()}}
    return {"id": release["pin"], "family": "facturx-zugferd", "kind": "rule artefact",
            "url": "https://example.invalid/mustang", "version": release["zugferd"],
            "sha256": _git_checkout(corpus, release["pin"], {k: v for k, v in files.items() if v is not None},
                                    FACTURX_FIXTURE_PATH),
            "access": "git-commit", "commit": release["mustang"].encode().hex().ljust(40, "0"),
            "path_in_repo": FACTURX_FIXTURE_PATH, "licence_stated": "fixture", "licence_verdict": "load only"}


FR_CTC_FIXTURE_ROOT = "CII/1xsd-CII_D22B_uncoupled/CrossIndustryInvoice_100pD22B.xsd"
FR_CTC_FIXTURE_MODULE = "CII/1xsd-CII_D22B_uncoupled/CrossIndustryInvoice_100pD22B_module.xsd"


def _fr_ctc_files():
    """The tracked files of a fixture France_RFE checkout: what the pack copies, and members it leaves."""
    files = {
        FR_CTC_FIXTURE_ROOT: _schema(("import", "CrossIndustryInvoice_100pD22B_module.xsd")),
        FR_CTC_FIXTURE_MODULE: _schema() + b"<!-- module -->",
        "CII/1xsd-CII_D22B_uncoupled/CrossIndustryInvoice_100pD22B_unused.xsd": _schema(),
        "CII/1xsd-CII_D16B/decoy.xsd": _schema(),
        "CII/EXTENDED-CTC-FR/2xslt/EXTENDED-CTC-FR-CII.xslt": b"<ctc-fr/>\r\n",
        "CII/EXTENDED-CTC-FR/2xslt/BR-FR-Flux2-Schematron-CII.xslt": b"<br-fr/>\r\n",
        "CII/EXTENDED-CTC-FR/2xslt/BR-FR-Flux2-Schematron-CII_WARNING.xslt": b"<br-fr-warning/>",
        "CII/EXTENDED-CTC-FR/schematron/EXTENDED-CTC-FR-CII.sch": _schematron("1"),
        "CII/EXTENDED-CTC-FR/schematron/BR-FR-Flux2-Schematron-CII.sch": _schematron("2"),
        "CII/EXTENDED-CTC-FR/schematron/BR-FR-Flux2-Schematron-CII_WARNING.sch": _schematron("3"),
        "Z.example/TEST/CII/EXTENDED-CTC-FR/example.xml": b"<example/>",
    }
    return {FR_CTC_BASE + path: content for path, content in files.items()} | {"LICENSE": b"apache of FNFE\n"}


def _fr_ctc_checkout(corpus, changes):
    """The pin of FNFE's rules as a fixture checkout, `changes` ({path below the checkout: content, or None
    to drop it}) applied before it is pinned."""
    files = {**_fr_ctc_files(), **changes}
    return {"id": FR_CTC["pin"], "family": "fr-ctc", "kind": "rule artefact", "url": "https://example.invalid/fnfe",
            "version": FR_CTC["version"], "sha256": _git_checkout(corpus, FR_CTC["pin"], {k: v for k, v in files.items() if v is not None}),
            "access": "git-commit", "commit": "97" * 20, "licence_stated": "fixture", "licence_verdict": "embed"}


def _zip(members):
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w") as z:
        for name, data in members.items():
            z.writestr(name, data)
    return archive.getvalue()


def _fixture(tmp, members=FIXTURE_MEMBERS, page=FIXTURE_PAGE, ferd=None, ferd_page=FIXTURE_FERD_PAGE, peppol=None,
             earlier=None, facturx=None, fr_ctc=None):
    """A corpus and its manifest; `peppol` maps a Peppol release's name to {path: text, or None to drop it}
    for the checkout, which is pinned as changed; `earlier` is {member: content, or None to drop it} applied
    to the archive of every earlier configuration; `facturx` maps an earlier Factur-X pack's name to such
    changes of its checkout, and `fr_ctc` gives the changes of the French rules' checkout."""
    corpus = tempfile.mkdtemp(dir=tmp)
    files = {k: (k + ".txt", v) for k, v in FIXTURE_TEXTS.items()}
    files[CONFIG_ID] = ("config.zip", _zip(members))
    for config_id in EARLIER:
        changed = {**_earlier_members(config_id), **(earlier or {})}
        files[config_id] = (config_id + ".zip", _zip({k: v for k, v in changed.items() if v is not None}))
    for _, _, config_id in XRECHNUNG_LEGACY:
        if config_id not in EARLIER:
            files[config_id] = (config_id + ".zip", _zip(_legacy_stylesheet(config_id)))
    files[FERD_ID] = ("ferd.zip", _zip(_ferd_members() if ferd is None else ferd))
    files[FERD_PAGE_ID] = ("rights", ferd_page)
    files[GERMAN_ID] = (MESSAGES_GERMAN, FIXTURE_GERMAN)
    # the publisher originals, whatever `members` says
    originals = {
        artefact_id: {base + name[len(prefix):]: data
                      for name, data in FIXTURE_SCHEMAS.items() if name.startswith(prefix)}
        for prefix, artefact_id, _, base, _ in ORIGINALS
    }
    prefix, _, _, base, _ = ORIGINALS[0]
    originals[UBL_ID].update({base + name[len(prefix):]: data for name, data in FIXTURE_PEPPOL_SCHEMAS.items()})
    files[UBL_ID] = ("ubl.zip", _zip({**originals[UBL_ID], UBL_PAGE: page}))
    files[CII_ID] = ("cii.zip", _zip({ORIGINALS[1][2]: _zip(originals[CII_ID])}))
    entries = []
    for artefact_id, (name, data) in files.items():
        os.makedirs(os.path.join(corpus, artefact_id))
        path = os.path.join(corpus, artefact_id, name)
        with open(path, "wb") as f:
            f.write(data)
        entry = {"id": artefact_id, "url": "https://example.invalid/" + name, "access": "direct",
                 "sha256": fetch.sha256_file(path), "version": "1", "licence_stated": "fixture",
                 "licence_verdict": "embed"}
        if artefact_id in (CII_ID, FERD_ID, GERMAN_ID):
            entry.update(url="https://example.invalid/%s-download" % artefact_id, access="form", file=name)
        entries.append(entry)
    for name in PEPPOL:
        changes = (peppol or {}).get(name, {})
        files = {**_peppol_files(name.rsplit("-", 1)[1]), **changes}
        entries.append(_peppol_checkout(corpus, name, {k: v for k, v in files.items() if v is not None}))
    for name, release in FACTURX_EARLIER.items():
        entries.append(_facturx_checkout(corpus, release, (facturx or {}).get(name, {})))
    entries.append(_fr_ctc_checkout(corpus, fr_ctc or {}))
    return corpus, {"artefacts": entries, "references": []}


def _tree(root):
    found = {}
    for directory, subdirectories, names in os.walk(root):
        for name in subdirectories + names:
            path = os.path.join(directory, name)
            key = os.path.relpath(path, root).replace(os.sep, "/")
            if os.path.isdir(path):
                found[key + "/"] = None
            else:
                with open(path, "rb") as f:
                    found[key] = f.read()
    return found


def _refused(fragment, corpus, manifest, out):
    before = _tree(out)
    try:
        build(corpus, manifest, out)
    except RecordError as e:
        assert fragment in str(e), "%r not in %r" % (fragment, str(e))
    else:
        raise AssertionError("no error, wanted %r" % fragment)
    assert _tree(out) == before, "a refused build changed the output"


def _self_test_report_stylesheets():
    scenarios = (
        '<scenarios xmlns="%s"><scenario><createReport><resource><name>r</name>'
        "<location>resources/known.xsl</location></resource></createReport></scenario>"
        "<noScenarioReport><resource><name>n</name><location>resources/changed.xsl</location></resource>"
        "</noScenarioReport></scenarios>" % NS
    ).encode()
    known = b"<xsl:stylesheet/>"
    files = {SCENARIOS: scenarios, "resources/known.xsl": known, "resources/changed.xsl": known + b" "}
    digests = {hashlib.sha256(known).hexdigest()}
    assert report_stylesheet_warnings("p", files, digests) == [
        "warning: p: report stylesheet resources/changed.xsl is not one Notar renders (sha256 %s); "
        "its explanation follows the 2026-08-31 layout" % hashlib.sha256(files["resources/changed.xsl"]).hexdigest()
    ]
    assert report_stylesheet_warnings("p", files, digests | {hashlib.sha256(files["resources/changed.xsl"]).hexdigest()}) == []


def _self_test_business_terms():
    svrl, xslt = "http://purl.oclc.org/dsdl/svrl", "http://www.w3.org/1999/XSL/Transform"
    sheet = (
        '<xsl:stylesheet xmlns:xsl="%s" xmlns:svrl="%s">'
        '<svrl:failed-assert id="R-1"><svrl:text>[R-1] BT-24, BG-5 and BT-24 again, BT-29-1</svrl:text></svrl:failed-assert>'
        '<svrl:successful-report><xsl:attribute name="id">R-2</xsl:attribute>'
        "<svrl:text>BT-DEX-001 BG-DEX-09 BT-X-12 BT-x-272 BG-X-1 BT-X-12-0</svrl:text></svrl:successful-report>"
        "<svrl:failed-assert><svrl:text>BT-1 without an id</svrl:text></svrl:failed-assert>"
        '<svrl:failed-assert id="R-3"><svrl:text>names none: BT, BG-, XBT-1</svrl:text></svrl:failed-assert>'
        '<svrl:failed-assert id="R-1"><svrl:text>BG-2 BT-24</svrl:text></svrl:failed-assert>'
        '<svrl:failed-assert id="R-1"><svrl:text>BG-2   BT-24\n</svrl:text></svrl:failed-assert>'
        '<svrl:failed-assert id="R-5"><svrl:text> VAT  category  tax amount </svrl:text></svrl:failed-assert>'
        '<svrl:failed-assert id="R-4"><svrl:text>Is {x} of <xsl:value-of select="a"/> <xsl:value-of select="b"/>}</svrl:text>'
        "</svrl:failed-assert>"
        '<svrl:failed-assert id="R-6"><svrl:text/></svrl:failed-assert>'
        "<svrl:failed-assert><svrl:text> \n</svrl:text></svrl:failed-assert>"
        "</xsl:stylesheet>" % (xslt, svrl)
    ).encode()
    source = (
        '<schema xmlns="http://purl.oclc.org/dsdl/schematron"><pattern><rule context="/">'
        '<assert id="S-1" test="a">BG-7 <value-of select="b"/>(BT-8)</assert>'
        '<report id="S-2" test="c">names none</report><assert test="d">BT-9</assert>'
        "</rule></pattern></schema>"
    ).encode()
    assert list(rule_texts(sheet))[:2] == [
        ("R-1", "[R-1] BT-24, BG-5 and BT-24 again, BT-29-1"),
        ("R-2", "BT-DEX-001 BG-DEX-09 BT-X-12 BT-x-272 BG-X-1 BT-X-12-0"),
    ]
    assert [rule for rule, _ in rule_texts(sheet)] == ["R-1", "R-2", None, "R-3", "R-1", "R-1", "R-5", "R-4"]
    assert list(rule_texts(sheet))[2:3] == [(None, "BT-1 without an id")]
    # Only the four XML white space characters collapse; a no-break space is text.
    assert list(rule_texts(sheet))[-2] == ("R-5", " VAT  category tax amount ")
    assert list(rule_texts(sheet))[-1] == ("R-4", "Is {{x}} of {1} {2}}}")
    assert list(rule_texts(source)) == [("S-1", "BG-7 {1}(BT-8)"), ("S-2", "names none"), (None, "BT-9")]
    assert business_terms("BT-x-272 BG-X-1 BT-DEX-001 BT-24 BT-24") == ["BT-X-272", "BG-X-1", "BT-DEX-001", "BT-24"]
    assert business_terms("BT BG- XBT-1 BT-") == []

    scenarios = (
        '<scenarios xmlns="%s"><scenario><validateWithSchematron><resource><name>a</name><location>xsl/b.sch</location>'
        "</resource></validateWithSchematron><validateWithSchematron><resource><name>b</name><location>xsl/a.xsl</location>"
        "</resource></validateWithSchematron></scenario></scenarios>" % NS
    ).encode()
    files = {SCENARIOS: scenarios, "xsl/a.xsl": sheet, "xsl/b.sch": source}
    definition = {"family": "f", "start": "2026-01-01", "end": None}
    manifest = pack_manifest("p", "1", definition, {"url": "u", "sha256": "0"}, [], [], "notar", files).decode()
    wanted = (
        '<?xml version="1.0" encoding="UTF-8"?>\n<terms>\n'
        '  <artefact location="xsl/a.xsl">\n    <rule id="R-1" terms="BT-24 BG-5 BT-29-1 BG-2"/>\n'
        '    <rule id="R-2" terms="BT-DEX-001 BG-DEX-09 BT-X-12 BT-X-272 BG-X-1 BT-X-12-0"/>\n  </artefact>\n'
        '  <artefact location="xsl/b.sch">\n    <rule id="S-1" terms="BG-7 BT-8"/>\n  </artefact>\n</terms>\n'
    ).encode()
    assert files[BUSINESS_TERMS] == wanted, files[BUSINESS_TERMS].decode()
    texts = (
        '<?xml version="1.0" encoding="UTF-8"?>\n<messages>\n'
        '  <message text="BT-1 without an id"/>\n  <message text="BT-9"/>\n'
        '  <message rule="R-1" text="BG-2 BT-24"/>\n'
        '  <message rule="R-1" text="[R-1] BT-24, BG-5 and BT-24 again, BT-29-1"/>\n'
        '  <message rule="R-2" text="BT-DEX-001 BG-DEX-09 BT-X-12 BT-x-272 BG-X-1 BT-X-12-0"/>\n'
        '  <message rule="R-3" text="names none: BT, BG-, XBT-1"/>\n'
        '  <message rule="R-4" text="Is {{x}} of {1} {2}}}"/>\n'
        '  <message rule="R-5" text=" VAT  category tax amount "/>\n'
        '  <message rule="S-1" text="BG-7 {1}(BT-8)"/>\n  <message rule="S-2" text="names none"/>\n</messages>\n'
    ).encode()
    assert files[MESSAGES] == texts, files[MESSAGES].decode()
    assert '  <terms file="business-terms.xml"/>\n  <messages file="messages.xml"/>\n  <precompiled/>' in manifest
    assert '<file path="business-terms.xml" sha256="%s"/>' % hashlib.sha256(wanted).hexdigest() in manifest
    assert '<file path="messages.xml" sha256="%s"/>' % hashlib.sha256(texts).hexdigest() in manifest
    del files[BUSINESS_TERMS], files[MESSAGES]
    assert pack_manifest("p", "1", definition, {"url": "u", "sha256": "0"}, [], [], "notar", files).decode() == manifest
    german = b"<messages/>"
    with_german = pack_manifest("p", "1", definition, {"url": "u", "sha256": "0"}, [], [], "notar", files, german=german).decode()
    assert '  <messages file="messages.xml" german="messages-de.xml"/>\n' in with_german, with_german
    assert '<file path="messages-de.xml" sha256="%s"/>' % hashlib.sha256(german).hexdigest() in with_german
    assert files[MESSAGES_GERMAN] == german
    try:
        pack_manifest("p", "1", definition, {"url": "u", "sha256": "0"}, [], [], "notar", {SCENARIOS: scenarios})
    except RecordError as e:
        assert "xsl/a.xsl" in str(e), e
    else:
        raise AssertionError("a step the pack does not hold was accepted")


def _self_test(tmp):
    _self_test_report_stylesheets()
    _self_test_business_terms()
    corpus, manifest = _fixture(tmp)
    out = os.path.join(tmp, "out")
    warned = io.StringIO()
    with contextlib.redirect_stderr(warned):
        build(corpus, manifest, out)
    assert "resources/default-report.xsl is not one Notar renders" in warned.getvalue(), warned.getvalue()
    first = _tree(out)
    build(corpus, manifest, out)
    assert _tree(out) == first, "two runs differ"
    assert os.listdir(out) == ["packs"], os.listdir(out)

    files = {k: v for k, v in first.items() if v is not None}
    common = {"manifest.xml", SCENARIOS, BUSINESS_TERMS, MESSAGES, "NOTICE", "LICENSES/Apache-2.0.txt", "LICENSES/EUPL-1.2.txt",
              "LICENSES/KoSIT-NOTICE", "LICENSES/W3C-19980720.html", "LICENSES/OASIS-Notices.txt",
              "xsl/shared.xsl", "xsl/report.xsl", "resources/default-report.xsl", *FIXTURE_SCHEMAS}
    wanted = {XRECHNUNG: common | {"xsl/extra.xsl"}, EN16931: common}
    ferd = _ferd_members()
    unused = ("Schema/5", ".xlsx")
    profiles = {n for n in ferd if not (n.startswith(unused) or n.endswith(unused))}
    assert len(profiles) == 40, profiles
    facturx = profiles | {"manifest.xml", SCENARIOS, BUSINESS_TERMS, MESSAGES, "NOTICE", "LICENSES/Apache-2.0.txt", "LICENSES/EUPL-1.2.txt",
                          "LICENSES/FeRD-usage-rights.html", "LICENSES/KoSIT-NOTICE", "resources/default-report.xsl",
                          CEN_CII, XRECHNUNG_CII}
    packed = {**wanted, FACTURX: facturx}
    assert set(files) == {"packs/embedded.rs"} | {"packs/%s/%s" % (p, f) for p in packed for f in packed[p]}, set(files)
    digests = _check_facturx(files, facturx, ferd, manifest)

    for pack, names in wanted.items():
        content = {name: files["packs/%s/%s" % (pack, name)] for name in names}
        digests |= {hashlib.sha256(data).hexdigest() for data in content.values()}
        for name in names:
            if name.startswith(("xsl/", "resources/")):
                assert content[name] == FIXTURE_MEMBERS[name], name
        assert content["LICENSES/Apache-2.0.txt"] == FIXTURE_TEXTS[LICENCE_ID]
        assert content["LICENSES/EUPL-1.2.txt"] == FIXTURE_TEXTS[CEN_LICENCE_ID]
        assert content["LICENSES/KoSIT-NOTICE"] == FIXTURE_TEXTS[NOTICE_ID]
        notice = content["NOTICE"].decode()
        assert "business-terms.xml" in notice, notice
        for entry in manifest["artefacts"]:
            if entry["id"] in (APACHE_ID, FERD_ID, FERD_PAGE_ID, GERMAN_ID, *PEPPOL, *EARLIER, *(r["pin"] for r in FACTURX_EARLIER.values()),
                               *(pin for *_, pin in XRECHNUNG_LEGACY), XRECHNUNG_LEGACY_NOTICE[1], FR_CTC["pin"]):
                continue
            assert entry["url"] in notice and entry["sha256"] in notice, (pack, entry["id"])
        assert ("scenarios.xml was assembled" in notice) == (pack == EN16931), notice
        assert content["LICENSES/W3C-19980720.html"] == FIXTURE_TEXTS[W3C_ID]
        assert content["LICENSES/OASIS-Notices.txt"] == FIXTURE_NOTICES, content["LICENSES/OASIS-Notices.txt"]
        assert "The schema files are unchanged" in notice and "no licence is stated" in notice, notice
        for name, terms in ((FIXTURE_UBL_ROOT, "OASIS Notices"), (FIXTURE_MODULE, "OASIS Notices"),
                            (FIXTURE_DSIG, "W3C-19980720"), (FIXTURE_XADES, "ETSI original"),
                            (CII_ROOT, "UN/CEFACT notice")):
            parts = notice.split("  %s\n" % name)
            assert len(parts) == 2 and terms in parts[1].split("\n")[0], (name, terms, notice)

        root = ET.fromstring(content["manifest.xml"])
        assert (root.get("name"), root.get("version")) == (pack, VERSION)
        licence = root.find("licence")
        assert licence.get("expression") == (
            "Apache-2.0 AND EUPL-1.2 AND W3C-19980720 AND LicenseRef-OASIS-Notices"
            " AND LicenseRef-UNCEFACT AND LicenseRef-ETSI-XAdES"), licence.get("expression")
        assert [(t.get("spdx"), t.get("file")) for t in licence.findall("text")] == [
            ("Apache-2.0", "LICENSES/Apache-2.0.txt"), ("EUPL-1.2", "LICENSES/EUPL-1.2.txt"),
            ("W3C-19980720", "LICENSES/W3C-19980720.html"),
            ("LicenseRef-OASIS-Notices", "LICENSES/OASIS-Notices.txt"),
            ("LicenseRef-UNCEFACT", CII_ROOT), ("LicenseRef-ETSI-XAdES", "NOTICE")]
        listed = [(f.get("path"), f.get("sha256")) for f in root.findall("file")]
        assert listed == sorted((n, hashlib.sha256(content[n]).hexdigest()) for n in names - {"manifest.xml"}), listed
        assert root.find("scenarios").get("origin") == ("published" if pack == XRECHNUNG else "notar")
        assert root.find("validity").attrib == {"start": PACKS[pack]["start"]}
        assert root.get("family") == PACKS[pack]["family"], root.attrib

    assert files["packs/%s/%s" % (XRECHNUNG, SCENARIOS)] == FIXTURE_MEMBERS[SCENARIOS]
    own = files["packs/%s/%s" % (EN16931, SCENARIOS)].decode()
    for part in (FIXTURE_ROOT, "\n  %s\n" % FIXTURE_EN, "\n  %s\n" % FIXTURE_DEFAULT, "<date>2026-09-02</date>",
                 "https://example.invalid/config.zip"):
        assert part in own, part
    assert "extra.xsl" not in own and len(ET.fromstring(own).findall("{%s}scenario" % NS)) == 1

    embedded = files["packs/embedded.rs"].decode()
    assert embedded.count("include_bytes!(") == len(digests), embedded
    assert embedded.count('/xsl/shared.xsl"') == 1 and embedded.count('("xsl/shared.xsl", FILE_') == 2, embedded
    report = "resources/default-report.xsl"
    assert embedded.count('/%s"' % report) == 1 and embedded.count('("%s", FILE_' % report) == 3, embedded

    def gate(path):
        constant = re.search(r'\("%s", (FILE_\d+)\)' % re.escape(path), embedded).group(1)
        return re.search(r"(#\[cfg\(.*\)\]\n)const %s:" % constant, embedded).group(1)

    def anyof(*families):
        return "#[cfg(any(%s))]\n" % ", ".join('feature = "%s"' % family for family in families)

    assert gate("xsl/shared.xsl") == anyof("en16931", "xrechnung"), gate("xsl/shared.xsl")
    assert gate(report) == anyof("en16931", "facturx", "xrechnung"), gate(report)
    assert gate("xsl/extra.xsl") == '#[cfg(feature = "xrechnung")]\n', gate("xsl/extra.xsl")
    assert gate(XRECHNUNG_CII) == '#[cfg(feature = "facturx")]\n', gate(XRECHNUNG_CII)
    for pack in PACK_ORDER:
        assert '#[cfg(feature = "%s")]\n    Embedded {\n        name: "%s",' % (PACKS[pack]["family"], pack) in embedded, pack
    assert embedded.count("    Embedded {") == len(PACK_ORDER), embedded

    # a pinned file with one more byte, then a member the scenario file names and the archive lacks
    for artefact_id, name in ((LICENCE_ID, LICENCE_ID + ".txt"), (CONFIG_ID, "config.zip")):
        altered, altered_manifest = _fixture(tmp)
        with open(os.path.join(altered, artefact_id, name), "ab") as f:
            f.write(b"x")
        _refused("%s/%s: SHA-256" % (artefact_id, name), altered, altered_manifest, out)
    lacking = {k: v for k, v in FIXTURE_MEMBERS.items() if k != "resources/default-report.xsl"}
    _refused("resources/default-report.xsl: member not in the archive", *_fixture(tmp, lacking), out)
    _refused_facturx(tmp, out)

    def refused_with(fragment, changes=(), page=FIXTURE_PAGE):
        members = {k: v for k, v in {**FIXTURE_MEMBERS, **dict(changes)}.items() if v is not None}
        _refused(fragment, *_fixture(tmp, members, page), out)

    # a schema the scenario file names, then ones it includes or imports, that the archive lacks
    for name in (CII_ROOT, FIXTURE_MODULE, FIXTURE_XADES):
        refused_with("%s: member not in the archive" % name, [(name, None)])
    # a reference that leaves the archive
    for location in ("/a.xsd", "https://example.invalid/a.xsd", "urn:a", "../../../../../../a.xsd", ""):
        refused_with("schemaLocation %r of %s" % (location, FIXTURE_MODULE),
                     [(FIXTURE_MODULE, _schema(("include", location)))])
    # a schema one byte off its original, and one no original is mapped for
    for name in (FIXTURE_MODULE, CII_ROOT):
        refused_with("%s: differs from the publisher original" % name, [(name, FIXTURE_MEMBERS[name] + b"\n")])
    stray = "resources/ubl/2.1/other.xsd"
    refused_with("%s: no publisher original" % stray,
                 [(FIXTURE_MODULE, _schema(("include", "../../other.xsd"))), (stray, _schema())])
    refused_with("%s: no Notices section" % UBL_PAGE, page=FIXTURE_PAGE.replace(b"notices-heading", b"x"))

    untouched = os.path.join(tmp, "untouched")
    try:
        build(*_fixture(tmp, lacking), untouched)
    except RecordError:
        pass
    assert not os.path.exists(untouched), "a refused build created the output directory"

    _self_test_pack_files(tmp, corpus, manifest, first, out)
    _self_test_pins(tmp, out)
    _self_test_peppol(tmp, first)
    _self_test_earlier(tmp, first)
    _self_test_facturx_earlier(tmp, first)
    _self_test_facturx_xrechnung(tmp, first)
    _self_test_fr_ctc(tmp, first)

    # command line
    saved = os.environ.pop("NOTAR_CORPUS", None)
    download = fetch.download
    try:
        with contextlib.redirect_stderr(io.StringIO()):
            assert main([]) == 2 and main(["--bogus"]) == 2
            assert main(["--out", "a", "--pack-files", "b"]) == 2 and main(["--pack-files", "a", "--check", "b"]) == 2
            fetch.download = _no_network
            assert main(["--corpus", os.path.join(tmp, "nowhere"), "--out", untouched]) == 1
            assert main(["--corpus", os.path.join(tmp, "nowhere"), "--pack-files", untouched]) == 1
            assert not os.path.exists(untouched)
    finally:
        fetch.download = download
        if saved is not None:
            os.environ["NOTAR_CORPUS"] = saved


def _read(path):
    with open(path, "rb") as f:
        return f.read()


PEPPOL_VALIDITY = {"peppol-bis3-3.0.22": {"start": "2026-10-28", "end": "2027-02-21"},
                   "peppol-bis3-3.1.0": {"start": "2027-02-22"}}
PEPPOL_UBL = (FIXTURE_UBL_ROOT, FIXTURE_MODULE, FIXTURE_DSIG, FIXTURE_XADES, FIXTURE_CREDIT_ROOT, FIXTURE_CCTS)


def _self_test_peppol(tmp, embedded_tree):
    """The Peppol packs: content, two equal builds, refusals, and that they never reach the crate."""
    corpus, manifest = _fixture(tmp)
    packs = assemble_load_only(corpus, manifest)
    assert sorted(packs) == sorted(PEPPOL) and assemble_load_only(corpus, manifest) == packs
    entries = {entry["id"]: entry for entry in manifest["artefacts"]}
    originals = {**FIXTURE_SCHEMAS, **FIXTURE_PEPPOL_SCHEMAS}
    cen, base = (path for _, path, _ in PEPPOL_RULES)

    expected = {"manifest.xml", SCENARIOS, BUSINESS_TERMS, MESSAGES, MESSAGES_GERMAN, "NOTICE", "LICENSES/Apache-2.0.txt", "LICENSES/EUPL-1.2.txt",
                "LICENSES/KoSIT-NOTICE", "LICENSES/W3C-19980720.html", OASIS_NOTICES, DEFAULT_REPORT,
                cen, base, *PEPPOL_UBL}
    for name, files in packs.items():
        entry = entries[name]
        assert set(files) == expected, set(files) ^ expected
        for path in (cen, base):
            assert files[path] == _read(os.path.join(corpus, name, "rules", path)), (name, path)
        for path in PEPPOL_UBL:
            assert files[path] == originals[path], (name, path)
        assert files[DEFAULT_REPORT] == FIXTURE_MEMBERS[DEFAULT_REPORT]
        assert files["LICENSES/EUPL-1.2.txt"] == FIXTURE_TEXTS[CEN_LICENCE_ID]
        assert files[MESSAGES_GERMAN] == FIXTURE_GERMAN

        root = ET.fromstring(files["manifest.xml"])
        version = name.rsplit("-", 1)[1]
        assert root.attrib == {"name": name, "version": version, "family": "peppol-bis3"}, root.attrib
        assert root.find("source").attrib == {"url": entry["url"], "sha256": entry["sha256"]}
        assert root.find("validity").attrib == PEPPOL_VALIDITY[name]
        assert root.find("scenarios").attrib == {"file": SCENARIOS, "origin": "notar"}
        assert root.find("messages").attrib == {"file": MESSAGES, "german": MESSAGES_GERMAN}, root.find("messages").attrib
        licence = root.find("licence")
        assert licence.get("expression") == (
            "EUPL-1.2 AND Apache-2.0 AND W3C-19980720 AND LicenseRef-OASIS-Notices AND LicenseRef-UNCEFACT"
            " AND LicenseRef-ETSI-XAdES AND LicenseRef-OpenPeppol"), licence.get("expression")
        assert [(t.get("spdx"), t.get("file")) for t in licence.findall("text")] == list(PEPPOL_LICENCE_TEXTS)
        assert [n.get("file") for n in licence.findall("notice")] == ["LICENSES/KoSIT-NOTICE", "NOTICE"]
        listed = [(f.get("path"), f.get("sha256")) for f in root.findall("file")]
        assert listed == sorted((n, hashlib.sha256(files[n]).hexdigest()) for n in expected - {"manifest.xml"})

        notice = files["NOTICE"].decode()
        assert "business-terms.xml" in notice, notice
        for source in (name, CONFIG_ID, UBL_ID, LICENCE_ID, NOTICE_ID, CEN_LICENCE_ID, W3C_ID):
            assert entries[source]["url"] in notice and entries[source]["sha256"] in notice, (name, source)
        for path in (cen, base):
            assert hashlib.sha256(files[path]).hexdigest() in notice, (name, path)
        assert GERMAN_ID in notice and entries[GERMAN_ID]["sha256"] in notice, notice
        assert entry["commit"] in notice and PEPPOL_SENTENCE in notice, notice
        assert "no licence was found" in notice and "only ever loaded" in notice, notice

        scenarios = ET.fromstring(files[SCENARIOS]).findall("{%s}scenario" % NS)
        assert [s_.findtext("{%s}name" % NS) for s_ in scenarios] == [
            "Peppol BIS Billing 3.0 UBL Invoice", "Peppol BIS Billing 3.0 UBL CreditNote"]
        for scenario, (kind, _, schema) in zip(scenarios, PEPPOL_ROOTS):
            wanted = "exists(/ubl:%s[ cbc:CustomizationID/text() = '%s' ])" % (kind, PEPPOL_CUSTOMIZATION)
            assert scenario.findtext("{%s}match" % NS) == wanted
            names = [[loc.text for loc in scenario.iter("{%s}location" % NS)]]
            assert names == [[UBL_MAINDOC + schema, cen, base]], names
        report = ET.fromstring(files[SCENARIOS]).find("{%s}noScenarioReport" % NS)
        assert report.findtext(".//{%s}location" % NS) == DEFAULT_REPORT
    assert packs["peppol-bis3-3.0.22"][cen] != packs["peppol-bis3-3.1.0"][cen]

    # the pack files: equal bytes in two runs, and --check names them identical, rebuilding on demand
    directories = [os.path.join(tmp, "peppol-%s" % n) for n in "ab"]
    written = [write_pack_files(assemble_load_only(corpus, manifest), d) for d in directories]
    assert written[0] == written[1] and sorted(os.listdir(directories[0])) == [n + ".pack" for n in sorted(PEPPOL)]
    for name in PEPPOL:
        assert _read(os.path.join(directories[0], name + ".pack")) == _read(os.path.join(directories[1], name + ".pack"))
    paths = [os.path.join(directories[0], n + ".pack") for n in sorted(PEPPOL)]
    out, called = io.StringIO(), []
    with contextlib.redirect_stdout(out):
        status = check_pack_files({}, paths, lambda: called.append(1) or packs)
    assert status == 0 and out.getvalue() == "".join("%s: identical\n" % n for n in sorted(PEPPOL)), out.getvalue()
    assert called == [1], "the Peppol packs are rebuilt once"
    other = os.path.join(tmp, "other.pack")
    with open(other, "wb") as f:
        f.write(_flip(_read(paths[0]), len(_read(paths[0])) - 1))
    with contextlib.redirect_stdout(io.StringIO()) as said:
        assert check_pack_files({}, [other], lambda: packs) == 1
    assert said.getvalue() == "peppol-bis3-3.0.22: differs from the rebuild\n", said.getvalue()

    # refusals name the file at fault and write nothing
    target = os.path.join(tmp, "refused")

    def refused(fragment, corpus, manifest):
        try:
            write_pack_files(assemble_load_only(corpus, manifest), target)
        except RecordError as e:
            assert fragment in str(e), "%r not in %r" % (fragment, str(e))
        else:
            raise AssertionError("no error, wanted %r" % fragment)
        assert not os.path.exists(target), "a refused build wrote the output"

    def changed(fragment, name, **changes):
        refused(fragment, *_fixture(tmp, peppol={name: changes}))

    # a tracked file that does not hash to the pin: each of the Schematron files and the introduction
    release = "peppol-bis3-3.1.0"
    for path in ("rules/" + cen, "rules/" + base, PEPPOL_CONFIG, PEPPOL_INTRODUCTION):
        altered, altered_manifest = _fixture(tmp)
        with open(os.path.join(altered, release, path), "ab") as f:
            f.write(b" ")
        refused("%s/: tree hash" % release, altered, altered_manifest)
    # the German texts: one byte off their pin, and absent
    altered, altered_manifest = _fixture(tmp)
    with open(os.path.join(altered, GERMAN_ID, MESSAGES_GERMAN), "ab") as f:
        f.write(b" ")
    refused("%s/%s: SHA-256" % (GERMAN_ID, MESSAGES_GERMAN), altered, altered_manifest)
    absent, absent_manifest = _fixture(tmp)
    os.remove(os.path.join(absent, GERMAN_ID, MESSAGES_GERMAN))
    refused("%s: place by hand" % GERMAN_ID, absent, absent_manifest)
    # a pin that names another file than the one the packs ship: its bytes still hash to the pin
    renamed, renamed_manifest = _fixture(tmp)
    os.rename(os.path.join(renamed, GERMAN_ID, MESSAGES_GERMAN), os.path.join(renamed, GERMAN_ID, "messages-de-v2.xml"))
    for entry in renamed_manifest["artefacts"]:
        if entry["id"] == GERMAN_ID:
            entry["file"] = "messages-de-v2.xml"
    refused(
        "%s: pins messages-de-v2.xml, but the packs ship the German texts as %s" % (GERMAN_ID, MESSAGES_GERMAN),
        renamed, renamed_manifest,
    )
    # a Schematron file, the buildconfig or the introduction that the checkout lacks
    for path in ("rules/" + cen, "rules/" + base, PEPPOL_CONFIG, PEPPOL_INTRODUCTION):
        changed("include %r matches nothing" % path, release, **{path: None})
    # a buildconfig without a declaration for either root, or for the Peppol identifier
    text = _buildconfig()
    for fragment, old, new in (
        ("no Invoice declaration", ">Invoice::", ">Voice::"),
        ("no CreditNote declaration", ">CreditNote::", ">Note::"),
        ("no CreditNote declaration", "CreditNote::urn:fdc:peppol.eu:2017:poacc:billing:01:1.0#" + PEPPOL_CUSTOMIZATION,
         "CreditNote::urn:fdc:peppol.eu:2017:poacc:billing:01:1.0#urn:other"),
        # naming other Schematron files
        ("peppolbis-en16931-cen-ubl does not name the file " + cen, '"%s"' % cen, '"sch/CEN-EN16931-CII.sch"'),
        ("peppolbis-en16931-base-3.0-ubl does not name the file " + base, '"%s"' % base, '"sch/PEPPOL-EN16931-CII.sch"'),
        # another schema, or the files in another order
        ("a Invoice declaration does not inherit", "<inherit>ubl-invoice-2.1</inherit>",
         "<inherit>ubl-creditnote-2.1</inherit>"),
        ("a CreditNote declaration does not inherit",
         "<inherit>ubl-creditnote-2.1</inherit><inherit>peppolbis-en16931-cen-ubl</inherit>"
         "<inherit>peppolbis-en16931-base-3.0-ubl</inherit>",
         "<inherit>ubl-creditnote-2.1</inherit><inherit>peppolbis-en16931-base-3.0-ubl</inherit>"
         "<inherit>peppolbis-en16931-cen-ubl</inherit>"),
    ):
        assert old in text, old
        changed(fragment, release, **{PEPPOL_CONFIG: text.replace(old, new)})
    # a missing sentence, whole or cut short
    page = _peppol_files(release)[PEPPOL_INTRODUCTION]
    for cut in ("", PEPPOL_SENTENCE[:-12]):
        changed("%s: lacks the sentence" % PEPPOL_INTRODUCTION, release,
                **{PEPPOL_INTRODUCTION: page.replace(PEPPOL_SENTENCE.replace("subject to", "subject\n  to"), cut)})
    # a UBL schema one byte off its original, and one the archive lacks
    for path in (FIXTURE_CREDIT_ROOT, FIXTURE_UBL_ROOT):
        members = {**FIXTURE_MEMBERS, path: FIXTURE_MEMBERS[path] + b"\n"}
        refused("%s: differs from the publisher original" % path, *_fixture(tmp, members))
    for path in (FIXTURE_CREDIT_ROOT, FIXTURE_CCTS):
        members = {k: v for k, v in FIXTURE_MEMBERS.items() if k != path}
        refused("%s: member not in the archive" % path, *_fixture(tmp, members))
    # a pack whose validity is not usable
    definitions = {name: {**PEPPOL[name]} for name in PEPPOL}
    definitions[release]["end"] = "2027-02-21"
    try:
        assemble_load_only(corpus, manifest, definitions)
    except RecordError as e:
        assert "validity end 2027-02-21 is before the start 2027-02-22" in str(e), e
    else:
        raise AssertionError("an end before the start was accepted")

    # load-only: nothing of the Peppol packs reaches the crate's tree
    assert not any("peppol" in path.lower() for path in embedded_tree), "a Peppol file is in the crate tree"
    assert "peppol" not in embedded_tree["packs/embedded.rs"].decode().lower()
    assert not [name for name in PACK_ORDER if "peppol" in name] and not [name for name in PEPPOL if name in PACKS]

    # --load-only refuses a directory inside the repository, also through a relative path or a link
    nowhere = os.path.join(tmp, "nowhere")
    link = os.path.join(tmp, "link")
    os.symlink(os.path.join(REPO, "crates"), link)
    cwd = os.getcwd()
    try:
        for directory, base_directory in (
            (os.path.join(CRATE, "packs", "peppol-x"), cwd),
            (os.path.join("crates", "peppol-x"), REPO),
            (os.path.join("..", "..", "peppol-x"), HERE),
            (os.path.join(link, "peppol-x"), cwd),
            (os.path.join(HERE, "..", "..", "tools", "..", "peppol-x"), cwd),
        ):
            os.chdir(base_directory)
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                assert main(["--corpus", nowhere, "--load-only", directory]) == 1, directory
            assert "lies inside the repository" in stderr.getvalue(), (directory, stderr.getvalue())
            assert not os.path.exists(directory), directory
    finally:
        os.chdir(cwd)
    # while a directory outside it, and one the repository's .gitignore names, are accepted
    repository = os.path.join(tmp, "repository")
    os.makedirs(repository)
    with open(os.path.join(repository, ".gitignore"), "w") as f:
        f.write("/ignored\n")
    subprocess.run(["git", "-C", repository, "init", "-q"], check=True, capture_output=True)
    outside_repository(os.path.join(tmp, "elsewhere", "x"), repository)
    outside_repository(os.path.join(repository, "ignored", "x", "y"), repository)
    for kept in ("kept", os.path.join("ignored-not", "x"), "."):
        try:
            outside_repository(os.path.join(repository, kept), repository)
        except RecordError as e:
            assert "lies inside the repository" in str(e)
        else:
            raise AssertionError("%s accepted" % kept)
    assert not os.path.exists(os.path.join(repository, "kept"))


# Per earlier pack: its name, family, and validity start and end.
EARLIER_PACKS = (
    ("xrechnung-2.3.1+kosit-2023-05-12", "xrechnung-2.3", "2023-08-01", "2024-01-31"),
    ("en16931-1.3.9+kosit-2023-05-12", "en16931", "2023-08-01", "2024-01-31"),
    ("xrechnung-2.2.0+kosit-2022-11-15", "xrechnung-2.2", "2022-11-15", "2023-07-31"),
    ("en16931-1.3.7+kosit-2022-11-15", "en16931", "2022-11-15", "2023-07-31"),
    ("xrechnung-2.1.1+kosit-2021-11-15", "xrechnung-2.1", "2022-02-01", "2022-07-31"),
    ("en16931-1.3.6a+kosit-2021-11-15", "en16931", "2022-02-01", "2022-07-31"),
)


def _self_test_earlier(tmp, embedded_tree):
    """The packs of the earlier configurations: content, periods, two equal builds, refusals, and that
    none of them reaches the crate."""
    corpus, manifest = _fixture(tmp)
    packs = assemble_earlier(corpus, manifest)
    names = sorted(name for name, *_ in EARLIER_PACKS)
    assert sorted(packs) == names and assemble_earlier(corpus, manifest) == packs
    entries = {entry["id"]: entry for entry in manifest["artefacts"]}
    members = {config_id: _earlier_members(config_id) for config_id in EARLIER}

    for name, family, start, end in EARLIER_PACKS:
        config_id = "xrechnung-config-" + name.split("kosit-")[1]
        release, entry, archive = EARLIER[config_id], entries[config_id], members[config_id]
        files = packs[name]
        root = ET.fromstring(files["manifest.xml"])
        assert root.attrib == {"name": name, "version": release["version"], "family": family}, root.attrib
        assert root.find("source").attrib == {"url": entry["url"], "sha256": entry["sha256"]}
        assert root.find("validity").attrib == {"start": start, "end": end}, name
        published = name.startswith("xrechnung-")
        assert root.find("scenarios").attrib == {"file": SCENARIOS, "origin": "published" if published else "notar"}
        listed = [(f.get("path"), f.get("sha256")) for f in root.findall("file")]
        assert listed == sorted((n, hashlib.sha256(files[n]).hexdigest()) for n in set(files) - {"manifest.xml"})

        notice = files["NOTICE"].decode()
        assert "business-terms.xml" in notice, notice
        for part in (name, entry["url"], entry["sha256"], "XRechnung, release %s:" % release["version"],
                     "Schematron of CEN, release %s:" % release["cen"], release["cen_page"]):
            assert part in notice, (name, part)
        assert "release 1.3.16:" not in notice and "release 2026-08-31:" not in notice, name
        for path, artefact_id in LICENCE_FILES:
            assert files[path] == FIXTURE_TEXTS.get(artefact_id, files[path]), path
            assert entries[artefact_id]["url"] in notice and entries[artefact_id]["sha256"] in notice, artefact_id
        for path in ("xsl/shared.xsl", "xsl/report.xsl", DEFAULT_REPORT, *FIXTURE_SCHEMAS):
            assert files[path] == archive[path], (name, path)
        if published:
            assert files[SCENARIOS] == archive[SCENARIOS] and files["xsl/extra.xsl"] == archive["xsl/extra.xsl"]
        else:
            own = files[SCENARIOS].decode()
            assert "<date>%s</date>" % release["version"] in own and "extra.xsl" not in own, own
            assert len(ET.fromstring(own).findall("{%s}scenario" % NS)) == 1 and "scenarios.xml was assembled" in notice
    # a configuration's two packs share its stylesheets, and two configurations do not
    assert packs[EARLIER_PACKS[0][0]]["xsl/shared.xsl"] == packs[EARLIER_PACKS[1][0]]["xsl/shared.xsl"]
    assert packs[EARLIER_PACKS[0][0]]["xsl/shared.xsl"] != packs[EARLIER_PACKS[2][0]]["xsl/shared.xsl"]

    # the pack files: equal bytes in two runs, and --check names them identical
    directories = [os.path.join(tmp, "earlier-%s" % n) for n in "ab"]
    written = [write_pack_files(assemble_earlier(corpus, manifest), d) for d in directories]
    assert written[0] == written[1] and sorted(os.listdir(directories[0])) == [n + ".pack" for n in names]
    paths = [os.path.join(directories[0], n + ".pack") for n in names]
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        assert check_pack_files({}, paths, lambda: assemble_earlier(corpus, manifest)) == 0
    assert out.getvalue() == "".join("%s: identical\n" % n for n in names), out.getvalue()
    assert sorted(load_only_packs(corpus, manifest)) == sorted(
        [*PEPPOL, *names, *FACTURX_EARLIER, FACTURX_XRECHNUNG["name"], FR_CTC["name"]])

    # refusals name the file at fault and write nothing
    target = os.path.join(tmp, "earlier-refused")

    def refused(fragment, corpus, manifest, definitions=EARLIER):
        try:
            write_pack_files(assemble_earlier(corpus, manifest, definitions), target)
        except RecordError as e:
            assert fragment in str(e), "%r not in %r" % (fragment, str(e))
        else:
            raise AssertionError("no error, wanted %r" % fragment)
        assert not os.path.exists(target), "a refused build wrote the output"

    # a schema one byte off its original, and a pinned archive that does not hash to its pin
    refused("%s: differs from the publisher original" % CII_ROOT,
            *_fixture(tmp, earlier={CII_ROOT: FIXTURE_MEMBERS[CII_ROOT] + b"\n"}))
    altered, altered_manifest = _fixture(tmp)
    with open(os.path.join(altered, "xrechnung-config-2022-11-15", "xrechnung-config-2022-11-15.zip"), "ab") as f:
        f.write(b"x")
    refused("xrechnung-config-2022-11-15/xrechnung-config-2022-11-15.zip: SHA-256", altered, altered_manifest)
    # a CEN release the archive does not state, a validity end before the start, a pack without definition
    wrong = {c: {**r, "cen": "1.3.8"} if c.endswith("2023-05-12") else r for c, r in EARLIER.items()}
    refused("xrechnung-config-2023-05-12: scenarios.xml does not state the CEN release 1.3.8", corpus, manifest, wrong)
    reversed_ = {c: {**r, "packs": {n: {**d, "end": "2022-01-01"} for n, d in r["packs"].items()}}
                 for c, r in EARLIER.items()}
    refused("validity end 2022-01-01 is before the start", corpus, manifest, reversed_)

    # not embedded: none of them is in the pack order, the definitions of the embedded packs or the crate
    assert not set(names) & (set(PACK_ORDER) | set(PACKS)), "an earlier pack is among the embedded ones"
    assert not any(name in path for path in embedded_tree for name in names), "an earlier pack is in the crate tree"
    assert not any(name in embedded_tree["packs/embedded.rs"].decode() for name in names)


# Per earlier Factur-X pack: its period from FeRD's publications, and the profiles whose Mustang also
# ran the CEN stylesheet.
FACTURX_EARLIER_PACKS = (
    ("facturx-1.07.3", "2024-09-18", "2026-01-14", ()),
    ("facturx-1.0.06", "2022-03-01", "2024-09-17", ("BASIC", "EN16931")),
    ("facturx-1.0.05", "2020-03-24", "2022-02-28", ("EN16931",)),
)


def _self_test_facturx_earlier(tmp, embedded_tree):
    """The earlier Factur-X packs: content, periods, two equal builds, refusals, and that none of them
    reaches the crate."""
    corpus, manifest = _fixture(tmp)
    packs = assemble_facturx_earlier(corpus, manifest)
    names = sorted(name for name, *_ in FACTURX_EARLIER_PACKS)
    assert sorted(packs) == names and assemble_facturx_earlier(corpus, manifest) == packs
    assert sorted(FACTURX_EARLIER) == names
    entries = {entry["id"]: entry for entry in manifest["artefacts"]}
    tokens = [token for _, token, *_ in PROFILES if token != "XRECHNUNG"]
    assert tokens == ["MINIMUM", "BASIC-WL", "BASIC", "EN16931", "EXTENDED"], tokens

    for name, start, end, cen in FACTURX_EARLIER_PACKS:
        release, files = FACTURX_EARLIER[name], packs[name]
        pin, checkout = entries[release["pin"]], _facturx_files(release)
        assert tuple(release["cen"]) == cen, name
        licences = {"LICENSES/Apache-2.0.txt", "LICENSES/FeRD-usage-rights.html", "LICENSES/KoSIT-NOTICE"}
        if cen:
            licences.add("LICENSES/EUPL-1.2.txt")
        relative = {path[len(FACTURX_FIXTURE_PATH):]: content for path, content in checkout.items()}
        copied = {path for path in relative if path.startswith(("schema/%s/" % release["dir"], "xslt/%s/" % release["dir"]))}
        assert len(copied) == 5 * 6, len(copied)
        if cen:
            copied.add(CEN_EARLIER)
        assert set(files) == {"manifest.xml", SCENARIOS, BUSINESS_TERMS, MESSAGES, "NOTICE", DEFAULT_REPORT} | licences | copied, set(files) ^ copied
        for path in copied:
            assert files[path] == relative[path], (name, path)
        assert files[DEFAULT_REPORT] == FIXTURE_MEMBERS[DEFAULT_REPORT]
        assert files["LICENSES/Apache-2.0.txt"] == FIXTURE_TEXTS[APACHE_ID]
        assert files["LICENSES/FeRD-usage-rights.html"] == FIXTURE_FERD_PAGE
        assert files["LICENSES/KoSIT-NOTICE"] == FIXTURE_TEXTS[NOTICE_ID]
        if cen:
            assert files["LICENSES/EUPL-1.2.txt"] == FIXTURE_TEXTS[CEN_LICENCE_ID]

        root = ET.fromstring(files["manifest.xml"])
        assert root.attrib == {"name": name, "version": release["version"], "family": "facturx"}, root.attrib
        assert root.find("source").attrib == {"url": pin["url"], "sha256": pin["sha256"]}
        assert root.find("validity").attrib == {"start": start, "end": end}, (name, root.find("validity").attrib)
        assert root.find("scenarios").attrib == {"file": SCENARIOS, "origin": "notar"}
        licence = root.find("licence")
        assert licence.get("expression") == ("Apache-2.0 AND EUPL-1.2" if cen else "Apache-2.0"), name
        assert [(t.get("spdx"), t.get("file")) for t in licence.findall("text")] == (
            [("Apache-2.0", "LICENSES/Apache-2.0.txt")] + ([("EUPL-1.2", "LICENSES/EUPL-1.2.txt")] if cen else []))
        assert [n.get("file") for n in licence.findall("notice")] == [
            "LICENSES/FeRD-usage-rights.html", "LICENSES/KoSIT-NOTICE", "NOTICE"]
        listed = [(f.get("path"), f.get("sha256")) for f in root.findall("file")]
        assert listed == sorted((n, hashlib.sha256(files[n]).hexdigest()) for n in set(files) - {"manifest.xml"}), name
        data = {f.get("path") for f in root.findall("file") if f.get("kind") == "data"}
        assert data == {p for p in copied if p.endswith("_codedb.xml")} and len(data) == 5, data

        notice = files["NOTICE"].decode()
        assert "business-terms.xml" in notice, notice
        for part in (name, pin["url"], pin["commit"], pin["path_in_repo"], pin["sha256"], release["zugferd"],
                     release["version"], "Mustang %s" % release["mustang"], "as Mustang", "FeRD's publications",
                     entries[FERD_PAGE_ID]["url"], APACHE_SENTENCE, CEN_DIN_CLAUSE):
            assert part in notice, (name, part)
        for path, artefact_id in FACTURX_LICENCE_FILES:
            if path in licences:
                assert entries[artefact_id]["url"] in notice and entries[artefact_id]["sha256"] in notice, artefact_id
        assert ("LICENSES/EUPL-1.2.txt" in notice) == bool(cen) and (CEN_EARLIER in notice) == bool(cen), notice
        assert "2.5.2" not in notice and "1.09.2" not in notice, notice

        scenarios = ET.fromstring(files[SCENARIOS]).findall("{%s}scenario" % NS)
        assert [s_.findtext("{%s}name" % NS) for s_ in scenarios] == ["Factur-X %s %s" % (release["version"], t) for t in tokens]
        admitted = set()
        for scenario, token in zip(scenarios, tokens):
            stem = "FACTUR-X_" + token
            found = [loc.text for loc in scenario.find("{%s}validateWithXmlSchema" % NS).iter("{%s}location" % NS)]
            assert found == ["schema/%s/%s/%s.xsd" % (release["dir"], token, stem)], found
            rules = ["xslt/%s/%s.xslt" % (release["dir"], stem)] + ([CEN_EARLIER] if token in cen else [])
            found = [loc.text for e in scenario.findall("{%s}validateWithSchematron" % NS) for loc in e.iter("{%s}location" % NS)]
            assert found == rules, (name, token, found)
            match = scenario.findtext("{%s}match" % NS)
            ids = re.findall(r"'([^']+)'", match.split("ram:ID/text() = ")[1])
            admitted |= set(ids)
            assert ids == list(next(i for _, t, i, _ in PROFILES if t == token)), (name, token, ids)
        assert len(admitted) == 9, admitted
        report = ET.fromstring(files[SCENARIOS]).find("{%s}noScenarioReport" % NS)
        assert report.findtext(".//{%s}location" % NS) == DEFAULT_REPORT
        assert "<date>%s</date>" % release["released"] in files[SCENARIOS].decode()
    assert packs["facturx-1.0.06"]["xslt/ZF_221/FACTUR-X_BASIC.xslt"] != packs["facturx-1.0.05"]["xslt/ZF_211/FACTUR-X_BASIC.xslt"]

    # the pack files: equal bytes in two runs, and --check names them identical
    directories = [os.path.join(tmp, "facturx-earlier-%s" % n) for n in "ab"]
    written = [write_pack_files(assemble_facturx_earlier(corpus, manifest), d) for d in directories]
    assert written[0] == written[1] and sorted(os.listdir(directories[0])) == [n + ".pack" for n in names]
    paths = [os.path.join(directories[0], n + ".pack") for n in names]
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        assert check_pack_files({}, paths, lambda: load_only_packs(corpus, manifest)) == 0
    assert out.getvalue() == "".join("%s: identical\n" % n for n in names), out.getvalue()

    # refusals name the pin, member or pack and write nothing
    target = os.path.join(tmp, "facturx-earlier-refused")

    def refused(fragments, corpus, manifest, definitions=FACTURX_EARLIER):
        try:
            write_pack_files(assemble_facturx_earlier(corpus, manifest, definitions), target)
        except RecordError as e:
            assert all(fragment in str(e) for fragment in fragments), "%r not in %r" % (fragments, str(e))
        else:
            raise AssertionError("no error, wanted %r" % (fragments,))
        assert not os.path.exists(target), "a refused build wrote the output"

    name = "facturx-1.0.06"
    release = FACTURX_EARLIER[name]
    pin, directory = release["pin"], release["dir"]
    stylesheet = "xslt/%s/FACTUR-X_BASIC-WL.xslt" % directory
    schema = "schema/%s/EN16931/FACTUR-X_EN16931.xsd" % directory
    codedb = "xslt/%s/FACTUR-X_EXTENDED_codedb.xml" % directory
    # a checkout file one byte off its pin: a file the pack holds, and one it does not
    for path in (stylesheet, schema, codedb, CEN_EARLIER, "xslt/XR_30/FACTUR-X_BASIC.xslt"):
        altered, altered_manifest = _fixture(tmp)
        with open(os.path.join(altered, pin, FACTURX_FIXTURE_PATH, path), "ab") as f:
            f.write(b" ")
        refused(["%s/: tree hash" % pin], altered, altered_manifest)
    # a pin that lacks a stylesheet, a root schema or a code list, or the CEN stylesheet its row runs
    for path in (stylesheet, schema, codedb):
        refused(["%s: %s: not in the checkout" % (pin, path)], *_fixture(tmp, facturx={name: {path: None}}))
    refused(["include %r matches nothing" % CEN_EARLIER], *_fixture(tmp, facturx={name: {CEN_EARLIER: None}}))
    # an end before the start, and two periods of the family sharing a day, the embedded pack's included
    refused(["%s: validity end 2022-02-28 is before the start 2022-03-01" % name],
            corpus, manifest, {**FACTURX_EARLIER, name: {**release, "end": "2022-02-28"}})
    later = FACTURX_EARLIER["facturx-1.07.3"]
    refused(["facturx-1.07.3", FACTURX, "facturx", "2026-09-01"],
            corpus, manifest, {**FACTURX_EARLIER, "facturx-1.07.3": {**later, "end": PACKS[FACTURX]["start"]}})
    refused([name, "facturx-1.0.05", "share a day"],
            corpus, manifest, {**FACTURX_EARLIER, "facturx-1.0.05": {**FACTURX_EARLIER["facturx-1.0.05"], "end": "2022-03-01"}})

    # not embedded: none is in the pack order, the definitions of the embedded packs or the crate
    assert not set(names) & (set(PACK_ORDER) | set(PACKS)), "an earlier pack is among the embedded ones"
    assert not any(name in path for path in embedded_tree for name in names), "an earlier pack is in the crate tree"
    assert not any(name in embedded_tree["packs/embedded.rs"].decode() for name in names)
    assert set(names) <= LOAD_ONLY


def _self_test_facturx_xrechnung(tmp, embedded_tree):
    """The XRechnung 1.2 to 2.3 pack: content, period, notices, scenarios, two equal builds, refusals, and that
    it does not reach the crate."""
    corpus, manifest = _fixture(tmp)
    name = FACTURX_XRECHNUNG["name"]
    packs = assemble_facturx_xrechnung(corpus, manifest)
    assert list(packs) == [name] and assemble_facturx_xrechnung(corpus, manifest) == packs
    files = packs[name]
    entries = {entry["id"]: entry for entry in manifest["artefacts"]}
    ferd = _ferd_members()
    directory = "Schema/3_Factur-X_1.09.2_EN16931/"
    schemas = {path for path in ferd if path.startswith(directory) and path.endswith(".xsd")}
    assert len(schemas) == 4, schemas
    stylesheets = {"resources/xrechnung/%s/xsl/XRechnung-CII-validation.xsl" % release: pin
                   for _, release, pin in XRECHNUNG_LEGACY}
    licences = {"LICENSES/Apache-2.0.txt", "LICENSES/EUPL-1.2.txt", "LICENSES/FeRD-usage-rights.html",
                "LICENSES/KoSIT-NOTICE", XRECHNUNG_LEGACY_NOTICE[0]}
    assert set(files) == {"manifest.xml", SCENARIOS, BUSINESS_TERMS, MESSAGES, "NOTICE", DEFAULT_REPORT, CEN_CII, *stylesheets, *schemas, *licences}, set(files)
    for path in schemas:
        assert files[path] == ferd[path], path
    for path, pin in stylesheets.items():  # each from the configuration of its release
        assert files[path] == _legacy_stylesheet(pin)[path], path
    assert files[CEN_CII] == FIXTURE_MEMBERS[CEN_CII] and files[DEFAULT_REPORT] == FIXTURE_MEMBERS[DEFAULT_REPORT]
    assert files["LICENSES/Apache-2.0.txt"] == FIXTURE_TEXTS[APACHE_ID]
    assert files["LICENSES/EUPL-1.2.txt"] == FIXTURE_TEXTS[CEN_LICENCE_ID]
    assert files["LICENSES/FeRD-usage-rights.html"] == FIXTURE_FERD_PAGE
    assert files["LICENSES/KoSIT-NOTICE"] == FIXTURE_TEXTS[NOTICE_ID]
    assert files[XRECHNUNG_LEGACY_NOTICE[0]] == FIXTURE_TEXTS[XRECHNUNG_LEGACY_NOTICE[1]]

    root = ET.fromstring(files["manifest.xml"])
    assert root.attrib == {"name": name, "version": "1.09.2", "family": "facturx-xrechnung"}, root.attrib
    assert root.find("source").attrib == {"url": entries[FERD_ID]["url"], "sha256": entries[FERD_ID]["sha256"]}
    assert root.find("validity").attrib == {"start": PACKS[FACTURX]["start"]}, root.find("validity").attrib
    assert root.find("scenarios").attrib == {"file": SCENARIOS, "origin": "notar"}
    licence = root.find("licence")
    assert licence.get("expression") == "Apache-2.0 AND EUPL-1.2", licence.get("expression")
    assert [n.get("file") for n in licence.findall("notice")] == [
        "LICENSES/FeRD-usage-rights.html", "LICENSES/KoSIT-NOTICE", XRECHNUNG_LEGACY_NOTICE[0], "NOTICE"]
    listed = [(f.get("path"), f.get("sha256")) for f in root.findall("file")]
    assert listed == sorted((n, hashlib.sha256(files[n]).hexdigest()) for n in set(files) - {"manifest.xml"}), listed
    assert not [f for f in root.findall("file") if f.get("kind")], "a data file"

    notice = files["NOTICE"].decode()
    for artefact_id in (FERD_ID, FERD_PAGE_ID, APACHE_ID, CONFIG_ID, NOTICE_ID, CEN_LICENCE_ID, XRECHNUNG_LEGACY_NOTICE[1],
                        *(pin for *_, pin in XRECHNUNG_LEGACY)):
        assert entries[artefact_id]["url"] in notice and entries[artefact_id]["sha256"] in notice, artefact_id
    for part in (name, APACHE_SENTENCE, CEN_DIN_CLAUSE, CEN_DIN_STATEMENT,
                 "scenarios.xml, business-terms.xml and messages.xml are Notar's own work: scenarios.xml\n"
                 "chooses the profile by the document's guideline identifier, business-terms.xml lists the\n"
                 "business terms each rule's message names, messages.xml the text of each rule's message.\n"
                 "Apart from this notice and manifest.xml, they are the only files Notar wrote; every\n"
                 "other file is an unchanged copy.\n"):
        assert part in notice, part
    for path, licence_name in ((DEFAULT_REPORT, "Apache-2.0"), (CEN_CII, "EUPL-1.2"), *((p, "Apache-2.0") for p in stylesheets)):
        parts = notice.split("  %s\n" % path)
        assert len(parts) == 2 and "Licence: %s " % licence_name in parts[1].split("\n")[0], (path, notice)
    assert "notice in LICENSES/KoSIT-NOTICE-2019-12-30" in notice.split("  resources/xrechnung/1.2.2/")[1].split("\n")[1]

    scenarios = ET.fromstring(files[SCENARIOS]).findall("{%s}scenario" % NS)
    assert [s.findtext("{%s}name" % NS) for s in scenarios] == ["Factur-X 1.09.2 XRECHNUNG " + v for v, *_ in XRECHNUNG_LEGACY]
    for scenario, (version, release, _) in zip(scenarios, XRECHNUNG_LEGACY):
        match = scenario.findtext("{%s}match" % NS)
        assert match.endswith("ram:ID/text() = ('%surn:xoev-de:kosit:standard:xrechnung_%s')])" % (COMPLIANT, version)), match
        found = [loc.text for loc in scenario.find("{%s}validateWithXmlSchema" % NS).iter("{%s}location" % NS)]
        assert found == [directory + "Factur-X_1.09.2_EN16931.xsd"], found
        found = [loc.text for e in scenario.findall("{%s}validateWithSchematron" % NS) for loc in e.iter("{%s}location" % NS)]
        assert found == [CEN_CII, "resources/xrechnung/%s/xsl/XRechnung-CII-validation.xsl" % release], found
    report = ET.fromstring(files[SCENARIOS]).find("{%s}noScenarioReport" % NS)
    assert report.findtext(".//{%s}location" % NS) == DEFAULT_REPORT

    # the pack file: equal bytes in two runs, and --check names it identical
    directories = [os.path.join(tmp, "facturx-xrechnung-%s" % n) for n in "ab"]
    written = [write_pack_files(assemble_facturx_xrechnung(corpus, manifest), d) for d in directories]
    assert written[0] == written[1] and os.listdir(directories[0]) == [name + ".pack"]
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        assert check_pack_files({}, [os.path.join(directories[0], name + ".pack")], lambda: load_only_packs(corpus, manifest)) == 0
    assert out.getvalue() == "%s: identical\n" % name, out.getvalue()

    # refusals name the pin or member and write nothing
    target = os.path.join(tmp, "facturx-xrechnung-refused")

    def refused(fragments, corpus, manifest, release=FACTURX_XRECHNUNG):
        try:
            write_pack_files(assemble_facturx_xrechnung(corpus, manifest, release), target)
        except RecordError as e:
            assert all(fragment in str(e) for fragment in fragments), "%r not in %r" % (fragments, str(e))
        else:
            raise AssertionError("no error, wanted %r" % (fragments,))
        assert not os.path.exists(target), "a refused build wrote the output"

    for pin, artefact_name in (("xrechnung-config-2019-12-30", "xrechnung-config-2019-12-30.zip"),
                               ("xrechnung-config-2023-05-12", "xrechnung-config-2023-05-12.zip"),
                               (XRECHNUNG_LEGACY_NOTICE[1], XRECHNUNG_LEGACY_NOTICE[1] + ".txt")):
        altered, altered_manifest = _fixture(tmp)
        with open(os.path.join(altered, pin, artefact_name), "ab") as f:
            f.write(b"x")
        refused(["%s/%s: SHA-256" % (pin, artefact_name)], altered, altered_manifest)
    # a configuration that lacks the stylesheet of its release: the one it alone holds, then one of EARLIER's
    for version, release, pin in XRECHNUNG_LEGACY[:2]:
        path = "resources/xrechnung/%s/xsl/XRechnung-CII-validation.xsl" % release
        if pin in EARLIER:
            refused([path, "member not in the archive"], *_fixture(tmp, earlier={path: None}))
        else:
            lacking = {"resources/other.xsl": b"<other/>"}
            changed, changed_manifest = _fixture(tmp)
            with open(os.path.join(changed, pin, pin + ".zip"), "wb") as f:
                f.write(_zip(lacking))
            for entry in changed_manifest["artefacts"]:
                if entry["id"] == pin:
                    entry["sha256"] = fetch.sha256_file(os.path.join(changed, pin, pin + ".zip"))
            refused([path, "member not in the archive"], changed, changed_manifest)
    refused([name, "validity end 2026-08-31 is before the start 2026-09-01"], corpus, manifest,
            {**FACTURX_XRECHNUNG, "end": "2026-08-31"})

    # not embedded: it is not in the pack order, the definitions of the embedded packs or the crate
    assert name not in PACK_ORDER and name not in PACKS and name in LOAD_ONLY
    assert not any(name in path for path in embedded_tree), "the pack is in the crate tree"
    assert name not in embedded_tree["packs/embedded.rs"].decode()


def _self_test_fr_ctc(tmp, embedded_tree):
    """The pack of the French CTC rules: content, period, notice, scenario, two equal builds, refusals, and
    that it does not reach the crate."""
    corpus, manifest = _fixture(tmp)
    release = FR_CTC
    name = release["name"]
    packs = assemble_fr_ctc(corpus, manifest)
    assert list(packs) == [name] and assemble_fr_ctc(corpus, manifest) == packs
    files = packs[name]
    entries = {entry["id"]: entry for entry in manifest["artefacts"]}
    pin, checkout = entries[release["pin"]], _fr_ctc_files()
    copied = {FR_CTC_FIXTURE_ROOT, FR_CTC_FIXTURE_MODULE, *release["sources"],
              "CII/EXTENDED-CTC-FR/2xslt/EXTENDED-CTC-FR-CII.xslt", "CII/EXTENDED-CTC-FR/2xslt/BR-FR-Flux2-Schematron-CII.xslt"}
    licences = {"LICENSES/Apache-2.0.txt", "LICENSES/KoSIT-NOTICE"}
    assert set(files) == {"manifest.xml", SCENARIOS, BUSINESS_TERMS, MESSAGES, "NOTICE", DEFAULT_REPORT} | licences | copied, set(files) ^ copied
    for path in copied:
        assert files[path] == checkout[FR_CTC_BASE + path], path
    assert files["LICENSES/Apache-2.0.txt"] == checkout["LICENSE"]
    assert files["LICENSES/KoSIT-NOTICE"] == FIXTURE_TEXTS[NOTICE_ID]
    assert files[DEFAULT_REPORT] == FIXTURE_MEMBERS[DEFAULT_REPORT]

    root = ET.fromstring(files["manifest.xml"])
    assert root.attrib == {"name": name, "version": "1.4.0.04", "family": "fr-ctc"}, root.attrib
    assert root.find("source").attrib == {"url": pin["url"], "sha256": pin["sha256"]}
    assert root.find("validity").attrib == {"start": "2026-09-01"}, root.find("validity").attrib
    assert root.find("scenarios").attrib == {"file": SCENARIOS, "origin": "notar"}
    licence = root.find("licence")
    assert licence.get("expression") == "Apache-2.0"
    assert [(t.get("spdx"), t.get("file")) for t in licence.findall("text")] == [("Apache-2.0", "LICENSES/Apache-2.0.txt")]
    assert [n.get("file") for n in licence.findall("notice")] == ["LICENSES/KoSIT-NOTICE", "NOTICE"]
    listed = [(f.get("path"), f.get("sha256")) for f in root.findall("file")]
    assert listed == sorted((n, hashlib.sha256(files[n]).hexdigest()) for n in set(files) - {"manifest.xml"}), listed
    assert not [f for f in root.findall("file") if f.get("kind")], "a data file"

    notice = files["NOTICE"].decode()
    for part in (name, pin["url"], pin["commit"], pin["sha256"], entries[CONFIG_ID]["url"], entries[CONFIG_ID]["sha256"],
                 "Licence: Apache-2.0", "from 2026-09-01",
                 "scenarios.xml, business-terms.xml and messages.xml are Notar's own work: scenarios.xml\n"
                 "chooses the profile by the document's guideline identifier, business-terms.xml lists the\n"
                 "business terms each rule's message names, messages.xml the text of each rule's message.\n"
                 "Apart from this notice and manifest.xml, they are the only files Notar wrote; every\n"
                 "other file is an unchanged copy.\n"):
        assert part in notice, part
    for path in sorted(copied | {DEFAULT_REPORT}):
        assert "  %s\n" % path in notice, path
    assert "_WARNING" not in notice and "unused.xsd" not in notice

    scenarios = ET.fromstring(files[SCENARIOS]).findall("{%s}scenario" % NS)
    assert [s.findtext("{%s}name" % NS) for s in scenarios] == ["France CTC 1.4.0.04 EXTENDED-CTC-FR"]
    scenario = scenarios[0]
    assert scenario.findtext("{%s}match" % NS).endswith(
        "ram:ID/text() = ('urn:cen.eu:en16931:2017#conformant#urn.cpro.gouv.fr:1p0:extended-ctc-fr')])")
    found = [loc.text for loc in scenario.find("{%s}validateWithXmlSchema" % NS).iter("{%s}location" % NS)]
    assert found == [FR_CTC_FIXTURE_ROOT], found
    found = [loc.text for e in scenario.findall("{%s}validateWithSchematron" % NS) for loc in e.iter("{%s}location" % NS)]
    assert found == ["CII/EXTENDED-CTC-FR/2xslt/EXTENDED-CTC-FR-CII.xslt", "CII/EXTENDED-CTC-FR/2xslt/BR-FR-Flux2-Schematron-CII.xslt"]
    report = ET.fromstring(files[SCENARIOS]).find("{%s}noScenarioReport" % NS)
    assert report.findtext(".//{%s}location" % NS) == DEFAULT_REPORT

    # the pack file: equal bytes in two runs, and --check names it identical
    directories = [os.path.join(tmp, "fr-ctc-%s" % n) for n in "ab"]
    written = [write_pack_files(assemble_fr_ctc(corpus, manifest), d) for d in directories]
    assert written[0] == written[1] and os.listdir(directories[0]) == [name + ".pack"]
    out = io.StringIO()
    with contextlib.redirect_stdout(out):
        assert check_pack_files({}, [os.path.join(directories[0], name + ".pack")], lambda: load_only_packs(corpus, manifest)) == 0
    assert out.getvalue() == "%s: identical\n" % name, out.getvalue()

    # refusals name the pin or member and write nothing
    target = os.path.join(tmp, "fr-ctc-refused")

    def refused(fragments, corpus, manifest, definition=FR_CTC):
        try:
            write_pack_files(assemble_fr_ctc(corpus, manifest, definition), target)
        except RecordError as e:
            assert all(fragment in str(e) for fragment in fragments), "%r not in %r" % (fragments, str(e))
        else:
            raise AssertionError("no error, wanted %r" % (fragments,))
        assert not os.path.exists(target), "a refused build wrote the output"

    # a checkout file one byte off its pin: a file the pack holds, and one it does not
    for path in ("LICENSE", FR_CTC_BASE + FR_CTC_FIXTURE_MODULE, FR_CTC_BASE + "CII/EXTENDED-CTC-FR/2xslt/EXTENDED-CTC-FR-CII.xslt",
                 FR_CTC_BASE + "CII/1xsd-CII_D16B/decoy.xsd"):
        altered, altered_manifest = _fixture(tmp)
        with open(os.path.join(altered, release["pin"], path), "ab") as f:
            f.write(b" ")
        refused(["%s/: tree hash" % release["pin"]], altered, altered_manifest)
    # a pin that lacks a stylesheet, a source, the licence or the root schema, or a schema the root imports
    for path in release["scenarios"][0][3] + list(release["sources"]):
        refused(["include %r matches nothing" % (FR_CTC_BASE + path)], *_fixture(tmp, fr_ctc={FR_CTC_BASE + path: None}))
    refused(["include 'LICENSE' matches nothing"], *_fixture(tmp, fr_ctc={"LICENSE": None}))
    refused(["%s: %s: not in the checkout" % (release["pin"], FR_CTC_FIXTURE_MODULE)],
            *_fixture(tmp, fr_ctc={FR_CTC_BASE + FR_CTC_FIXTURE_MODULE: None}))
    refused(["%s: %s: not in the checkout" % (release["pin"], FR_CTC_FIXTURE_ROOT)],
            *_fixture(tmp, fr_ctc={FR_CTC_BASE + FR_CTC_FIXTURE_ROOT: None, FR_CTC_BASE + "CII/1xsd-CII_D22B_uncoupled/other.xsd": _schema()}))
    # a pin the manifest lacks, a period that ends before it starts
    refused([release["pin"], "not in the manifest"], corpus, {**manifest, "artefacts": [e for e in manifest["artefacts"] if e["id"] != release["pin"]]})
    refused([name, "validity end 2026-08-31 is before the start 2026-09-01"], corpus, manifest, {**FR_CTC, "end": "2026-08-31"})

    # not embedded: it is not in the pack order, the definitions of the embedded packs or the crate
    assert name not in PACK_ORDER and name not in PACKS and name in LOAD_ONLY
    assert not any(name in path for path in embedded_tree), "the pack is in the crate tree"
    assert name not in embedded_tree["packs/embedded.rs"].decode()


def _no_network(url, target):
    raise OSError("no network in the self-test")


def _refused_definitions(fragment, corpus, manifest, directories, definitions):
    """Neither `build` nor the pack files accept `definitions`, and `directories` stay as they are."""
    before = [_tree(d) for d in directories]
    for run in (lambda: build(corpus, manifest, directories[0], definitions),
                lambda: write_pack_files(assemble(corpus, manifest, definitions), directories[1])):
        try:
            run()
        except RecordError as e:
            assert fragment in str(e), "%r not in %r" % (fragment, str(e))
        else:
            raise AssertionError("no error, wanted %r" % fragment)
    assert [_tree(d) for d in directories] == before, "a refused build changed the output"


def _flip(data, at):
    changed = bytearray(data)
    changed[at] ^= 1
    return bytes(changed)


def _self_test_pack_files(tmp, corpus, manifest, first, out):
    packs = assemble(corpus, manifest)
    directory = os.path.join(tmp, "files")
    written = write_pack_files(packs, directory)
    names = sorted("%s.pack" % pack for pack in PACK_ORDER)
    assert [name for name, _ in written] == names and sorted(os.listdir(directory)) == names, written

    # one file per pack: the tree's files, the manifest first, then the rest in sorted order
    for (name, digest), pack in zip(written, sorted(PACK_ORDER)):
        with open(os.path.join(directory, name), "rb") as f:
            data = f.read()
        assert hashlib.sha256(data).hexdigest() == digest and name == pack + ".pack"
        tree = {path[len(pack) + 7:]: content for path, content in first.items()
                if path.startswith("packs/%s/" % pack) and content is not None}
        entries = read_pack_file(data)
        assert dict(entries) == tree and len(entries) == len(tree), pack
        assert [path for path, _ in entries] == ["manifest.xml"] + sorted(set(tree) - {"manifest.xml"}), pack
        assert data == pack_file(tree)

    # the layout: magic line, then per entry u32 path length, path, u64 content length, content
    assert pack_file({"b": b"xy", "manifest.xml": b"m", "a/ä": b""}) == (
        b"notar-pack 1\n"
        b"\x00\x00\x00\x0cmanifest.xml\x00\x00\x00\x00\x00\x00\x00\x01m"
        b"\x00\x00\x00\x04a/\xc3\xa4\x00\x00\x00\x00\x00\x00\x00\x00"
        b"\x00\x00\x00\x01b\x00\x00\x00\x00\x00\x00\x00\x02xy")

    # refusals of the reader
    data = pack_file({"manifest.xml": b"m", "x": b"abc"})
    assert read_pack_file(data) == [("manifest.xml", b"m"), ("x", b"abc")]
    assert read_pack_file(PACK_MAGIC) == []
    refusals = [data[:-1], data + b"x", b"x" + data, _flip(data, 0), b"", data[:len(PACK_MAGIC) + 2],
                data + _entry("x", b"other"), data + _entry("manifest.xml", b"")]
    for bad in ("", ".", "..", "a//b", "/a", "a/", "a/../b", "./a"):
        refusals.append(PACK_MAGIC + _entry(bad, b"c"))
    refusals.append(PACK_MAGIC + struct.pack(">I", 1) + b"\xff" + struct.pack(">Q", 0))
    for bad in refusals:
        try:
            read_pack_file(bad)
        except ValueError:
            continue
        raise AssertionError("read_pack_file accepted %r" % bad[:40])

    # the same bytes with another time zone and every input file's mtime moved
    other = os.path.join(tmp, "files-other")
    zone = os.environ.get("TZ")
    try:
        os.environ["TZ"] = "Pacific/Kiritimati"
        time.tzset()
        for base, _, names_ in os.walk(corpus):
            for name in names_:
                os.utime(os.path.join(base, name), (1_000_000_000, 1_000_000_001))
        assert write_pack_files(assemble(corpus, manifest), other) == written
    finally:
        if zone is None:
            del os.environ["TZ"]
        else:
            os.environ["TZ"] = zone
        time.tzset()
    assert _tree(other) == _tree(directory), "the pack files depend on the time zone or the mtimes"

    # validity: an end for one pack, an end equal to the start for another, the rest open
    def defined(**changes):
        return {name: {**PACKS[name], **changes.get(name, {})} for name in PACKS}

    closed = assemble(corpus, manifest, defined(**{EN16931: {"end": "2027-01-31"}, XRECHNUNG: {"end": "2026-08-31"}}))
    wanted = {EN16931: {"start": "2026-08-31", "end": "2027-01-31"},
              XRECHNUNG: {"start": "2026-08-31", "end": "2026-08-31"}, FACTURX: {"start": "2026-09-01"}}
    for pack, attributes in wanted.items():
        assert ET.fromstring(closed[pack]["manifest.xml"]).find("validity").attrib == attributes, pack
    for fragment, definitions in (
        ("%s: validity start '2026-02-30'" % XRECHNUNG, defined(**{XRECHNUNG: {"start": "2026-02-30"}})),
        ("%s: validity end '20270131'" % EN16931, defined(**{EN16931: {"end": "20270131"}})),
        ("%s: validity end 2026-08-31 is before the start 2026-09-01" % FACTURX,
         defined(**{FACTURX: {"end": "2026-08-31"}})),
        ("%s: no definition" % FACTURX, {k: v for k, v in defined().items() if k != FACTURX}),
        ("%s: family ''" % EN16931, defined(**{EN16931: {"family": ""}})),
    ):
        _refused_definitions(fragment, corpus, manifest, (out, directory), definitions)

    # --check
    paths = [os.path.join(directory, name) for name in names]

    def checked(*files):
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            return check_pack_files(packs, files), stdout.getvalue(), stderr.getvalue()

    status, said, _ = checked(*paths)
    assert status == 0 and said == "".join("%s: identical\n" % p for p in sorted(PACK_ORDER)), said
    flipped = os.path.join(tmp, "flipped.pack")
    with open(paths[0], "rb") as f:
        data = f.read()
    last = read_pack_file(data)[-1][1]
    middle = _flip(data, len(data) - max(len(last) // 2, 1))
    assert read_pack_file(middle) != read_pack_file(data)
    with open(flipped, "wb") as f:
        f.write(middle)
    status, said, _ = checked(flipped)
    assert (status, said) == (1, "%s: differs from the rebuild\n" % sorted(PACK_ORDER)[0]), (status, said)
    stray = os.path.join(tmp, "stray.pack")
    with open(stray, "wb") as f:
        f.write(pack_file({"manifest.xml": b'<pack name="nothing-1"/>'}))
    notes = os.path.join(tmp, "notes.txt")
    with open(notes, "wb") as f:
        f.write(b"not a pack file\n")
    status, said, complained = checked(notes, paths[0], stray)
    assert status == 1 and said == "%s: identical\n" % sorted(PACK_ORDER)[0], said
    assert notes in complained and stray in complained and "nothing-1" in complained, complained


def _self_test_pins(tmp, out):
    """A missing direct pin is fetched and verified; a missing form pin is refused with where to put it."""
    corpus, manifest = _fixture(tmp)
    entry = next(e for e in manifest["artefacts"] if e["id"] == LICENCE_ID)
    name = fetch.direct_name(entry)
    kept = os.path.join(tmp, name)
    intact = os.path.join(tmp, "intact")
    shutil.copytree(corpus, intact)
    shutil.move(os.path.join(corpus, LICENCE_ID, name), kept)
    entry["url"] = "file://" + urllib.parse.quote(kept)
    build(corpus, manifest, out)
    fetched = _tree(out)
    assert os.path.isfile(os.path.join(corpus, LICENCE_ID, name))
    build(intact, manifest, out)
    assert _tree(out) == fetched, "the fetched pin changed the build"

    corpus, manifest = _fixture(tmp)
    entry = next(e for e in manifest["artefacts"] if e["id"] == FERD_ID)
    target = os.path.abspath(os.path.join(corpus, FERD_ID, entry["file"]))
    os.remove(target)
    _refused("%s: place by hand: download from %s, save as %s" % (FERD_ID, entry["url"], target), corpus, manifest, out)


def _check_facturx(files, names, ferd, manifest):
    """Checks the Factur-X pack of the fixture build; the digests of its files."""
    entries = {entry["id"]: entry for entry in manifest["artefacts"]}
    content = {name: files["packs/%s/%s" % (FACTURX, name)] for name in names}
    for name in names:
        if name.startswith("Schema/"):
            assert content[name] == ferd[name], name
        if name.startswith("resources/"):
            assert content[name] == FIXTURE_MEMBERS[name], name
    assert content["LICENSES/EUPL-1.2.txt"] == FIXTURE_TEXTS[CEN_LICENCE_ID]
    assert content["LICENSES/Apache-2.0.txt"] == FIXTURE_TEXTS[APACHE_ID]
    assert content["LICENSES/FeRD-usage-rights.html"] == FIXTURE_FERD_PAGE
    assert content["LICENSES/KoSIT-NOTICE"] == FIXTURE_TEXTS[NOTICE_ID]

    notice = content["NOTICE"].decode()
    for artefact_id in (FERD_ID, FERD_PAGE_ID, APACHE_ID, CONFIG_ID, NOTICE_ID, CEN_LICENCE_ID):
        assert entries[artefact_id]["url"] in notice and entries[artefact_id]["sha256"] in notice, artefact_id
    for part in (APACHE_SENTENCE, CEN_DIN_CLAUSE, CEN_DIN_STATEMENT,
                 "scenarios.xml, business-terms.xml and messages.xml are Notar's own work: scenarios.xml\n"
                 "chooses the profile by the document's guideline identifier, business-terms.xml lists the\n"
                 "business terms each rule's message names, messages.xml the text of each rule's message.\n"
                 "Apart from this notice and manifest.xml, they are the only files Notar wrote; every\n"
                 "other file is an unchanged copy.\n"):
        assert part in notice, part
    for path, licence in (("resources/default-report.xsl", "Apache-2.0"), (CEN_CII, "EUPL-1.2"),
                          (XRECHNUNG_CII, "Apache-2.0")):
        parts = notice.split("  %s\n" % path)
        assert len(parts) == 2 and "Licence: %s " % licence in parts[1].split("\n")[0], (path, notice)

    root = ET.fromstring(content["manifest.xml"])
    assert (root.get("name"), root.get("version")) == (FACTURX, "1.09.2")
    source = entries[FERD_ID]
    assert root.find("source").attrib == {"url": source["url"], "sha256": source["sha256"]}
    assert root.find("validity").attrib == {"start": PACKS[FACTURX]["start"]}
    assert root.get("family") == PACKS[FACTURX]["family"], root.attrib
    assert root.find("scenarios").attrib == {"file": SCENARIOS, "origin": "notar"}
    licence = root.find("licence")
    assert licence.get("expression") == "Apache-2.0 AND EUPL-1.2", licence.get("expression")
    assert [(t.get("spdx"), t.get("file")) for t in licence.findall("text")] == [
        ("Apache-2.0", "LICENSES/Apache-2.0.txt"), ("EUPL-1.2", "LICENSES/EUPL-1.2.txt")]
    assert [n.get("file") for n in licence.findall("notice")] == [
        "LICENSES/FeRD-usage-rights.html", "LICENSES/KoSIT-NOTICE", "NOTICE"]
    listed = [(f.get("path"), f.get("sha256")) for f in root.findall("file")]
    assert listed == sorted((n, hashlib.sha256(content[n]).hexdigest()) for n in names - {"manifest.xml"}), listed
    data = {f.get("path"): f.get("kind") for f in root.findall("file") if f.get("kind") is not None}
    assert data == {n: "data" for n in names if "/_XSLT_" in n and n.endswith("_codedb.xml")} and len(data) == 5, data
    sources = sorted(
        path for directory, token, *_ in PROFILES if token != "XRECHNUNG"
        for path in ("Schema/%s/FACTUR-X_%s.sch" % (directory, token), "Schema/%s/FACTUR-X_%s_codedb.xml" % (directory, token))
    )
    assert len(sources) == 10 and set(sources) <= names and not set(sources) & set(data), sources
    assert all("  %s\n" % path in notice for path in sources), notice

    compliant = "urn:cen.eu:en16931:2017#compliant#"
    conformant = "urn:cen.eu:en16931:2017#conformant#"
    # per scenario: name, schema directory, admitted identifiers, FeRD stylesheet, KoSIT stylesheets
    expected = (
        ("MINIMUM", "0_Factur-X_1.09.2_MINIMUM",
         ("urn:factur-x.eu:1p0:minimum", "urn:zugferd.de:2p0:minimum"), True, []),
        ("BASIC-WL", "1_Factur-X_1.09.2_BASICWL",
         ("urn:factur-x.eu:1p0:basicwl", "urn:zugferd.de:2p0:basicwl"), True, []),
        ("BASIC", "2_Factur-X_1.09.2_BASIC",
         (compliant + "urn:factur-x.eu:1p0:basic", compliant + "urn:zugferd.de:2p0:basic"), True, []),
        ("EN16931", "3_Factur-X_1.09.2_EN16931", ("urn:cen.eu:en16931:2017",), True, []),
        ("EXTENDED", "4_Factur-X_1.09.2_EXTENDED",
         (conformant + "urn:factur-x.eu:1p0:extended", conformant + "urn:zugferd.de:2p0:extended"), True, []),
        ("XRECHNUNG", "3_Factur-X_1.09.2_EN16931",
         (compliant + "urn:xeinkauf.de:kosit:xrechnung_3.0",), False, [CEN_CII, XRECHNUNG_CII]),
    )
    scenarios = ET.fromstring(content[SCENARIOS]).findall("{%s}scenario" % NS)
    assert len(scenarios) == len(expected), len(scenarios)

    def named(scenario, tag):
        return [location.text for element in scenario.findall("{%s}%s" % (NS, tag))
                for location in element.iter("{%s}location" % NS)]

    for scenario, (token, directory, identifiers, ferd_rules, kosit) in zip(scenarios, expected):
        assert scenario.findtext("{%s}name" % NS) == "Factur-X 1.09.2 %s" % token
        admitted = "ram:ID/text() = (%s)])" % ", ".join("'%s'" % i for i in identifiers)
        assert scenario.findtext("{%s}match" % NS).endswith(admitted), token
        assert named(scenario, "validateWithXmlSchema") == ["Schema/%s/%s.xsd" % (directory, directory[2:])], token
        own = ["Schema/%s/_XSLT_%s/FACTUR-X_%s.xslt" % (directory, token, token)] if ferd_rules else []
        assert named(scenario, "validateWithSchematron") == own + kosit, token
    assert not any(path.endswith(".sch") for scenario in scenarios for tag in ("validateWithSchematron", "validateWithXmlSchema")
                   for path in named(scenario, tag)), "a scenario names a .sch"
    return {hashlib.sha256(data).hexdigest() for data in content.values()}


def _refused_facturx(tmp, out):
    for artefact_id, name in ((FERD_ID, "ferd.zip"), (FERD_PAGE_ID, "rights")):
        altered, altered_manifest = _fixture(tmp)
        with open(os.path.join(altered, artefact_id, name), "ab") as f:
            f.write(b"x")
        _refused("%s/%s: SHA-256" % (artefact_id, name), altered, altered_manifest, out)
    for quote in (APACHE_SENTENCE, CEN_DIN_CLAUSE):
        page = FIXTURE_FERD_PAGE.replace(quote[-20:].encode(), b"")
        assert page != FIXTURE_FERD_PAGE
        _refused("%s: lacks the sentence" % FERD_PAGE_ID, *_fixture(tmp, ferd_page=page), out)

    lacking = {k: v for k, v in FIXTURE_MEMBERS.items() if k != XRECHNUNG_CII}
    _refused("%s: member not in the archive" % XRECHNUNG_CII, *_fixture(tmp, lacking), out)

    ferd = _ferd_members()
    directory, token, *_ = PROFILES[1]
    base = "Schema/%s" % directory
    stylesheet = "%s/_XSLT_%s/FACTUR-X_%s.xslt" % (base, token, token)
    root = "%s/%s.xsd" % (base, directory[2:])
    module = "%s/%s_Reusable_100.xsd" % (base, directory[2:])
    codedb = "FACTUR-X_%s_codedb.xml" % token

    def refused(fragment, name, data):
        members = {k: v for k, v in {**ferd, name: data}.items() if v is not None}
        _refused(fragment, *_fixture(tmp, ferd=members), out)

    for name in (stylesheet, root, module):
        assert name in ferd, name
        refused("%s: member not in the archive" % name, name, None)
    refused("%s: document('%s')" % (stylesheet, codedb), "%s/_XSLT_%s/%s" % (base, token, codedb), None)
    for call, said in (
        ("document('other.xml')", "document('other.xml')"),
        ("document('../%s')" % codedb, "document('../%s')" % codedb),
        ("document($href)", "document($href)"),
        ("fn:document ($href)", "document ($href)"),
        ("document('%s', .)" % codedb, "document('%s', .)" % codedb),
    ):
        refused("%s: %s" % (stylesheet, said), stylesheet, _stylesheet(call))
    # the .sch of the profile: a missing source, its code list absent from its directory, a document() that
    # names a file elsewhere or none
    source = "%s/FACTUR-X_%s.sch" % (base, token)
    assert source in ferd, source
    refused("%s: member not in the archive" % source, source, None)
    refused("%s: document('%s')" % (source, codedb), "%s/%s" % (base, codedb), None)
    for call in ("document('other.xml')", "document('../%s')" % codedb, "document($href)", "document('%s', .)" % codedb):
        refused("%s: %s" % (source, call), source, _schematron(call))


def self_test():
    with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stderr(io.StringIO()):
        _self_test(tmp)
    print("self-test ok")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
