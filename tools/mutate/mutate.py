#!/usr/bin/env python3
"""Derive one-edit invalid variants of the reference-valid invoices of the corpus.

Usage: mutate.py [--corpus DIR] [--out DIR]
       mutate.py [--corpus DIR] --unfired TSV
       mutate.py --self-test

DIR for --corpus is the fetched corpus (default: $NOTAR_CORPUS). A seed is a UBL Invoice, UBL CreditNote
or CII document of the test corpora, the sample corpora or the latest Peppol release that has a
recording under <corpus>/expectations with the reference's valid verdict and no error-level finding in
any recording it has. Each mutant is the seed's bytes with one span replaced or removed: a total
increased by one (totals), an element removed that the schemas make optional and EN 16931 requires
(fields), a code replaced by a value outside its code list (codes), a VAT category code at the line, the tax
subtotal and the first document allowance or charge set to each other category code (category). Which
targets apply is a table per syntax; no mutant is judged here, the references do that when they record
the output.

--out (default: <corpus>/mutants) receives mutants-<reference>/<seed key>/<family>.<operator>.<target>.xml
(<family>.<operator>.<rule>.xml for the rule-driven families, <family>.<operator>.<target>.<code>.xml
for category) for the references kosit, mustang and phive, each directory readable by that recorder's
--documents; the unrecorded CII examples of the extended French profile are seeds too, with their
mutants under mutants-fnfe, and index.json naming seed, syntax, family, operator, target, old and new
value, rule and claims of every mutant.
Per group of seeds (reference and scenario, profile or VESID) the first seed in key order that has a
target supplies its mutant. The same corpus gives the same bytes and names. out is replaced as a whole,
and only after every mutant was written. A seed with a DOCTYPE, one that is not well-formed and a UTF-16
one are named on stderr and skipped.

The rule-driven families read the rule packs (the embedded ones and <corpus>/packs) instead of a table, and
make, per (pack, syntax, rule), one mutant from a seed that a scenario of the pack judges. An assert or
report whose violation is a child path of its rule context, one more of it than allowed, or an attribute
gets (family structure) that path inserted at its position in the scenario's XML schema, holding what its
content model requires. An assert that tests a code list (a literal list, literal equalities, or a code
list file beside the rule file) gets (family codelist) a code outside the list at its value, an assert that
bounds the fraction digits of an amount (family decimal) the amount with one zero more; a value the seed
lacks is inserted, with its context elements where needed. A mutant made for the same edit into a seed
another pack's scenario judges also claims the rule for that pack; `rule` and `claims` in index.json name
them (null and [] for the table families). An assert that holds while a child path is present gets
(family absence) that path deleted, or emptied where the content model requires it and the type admits
an empty value. A rule context with a predicate [@a], [path = literal] or [ends-with(name(), 'X')] or a
`*` name test is evaluated on the seed, a test path that starts with // is inserted below the first seed
element that can hold it. An edit that takes the seed out of the scenario that states the rule makes no
mutant. An assert that holds while an attribute is present gets (family absence) the attribute deleted where
the schema declares it optional. An assert `not(P) or G` with G built from `self::N`, `ancestor::N` and
`path = 'literal'` (family structure) gets P inserted below the first context element where G is false in
the seed. A rule whose context element the seed lacks (one path of child steps without predicate) gets that
element inserted with what its content model requires, below the deepest seed element that can hold it, with
the same edit made inside it; this is tried only after every seed that has the element failed. Rules whose
violation needs more (another predicate, a calculation) get (family perturb) one edit at the first value
their test reads that the seed holds below a context element: the value deleted where the content model
allows, else changed by one character, digit or day within what its type admits; that mutant names the rule
but claims none. The rest are counted by reason in the summary.
The country family sets the first two characters of the UBL supplier's VAT identifier to each country code
the Peppol rule files compare it with.

--unfired TSV (a table of `pack<TAB>syntax<TAB>rule` rows that no recorded finding covers) writes
crates/notar-conformance/unfired.json instead of a mutant tree: one entry per row with the reason no
mutant of this run covers it.
Exit status: 0 written, 1 failure, 2 usage error.
"""
import argparse
import calendar
import collections
import contextlib
import decimal
import io
import json
import os
import re
import shutil
import sys
import tempfile
from xml.parsers import expat
from xml.sax.saxutils import escape

HERE = os.path.dirname(os.path.abspath(__file__))
UNFIRED = os.path.join(HERE, "..", "..", "crates", "notar-conformance", "unfired.json")
sys.dont_write_bytecode = True
for sibling in ("record", "corpus", "construct-inventory"):
    sys.path.insert(0, os.path.join(HERE, "..", sibling))
import fetch  # noqa: E402
import inventory  # noqa: E402
import mustang  # noqa: E402
import phive  # noqa: E402
import rulefiles  # noqa: E402
import saxon  # noqa: E402
import unreachable  # noqa: E402
from saxon import RecordError  # noqa: E402

REFERENCES = ("kosit", "mustang", "phive")
# The FNFE examples of the extended profile are seeds without a recording; their mutants lie under mutants-fnfe.
FNFE_ENTRY = "fr-ctc-france-rfe-1.4.0.04"
FNFE_EXAMPLES = "FNFE_RFE_INVOICE/Z.example/TEST/CII/EXTENDED-CTC-FR/"
FNFE_GROUP = "extended-ctc-fr"
OUTPUTS = REFERENCES + ("fnfe",)
# The VAT category codes the EN 16931 category families test.
CATEGORY_CODES = ("S", "Z", "E", "AE", "K", "G", "O", "L", "M", "B")
# What each reference calls a valid document, and the recording field that names the rules it ran.
VALID = {"kosit": "accept", "mustang": "valid", "phive": "valid"}
GROUP = {"kosit": "scenario", "mustang": "profile", "phive": "vesid"}
ERROR_LEVELS = {"error", "fatal", "fatal_error", "exception"}

NS = {
    "cac": "urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2",
    "cbc": "urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2",
    "rsm": saxon.CII_NAMESPACE,
    "ram": "urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100",
}
# One value per kind of code, shaped like a real code and absent from every code list of the EN 16931 1.3.17
# Schematron, UBL and CII.
VALUES = {"currency": "QQQ", "country": "QQ", "category": "Q", "unit": "QQQ", "type": "999", "means": "999",
          "scheme": "QQQQ"}
DECIMAL = re.compile(r"[+-]?[0-9]+(\.[0-9]+)?")
ATTRIBUTE = re.compile(rb"""\s([^\s=/>]+)\s*=\s*("[^"]*"|'[^']*')""")

Target = collections.namedtuple("Target", "family operator text kind")
Seed = collections.namedtuple("Seed", "reference group key syntax data")
Mutant = collections.namedtuple("Mutant", "key seed syntax family operator target old new data rule claims",
                                defaults=(None, ()))
Span = collections.namedtuple("Span", "start opened close end children")
Report = collections.namedtuple("Report", "seeds skipped mutants skips reasons")


class _Skip(Exception):
    """A seed that cannot be edited by span; the message says why."""


# --- target table --------------------------------------------------------------


def _ubl_targets(line, quantity, type_code):
    total = "cac:LegalMonetaryTotal/cbc:"
    party = "cac:%s/cac:Party/"
    amounts = [total + n for n in ("LineExtensionAmount", "TaxExclusiveAmount", "TaxInclusiveAmount", "PayableAmount",
                                   "AllowanceTotalAmount", "ChargeTotalAmount", "PrepaidAmount")]
    amounts += ["cac:TaxTotal/cbc:TaxAmount", "cac:TaxTotal/cac:TaxSubtotal/cbc:TaxableAmount",
                "cac:TaxTotal/cac:TaxSubtotal/cbc:TaxAmount", "cac:%s/cbc:LineExtensionAmount" % line,
                "cac:%s/cac:Price/cbc:PriceAmount" % line]
    fields = ["cbc:CustomizationID", "cbc:" + type_code, "cbc:DocumentCurrencyCode"]
    for side in ("AccountingSupplierParty", "AccountingCustomerParty"):
        fields += [party % side + "cac:PartyLegalEntity/cbc:RegistrationName", party % side + "cac:PostalAddress",
                   party % side + "cac:PostalAddress/cac:Country"]
    fields += [total + n for n in ("LineExtensionAmount", "TaxExclusiveAmount", "TaxInclusiveAmount")]
    fields += ["cac:TaxTotal", "cac:%s/cbc:%s" % (line, quantity), "cac:%s/cac:Item/cbc:Name" % line,
               "cac:%s/cac:Price" % line, "cac:%s/cac:Item/cac:ClassifiedTaxCategory" % line]
    codes = [("cbc:DocumentCurrencyCode", "currency"), ("cbc:" + type_code, "type"),
             (party % "AccountingSupplierParty" + "cac:PostalAddress/cac:Country/cbc:IdentificationCode", "country"),
             ("cac:%s/cbc:%s/@unitCode" % (line, quantity), "unit"),
             ("cac:%s/cac:Item/cac:ClassifiedTaxCategory/cbc:ID" % line, "category"),
             ("cac:TaxTotal/cac:TaxSubtotal/cac:TaxCategory/cbc:ID", "category"),
             ("cac:PaymentMeans/cbc:PaymentMeansCode", "means"),
             (party % "AccountingSupplierParty" + "cbc:EndpointID/@schemeID", "scheme"),
             (total + "PayableAmount/@currencyID", "currency")]
    categories = ["cac:%s/cac:Item/cac:ClassifiedTaxCategory/cbc:ID" % line, "cac:TaxTotal/cac:TaxSubtotal/cac:TaxCategory/cbc:ID",
                  "cac:AllowanceCharge/cac:TaxCategory/cbc:ID"]
    return amounts, fields, codes, categories


def _cii_targets():
    transaction = "rsm:SupplyChainTradeTransaction/"
    settlement = transaction + "ram:ApplicableHeaderTradeSettlement/"
    summation = settlement + "ram:SpecifiedTradeSettlementHeaderMonetarySummation/ram:"
    agreement = transaction + "ram:ApplicableHeaderTradeAgreement/ram:"
    line = transaction + "ram:IncludedSupplyChainTradeLineItem/ram:"
    amounts = [summation + n for n in ("LineTotalAmount", "ChargeTotalAmount", "AllowanceTotalAmount",
                                       "TaxBasisTotalAmount", "TaxTotalAmount", "GrandTotalAmount",
                                       "TotalPrepaidAmount", "DuePayableAmount")]
    amounts += [settlement + "ram:ApplicableTradeTax/ram:BasisAmount",
                settlement + "ram:ApplicableTradeTax/ram:CalculatedAmount",
                line + "SpecifiedLineTradeSettlement/ram:SpecifiedTradeSettlementLineMonetarySummation/ram:LineTotalAmount",
                line + "SpecifiedLineTradeAgreement/ram:NetPriceProductTradePrice/ram:ChargeAmount"]
    fields = ["rsm:ExchangedDocumentContext/ram:GuidelineSpecifiedDocumentContextParameter/ram:ID",
              "rsm:ExchangedDocument/ram:TypeCode", settlement + "ram:InvoiceCurrencyCode"]
    for side in ("SellerTradeParty", "BuyerTradeParty"):
        fields += [agreement + side + "/ram:Name", agreement + side + "/ram:PostalTradeAddress",
                   agreement + side + "/ram:PostalTradeAddress/ram:CountryID"]
    fields += [summation + n for n in ("LineTotalAmount", "TaxBasisTotalAmount", "GrandTotalAmount", "DuePayableAmount")]
    fields += [line + "SpecifiedLineTradeDelivery/ram:BilledQuantity", line + "SpecifiedTradeProduct/ram:Name",
               line + "SpecifiedLineTradeAgreement/ram:NetPriceProductTradePrice",
               line + "SpecifiedLineTradeSettlement/ram:ApplicableTradeTax"]
    codes = [(settlement + "ram:InvoiceCurrencyCode", "currency"), ("rsm:ExchangedDocument/ram:TypeCode", "type"),
             (agreement + "SellerTradeParty/ram:PostalTradeAddress/ram:CountryID", "country"),
             (line + "SpecifiedLineTradeDelivery/ram:BilledQuantity/@unitCode", "unit"),
             (settlement + "ram:ApplicableTradeTax/ram:CategoryCode", "category"),
             (line + "SpecifiedLineTradeSettlement/ram:ApplicableTradeTax/ram:CategoryCode", "category"),
             (settlement + "ram:SpecifiedTradeSettlementPaymentMeans/ram:TypeCode", "means"),
             (agreement + "SellerTradeParty/ram:URIUniversalCommunication/ram:URIID/@schemeID", "scheme")]
    categories = [line + "SpecifiedLineTradeSettlement/ram:ApplicableTradeTax/ram:CategoryCode",
                  settlement + "ram:ApplicableTradeTax/ram:CategoryCode",
                  settlement + "ram:SpecifiedTradeAllowanceCharge/ram:CategoryTradeTax/ram:CategoryCode"]
    return amounts, fields, codes, categories


def _table(amounts, fields, codes, categories):
    return ([Target("totals", "add-one", t, None) for t in amounts]
            + [Target("fields", "delete", t, None) for t in fields]
            + [Target("codes", "replace", t, kind) for t, kind in codes]
            + [Target("category", "replace", t, code) for t in categories for code in CATEGORY_CODES])


# The country codes the Peppol rule files compare the supplier's VAT identifier prefix with.
COUNTRY_CODES = ("DE", "EL", "GR", "IT", "NL", "NO", "SK")
SELLER_VAT = "cac:AccountingSupplierParty/cac:Party/cac:PartyTaxScheme/cbc:CompanyID"
COUNTRIES = [Target("country", "replace", SELLER_VAT, code) for code in COUNTRY_CODES]

TABLE = {
    "ubl-invoice": _table(*_ubl_targets("InvoiceLine", "InvoicedQuantity", "InvoiceTypeCode")) + COUNTRIES,
    "ubl-creditnote": _table(*_ubl_targets("CreditNoteLine", "CreditedQuantity", "CreditNoteTypeCode")) + COUNTRIES,
    "cii": _table(*_cii_targets()),
}


def split_target(text):
    """(path of expat names below the root, attribute name or None) of a table path."""
    path, _, attribute = text.partition("/@")
    names = tuple("%s %s" % (NS[step.partition(":")[0]], step.partition(":")[2]) for step in path.split("/"))
    return names, attribute or None


def slug(target):
    """The local names of the path joined by `.`, an attribute as `_name`."""
    path, _, attribute = target.text.partition("/@")
    return ".".join([step.partition(":")[2] for step in path.split("/")] + (["_" + attribute] if attribute else []))


# --- seeds -----------------------------------------------------------------------


def candidates(root, manifest):
    """(reference, key, bytes) of every document the three recorders record from the corpus; of the Peppol
    releases only the latest, the one a `--documents` run is recorded against."""
    try:
        for key, data in saxon.corpus_documents(root, manifest):
            yield "kosit", key, data
        for key, data in mustang.samples(root, manifest):
            yield "mustang", key, data
        latest = phive.latest_release(manifest)
        for release, key, data in phive.peppol_documents(root, manifest):
            if release == latest:
                yield "phive", key, data
    except inventory.InventoryError as e:
        raise RecordError(str(e)) from None


def recording(root, reference, key, manifest_sha256):
    """The recording of a document, or None; one made against another manifest or format is a failure."""
    label = "expectations/%s/%s.json" % (reference, key)
    path = os.path.join(root, label)
    if not os.path.isfile(path):
        return None
    try:
        with open(path, encoding="utf-8") as f:
            doc = json.load(f)
    except (OSError, ValueError) as e:
        raise RecordError("%s: %s" % (label, e)) from None
    if not isinstance(doc, dict) or not re.fullmatch(r"1\.[0-9]+", str(doc.get("format_version"))):
        raise RecordError("%s: not a format 1.x recording" % label)
    if doc.get("manifest_sha256") != manifest_sha256:
        raise RecordError("%s: recorded against another manifest than this checkout's" % label)
    if "verdict" not in doc or not isinstance(doc.get("findings"), list):
        raise RecordError("%s: no verdict or findings" % label)
    return doc


def is_valid(reference, doc):
    """The verdict is the reference's valid one and no finding is error-level."""
    levels = {str(f.get("severity", "")).casefold() for f in doc["findings"] if isinstance(f, dict)}
    return doc["verdict"] == VALID[reference] and not levels & ERROR_LEVELS


def syntax_of(data):
    kind = phive.root_kind(data)
    if kind:
        return "ubl-" + kind
    return "cii" if saxon.document_syntax(data) == "cii" else None


def french_examples(root, manifest):
    """(key, bytes) of the CII examples of the extended French profile, keyed <entry id>/<member>; none when the
    manifest has no such entry."""
    entry = next((e for e in manifest["artefacts"] if e["id"] == FNFE_ENTRY), None)
    try:
        for member, data in (inventory.members(entry, [FNFE_EXAMPLES + "*.xml"], root) if entry else ()):
            yield saxon.check_key("%s/%s" % (FNFE_ENTRY, member)), data
    except inventory.InventoryError as e:
        raise RecordError(str(e)) from None


def find_seeds(root, manifest, manifest_sha256):
    """([Seed] sorted by key, [(key, reason)] of valid invoices that cannot be edited). A seed has a recording
    and every recording it has is valid; the French examples are seeds without one."""
    seeds, skipped = [], []

    def add(reference, group, key, data):
        if data[:2] in (b"\xff\xfe", b"\xfe\xff") or b"\0" in data[:4]:
            skipped.append((key, "UTF-16 and UTF-32 are not ASCII-compatible"))
            return
        syntax = syntax_of(data)
        if syntax is None:
            return
        try:
            spans(data)
        except _Skip as e:
            skipped.append((key, str(e)))
            return
        seeds.append(Seed(reference, group, key, syntax, data))

    for reference, key, data in candidates(root, manifest):
        recorded = {r: recording(root, r, key, manifest_sha256) for r in REFERENCES}
        if not any(recorded.values()) or not all(is_valid(r, d) for r, d in recorded.items() if d):
            continue
        add(reference, (recorded[reference] or {}).get(GROUP[reference]) or "", key, data)
    for key, data in french_examples(root, manifest):
        add("fnfe", FNFE_GROUP, key, data)
    return sorted(seeds, key=lambda s: s.key), sorted(skipped)


# --- edits -------------------------------------------------------------------------


def spans(data):
    """{path: Span} of the first element at each path below the root, as byte offsets into data. A DOCTYPE or
    a document that is not well-formed is _Skip; nothing is expanded or loaded."""
    parser = expat.ParserCreate(namespace_separator=" ")
    parser.SetParamEntityParsing(expat.XML_PARAM_ENTITY_PARSING_NEVER)
    found, stack = {}, []

    def doctype(*args):
        raise _Skip("it has a DOCTYPE")

    def start(name, attributes):
        first = parser.CurrentByteIndex
        opened = phive._tag_end(data, first)
        if stack:
            stack[-1][4] = True
        # An empty-element tag ends the element; its end event carries no tag position of its own.
        stack.append([name, first, opened, data[opened - 2:opened] == b"/>", False])

    def end(name):
        _, first, opened, empty, children = stack[-1]
        close = None if empty else parser.CurrentByteIndex
        path = tuple(e[0] for e in stack[1:])
        stack.pop()
        if path:
            last = opened if empty else phive._tag_end(data, close)
            found.setdefault(path, Span(first, opened, close, last, children))

    parser.StartDoctypeDeclHandler, parser.StartElementHandler, parser.EndElementHandler = doctype, start, end
    try:
        parser.Parse(data, True)
    except expat.ExpatError as e:
        raise _Skip("not well-formed: %s" % e) from None
    except RecordError as e:
        raise _Skip(str(e)) from None
    return found


def _value_span(data, span, attribute):
    """(start, end) of the stripped text of an element with text only, or of an attribute value; None when
    there is none or it holds markup or a reference."""
    if attribute:
        named = [m for m in ATTRIBUTE.finditer(data, span.start, span.opened) if m.group(1) == attribute.encode()]
        if not named:
            return None
        first, last = named[0].start(2) + 1, named[0].end(2) - 1
    elif span.close is None or span.children:
        return None
    else:
        first, last = span.opened, span.close
    raw = data[first:last]
    if b"<" in raw or b"&" in raw or not raw.strip():
        return None
    first += len(raw) - len(raw.lstrip())
    return first, first + len(raw.strip())


def _new_value(target, old):
    if target.operator == "add-one":
        if not DECIMAL.fullmatch(old):
            return None
        return format(decimal.Context(prec=len(old) + 1).add(decimal.Decimal(old), 1), "f")
    if target.family == "country":
        return target.kind + old[2:] if len(old) > 2 and old[:2].upper() != target.kind else None
    wanted = target.kind if target.family == "category" else VALUES[target.kind]
    return wanted if old != wanted else None


def _variant(mutant):
    """What tells the mutants of one target apart: the new code of the category and country families."""
    return mutant.new if mutant.family == "category" else mutant.new[:2] if mutant.family == "country" else None


def edits(data, syntax):
    """[Mutant] of every target of the syntax's table that data holds and its operator can edit, in table
    order. key and seed are None."""
    found, made = spans(data), []
    for target in TABLE[syntax]:
        path, attribute = split_target(target.text)
        span = found.get(path)
        if span is None:
            continue
        if target.operator == "delete":
            old = new = None
            mutant = data[:span.start] + data[span.end:]
        else:
            where = _value_span(data, span, attribute)
            if where is None:
                continue
            try:
                old = data[where[0]:where[1]].decode("ascii")
            except UnicodeDecodeError:
                continue
            new = _new_value(target, old)
            if new is None:
                continue
            mutant = data[:where[0]] + new.encode() + data[where[1]:]
        made.append(Mutant(None, None, syntax, target.family, target.operator, target.text, old, new, mutant))
    return made


def derive(seeds):
    """[Mutant] sorted by key. Seeds of one group (reference and scenario, profile or VESID) are taken in key
    order, and the first seed that has a (family, operator, target) supplies its mutant."""
    groups = {}
    for seed in sorted(seeds, key=lambda s: s.key):
        groups.setdefault((seed.reference, seed.group), []).append(seed)
    derived = []
    for _, members in sorted(groups.items()):
        claimed = set()
        for seed in members:
            for m in edits(seed.data, seed.syntax):
                # the category and country families keep one mutant per new code, every other family one per target
                which = (m.family, m.operator, m.target, _variant(m))
                if which in claimed:
                    continue
                label = "%s: %s %s" % (seed.key, m.family, m.target)
                if m.data == seed.data:
                    raise RecordError("%s: the mutant is identical to its seed" % label)
                try:
                    spans(m.data)
                except _Skip as e:
                    raise RecordError("%s: the mutant does not parse: %s" % (label, e)) from None
                claimed.add(which)
                name = slug(Target(m.family, m.operator, m.target, None)) + ("." + _variant(m) if _variant(m) else "")
                key = "mutants-%s/%s/%s.%s.%s.xml" % (seed.reference, seed.key, m.family, m.operator, name)
                derived.append(m._replace(key=saxon.check_key(key), seed=seed.key))
    return sorted(derived, key=lambda m: m.key)


# --- structure family ----------------------------------------------------------------------

PREFIXES = {uri: prefix for prefix, uri in NS.items()}
NAME_RAW = re.compile(rb"[^\s/>]+")
MATCH = re.compile(r"exists\(\s*/(\w+:\w+)((?:/[\w:]+)*)\s*\[\s*(?:([\w:]+(?:/[\w:]+)*)/text\(\)|\.)\s*=\s*(.*?)\s*\]\s*\)")
BUILTIN_VALUES = {"boolean": "true", "date": "2020-01-01", "dateTime": "2020-01-01T00:00:00", "time": "00:00:00",
                  "base64Binary": "AA==", "hexBinary": "00", "anyURI": "urn:x", "gYear": "2020", "duration": "P1D",
                  "language": "en"}
FALLBACK_VALUES = ("A", "1", "AA", "EUR", "0", "1.0", "AAA", "A1", "0000", "2020-01-01")
DEPTH = 12


NO_CONTEXT = "the seed holds no element of the context"


class _Cannot(Exception):
    """A rule that a seed or a schema cannot turn into an insertion; the message is the reason that is counted."""


class _Node:
    __slots__ = ("name", "raw", "start", "opened", "close", "end", "empty", "parent", "children", "scope", "attributes")


Edit = collections.namedtuple("Edit", "operator target copies start end text new family old", defaults=("structure", None))


def _expanded(name):
    namespace, _, local = name.rpartition(" ")
    return (namespace or None, local)


def _tree(data):
    """The root _Node of data: element names, byte offsets of tags, namespaces in scope and attribute names."""
    parser = expat.ParserCreate(namespace_separator=" ")
    parser.SetParamEntityParsing(expat.XML_PARAM_ENTITY_PARSING_NEVER)
    pending, stack, roots = {}, [], []

    def doctype(*args):
        raise _Skip("it has a DOCTYPE")

    def start(name, attributes):
        node = _Node()
        node.name, node.start = _expanded(name), parser.CurrentByteIndex
        node.opened = phive._tag_end(data, node.start)
        node.raw = NAME_RAW.match(data, node.start + 1).group()
        node.parent = stack[-1] if stack else None
        node.scope = {**(node.parent.scope if node.parent else {}), **pending}
        pending.clear()
        node.attributes = {_expanded(a) for a in attributes}
        node.children, node.close, node.end = [], None, node.opened
        node.empty = data[node.opened - 2:node.opened] == b"/>"
        if node.parent:
            node.parent.children.append(node)
        else:
            roots.append(node)
        stack.append(node)

    def end(name):
        node = stack.pop()
        if not node.empty:
            node.close = parser.CurrentByteIndex
            node.end = phive._tag_end(data, node.close)

    parser.StartDoctypeDeclHandler, parser.StartElementHandler, parser.EndElementHandler = doctype, start, end
    parser.StartNamespaceDeclHandler = lambda prefix, uri: pending.__setitem__(prefix or "", uri or "")
    try:
        parser.Parse(data, True)
    except expat.ExpatError as e:
        raise _Skip("not well-formed: %s" % e) from None
    return roots[0]


def _walk(node):
    yield node
    for child in node.children:
        yield from _walk(child)


def _name(text, namespaces, wildcard=False):
    """The expanded name of a QName; with `wildcard` a `*` local name or a bare `*` stands for any ("*")."""
    prefix, _, local = text.rpartition(":")
    if local == "*" and not wildcard:
        raise _Cannot("a name test with a wildcard")
    if not prefix:
        return ("*" if local == "*" else None, local)
    if namespaces.get(prefix) is None:
        raise _Cannot("a prefix the file does not bind")
    return (namespaces[prefix], local)


def _render(name):
    namespace, local = name
    if namespace is None:
        return local
    return "%s:%s" % (PREFIXES[namespace], local) if namespace in PREFIXES else "{%s}%s" % name


# --- what a rule asks for

def _fires(tree, truth, found, reasons):
    """Adds to found the (P, m) with which `tree` evaluates to `truth` once count(P) exceeds m, and to reasons
    why other operands cannot be made so by an insertion."""
    kind = tree[0]
    if kind == "not":
        _fires(tree[1], not truth, found, reasons)
    elif kind in ("and", "or") and (kind == "or") == truth:
        _fires(tree[1], truth, found, reasons)
        _fires(tree[2], truth, found, reasons)
    elif kind in ("path", "union"):
        if truth:
            found.append((tree, 0))
        else:
            reasons.append("a violation that is an absence")
    elif (kind == "compare" and tree[2][0] == "count" and tree[3][0] == "literal" and re.fullmatch(r"\d+", tree[3][1])
          and (truth, tree[1]) in ((False, "<="), (False, "="), (False, "<"), (True, ">"), (True, ">="))):
        n = int(tree[3][1])
        found.append((tree[2][1], max(0, n - 1 if tree[1] in ("<", ">=") else n)))
    else:
        reasons.append("a value comparison, conjunction or other test")


def _alternatives(tree):
    """(starts with //, steps) of the child paths a node set expression ranges over."""
    if tree[0] == "union":
        return [a for part in tree[1] for a in _alternatives(part)]
    _, start, base, steps = tree
    if start == "/":
        raise _Cannot("a predicate or // in the test")
    heads = [(start == "//", ())] if base is None else _alternatives(base)
    return [(anywhere, head + tuple(steps)) for anywhere, head in heads]


def _shapes(occurrence, cache):
    """[(steps, m, anywhere)] with steps a tuple of (kind, expanded name): inserting count(steps) > m makes the
    occurrence fire; anywhere is true for a path that starts with `//`. A _Cannot names why there is none."""
    key = (occurrence.kind, occurrence.test, id(occurrence.namespaces))
    if key not in cache:
        tree = unreachable.parse(occurrence.test)
        found, reasons = [], []
        if tree == unreachable.OPAQUE:
            reasons.append("a test outside the XPath subset")
        else:
            _fires(tree, occurrence.kind == "report", found, reasons)
        shapes = []
        for path, m in found:
            try:
                for anywhere, steps in _alternatives(path):
                    last = len(steps) - 1
                    if not steps or any((d and not (anywhere and i == 0)) or p for i, (d, _, _, p) in enumerate(steps)):
                        raise _Cannot("a predicate or // in the test")
                    if any(k != "child" and not (k == "attribute" and i == last) for i, (_, k, _, _) in enumerate(steps)):
                        raise _Cannot("a step that is neither a child nor a final attribute")
                    shapes.append((tuple((k, _name(n, occurrence.namespaces)) for _, k, n, _ in steps), m, anywhere))
            except _Cannot as e:
                reasons.append(str(e))
        cache[key] = (shapes, reasons[0] if reasons else "a test that no insertion makes fire")
    shapes, reason = cache[key]
    if not shapes:
        raise _Cannot(reason)
    return shapes


PREDICATE_ATTRIBUTE = re.compile(r"@([\w:.-]+)")
PREDICATE_ENDS = re.compile(r"""ends-with\(\s*name\(\s*\)\s*,\s*'([^']*)'\s*\)""")
PREDICATE_VALUE = re.compile(r"""([\w:]+(?:/[\w:]+)*)\s*=\s*(?:'([^']*)'|"([^"]*)"|(true|false)\(\))""")


def _text(data, node):
    """The stripped text of an element that holds text only, else None."""
    return data[node.opened:node.close].decode("utf-8", "replace").strip() if node.close and not node.children else None


def _holds(node, predicate, data, namespaces):
    """Whether the predicate [@name], [ends-with(name(), 'X')] or [path = 'literal' | "literal" | true() | false()]
    holds for the element in the seed `data`; the name test is on the local name."""
    m = PREDICATE_ATTRIBUTE.fullmatch(predicate)
    if m:
        return _name(m.group(1), namespaces) in node.attributes
    m = PREDICATE_ENDS.fullmatch(predicate)
    if m:
        return node.name[1].endswith(m.group(1))
    path, single, double, boolean = PREDICATE_VALUE.fullmatch(predicate).groups()
    found = [node]
    for step in path.split("/"):
        name = _name(step, namespaces)
        found = [c for n in found for c in n.children if c.name == name]
    wanted = {"true": {"true", "1"}, "false": {"false", "0"}}[boolean] if boolean else {single if single is not None else double}
    return any(_text(data, n) in wanted for n in found)


def _matches(actual, wanted):
    """Whether an expanded element name meets a name test, whose parts may be `*`."""
    return all(w in ("*", a) for a, w in zip(actual, wanted))


def _fits(node, absolute, steps, index, data, namespaces):
    descendant, name, predicates = steps[index]
    if not _matches(node.name, name) or not all(_holds(node, p, data, namespaces) for p in predicates):
        return False
    if index == 0:
        return node.parent is None or not (absolute and not descendant)
    above = []
    parent = node.parent
    while parent is not None:
        above.append(parent)
        parent = parent.parent if descendant else None
    return any(_fits(p, absolute, steps, index - 1, data, namespaces) for p in above)


def _alternatives_of(text):
    """[(text without predicates, [(step index, predicate text)])]: one entry per `|` alternative of a rule
    context, each predicate with the index of the step it belongs to."""
    found, clean, predicates, inside = [], "", [], ""
    depth, quote, step, word = 0, None, -1, False
    for c in text:
        if depth:
            if quote:
                quote = None if c == quote else quote
            elif c in "'\"":
                quote = c
            elif c in "[]":
                depth += 1 if c == "[" else -1
                if depth == 0:
                    predicates.append((step, inside.strip()))
                    inside = ""
                    continue
            inside += c
        elif c == "[":
            depth = 1
        elif c == "|":
            found.append((clean, predicates))
            clean, predicates, step, word = "", [], -1, False
        else:
            letter = c.isalnum() or c in "_:.@*-"
            step += letter and not word
            word = letter
            clean += c
    return found + [(clean, predicates)]


def _pattern(clean, predicates, namespaces, simple):
    """(absolute, [(descendant, name, (predicate, ...))]) of one alternative of a rule context."""
    try:
        parser = unreachable.Parser(clean)
        path = parser.primary()
        if not parser.done():
            raise unreachable.Unsupported(clean)
    except unreachable.Unsupported:
        raise _Cannot("a context outside the XPath subset") from None
    if (path[0] != "path" or path[2] is not None or any(s[1] != "child" for s in path[3])
            or any(i >= len(path[3]) for i, _ in predicates)):
        raise _Cannot("a context outside the XPath subset")
    if predicates and not simple:
        raise _Cannot("a context with a predicate")
    for _, predicate in predicates:
        if not (PREDICATE_ATTRIBUTE.fullmatch(predicate) or PREDICATE_VALUE.fullmatch(predicate)
                or PREDICATE_ENDS.fullmatch(predicate)):
            raise _Cannot("a context with a predicate")
    return path[1] == "/", [(s[0], _name(s[2], namespaces, True), tuple(p for i, p in predicates if i == n))
                            for n, s in enumerate(path[3])]


def _patterns(occurrence, cache, simple):
    """The alternatives of the rule context as `_pattern`s. With `simple` an alternative whose predicates
    are not [@name] or [path = value] is left out; otherwise any predicate is refused."""
    key = ("patterns", occurrence.context, id(occurrence.namespaces), simple)
    if key not in cache:
        found, reason = [], None
        for clean, predicates in _alternatives_of(occurrence.context):
            try:
                found.append(_pattern(clean, predicates, occurrence.namespaces, simple))
            except _Cannot as e:
                if not simple:
                    raise
                reason = reason or e
        if not found:
            raise reason
        cache[key] = found
    return cache[key]


def _context(root, occurrence, cache, key, data=None, every=False):
    """The first element of the document that the rule context matches, or with `every` the list of all of
    them in document order. With the seed's bytes in `data` the predicates [@name] and [path = value] are evaluated
    on it; without, a context with a predicate is refused."""
    key += (data is not None, every)
    if key not in cache:
        patterns = _patterns(occurrence, cache, data is not None)
        found = (n for n in _walk(root) if any(_fits(n, a, s, len(s) - 1, data, occurrence.namespaces) for a, s in patterns))
        cache[key] = list(found) if every else next(found, None)
    if not cache[key] and not every:
        raise _Cannot(NO_CONTEXT)
    return cache[key]


# --- what the schema says

def _wanted(particle, taken):
    """True when the content model needs the particle given the branches already taken."""
    if particle.lo < 1:
        return False
    for choice, branch, low in particle.choices:
        if low < 1 or taken.setdefault(choice, branch) != branch:
            return False
    return True


def _conflict(a, b):
    return any(x[0] == y[0] and x[1] != y[1] for x in a.choices for y in b.choices)


def _declaration(schema, node):
    if node.parent is None:
        decl = schema.element(node.name)
        if decl is None:
            raise _Cannot("the root element is not declared by the schema")
        return decl
    parent = _declaration(schema, node.parent)
    for particle in parent.type.order:
        if particle.name == node.name:
            return particle.decl
    raise _Cannot("a seed element outside the content model")


def _admits(facets, value):
    """Whether the value meets the length and pattern facets."""
    low = int(facets.get("length", facets.get("minLength", 0)))
    high = int(facets.get("length", facets.get("maxLength", 10 ** 9)))
    return low <= len(value) <= high and all(any(_fullmatch(p, value) for p in group) for group in facets.get("pattern", []))


def _value(simple):
    """A value of a simple type, or None when no candidate fits its patterns."""
    facets = simple.facets
    if facets.get("enumeration"):
        return facets["enumeration"][0]
    low = int(facets.get("length", facets.get("minLength", 0)))
    first = [facets["minInclusive"]] if "minInclusive" in facets else []
    for value in first + [BUILTIN_VALUES.get(simple.base, "1" if simple.base in NUMERIC else "A")] + list(FALLBACK_VALUES):
        value += value[-1] * (low - len(value))
        if _admits(facets, value):
            return value
    return None


NUMERIC = {"decimal", "integer", "int", "long", "short", "byte", "float", "double", "positiveInteger",
           "nonNegativeInteger", "nonPositiveInteger", "negativeInteger", "unsignedInt", "unsignedLong", "unsignedShort",
           "unsignedByte"}


def _fullmatch(pattern, value):
    try:
        return re.fullmatch(pattern, value) is not None
    except re.error:
        return False


def _quote(text):
    return escape(text, {'"': "&quot;"})


def _tag(name, scope, namespaces):
    """(tag text, namespace declaration text, scope inside) of a new element."""
    namespace, local = name
    if namespace is None:
        return (local, ' xmlns=""', dict(scope, **{"": ""})) if scope.get("") else (local, "", scope)
    held = sorted(p for p, uri in scope.items() if uri == namespace)
    if held:
        return (held[0] + ":" + local if held[0] else local), "", scope
    prefix = next((p for p, uri in sorted(namespaces.items()) if uri == namespace and p), None)
    if prefix is None:
        raise _Cannot("a namespace the rule file has no prefix for")
    return "%s:%s" % (prefix, local), ' xmlns:%s="%s"' % (prefix, _quote(namespace)), dict(scope, **{prefix: namespace})


def _element(decl, name, below, attribute, scope, namespaces, depth, value=None):
    """The text of a new element of decl: the chain `below` of child names under it, `attribute` on the
    innermost, and what its type requires. `value` is the text of the innermost element, or the value of
    its attribute, instead of one the type allows."""
    if depth > DEPTH:
        raise _Cannot("a content model that does not end")
    type_ = decl.type
    tag, declaration, scope = _tag(name, scope, namespaces)
    attributes = []
    wanted = {q for q, use in type_.attributes.items() if use == "required"}
    if attribute is not None and not below:
        if attribute not in type_.attribute_types:
            raise _Cannot("an attribute the schema does not allow here")
        wanted.add(attribute)
    own = value if not below else None
    if own is not None and attribute is None and not type_.simple:
        raise _Cannot("an element that holds no text")
    for q in sorted(wanted, key=str):
        chosen = own if own is not None and q == attribute else _value(type_.attribute_types[q]) if type_.attribute_types.get(q) else None
        if chosen is None or q[0] is not None:
            raise _Cannot("a required attribute without a value")
        attributes.append(' %s="%s"' % (q[1], _quote(chosen)))
    forced = None
    if below:
        forced = next((p for p in type_.order if p.name == below[0]), None)
        if forced is None:
            raise _Cannot("an element the schema allows only in a derived type" if below[0] in type_.children
                          else "an element the schema does not allow here")
    taken = {c: b for c, b, _ in forced.choices} if forced else {}
    inner = []
    for particle in type_.order:
        if particle is forced:
            inner.append(_element(particle.decl, particle.name, below[1:], attribute, scope, namespaces, depth + 1, value))
        elif _wanted(particle, taken):
            if particle.name is None:
                raise _Cannot("a required wildcard")
            inner.append(_element(particle.decl, particle.name, (), None, scope, namespaces, depth + 1))
    if not inner and type_.simple:
        text = own if own is not None and attribute is None else _value(type_.simple)
        if text is None:
            raise _Cannot("a value no pattern of the type allows")
        inner.append(escape(text))
    body = "".join(inner)
    head = tag + declaration + "".join(attributes)
    return "<%s>%s</%s>" % (head, body, tag) if body else "<%s/>" % head


def _count(node, names):
    return 1 if not names else sum(_count(c, names[1:]) for c in node.children if c.name == names[0])


def _path(node):
    names = []
    while node.parent is not None:
        names.append(node.name)
        node = node.parent
    return names[::-1]


def _plan(data, context, steps, m, schema, namespaces, value=None):
    """The Edit that makes count(steps) exceed m below the context element; `value` is the text or attribute
    value of the innermost new element."""
    attribute = steps[-1][1] if steps[-1][0] == "attribute" else None
    names = [n for k, n in steps if k == "child"]
    chain = [context]
    for name in names:
        child = next((c for c in chain[-1].children if c.name == name), None)
        if child is None:
            break
        chain.append(child)
    present = len(chain) - 1
    target = lambda node, below: "/".join(_render(n) for n in _path(node) + list(below)) + (
        "/@" + attribute[1] if attribute else "")
    if attribute is not None:
        if m:
            raise _Cannot("a count of attributes")
        if attribute[0] is not None:
            raise _Cannot("a namespaced attribute")
        if present == len(names):
            node = chain[-1]
            if attribute in node.attributes:
                raise _Cannot("the seed holds the attribute")
            type_ = _declaration(schema, node).type
            allowed = type_.attribute_types.get(attribute)
            chosen = None if not allowed else value if value is not None else _value(allowed)
            if chosen is None:
                raise _Cannot("an attribute the schema does not allow or gives no value")
            text = ' %s="%s"' % (attribute[1], _quote(chosen))
            at = node.start + 1 + len(node.raw)
            return Edit("attribute", target(node, ()), 1, at, at, text, text)
    elif present == len(names):
        have = _count(context, names)
        if have > m:
            raise _Cannot("the seed holds the path")
        return _repeat(data, context, chain, names, m, schema, target)
    elif m and _count(context, names):
        raise _Cannot("a count that needs several insertions")
    parent, remainder = chain[present], names[present:]
    decl = _declaration(schema, parent)
    order = decl.type.order
    entries = [i for i, p in enumerate(order) if p.name == remainder[0]]
    if not entries:
        raise _Cannot("an element the schema allows only in a derived type" if remainder[0] in decl.type.children
                      else "an element the schema does not allow here")
    copies = m + 1 if not attribute else 1
    if sum(order[i].hi for i in entries) < copies:
        raise _Cannot("the maximum occurrence")
    later = None
    for child in parent.children:
        held = [i for i, p in enumerate(order) if p.name == child.name]
        if not held:
            raise _Cannot("a seed element outside the content model")
        if _conflict(order[entries[0]], order[held[0]]):
            raise _Cannot("a choice conflict with an element of the seed")
        if later is None and held[0] > entries[0]:
            later = child
    one = _element(order[entries[0]].decl, remainder[0], remainder[1:], attribute, parent.scope, namespaces, 0, value)
    text = one * copies
    if parent.close is None:
        cut = parent.opened - 2
        return Edit("insert", target(parent, remainder), copies, cut, parent.opened,
                    ">" + text + "</" + parent.raw.decode() + ">", text)
    at = later.start if later else (parent.children[-1].end if parent.children else parent.opened)
    return Edit("insert", target(parent, remainder), copies, at, at, text, text)


def _repeat(data, context, chain, names, m, schema, target):
    missing = m + 1 - _count(context, names)
    for level in range(len(names), 0, -1):
        node, parent = chain[level], chain[level - 1]
        copies = -(-missing // _count(node, names[level:]))
        order = _declaration(schema, parent).type.order
        siblings = [c for c in parent.children if c.name == node.name]
        if len(siblings) + copies <= sum(p.hi for p in order if p.name == node.name):
            text = data[node.start:node.end].decode("utf-8") * copies
            at = siblings[-1].end
            return Edit("repeat", target(context, names[:level]), copies, at, at, text, text)
    raise _Cannot("the maximum occurrence")


def _plan_anywhere(data, root, steps, m, schema, namespaces):
    """The Edit for a test path that starts with `//`: the path is inserted below the first element of the seed,
    in document order, whose type can hold its first step (for `//@a`, that allows the attribute)."""
    if m:
        raise _Cannot("a count of a // path")
    attribute = steps[-1][1] if steps[-1][0] == "attribute" else None
    names = [n for k, n in steps if k == "child"]
    nodes = list(_walk(root))
    if not names:
        if any(attribute in n.attributes for n in nodes):
            raise _Cannot("the seed holds the attribute")

        def holds(node):
            try:
                return attribute in _declaration(schema, node).type.attribute_types
            except _Cannot:
                return False
    else:
        if attribute is None and any(_count(n, names) for n in nodes):
            raise _Cannot("the seed holds the path")

        def holds(node):
            return _can_hold(schema, node, names[0])
    holder = next((n for n in nodes if holds(n)), None)
    if holder is None:
        raise _Cannot("no seed element can hold the path")
    return _plan(data, holder, steps, m, schema, namespaces)


# --- absence family

ABSENCE_PATH = r"[\w:]+(?:/[\w:]+)*"
ABSENCE_OPERAND = re.compile(
    r"exists\(\s*({p})\s*\)|({p})|({p})\s*\[\s*boolean\(\s*normalize-space\(\s*\.\s*\)\s*\)\s*\]"
    r"|normalize-space\(\s*({p})\s*\)\s*!=\s*''".format(p=ABSENCE_PATH))


ATTRIBUTE_OPERAND = re.compile(r"exists\(\s*((?:{p}/)?@[\w:.-]+)\s*\)|((?:{p}/)?@[\w:.-]+)".format(p=ABSENCE_PATH))


def _absence(occurrence, cache):
    """([path of expanded names], text, attribute) of an assert that holds while one of the relative child paths
    is present (`P`, `exists(P)`, `P[boolean(normalize-space(.))]`, `normalize-space(P) != ''`, joined by `or`),
    or while the attribute `P/@a` is (`@a`, `(@a)`, `exists(@a)`, `P/@a`, alone), None for any other test.
    `text` is true when every operand tests the text, so that emptying a path violates it too."""
    key = ("absence", id(occurrence))
    if key not in cache:
        test = " ".join(occurrence.test.split())
        while test.startswith("(") and test.endswith(")") and _closes_last(test):
            test = test[1:-1].strip()
        found = []
        for operand in re.split(r"\s+or\s+", test) if occurrence.kind == "assert" else []:
            operand = operand.strip()
            m = ABSENCE_OPERAND.fullmatch(operand)
            if m:
                path = next(g for g in m.groups() if g)
                found.append((tuple(_name(step, occurrence.namespaces) for step in path.split("/")), m.lastindex > 2, None))
                continue
            m = ATTRIBUTE_OPERAND.fullmatch(operand)
            if not m:
                found = []
                break
            *steps, attribute = next(g for g in m.groups() if g).split("/")
            found.append((tuple(_name(step, occurrence.namespaces) for step in steps), False,
                          _name(attribute[1:], occurrence.namespaces)))
        if len(found) > 1 and any(attribute for _, _, attribute in found):
            found = []
        cache[key] = ([path for path, _, _ in found], all(text for _, text, _ in found), found[0][2]) if found else None
    return cache[key]


def _closes_last(text):
    """Whether the opening bracket at the start of text closes at its end."""
    depth = 0
    for i, c in enumerate(text):
        depth += {"(": 1, ")": -1}.get(c, 0)
        if depth == 0:
            return i == len(text) - 1
    return False


def _blankable(simple):
    return (not simple.facets.get("enumeration") and simple.base not in NUMERIC and simple.base not in BUILTIN_VALUES
            and _admits(simple.facets, ""))


def _remove(data, context, paths, text, schema):
    """The Edit that makes every path absent below the context element: its instances deleted when the content
    model allows, else the one text emptied when `text` and the type admits ''."""
    found = []
    for steps in paths:
        level = [context]
        for name in steps:
            level = [c for n in level for c in n.children if c.name == name]
        found += level
    nodes = sorted(set(found), key=lambda n: n.start)
    if not nodes:
        raise _Cannot("the seed lacks the path")
    parent = nodes[0].parent
    first = parent.children.index(nodes[0])
    if parent.children[first:first + len(nodes)] != nodes or any(data[a.end:b.start].strip() for a, b in zip(nodes, nodes[1:])):
        raise _Cannot("an absence that needs several edits")
    target = "/".join(_render(n) for n in _path(nodes[0]))
    order = _declaration(schema, parent).type.order
    removed = collections.Counter(n.name for n in nodes)
    if all(sum(c.name == name for c in parent.children) - n >= sum(p.lo for p in order if p.name == name and _wanted(p, {}))
           for name, n in removed.items()):
        end = nodes[-1].end
        return Edit("delete", target, len(nodes), nodes[0].start, end, "", None, "absence", data[nodes[0].start:end].decode("utf-8"))
    if text and len(nodes) == 1:
        simple = _declaration(schema, nodes[0]).type.simple
        where = _value_span(data, nodes[0], None)
        if simple is not None and where is not None and _blankable(simple):
            return Edit("blank", target, 1, where[0], where[1], "", "", "absence", data[where[0]:where[1]].decode("utf-8"))
    raise _Cannot("the schema requires the value")


def _remove_attribute(data, context, steps, attribute, schema):
    """The Edit that deletes the attribute of the first element at the steps below the context that holds it,
    when the schema declares it optional."""
    if attribute[0] is not None:
        raise _Cannot("a namespaced attribute")
    holder = next((n for n in _locate(context, steps) if attribute in n.attributes), None)
    if holder is None:
        raise _Cannot("the seed lacks the attribute")
    if _declaration(schema, holder).type.attributes.get(attribute) != "optional":
        raise _Cannot("the schema requires the attribute")
    found = next((m for m in ATTRIBUTE.finditer(data, holder.start, holder.opened) if m.group(1) == attribute[1].encode()), None)
    if found is None:
        raise _Cannot("an attribute the seed spells in a form that is not edited")
    target = "/".join(_render(n) for n in _path(holder)) + "/@" + attribute[1]
    return Edit("delete", target, 1, found.start(), found.end(), "", None, "absence", data[found.start():found.end()].decode("utf-8").strip())


def _plan_absence(data, root, occurrence, absence, schema, cache, key):
    """The first Edit that removes the path below one of the context elements, in document order."""
    first = None
    for context in _context(root, occurrence, cache, key, data, every=True):
        try:
            if absence[2] is not None:
                return _remove_attribute(data, context, absence[0][0], absence[2], schema)
            return _remove(data, context, absence[0], absence[1], schema)
        except _Cannot as e:
            first = first or e
    raise first or _Cannot(NO_CONTEXT)


# --- guarded presence

GUARD_TOKEN = re.compile(
    r"\s*(?:(?P<open>\()|(?P<close>\))|(?P<word>and|or)(?![\w:.-])|(?P<axis>(?:self|ancestor)::[\w.-]+(?::[\w.-]+)?)"
    r"|(?P<value>{p}\s*=\s*(?:'[^']*'|\"[^\"]*\")))".format(p=ABSENCE_PATH))
GUARDED = re.compile(r"not\(\s*({p})\s*\)\s+or\s+(.+)".format(p=ABSENCE_PATH))


def _guard(text, namespaces):
    """The tree of a guard of `self::N`, `ancestor::N` and `path = 'literal'` joined by and, or and parentheses:
    ('or' | 'and', left, right), ('self' | 'ancestor', expanded name) or ('value', predicate text)."""
    tokens, at = [], 0
    while text[at:].strip():
        m = GUARD_TOKEN.match(text, at)
        if not m:
            raise _Cannot("a guard outside self::, ancestor:: and a literal comparison")
        tokens.append((m.lastgroup, m.group(m.lastgroup)))
        at = m.end()
    place = 0

    def take(kind, word=None):
        nonlocal place
        if place < len(tokens) and tokens[place][0] == kind and word in (None, tokens[place][1]):
            place += 1
            return tokens[place - 1]
        return None

    def atom():
        if take("open"):
            inner = expression()
            if not take("close"):
                raise _Cannot("a guard outside self::, ancestor:: and a literal comparison")
            return inner
        for kind in ("axis", "value"):
            token = take(kind)
            if token and kind == "axis":
                axis, _, name = token[1].partition("::")
                return (axis, _name(name, namespaces))
            if token:
                for step in re.split(r"\s*=", token[1])[0].split("/"):
                    _name(step, namespaces)
                return ("value", token[1])
        raise _Cannot("a guard outside self::, ancestor:: and a literal comparison")

    def chain(word, operand):
        left = operand()
        while take("word", word):
            left = (word, left, operand())
        return left

    def conjunction():
        return chain("and", atom)

    def expression():
        return chain("or", conjunction)

    tree = expression()
    if place != len(tokens):
        raise _Cannot("a guard outside self::, ancestor:: and a literal comparison")
    return tree


def _guarded(occurrence, cache):
    """(steps of P, guard tree) of an assert `not(P) or G`, which fails when P is present where G is false, None
    for any other test."""
    key = ("guarded", id(occurrence))
    if key not in cache:
        m = GUARDED.fullmatch(" ".join(occurrence.test.split())) if occurrence.kind == "assert" else None
        try:
            cache[key] = ((tuple(("child", _name(s, occurrence.namespaces)) for s in m.group(1).split("/")),
                           _guard(m.group(2), occurrence.namespaces)) if m else None)
        except _Cannot:
            cache[key] = None
    return cache[key]


def _guard_holds(tree, node, data, namespaces):
    kind = tree[0]
    if kind in ("and", "or"):
        return (all if kind == "and" else any)(_guard_holds(t, node, data, namespaces) for t in tree[1:])
    if kind == "self":
        return node.name == tree[1]
    if kind == "ancestor":
        above = []
        while node.parent is not None:
            node = node.parent
            above.append(node.name)
        return tree[1] in above
    return _holds(node, tree[1], data, namespaces)


def _plan_guarded(data, root, occurrence, guarded, schema, cache, key):
    """The Edit that inserts P below the first element of the context where the guard is false in the seed."""
    steps, guard = guarded
    first = None
    for context in _context(root, occurrence, cache, key, data, every=True):
        if _guard_holds(guard, context, data, occurrence.namespaces):
            first = first or _Cannot("the guard holds for every element of the context")
            continue
        try:
            return _plan(data, context, steps, 0, schema, occurrence.namespaces)
        except _Cannot as e:
            first = e if first is None or str(first).startswith("the guard") else first
    raise first or _Cannot(NO_CONTEXT)


# --- a context element the seed lacks

def _synthesize(data, root, name, occurrence, schema, plan_on, cache):
    """The Edit that inserts the context element the seed lacks (its required content only, placeholder values)
    below the deepest seed element of the context path that can hold it, with the change `plan_on` makes inside
    it: one insertion whose text holds both. The context is one path of child steps without predicates."""
    patterns = _patterns(occurrence, cache, False)
    if len(patterns) != 1:
        raise _Cannot("a context of several alternatives")
    absolute, steps = patterns[0]
    names = [n for _, n, _ in steps]
    if any(d for d, _, _ in steps[1:]) or any("*" in n for n in names):
        raise _Cannot("a context with a wildcard or // below its first step")
    if absolute and not steps[0][0]:
        if root.name != names[0]:
            raise _Cannot("the root of the seed is not the root of the context")
        anchor, at = root, 1
        while at < len(names):
            below = next((c for c in anchor.children if c.name == names[at]), None)
            if below is None:
                break
            anchor, at = below, at + 1
        names = names[at:]
    else:
        anchor = next((n for n in _walk(root) if _can_hold(schema, n, names[0])), None)
        if anchor is None:
            raise _Cannot("no seed element can hold the context")
    if not names:
        raise _Cannot(NO_CONTEXT)
    outer = _plan(data, anchor, tuple(("child", n) for n in names), 0, schema, occurrence.namespaces)
    changed = data[:outer.start] + outer.text.encode("utf-8") + data[outer.end:]
    try:
        tree = _tree(changed)
    except _Skip as e:
        raise _Cannot("the synthesized context does not parse: %s" % e) from None
    absence = _absence(occurrence, cache)
    if absence:
        # an assert that holds while a child or attribute is present is already false on the minimal element
        paths, _, attribute = absence
        made = _context(tree, occurrence, {}, ("synthesized",), changed, every=True)
        if attribute is None:
            fires = not any(_count(c, path) for c in made for path in paths)
        else:
            fires = not any(attribute in h.attributes for c in made for h in _locate(c, paths[0]))
        if fires:
            return outer
    inner = plan_on(changed, tree, "%s#%s" % (name, outer.target), occurrence, schema)
    text = outer.text.encode("utf-8")
    low, high = outer.start, outer.start + len(text)
    if not low <= inner.start <= inner.end <= high:
        raise _Cannot("an edit outside the synthesized context")
    both = text[:inner.start - low] + inner.text.encode("utf-8") + text[inner.end - low:]
    lead = text.index(outer.new.encode("utf-8"))
    tail = len(text) - lead - len(outer.new.encode("utf-8"))
    return Edit("insert", outer.target, outer.copies, outer.start, outer.end, both.decode("utf-8"),
                both[lead:len(both) - tail].decode("utf-8"))


# --- value families

LIST = re.compile(r"contains\(\s*'( [^']*)'\s*,\s*concat\(\s*' '\s*,\s*normalize-space\(\s*([^()\s]+)\s*\)\s*,\s*' '\s*\)\s*\)")
LITERALS = re.compile(r"\(*\s*(@[\w:]+|\.)\s*=\s*'[^']*'(\s+or\s+\1\s*=\s*'[^']*')+\s*\)*")
CODEDB = re.compile(r"\(*string-length\(\$(\w+)\)\s*=\s*0\s+or\s+document\('([^']+)'\)/codedb/cl\[@id=(\d+)\]"
                    r"/enumeration\[@value=\$\1\]\)*")
BOUND = re.compile(r"\(*string-length\(substring-after\(\s*([^,]+?)\s*,\s*'\.'\s*\)\)\s*<=\s*(\d+)\s*\)*")
LETTERS, DIGITS = "QZXWVU", "9876543210"
# `codes` of a "codelist" rule, `bound` (fraction digits allowed) of a "decimal" one; steps are expanded names or ".."
ValueRule = collections.namedtuple("ValueRule", "family steps attribute codes bound")


def _value_path(text, namespaces):
    """(steps, attribute) of a path of child steps, `..`, `.` and a final attribute; None for any other path."""
    steps, attribute = [], None
    for step in text.split("/"):
        step = re.sub(r"\[1\]$", "", step.strip())
        if attribute is not None or not step:
            return None
        if step == ".." or (step != "." and not step.startswith("@") and re.fullmatch(r"[\w:]+", step)):
            steps.append(step if step == ".." else _name(step, namespaces))
        elif step.startswith("@"):
            attribute = _name(step[1:], namespaces)
        elif step != ".":
            return None
    return tuple(steps), attribute


def _value_rule(occurrence, files, cache):
    """The ValueRule of an assert that tests a code list (a literal list, literal equalities or a code list file
    of the pack) or the fraction digits of an amount, None for any other test."""
    key = ("value", id(occurrence))
    if key not in cache:
        cache[key] = _read_value_rule(occurrence, files, cache) if occurrence.kind == "assert" else None
    return cache[key]


def _read_value_rule(occurrence, files, cache):
    test, namespaces = " ".join(occurrence.test.split()), occurrence.namespaces
    listed = LIST.findall(test)
    if listed and len({path for _, path in listed}) == 1:
        path = _value_path(listed[0][1], namespaces)
        return path and ValueRule("codelist", path[0], path[1], [c for text, _ in listed for c in text.split()], None)
    m = LITERALS.fullmatch(test)
    if m:
        path = _value_path(m.group(1), namespaces)
        return path and ValueRule("codelist", path[0], path[1], re.findall(r"=\s*'([^']*)'", test), None)
    m = CODEDB.fullmatch(test)
    if m:
        expression = dict(occurrence.lets).get(m.group(1))
        path = expression and _value_path(expression, namespaces)
        if not path:
            return None
        key = ("codes", id(files), occurrence.file, m.group(2), m.group(3))
        if key not in cache:
            cache[key] = rulefiles.read_codes(files, occurrence.file, m.group(2), m.group(3))
        return ValueRule("codelist", path[0], path[1], cache[key], None)
    m = BOUND.fullmatch(test)
    path = m and _value_path(m.group(1), namespaces)
    return path and ValueRule("decimal", path[0], path[1], None, int(m.group(2)))


def _simple_at(decl, names, attribute):
    """The Simple value of the element below decl at the child names, or of its attribute."""
    for name in names:
        decl = next((p.decl for p in decl.type.order if p.name == name), None)
        if decl is None:
            raise _Cannot("an element the schema does not allow here")
    simple = decl.type.attribute_types.get(attribute) if attribute else decl.type.simple
    if simple is None:
        raise _Cannot("an attribute the schema does not allow here" if attribute else "an element that holds no text")
    return simple


def _code(codes, simple):
    """A value outside `codes`, shaped like them (digits for a list of digits, else letters, at the most common
    length first), that the facets of `simple` allow."""
    if not codes:
        raise _Cannot("a code list without codes")
    counts = collections.Counter(len(c) for c in codes)
    lengths = sorted(counts, key=lambda n: (-counts[n], n)) + [n for n in range(1, 5) if n not in counts]
    alphabet = DIGITS if all(c.isdigit() for c in codes) else LETTERS
    for value in simple.facets.get("enumeration") or [c * n for n in lengths for c in alphabet] + list(FALLBACK_VALUES):
        if value not in codes and _admits(simple.facets, value) and (simple.base not in NUMERIC or DECIMAL.fullmatch(value)):
            return value
    raise _Cannot("the schema allows no code outside the list")


def _longer(old, bound, simple):
    """`old` (None for an absent amount) with one fraction digit more than `bound` allows, by zeros."""
    if old is not None and not DECIMAL.fullmatch(old):
        raise _Cannot("a value that is no decimal")
    whole, _, fraction = ("0" if old is None else old).partition(".")
    value = "%s.%s" % (whole, fraction.ljust(bound + 1, "0"))
    if value == old or not _admits(simple.facets, value):
        raise _Cannot("a value the schema facets refuse")
    return value


def _written(rule, old, simple):
    """The text that replaces `old`, or is inserted when `old` is None."""
    return _code(rule.codes, simple) if rule.family == "codelist" else _longer(old, rule.bound, simple)


def _locate(node, steps):
    found = [node]
    for step in steps:
        if step == "..":
            found = [n.parent for n in found if n.parent is not None]
        else:
            found = [c for n in found for c in n.children if c.name == step]
    return found


def _lead(pattern, rule, namespaces):
    """The element names of a context pattern that carries no predicate, or only [@a] on the rule's own value attribute."""
    *upper, last = pattern
    own = len(last[2]) == 1 and rule.attribute is not None and not rule.steps and PREDICATE_ATTRIBUTE.fullmatch(last[2][0])
    if any(p for _, _, p in upper) or (last[2] and not (own and _name(own.group(1), namespaces) == rule.attribute)):
        raise _Cannot("a context with a predicate")
    if any(d for d, _, _ in pattern):
        raise _Cannot("a context with //")
    if any("*" in name for _, name, _ in pattern):
        raise _Cannot("a name test with a wildcard")
    return [name for _, name, _ in pattern]


def _can_hold(schema, node, name):
    try:
        return any(p.name == name for p in _declaration(schema, node).type.order)
    except _Cannot:
        return False


def _plan_value(data, root, occurrence, rule, schema, cache, key):
    """The Edit that gives the value of the rule an out-of-list code, or one fraction digit too many: in place
    in the first context element that holds it, else inserted below the first context element, else inserted
    with its context elements."""
    attribute = rule.attribute
    if attribute is not None and attribute[0] is not None:
        raise _Cannot("a namespaced attribute")
    contexts = _context(root, occurrence, cache, key, data, every=True)
    for context in contexts:
        for holder in _locate(context, rule.steps):
            where = _value_span(data, holder, attribute[1] if attribute else None)
            if where is None:
                continue
            try:
                old = data[where[0]:where[1]].decode("utf-8")
            except UnicodeDecodeError:
                continue
            new = _written(rule, old, _simple_at(_declaration(schema, holder), (), attribute))
            if new != old:
                target = "/".join(_render(n) for n in _path(holder)) + ("/@" + attribute[1] if attribute else "")
                return Edit("replace", target, 1, where[0], where[1], new, new, rule.family, old)
    if ".." in rule.steps:
        raise _Cannot("a value path with a parent step")
    names = list(rule.steps)
    tail = [("child", n) for n in names] + ([("attribute", attribute)] if attribute else [])

    def insert(anchor, lead):
        if not lead and not tail:
            raise _Cannot("the context element holds no value")
        new = _written(rule, None, _simple_at(_declaration(schema, anchor), lead + names, attribute))
        edit = _plan(data, anchor, [("child", n) for n in lead] + tail, 0, schema, occurrence.namespaces, new)
        return edit._replace(operator="insert", family=rule.family)

    if contexts:
        return insert(contexts[0], [])
    first = None
    for absolute, pattern in _patterns(occurrence, cache, True):
        try:
            lead = _lead(pattern, rule, occurrence.namespaces)
            if absolute:
                if lead[0] != root.name:
                    raise _Cannot("a context of another document element")
                return insert(root, lead[1:])
            anchor = next((n for n in _walk(root) if _can_hold(schema, n, lead[0])), None)
            if anchor is None:
                raise _Cannot("no seed element can hold the context")
            return insert(anchor, lead)
        except _Cannot as e:
            first = first or e
    raise first


# --- perturb family

LEAF = re.compile(r"(?<![\w:$@./'\"-])((?:\.\./)*(?:[\w.-]+:)?[A-Za-z_][\w.-]*(?:/(?:[\w.-]+:)?[A-Za-z_][\w.-]*)*(?:/@[\w:.-]+)?|@[\w:.-]+)(?![\w:(/\[.-])")
KEYWORDS = {"and", "or", "not", "div", "mod", "idiv", "true", "false", "if", "then", "else", "for", "in", "return", "some",
            "every", "satisfies", "to", "eq", "ne", "lt", "le", "gt", "ge"}
# How many seeds of a scenario a rule without a planned edit tries for its perturbation.
PERTURB_SEEDS = 12


def _leaves(occurrence):
    """The relative paths and attributes of the test, in reading order."""
    test = re.sub(r"""'[^']*'|"[^"]*\"""", "''", " ".join(occurrence.test.split()))
    found = []
    for m in LEAF.finditer(test):
        if m.group(1) not in KEYWORDS and m.group(1) not in found:
            found.append(m.group(1))
    return found


def _perturbed(old, simple):
    """`old` changed by one step that the facets of `simple` admit: the next enumerated value, the last digit of
    a number, the next day of a date, else the first letter or last digit of a text."""
    facets = simple.facets
    if facets.get("enumeration"):
        values = facets["enumeration"]
        others = [v for v in values if v != old]
        if not others:
            raise _Cannot("a value the schema fixes")
        return values[(values.index(old) + 1) % len(values)] if old in values else others[0]
    candidates = []
    if simple.base in NUMERIC and DECIMAL.fullmatch(old):
        candidates.append(old[:-1] + str((int(old[-1]) + 1) % 10))
    elif simple.base == "date" and re.fullmatch(r"\d{4}-\d\d-\d\d", old):
        year, month, day = (int(part) for part in old.split("-"))
        if 1 <= month <= 12 and 1 <= day <= calendar.monthrange(year, month)[1]:
            if day < calendar.monthrange(year, month)[1]:
                day += 1
            else:
                year, month, day = (year + 1, 1, 1) if month == 12 else (year, month + 1, 1)
            candidates.append("%04d-%02d-%02d" % (year, month, day))
    else:
        for i, c in enumerate(old):
            if c.isalpha():
                candidates.append(old[:i] + ("Q" if c != "Q" else "Z") + old[i + 1:])
                break
        if old[-1:].isdigit():
            candidates.append(old[:-1] + str((int(old[-1]) + 1) % 10))
    for value in candidates:
        if value != old and _admits(facets, value):
            return value
    raise _Cannot("no value of the type differs by one change")


def _perturb_at(data, context, steps, holder, attribute, schema):
    """The Edit of one value: deleted when the content model allows, else changed by one step."""
    if attribute is not None or steps:
        try:
            edit = (_remove_attribute(data, context, steps, attribute, schema) if attribute
                    else _remove(data, context, [steps], False, schema)) if ".." not in steps else None
        except _Cannot:
            edit = None
        if edit is not None:
            return edit._replace(family="perturb")
    where = _value_span(data, holder, attribute[1] if attribute else None)
    if where is None:
        raise _Cannot("a value that is not plain text")
    try:
        old = data[where[0]:where[1]].decode("utf-8")
    except UnicodeDecodeError:
        raise _Cannot("a value that is not UTF-8") from None
    new = _perturbed(old, _simple_at(_declaration(schema, holder), (), attribute))
    target = "/".join(_render(n) for n in _path(holder)) + ("/@" + attribute[1] if attribute else "")
    return Edit("replace", target, 1, where[0], where[1], new, new, "perturb", old)


def _plan_perturb(data, root, occurrence, schema, cache, key):
    """The Edit at the first value the test reads that the seed holds below a context element."""
    contexts = _context(root, occurrence, cache, key, data, every=True)
    first = None if contexts else _Cannot(NO_CONTEXT)
    for leaf in _leaves(occurrence):
        try:
            path = _value_path(leaf, occurrence.namespaces)
        except _Cannot as e:
            first = first or e
            continue
        if path is None or (path[1] is not None and path[1][0] is not None):
            continue
        for context in contexts:
            for holder in _locate(context, path[0]):
                try:
                    return _perturb_at(data, context, path[0], holder, path[1], schema)
                except _Cannot as e:
                    first = first or e
    raise first or _Cannot("the test reads no value the seed holds")


# --- which seed a scenario judges

def _judge(pack, scenario):
    """(root name, path of names below the root, literals): the text at the path of a document of the root
    must be one of the literals."""
    m = MATCH.fullmatch(" ".join((scenario.match or "").split()))
    if not m:
        raise RecordError("%s: the match of scenario %r is not an exists() test of a text under a root element"
                          % (pack, scenario.name))
    path = [p for p in (m.group(2) + "/" + (m.group(3) or "")).split("/") if p]
    return (_name(m.group(1), scenario.namespaces), tuple(_name(p, scenario.namespaces) for p in path),
            tuple(re.findall(r"'([^']*)'", m.group(4))))


def _judges(judge, root, data):
    name, path, literals = judge
    if root.name != name:
        return False
    node = root
    for step in path:
        node = next((c for c in node.children if c.name == step), None)
        if node is None:
            return False
    return _text(data, node) in literals


def _family(pack):
    """The pack family of a pack version name: the name up to the first `-<digit>`."""
    return re.match(r".*?(?=-\d|$)", pack).group()


def derive_rules(seeds, packs, blind=False):
    """([Mutant] sorted by key, Counter of reason -> (pack, syntax, rule) left without a mutant, {(pack, syntax,
    rule): (reason, target of its perturb mutant or None)} for each of them). With `blind` a rule left without a
    mutant gets one perturb mutant per (pack family, syntax, rule), naming the rule and claiming none. Per requirement,
    in pack-name, scenario and file order: a mutant already made for the (syntax, rule) with the same edit,
    whose seed a scenario of the pack judges, claims it; otherwise the first seed by key that the first scenario
    stating the rule judges and that takes the edit supplies a new one. A rule that tests a code list or the
    fraction digits of an amount is edited at its value (family codelist or decimal), any other by inserting
    what it forbids (family structure)."""
    seeds = sorted(seeds, key=lambda s: s.key)
    trees, made, skips, why, perturbed = {}, {}, collections.Counter(), {}, {}

    def root_of(seed):
        if seed.key not in trees:
            trees[seed.key] = _tree(seed.data)
        return trees[seed.key]

    for pack, files in sorted(packs, key=lambda p: p[0]):
        schemas, occurrences, requirements = {}, {}, {}
        # keyed by object ids of this pack's occurrences, so never shared with another pack
        contexts, shapes_cache = {}, {}
        scenarios = rulefiles.read_scenarios(files)
        judges = {s.name: _judge(pack, s) for s in scenarios}
        for scenario in scenarios:
            for path in scenario.rule_files:
                if path not in occurrences:
                    occurrences[path] = rulefiles.read_occurrences(files, path)
                for occurrence in occurrences[path]:
                    requirements.setdefault((scenario.syntax, occurrence.id), []).append((scenario, occurrence))

        def plan_on(data, root, name, occurrence, schema):
            key = (name, occurrence.context, id(occurrence.namespaces))
            rule = _value_rule(occurrence, files, shapes_cache)
            if rule:
                return _plan_value(data, root, occurrence, rule, schema, contexts, key)
            absence = _absence(occurrence, shapes_cache)
            if absence:
                return _plan_absence(data, root, occurrence, absence, schema, contexts, key)
            guarded = _guarded(occurrence, shapes_cache)
            if guarded:
                return _plan_guarded(data, root, occurrence, guarded, schema, contexts, key)
            # a context with a predicate or a name test wildcard is evaluated on the seed, any of its elements may take the edit
            wide = re.search(r"[\[*]", occurrence.context)
            found = (_context(root, occurrence, contexts, key, data, every=True) if wide
                     else [_context(root, occurrence, contexts, key)])
            shapes = _shapes(occurrence, shapes_cache)
            first = None if found else _Cannot(NO_CONTEXT)
            for context in found:
                for steps, m, anywhere in shapes:
                    try:
                        if anywhere:
                            return _plan_anywhere(data, root, steps, m, schema, occurrence.namespaces)
                        return _plan(data, context, steps, m, schema, occurrence.namespaces)
                    except _Cannot as e:
                        first = first or e
            raise first

        def schema_of(scenario):
            if scenario.schema not in schemas:
                schemas[scenario.schema] = rulefiles.Schema(files, scenario.schema)
            return schemas[scenario.schema]

        def plan(seed, scenario, occurrence, synthesize=False):
            """The Edit of the rule on the seed; with `synthesize` a seed that lacks the context element gets one."""
            schema = schema_of(scenario)
            try:
                return plan_on(seed.data, root_of(seed), seed.key, occurrence, schema)
            except _Cannot as e:
                if not synthesize or str(e) != NO_CONTEXT:
                    raise
                return _synthesize(seed.data, root_of(seed), seed.key, occurrence, schema, plan_on, shapes_cache)

        def perturb(seed, scenario, occurrence):
            key = (seed.key, occurrence.context, id(occurrence.namespaces))
            return _plan_perturb(seed.data, root_of(seed), occurrence, schema_of(scenario), contexts, key)

        def leaves(seed, edit, scenario):
            """Whether the edited seed is no longer judged by the scenario."""
            data = seed.data[:edit.start] + edit.text.encode("utf-8") + seed.data[edit.end:]
            try:
                return not _judges(judges[scenario.name], _tree(data), data)
            except _Skip:
                return False

        for (syntax, rule), stated in requirements.items():
            held, reason, done = made.setdefault((syntax, rule), []), None, False
            for scenario, occurrence in stated:
                for entry in held:
                    if _judges(judges[scenario.name], root_of(entry["seed"]), entry["seed"].data):
                        try:
                            edit = plan(entry["seed"], scenario, occurrence)
                            same = _claim(edit) == _claim(entry["edit"]) and not leaves(entry["seed"], edit, scenario)
                        except _Cannot:
                            same = False
                        if same:
                            entry["claims"].add((pack, syntax))
                            done = True
                            break
                if done:
                    break
            lacking = []
            for scenario, occurrence in ([] if done else stated):
                judged = [s for s in seeds if _judges(judges[scenario.name], root_of(s), s.data)]
                reason = reason or ("no seed is judged by the scenario" if not judged else None)
                for seed in judged:
                    try:
                        edit = plan(seed, scenario, occurrence)
                    except _Cannot as e:
                        reason = reason or str(e)
                        if str(e) == NO_CONTEXT:
                            lacking.append((seed, scenario, occurrence))
                        continue
                    if leaves(seed, edit, scenario):
                        reason = reason or "the edit takes the document out of the scenario"
                        continue
                    held.append({"seed": seed, "edit": edit, "claims": {(pack, syntax)}, "rule": rule})
                    done = True
                    break
                if done:
                    break
            # only now, so that no seed that has the context element loses its mutant to one that lacks it
            synthesized = None
            for seed, scenario, occurrence in ([] if done else lacking):
                try:
                    edit = plan(seed, scenario, occurrence, True)
                except _Cannot as e:
                    synthesized = synthesized or str(e)
                    continue
                if leaves(seed, edit, scenario):
                    synthesized = synthesized or "the edit takes the document out of the scenario"
                    continue
                held.append({"seed": seed, "edit": edit, "claims": {(pack, syntax)}, "rule": rule})
                done = True
                break
            if not done and reason == NO_CONTEXT and synthesized:
                reason = synthesized
            if not done:
                reason = reason or "a test that no insertion makes fire"
                skips[reason] += 1
                tag = (_family(pack), syntax, rule)
                if blind and tag not in perturbed:
                    for scenario, occurrence in stated:
                        judged = [s for s in seeds if _judges(judges[scenario.name], root_of(s), s.data)]
                        for seed in judged[:PERTURB_SEEDS]:
                            try:
                                edit = perturb(seed, scenario, occurrence)
                            except _Cannot:
                                continue
                            if not leaves(seed, edit, scenario):
                                held.append({"seed": seed, "edit": edit, "claims": set(), "rule": rule, "tag": tag[0]})
                                perturbed[tag] = edit.target
                                break
                        if tag in perturbed:
                            break
                why[(pack, syntax, rule)] = (reason, perturbed.get(tag))
    entries = sorted((e for held in made.values() for e in held),
                     key=lambda e: (e["seed"].key, e["edit"].family, e["edit"].operator, e["rule"], sorted(e["claims"])))
    keys = {}
    for entry in entries:
        seed, edit = entry["seed"], entry["edit"]
        data = seed.data[:edit.start] + edit.text.encode("utf-8") + seed.data[edit.end:]
        try:
            _tree(data)
        except _Skip as e:
            raise RecordError("%s: %s %s: the mutant does not parse: %s" % (seed.key, edit.family, entry["rule"], e)) from None
        safe = lambda text: re.sub(r"[^\w.+-]", "_", text)
        base = "mutants-%s/%s/%s.%s.%s.xml" % (seed.reference, seed.key, edit.family, edit.operator, safe(entry["rule"]))
        twin = keys.get(base)
        if twin is not None and twin["data"] == data:
            twin["claims"] |= entry["claims"]
            continue
        key = base if twin is None else "%s.%s.xml" % (base[:-4], safe(entry.get("tag") or sorted(entry["claims"])[0][0]))
        if key in keys:
            raise RecordError("%s: two %s mutants of rule %s share a key" % (seed.key, edit.family, entry["rule"]))
        keys[key] = dict(entry, data=data, claims=set(entry["claims"]))
    return [Mutant(saxon.check_key(key), e["seed"].key, e["seed"].syntax, e["edit"].family, e["edit"].operator, e["edit"].target,
                   e["edit"].old, e["edit"].new, e["data"], e["rule"], tuple(sorted(e["claims"])))
            for key, e in sorted(keys.items())], skips, why


def _claim(edit):
    """What two edits share when one mutant serves both packs: the same edit of the same path with the same
    text (two schemas may need other content, two lists may lead to different codes)."""
    return (edit.family, edit.operator, edit.target, edit.copies, edit.new)


# --- output ------------------------------------------------------------------------


def write(out, mutants):
    """Replace the tree at out by one holding the mutants and index.json; a failure leaves out as it was."""
    out = os.path.abspath(out)
    part = out + ".part"
    shutil.rmtree(part, ignore_errors=True)
    try:
        for reference in OUTPUTS:
            os.makedirs(os.path.join(part, "mutants-" + reference))
        for m in mutants:
            path = os.path.join(part, m.key)
            os.makedirs(os.path.dirname(path), exist_ok=True)
            with open(path, "wb") as f:
                f.write(m.data)
        index = [{"key": m.key, "seed": m.seed, "syntax": m.syntax, "family": m.family, "operator": m.operator,
                  "target": m.target, "old": m.old, "new": m.new, "rule": m.rule,
                  "claims": [list(c) for c in m.claims]} for m in mutants]
        with open(os.path.join(part, "index.json"), "wb") as f:
            f.write((json.dumps(index, indent=2, sort_keys=True, ensure_ascii=False) + "\n").encode("utf-8"))
        saxon.publish(os.path.dirname(out), os.path.basename(out), part)
    except BaseException:
        shutil.rmtree(part, ignore_errors=True)
        raise


def read_packs(root):
    """[(name, files)] of the embedded packs and those loaded from the corpus."""
    return list(unreachable.embedded_packs()) + list(unreachable.loaded_packs(root))


def run(root, manifest, out, manifest_sha256):
    """Write the mutants of every seed of the corpus below out; returns a Report."""
    seeds, skipped = find_seeds(root, manifest, manifest_sha256)
    rules, skips, reasons = derive_rules(seeds, read_packs(root), blind=True)
    mutants = sorted(derive(seeds) + rules, key=lambda m: m.key)
    if out is not None:
        os.makedirs(os.path.dirname(os.path.abspath(out)), exist_ok=True)
        write(out, mutants)
    return Report(seeds, skipped, mutants, skips, reasons)


def unfired(rows, report):
    """[{pack, syntax, rule, reason}] sorted, one per row of `rows` ((pack, syntax, rule) that no finding covers):
    the mutant that claims the rule, else what the planners found, with the perturb mutant that was tried."""
    claimed = {}
    for m in report.mutants:
        for pack, syntax in m.claims:
            claimed.setdefault((pack, syntax, m.rule), m)
    entries = []
    for row in sorted(set(rows)):
        if row in claimed:
            m = claimed[row]
            reason = "the %s mutant %s claims it and it does not fire" % (m.family, m.key)
        elif row in report.reasons:
            why, target = report.reasons[row]
            reason = ("the perturb mutant that edits %s does not fire it; the planners found: %s" % (target, why) if target
                      else "no mutant reaches it: %s" % why)
        else:
            raise RecordError("%s %s %s: no mutant claims it and no planner skipped it; the table is not of this corpus"
                              % row)
        entries.append({"pack": row[0], "syntax": row[1], "rule": row[2], "reason": reason})
    return entries


def read_rows(path):
    """The (pack, syntax, rule) rows of a tab-separated table."""
    with open(path, encoding="utf-8") as f:
        rows = [tuple(line.rstrip("\n").split("\t")) for line in f if line.strip()]
    if any(len(row) != 3 for row in rows):
        raise RecordError("%s: every row is pack, syntax and rule separated by tabs" % path)
    return rows


def refuse_out(root, out):
    """A reason when replacing out would remove more than an earlier mutant tree, else None."""
    real_out, real_root = os.path.realpath(out), os.path.realpath(root)
    if real_root == real_out or real_root.startswith(real_out + os.sep):
        return "the corpus"
    if os.path.lexists(out):
        if not os.path.isdir(out) or (os.listdir(out) and not os.path.isfile(os.path.join(out, "index.json"))):
            return "files that are not a mutant tree"
    return None


# --- command line ------------------------------------------------------------------


def summary(report):
    lines = ["seeds %d" % len(report.seeds)]
    for reference in OUTPUTS:
        mine = [s for s in report.seeds if s.reference == reference]
        made = sum(m.key.startswith("mutants-%s/" % reference) for m in report.mutants)
        lines.append("%s: %d seeds, %d groups, %d mutants" % (reference, len(mine), len({s.group for s in mine}), made))
    counts = collections.Counter((m.syntax, m.family) for m in report.mutants)
    lines += ["%s %s: %d" % (syntax, family, n) for (syntax, family), n in sorted(counts.items())]
    operators = collections.Counter((m.family, m.operator) for m in report.mutants if m.rule)
    lines += ["%s %s: %d" % (family, operator, n) for (family, operator), n in sorted(operators.items())]
    lines.append("rule claims: %d" % sum(len(m.claims) for m in report.mutants))
    lines += ["rule skipped, %s: %d" % (reason, n) for reason, n in sorted(report.skips.items())]
    lines.append("rule perturbed: %d of %d skipped" % (sum(bool(t) for _, t in report.reasons.values()), len(report.reasons)))
    return lines + ["mutants %d" % len(report.mutants)]


def main(argv):
    parser = argparse.ArgumentParser(prog="mutate.py", description="Write one-edit invalid variants of the "
                                     "reference-valid invoices of the corpus.")
    parser.add_argument("--corpus", help="fetched corpus (default: $NOTAR_CORPUS)")
    parser.add_argument("--out", help="output directory (default: <corpus>/mutants)")
    parser.add_argument("--unfired", metavar="TSV", help="write the unfired list for the rows of TSV, no mutants")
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
    out = None if args.unfired else args.out or os.path.join(root, "mutants")
    reason = refuse_out(root, out) if out else None
    if reason:
        print("usage: --out %s would replace %s" % (out, reason), file=sys.stderr)
        return 2
    try:
        report = run(root, fetch.load_manifest(fetch.MANIFEST), out, fetch.manifest_sha256())
        if args.unfired:
            entries = unfired(read_rows(args.unfired), report)
            with open(UNFIRED, "w", encoding="utf-8") as f:
                f.write(unreachable.render(entries))
            print("wrote %d entries to %s" % (len(entries), UNFIRED))
            return 0
    except (RecordError, OSError, ValueError) as e:
        print("error: %s" % e, file=sys.stderr)
        return 1
    for key, why in report.skipped:
        print("skipped %s: %s" % (key, why), file=sys.stderr)
    print("\n".join(summary(report)))
    return 0


# --- self-test ---------------------------------------------------------------

HEAD_DECLARATION = '<?xml version="1.0" encoding="UTF-8"?>\n'
UBL_BODY = """\
  <cbc:CustomizationID>urn:cen.eu:en16931:2017</cbc:CustomizationID>
  <cbc:ID>1</cbc:ID>
  <cbc:@TYPE@>380</cbc:@TYPE@>
  <cbc:DocumentCurrencyCode>@CUR@</cbc:DocumentCurrencyCode>
  <cac:AccountingSupplierParty>
    <cac:Party>
      <cbc:EndpointID schemeID="0088">4000001</cbc:EndpointID>
      <cac:PostalAddress><cac:Country><cbc:IdentificationCode>DE</cbc:IdentificationCode></cac:Country></cac:PostalAddress>
      <cac:PartyLegalEntity><cbc:RegistrationName>Seller</cbc:RegistrationName></cac:PartyLegalEntity>
    </cac:Party>
  </cac:AccountingSupplierParty>
  <cac:AccountingCustomerParty>
    <cac:Party>
      <cac:PostalAddress><cac:Country><cbc:IdentificationCode>FR</cbc:IdentificationCode></cac:Country></cac:PostalAddress>
      <cac:PartyLegalEntity><cbc:RegistrationName>Buyer</cbc:RegistrationName></cac:PartyLegalEntity>
    </cac:Party>
  </cac:AccountingCustomerParty>
  <cac:PaymentMeans><cbc:PaymentMeansCode>58</cbc:PaymentMeansCode></cac:PaymentMeans>
  <cac:TaxTotal>
    <cbc:TaxAmount currencyID="EUR">19.00</cbc:TaxAmount>
    <cac:TaxSubtotal>
      <cbc:TaxableAmount currencyID="EUR">100.00</cbc:TaxableAmount>
      <cbc:TaxAmount currencyID="EUR">19.00</cbc:TaxAmount>
      <cac:TaxCategory><cbc:ID>S</cbc:ID></cac:TaxCategory>
    </cac:TaxSubtotal>
  </cac:TaxTotal>
  <cac:LegalMonetaryTotal>
    <cbc:LineExtensionAmount currencyID="EUR">-5.00</cbc:LineExtensionAmount>
    <cbc:TaxExclusiveAmount currencyID="EUR">100.00</cbc:TaxExclusiveAmount>
    <cbc:TaxInclusiveAmount currencyID="EUR">119.00</cbc:TaxInclusiveAmount>@EXTRA@
    <cbc:PayableAmount currencyID="@CUR@">12</cbc:PayableAmount>
  </cac:LegalMonetaryTotal>
  <cac:@LINE@>
    <cbc:ID>1</cbc:ID>
    <cbc:@QTY@ unitCode="C62">1</cbc:@QTY@>
    <cbc:LineExtensionAmount currencyID="EUR">100.00</cbc:LineExtensionAmount>
    <cac:Item><cbc:Name>Thing</cbc:Name><cac:ClassifiedTaxCategory><cbc:ID>S</cbc:ID></cac:ClassifiedTaxCategory></cac:Item>
    <cac:Price><cbc:PriceAmount currencyID="EUR">100.00</cbc:PriceAmount></cac:Price>
  </cac:@LINE@>
"""
CII_BODY = """\
  <rsm:ExchangedDocumentContext>
    <ram:GuidelineSpecifiedDocumentContextParameter><ram:ID>urn:cen.eu:en16931:2017</ram:ID></ram:GuidelineSpecifiedDocumentContextParameter>
  </rsm:ExchangedDocumentContext>
  <rsm:ExchangedDocument><ram:ID>1</ram:ID><ram:TypeCode>380</ram:TypeCode></rsm:ExchangedDocument>
  <rsm:SupplyChainTradeTransaction>
    <ram:IncludedSupplyChainTradeLineItem>
      <ram:SpecifiedTradeProduct><ram:Name>Thing</ram:Name></ram:SpecifiedTradeProduct>
      <ram:SpecifiedLineTradeAgreement>
        <ram:NetPriceProductTradePrice><ram:ChargeAmount>100.00</ram:ChargeAmount></ram:NetPriceProductTradePrice>
      </ram:SpecifiedLineTradeAgreement>
      <ram:SpecifiedLineTradeDelivery><ram:BilledQuantity unitCode="C62">1</ram:BilledQuantity></ram:SpecifiedLineTradeDelivery>
      <ram:SpecifiedLineTradeSettlement>
        <ram:ApplicableTradeTax><ram:CategoryCode>S</ram:CategoryCode></ram:ApplicableTradeTax>
        <ram:SpecifiedTradeSettlementLineMonetarySummation><ram:LineTotalAmount>100.00</ram:LineTotalAmount></ram:SpecifiedTradeSettlementLineMonetarySummation>
      </ram:SpecifiedLineTradeSettlement>
    </ram:IncludedSupplyChainTradeLineItem>
    <ram:ApplicableHeaderTradeAgreement>
      <ram:SellerTradeParty>
        <ram:Name>Seller</ram:Name>
        <ram:PostalTradeAddress><ram:CountryID>DE</ram:CountryID></ram:PostalTradeAddress>
        <ram:URIUniversalCommunication><ram:URIID schemeID="EM">seller@example.org</ram:URIID></ram:URIUniversalCommunication>
      </ram:SellerTradeParty>
      <ram:BuyerTradeParty><ram:Name>Buyer</ram:Name><ram:PostalTradeAddress><ram:CountryID>FR</ram:CountryID></ram:PostalTradeAddress></ram:BuyerTradeParty>
    </ram:ApplicableHeaderTradeAgreement>
    <ram:ApplicableHeaderTradeDelivery/>
    <ram:ApplicableHeaderTradeSettlement>
      <ram:InvoiceCurrencyCode>EUR</ram:InvoiceCurrencyCode>
      <ram:SpecifiedTradeSettlementPaymentMeans><ram:TypeCode>58</ram:TypeCode></ram:SpecifiedTradeSettlementPaymentMeans>
      <ram:ApplicableTradeTax>
        <ram:CalculatedAmount>19.00</ram:CalculatedAmount>
        <ram:CategoryCode>S</ram:CategoryCode>
        <ram:BasisAmount>100.00</ram:BasisAmount>
      </ram:ApplicableTradeTax>
      <ram:SpecifiedTradeSettlementHeaderMonetarySummation>
        <ram:LineTotalAmount>-5.00</ram:LineTotalAmount>
        <ram:TaxBasisTotalAmount>100.00</ram:TaxBasisTotalAmount>
        <ram:GrandTotalAmount>119.00</ram:GrandTotalAmount>
        <ram:DuePayableAmount>12</ram:DuePayableAmount>
      </ram:SpecifiedTradeSettlementHeaderMonetarySummation>
    </ram:ApplicableHeaderTradeSettlement>
  </rsm:SupplyChainTradeTransaction>
"""


def _ubl(kind="Invoice", style="default", extra="", currency="EUR"):
    """(document text, text up to the end of the root start tag) of a small UBL invoice or credit note;
    style `prefixed` binds the root to `ubl` and the component namespaces to other prefixes."""
    namespace = saxon.UBL_NAMESPACES[0 if kind == "Invoice" else 1]
    line, quantity = ("InvoiceLine", "InvoicedQuantity") if kind == "Invoice" else ("CreditNoteLine", "CreditedQuantity")
    body = UBL_BODY
    for placeholder, value in (("@TYPE@", kind + "TypeCode"), ("@LINE@", line), ("@QTY@", quantity),
                               ("@CUR@", currency), ("@EXTRA@", extra)):
        body = body.replace(placeholder, value)
    if style == "prefixed":
        head = '<ubl:%s xmlns:ubl="%s" xmlns:agg="%s" xmlns:bas="%s">\n' % (kind, namespace, NS["cac"], NS["cbc"])
        body = body.replace("cac:", "agg:").replace("cbc:", "bas:")
        tail = "</ubl:%s>\n" % kind
    else:
        head = '<%s xmlns="%s" xmlns:cac="%s" xmlns:cbc="%s">\n' % (kind, namespace, NS["cac"], NS["cbc"])
        tail = "</%s>\n" % kind
    return HEAD_DECLARATION + head + body + tail, HEAD_DECLARATION + head


def _cii():
    head = '<rsm:CrossIndustryInvoice xmlns:rsm="%s" xmlns:ram="%s">\n' % (NS["rsm"], NS["ram"])
    return HEAD_DECLARATION + head + CII_BODY + "</rsm:CrossIndustryInvoice>\n", HEAD_DECLARATION + head


def _recording(root, reference, key, sha, verdict, findings=(), **extra):
    path = os.path.join(root, "expectations", reference, key + ".json")
    os.makedirs(os.path.dirname(path), exist_ok=True)
    findings = [{"rule": "R", "severity": s, "location": ""} for s in findings]
    document = dict({"format_version": "1.0", "reference": reference, "document": key, "manifest_sha256": sha,
                     "verdict": verdict, "findings": findings}, **extra)
    with open(path, "w", encoding="utf-8") as f:
        f.write(json.dumps(document, indent=2) + "\n")


def _fixture(tmp):
    """(corpus root, manifest file, SHA-256 of that file, seed keys, keys that are no seed, keys named as skipped):
    a test-corpus archive, a sample checkout and two Peppol releases, with recordings for all three references."""
    root = os.path.join(tmp, "corpus")
    os.makedirs(os.path.join(root, "kdocs"))
    plain, _ = _ubl()
    prefixed, _ = _ubl(style="prefixed", extra='\n    <cbc:PrepaidAmount currencyID="EUR">3.50</cbc:PrepaidAmount>')
    cii, _ = _cii()
    order = '<Order xmlns="urn:oasis:names:specification:ubl:schema:xsd:Order-2"/>'
    broken = plain.replace("</Invoice>", "</Other>")
    internal = plain.replace("<Invoice ", '<!DOCTYPE Invoice [<!ENTITY x "y">]>\n<Invoice ', 1)
    external = plain.replace("<Invoice ", '<!DOCTYPE Invoice SYSTEM "file:///etc/passwd">\n<Invoice ', 1)
    kosit = {"a-default.xml": plain, "b-prefixed.xml": prefixed, "c-cii.xml": cii, "reject.xml": plain,
             "error.xml": plain, "no-recording.xml": plain, "order.xml": order, "doctype-internal.xml": internal,
             "doctype-external.xml": external, "broken.xml": broken, "utf16.xml": plain.encode("utf-16")}
    archive = os.path.join(root, "kdocs", "kdocs.zip")
    saxon._zip(archive, kosit)
    entries = [{"id": "kdocs", "kind": "test corpus", "access": "direct", "url": "https://example.invalid/kdocs.zip",
                "sha256": saxon._sha(archive)}]
    entries.append(mustang._checkout(root, "samples", {
        "res/notice.xml": cii, "res/valid.xml": cii, "res/invalid.xml": cii,
        "res/order.xml": order, "res/other.xml": "<o/>"}, "sample corpus"))
    unrelated = {"rules/national-examples/n.xml": order, "rules/snippets/s.xml": order}
    old = phive._checkout(root, phive.OLD, dict(unrelated, **{"rules/examples/old.xml": plain,
                                                              "rules/unit-UBL-X/set.xml": phive._testset(order)}))
    fragment = _ubl()[0][len(HEAD_DECLARATION):]
    new = phive._checkout(root, phive.NEW, dict(unrelated, **{
        "rules/examples/inv.xml": plain, "rules/examples/fatal.xml": plain, "rules/examples/cn.xml": _ubl("CreditNote")[0],
        "rules/unit-UBL-X/set.xml": phive._testset(fragment)}))
    entries += [old, new]
    french = {"res/" + FNFE_EXAMPLES + "a.xml": cii, "res/" + FNFE_EXAMPLES + "n.txt": "x",
              "res/FNFE_RFE_INVOICE/Z.example/TEST/CII/BASIC/b.xml": cii, "res/" + FNFE_EXAMPLES.replace("/CII/", "/UBL/") + "u.xml": plain}
    entries.append(mustang._checkout(root, FNFE_ENTRY, french, "rule artefact"))
    manifest = os.path.join(tmp, "manifest.json")
    with open(manifest, "w", encoding="utf-8") as f:
        json.dump({"artefacts": entries, "references": [
            {"id": phive.REFERENCE_ID, "vesids": {phive.OLD: "2026.5", phive.NEW: "2026.11"}}]}, f)
    sha = fetch.manifest_sha256(manifest)
    k, m, p = "kdocs/", "samples/", phive.NEW + "/rules/"
    for name in ("a-default", "b-prefixed"):
        _recording(root, "kosit", k + name + ".xml", sha, "accept", ["warning"], scenario="UBL")
    _recording(root, "kosit", k + "c-cii.xml", sha, "accept", ["information"], scenario="CII")
    _recording(root, "kosit", k + "reject.xml", sha, "reject", scenario="UBL")
    _recording(root, "kosit", k + "error.xml", sha, "accept", ["warning", "Error"], scenario="UBL")
    for name in ("order", "doctype-internal", "doctype-external", "broken", "utf16"):
        _recording(root, "kosit", k + name + ".xml", sha, "accept", scenario="UBL")
    _recording(root, "mustang", m + "notice.xml", sha, "valid", ["notice", "warning"], profile="P1")
    _recording(root, "mustang", m + "valid.xml", sha, "valid", profile="P2")
    _recording(root, "mustang", m + "invalid.xml", sha, "invalid", ["error"], profile="P2")
    _recording(root, "mustang", m + "order.xml", sha, "valid", profile=None)
    vesid = "eu.peppol.bis3:%s:2026.11"
    _recording(root, "phive", phive.OLD + "/rules/examples/old.xml", sha, "valid", vesid=vesid % "invoice")
    for name in ("examples/inv.xml", "unit-UBL-X/set.xml/test-1"):
        _recording(root, "phive", p + name, sha, "valid", vesid=vesid % "invoice")
    _recording(root, "phive", p + "examples/fatal.xml", sha, "valid", ["WARN", "FATAL_ERROR"], vesid=vesid % "invoice")
    _recording(root, "phive", p + "examples/cn.xml", sha, "valid", ["WARN"], vesid=vesid % "creditnote")
    seeds = [k + "a-default.xml", k + "b-prefixed.xml", k + "c-cii.xml", m + "notice.xml", m + "valid.xml",
             p + "examples/cn.xml", p + "examples/inv.xml", p + "unit-UBL-X/set.xml/test-1", FNFE_ENTRY + "/" + FNFE_EXAMPLES + "a.xml"]
    not_seeds = [k + n for n in ("reject.xml", "error.xml", "no-recording.xml", "order.xml")] + [
        m + "invalid.xml", m + "order.xml", m + "other.xml", p + "examples/fatal.xml", phive.OLD + "/rules/examples/old.xml",
        FNFE_ENTRY + "/FNFE_RFE_INVOICE/Z.example/TEST/CII/BASIC/b.xml",
        FNFE_ENTRY + "/" + FNFE_EXAMPLES.replace("/CII/", "/UBL/") + "u.xml"]
    named = [k + n for n in ("doctype-internal.xml", "doctype-external.xml", "broken.xml", "utf16.xml")]
    return root, manifest, sha, seeds, not_seeds, named


def _one_edit(seed, head, mutant):
    """The mutant is the seed with one span replaced: the head is untouched, it parses, and the lengths agree."""
    data = mutant.data
    assert data != seed and data.startswith(head), (mutant.key, "head changed")
    expat.ParserCreate(namespace_separator=" ").Parse(data, True)
    p = len(os.path.commonprefix([seed, data]))
    s = len(os.path.commonprefix([seed[p:][::-1], data[p:][::-1]]))
    cut, put = seed[p:len(seed) - s], data[p:len(data) - s]
    if mutant.operator == "delete":
        assert (mutant.old, mutant.new, put) == (None, None, b"") and cut, mutant
    else:
        old, new = mutant.old.encode(), mutant.new.encode()
        assert cut in old and put in new and len(data) - len(seed) == len(new) - len(old), mutant


@contextlib.contextmanager
def _env(**values):
    saved = {k: os.environ.get(k) for k in values}
    for k, v in values.items():
        os.environ.pop(k, None) if v is None else os.environ.__setitem__(k, v)
    try:
        yield
    finally:
        for k, v in saved.items():
            os.environ.pop(k, None) if v is None else os.environ.__setitem__(k, v)


def _cli(argv):
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        status = main(argv)
    return status, out.getvalue(), err.getvalue()


# --- synthetic packs for the structure family

STRUCTURE_SCHEMA = """<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" xmlns:x="urn:x"
    targetNamespace="urn:t" elementFormDefault="qualified">
  <xs:import namespace="urn:x" schemaLocation="x.xsd"/>
  <xs:element name="Invoice" type="t:InvoiceType"/>
  <xs:complexType name="InvoiceType"><xs:sequence>
    <xs:element name="Id" type="xs:string"/>
    <xs:element name="Note" type="xs:string" minOccurs="0" maxOccurs="2"/>
    <xs:element name="Party" type="t:PartyType" minOccurs="0"/>
    <xs:element ref="x:Foreign" minOccurs="0"/>
    <xs:choice minOccurs="0"><xs:element name="Left" type="xs:string"/><xs:element name="Right" type="xs:string"/></xs:choice>
    <xs:element name="Line" type="t:LineType" maxOccurs="3"/>
  </xs:sequence></xs:complexType>
  <xs:complexType name="PartyType"><xs:sequence>
    <xs:element name="Name" type="xs:string"/>
    <xs:element name="Address" type="t:AddressType" minOccurs="0"/>
    <xs:element name="Phone" type="xs:string" minOccurs="0"/>
  </xs:sequence><xs:attribute name="kind" type="xs:string"/></xs:complexType>
  <xs:complexType name="BaseAddress"><xs:sequence><xs:element name="Street" type="xs:string"/></xs:sequence></xs:complexType>
  <xs:complexType name="AddressType"><xs:complexContent><xs:extension base="t:BaseAddress"><xs:sequence>
    <xs:element name="City" type="xs:string" minOccurs="0"/>
    <xs:element name="Country" type="t:CountryType"/>
  </xs:sequence><xs:attribute name="code" type="t:CodeType" use="required"/></xs:extension></xs:complexContent></xs:complexType>
  <xs:simpleType name="CountryType"><xs:restriction base="xs:string"><xs:enumeration value="DE"/><xs:enumeration value="FR"/></xs:restriction></xs:simpleType>
  <xs:simpleType name="CodeType"><xs:restriction base="xs:token"><xs:pattern value="[A-Z]{2}"/></xs:restriction></xs:simpleType>
  <xs:complexType name="LineType"><xs:sequence><xs:element name="Qty" type="xs:decimal"/></xs:sequence></xs:complexType>
</xs:schema>"""
FOREIGN_SCHEMA = """<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:x" elementFormDefault="qualified">
  <xs:element name="Foreign" type="xs:string"/>
</xs:schema>"""


def _scenarios(*scenarios):
    """scenarios.xml of (name, Id value, rule file) scenarios over the synthetic schema."""
    body = "".join("""<scenario><name>%s</name><namespace prefix="t">urn:t</namespace><match>exists(/t:Invoice[ t:Id/text() = '%s' ])</match>
      <validateWithXmlSchema><resource><name>x</name><location>t.xsd</location></resource></validateWithXmlSchema>
      <validateWithSchematron><resource><name>r</name><location>%s</location></resource></validateWithSchematron>
    </scenario>""" % s for s in scenarios)
    return ('<scenarios xmlns="http://www.xoev.de/de/validator/framework/1/scenarios">%s</scenarios>'
            % body).encode()


def _rules(*rules):
    """A Schematron source of (kind, context, id, test[, {variable: expression}]) rules."""
    body = "".join('<rule context="%s">%s<%s id="%s" test="%s">m</%s></rule>' % (
        r[1], "".join('<let name="%s" value="%s"/>' % v for v in (r[4] if len(r) > 4 else {}).items()), r[0], r[2], r[3], r[0])
        for r in rules)
    return ('<schema xmlns="http://purl.oclc.org/dsdl/schematron"><ns prefix="t" uri="urn:t"/><ns prefix="x" uri="urn:x"/>'
            '<pattern>%s</pattern></schema>' % body).encode()


def _synthetic_packs():
    base = {"t.xsd": STRUCTURE_SCHEMA.encode(), "x.xsd": FOREIGN_SCHEMA.encode()}
    inv = "/t:Invoice"
    first = _rules(
        ("assert", inv, "R-ABSENT", "not(t:Left)"), ("assert", inv, "R-COUNT", "count(t:Note) &lt;= 1"),
        ("assert", inv, "R-EXACT", "count(t:Line) = 1"), ("assert", "t:Party", "R-ATTR", "not(@kind)"),
        ("assert", inv, "R-DEEP", "not(t:Party/t:Address/t:City)"), ("assert", inv, "R-FOREIGN", "not(x:Foreign)"),
        ("report", inv, "R-REPORT", "t:Right"), ("assert", inv, "R-OPAQUE", "matches(t:Id, 'x')"),
        ("assert", "t:Party[t:Name = 'N']", "R-PREDICATED", "not(t:Address)"), ("assert", inv, "R-ABSENCE", "t:Id"),
        ("assert", inv, "R-PREDICATE", "not(t:Line[t:Qty])"), ("assert", inv, "R-DESCENDANT", "not(//t:Left)"),
        ("assert", inv, "R-ANYATTR", "not(//@kind)"), ("assert", inv, "R-ANYPATH", "not(//t:Address/t:City)"),
        ("assert", "t:*[ends-with(name(), 'arty')]", "R-ENDS", "not(@kind)"), ("assert", inv, "R-DELETE", "t:Party"),
        ("assert", "t:Party", "R-BLANK", "normalize-space(t:Name) != ''"),
        ("assert", "t:Line", "R-REQUIRED", "normalize-space(t:Qty) != ''"))
    second = _rules(("assert", inv, "R-OPEN", "not(t:Party/t:Address/t:City)"), ("assert", inv, "R-CONFLICT", "not(t:Right)"),
                    ("assert", inv, "R-EITHER", "exists(t:Left) or exists(t:Right)"), ("assert", inv, "R-TWO", "t:Id or t:Left"))
    other = dict(base, **{"t.xsd": STRUCTURE_SCHEMA.replace('name="Left" type="xs:string"', 'name="Left" type="t:CodeType"').encode()})
    return [
        ("synth-a", dict(base, **{"scenarios.xml": _scenarios(("A", "x1", "a.sch"), ("B", "x3", "b.sch")),
                                  "a.sch": first, "b.sch": second})),
        ("synth-b", dict(base, **{"scenarios.xml": _scenarios(("A", "x1", "a.sch")),
                                  "a.sch": _rules(("assert", inv, "R-ABSENT", "not( t:Left )"))})),
        ("synth-c", dict(base, **{"scenarios.xml": _scenarios(("A", "x1", "a.sch")),
                                  "a.sch": _rules(("assert", inv, "R-ABSENT", "not(t:Right)"))})),
        ("synth-d", dict(other, **{"scenarios.xml": _scenarios(("A", "x1", "a.sch")),
                                   "a.sch": _rules(("assert", inv, "R-ABSENT", "not(t:Left)"))})),
    ]


STRUCTURE_SEEDS = {
    "kdocs/a.xml": """<?xml version="1.0"?>
<Invoice xmlns="urn:t">
  <Id>x1</Id>
  <Party>
    <Name>N</Name>
    <Phone>1</Phone>
  </Party>
  <Line>
    <Qty>1</Qty>
  </Line>
</Invoice>
""",
    "kdocs/b.xml": """<t:Invoice xmlns:t="urn:t">
  <t:Id>x3</t:Id>
  <t:Party/>
  <t:Left>L</t:Left>
  <t:Line><t:Qty>1</t:Qty></t:Line>
</t:Invoice>
""",
}


def _structure_test(tmp):
    seeds = [Seed("kosit", "", key, "ubl-invoice", text.encode()) for key, text in sorted(STRUCTURE_SEEDS.items())]
    a, b = (s.data.decode() for s in seeds)
    made, skips, _ = derive_rules(seeds, _synthetic_packs())
    by_rule = {}
    for m in made:
        by_rule.setdefault(m.rule, []).append(m)
    address = '<Address code="AA"><Street>A</Street><City>A</City><Country>DE</Country></Address>'
    prefixed = address.replace("<", "<t:").replace("<t:/", "</t:")
    plain = address.replace('<City>A</City>', "")
    party = "<Party>\n    <Name>N</Name>\n    <Phone>1</Phone>\n  </Party>"
    expected = {
        "R-ABSENT": ("insert", "Left", a.replace("<Line>", "<Left>A</Left><Line>", 1)),
        "R-COUNT": ("insert", "Note", a.replace("<Party>", "<Note>A</Note><Note>A</Note><Party>", 1)),
        "R-EXACT": ("repeat", "Line", a.replace("</Line>", "</Line><Line>\n    <Qty>1</Qty>\n  </Line>", 1)),
        "R-ATTR": ("attribute", "Party/@kind", a.replace("<Party>", '<Party kind="A">', 1)),
        "R-DEEP": ("insert", "Party/Address/City", a.replace("<Phone>", address + "<Phone>", 1)),
        "R-FOREIGN": ("insert", "{urn:x}Foreign", a.replace("<Line>", '<x:Foreign xmlns:x="urn:x">A</x:Foreign><Line>', 1)),
        "R-REPORT": ("insert", "Right", a.replace("<Line>", "<Right>A</Right><Line>", 1)),
        "R-OPEN": ("insert", "Party/Address/City", b.replace("<t:Party/>", "<t:Party>" + prefixed + "</t:Party>", 1)),
        "R-PREDICATED": ("insert", "Party/Address", a.replace("<Phone>", plain + "<Phone>", 1)),
        "R-DESCENDANT": ("insert", "Left", a.replace("<Line>", "<Left>A</Left><Line>", 1)),
        "R-ANYATTR": ("attribute", "Party/@kind", a.replace("<Party>", '<Party kind="A">', 1)),
        "R-ANYPATH": ("insert", "Party/Address/City", a.replace("<Phone>", address + "<Phone>", 1)),
        "R-ENDS": ("attribute", "Party/@kind", a.replace("<Party>", '<Party kind="A">', 1)),
        "R-DELETE": ("delete", "Party", a.replace(party, "", 1)),
        "R-BLANK": ("blank", "Party/Name", a.replace("<Name>N</Name>", "<Name></Name>", 1)),
        "R-EITHER": ("delete", "Left", b.replace("<t:Left>L</t:Left>", "", 1)),
    }
    assert sorted(by_rule) == sorted(expected), (sorted(by_rule), sorted(skips.items()))
    for rule, (operator, target, text) in expected.items():
        (m,) = [m for m in by_rule[rule] if m.key.endswith(".%s.xml" % rule)]
        family = "absence" if operator in ("delete", "blank") else "structure"
        assert (m.family, m.operator) == (family, operator) and m.target.replace("{urn:t}", "").endswith(target), (rule, m.operator, m.target)
        assert m.data.decode() == text, (rule, m.data.decode())
        if family == "structure":
            assert m.old is None and m.new and m.new.encode() in m.data, (rule, m.new)
        else:
            assert m.old and m.new is None if operator == "delete" else m.old and m.new == "", (rule, m.old, m.new)
        assert m.seed == ("kdocs/b.xml" if rule in ("R-OPEN", "R-EITHER") else "kdocs/a.xml"), (rule, m.seed)
        assert m.key == "mutants-kosit/%s/%s.%s.%s.xml" % (m.seed, family, operator, rule) or rule == "R-ABSENT", m.key
    # the second pack states R-ABSENT with the same insertion and claims it; the third inserts something else
    shared = sorted(by_rule["R-ABSENT"], key=lambda m: m.key)
    assert [m.key for m in shared] == ["mutants-kosit/kdocs/a.xml/structure.insert.R-ABSENT.synth-c.xml",
                                       "mutants-kosit/kdocs/a.xml/structure.insert.R-ABSENT.synth-d.xml",
                                       "mutants-kosit/kdocs/a.xml/structure.insert.R-ABSENT.xml"], [m.key for m in shared]
    assert shared[2].claims == (("synth-a", "UBL"), ("synth-b", "UBL")) and shared[0].claims == (("synth-c", "UBL"),), shared
    assert shared[0].data.decode() == a.replace("<Line>", "<Right>A</Right><Line>", 1)
    # the fourth pack's schema types Left as a two-letter code, so the shared insertion is invalid there
    assert shared[1].claims == (("synth-d", "UBL"),) and shared[1].data.decode() == a.replace("<Line>", "<Left>AA</Left><Line>", 1)
    assert all(m.claims and list(m.claims) == sorted(m.claims) for m in made)
    # what cannot be inserted is counted by reason and makes no mutant
    for reason, n in (("outside the XPath subset", 1), ("the schema requires the value", 2), ("predicate or //", 1),
                      ("choice conflict", 1), ("several edits", 1)):
        assert [c for r, c in skips.items() if reason in r] == [n], (reason, sorted(skips.items()))
    assert sum(skips.values()) == 6, skips
    assert [m.key for m in made] == sorted(m.key for m in made)
    assert derive_rules(seeds[::-1], _synthetic_packs()[::-1])[0] == made, "the order of seeds and packs changed the result"
    # the index carries the rule and the claimed packs
    out = os.path.join(tmp, "structure-out")
    write(out, made)
    with open(os.path.join(out, "index.json"), encoding="utf-8") as f:
        index = json.load(f)
    entry = [e for e in index if e["rule"] == "R-ABSENT" and e["key"].endswith("R-ABSENT.xml")][0]
    assert entry["claims"] == [["synth-a", "UBL"], ["synth-b", "UBL"]] and entry["new"] == "<Left>A</Left>", entry
    assert entry["family"] == "structure" and entry["old"] is None and entry["syntax"] == "ubl-invoice", entry


# --- synthetic packs for the value families

VALUE_SCHEMA = """<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t"
    elementFormDefault="qualified">
  <xs:element name="Invoice" type="t:InvoiceType"/>
  <xs:complexType name="InvoiceType"><xs:sequence>
    <xs:element name="Id" type="xs:string"/>
    <xs:element name="Currency" type="xs:string" minOccurs="0"/>
    <xs:element name="Kind" type="t:KindType" minOccurs="0"/>
    <xs:element name="Amount" type="xs:decimal" minOccurs="0"/>
    <xs:element name="Net" type="xs:decimal" minOccurs="0"/>
    <xs:element name="Tax" type="xs:decimal" minOccurs="0"/>
    <xs:element name="Party" type="t:PartyType" minOccurs="0"/>
    <xs:element name="Charge" type="t:ChargeType" minOccurs="0" maxOccurs="3"/>
    <xs:element name="Line" type="t:LineType" maxOccurs="3"/>
  </xs:sequence></xs:complexType>
  <xs:simpleType name="KindType"><xs:restriction base="xs:string"><xs:enumeration value="A"/><xs:enumeration value="B"/></xs:restriction></xs:simpleType>
  <xs:complexType name="PartyType"><xs:sequence>
    <xs:element name="Name" type="xs:string"/>
    <xs:element name="Address" type="t:AddressType" minOccurs="0"/>
  </xs:sequence><xs:attribute name="kind" type="xs:string"/></xs:complexType>
  <xs:complexType name="AddressType"><xs:sequence>
    <xs:element name="Street" type="xs:string"/>
    <xs:element name="Country" type="xs:string"/>
  </xs:sequence></xs:complexType>
  <xs:complexType name="ChargeType"><xs:sequence>
    <xs:element name="Indicator" type="xs:string"/>
    <xs:element name="Reason" type="xs:string"/>
  </xs:sequence></xs:complexType>
  <xs:complexType name="LineType"><xs:sequence><xs:element name="Qty" type="t:QtyType"/></xs:sequence></xs:complexType>
  <xs:complexType name="QtyType"><xs:simpleContent><xs:extension base="xs:decimal">
    <xs:attribute name="unit" type="xs:string"/><xs:attribute name="mode" type="xs:string"/>
  </xs:extension></xs:simpleContent></xs:complexType>
</xs:schema>"""
CODE_FILE = b'<codedb><cl id="1"><enumeration value="10"/><enumeration value="20"/></cl></codedb>'
VALUE_SEED = """<?xml version="1.0"?>
<Invoice xmlns="urn:t">
  <Id>v1</Id>
  <Currency>EUR</Currency>
  <Kind>A</Kind>
  <Amount>100.00</Amount>
  <Net>100</Net>
  <Party kind="10"><Name>N</Name></Party>
  <Charge><Indicator>true</Indicator><Reason>R1</Reason></Charge>
  <Charge><Indicator>false</Indicator><Reason>R2</Reason></Charge>
  <Line><Qty unit="C62">1</Qty></Line>
</Invoice>
"""


def _listing(codes, value):
    return "contains(' %s ', concat(' ', normalize-space(%s), ' '))" % (codes, value)


def _value_packs():
    inv = "/t:Invoice"
    base = {"t.xsd": VALUE_SCHEMA.encode(), "scenarios.xml": _scenarios(("V", "v1", "a.sch")), "codedb.xml": CODE_FILE}
    first = _rules(
        ("assert", inv, "R-LIST", _listing("EUR USD", "t:Currency")), ("assert", inv, "R-LIST2", _listing("EUR QQQ", "t:Currency")),
        ("assert", inv + "/t:Line/t:Qty", "R-EQ", "(@unit = 'C62' or @unit = 'KGM')"),
        ("assert", inv + "/t:Party", "R-DB", "string-length($k)=0 or document('codedb.xml')/codedb/cl[@id=1]/enumeration[@value=$k]",
         {"k": "@kind"}),
        ("assert", inv + "/t:Party[@kind]", "R-ATTRPRED", _listing("10 20", "@kind")),
        ("assert", inv + "/t:Line/t:Qty", "R-INSATTR", _listing("P Q", "@mode")),
        ("assert", inv + "/t:Charge[t:Indicator = false()]", "R-CHILDPRED", _listing("A B", "t:Reason")),
        ("assert", "t:Address", "R-CTX", _listing("DE FR", "t:Country")),
        ("assert", inv, "R-DEC", "string-length(substring-after(t:Amount,'.'))&lt;=2"),
        ("assert", inv, "R-DEC-INT", "string-length(substring-after(t:Net,'.'))&lt;=2"),
        ("assert", inv, "R-DEC-NEW", "string-length(substring-after(t:Tax,'.'))&lt;=2"),
        ("assert", inv + "[ends-with(name(), 'x')]", "R-ENDS", _listing("EUR USD", "t:Currency")),
        ("assert", inv, "R-ENUM", _listing("A B", "t:Kind")), ("assert", inv, "R-PLAIN", "t:Id"),
        ("assert", inv, "R-GUARD", _listing("v1 v2", "t:Id")))
    return [("synth-a", dict(base, **{"a.sch": first})),
            ("synth-b", dict(base, **{"a.sch": _rules(("assert", inv, "R-LIST", _listing("EUR GBP", "t:Currency")))})),
            ("synth-c", dict(base, **{"a.sch": _rules(("assert", inv, "R-LIST", _listing("QQQ", "t:Currency")))}))]


def _value_test(tmp):
    seed = Seed("kosit", "", "kdocs/v.xml", "ubl-invoice", VALUE_SEED.encode())
    text = VALUE_SEED
    made, skips, _ = derive_rules([seed], _value_packs())
    one = lambda rule, suffix="": [m for m in made if m.rule == rule and m.key.endswith(".%s%s.xml" % (rule, suffix))]
    qty = text.replace('<Qty unit="C62">', '<Qty mode="Z" unit="C62">')
    expected = {
        "R-LIST": ("codelist", "replace", "Currency", "EUR", "QQQ", text.replace(">EUR<", ">QQQ<")),
        "R-LIST2": ("codelist", "replace", "Currency", "EUR", "ZZZ", text.replace(">EUR<", ">ZZZ<")),
        "R-EQ": ("codelist", "replace", "Line/Qty/@unit", "C62", "QQQ", text.replace('"C62"', '"QQQ"')),
        "R-DB": ("codelist", "replace", "Party/@kind", "10", "99", text.replace('kind="10"', 'kind="99"')),
        "R-ATTRPRED": ("codelist", "replace", "Party/@kind", "10", "99", text.replace('kind="10"', 'kind="99"')),
        "R-INSATTR": ("codelist", "insert", "Line/Qty/@mode", None, ' mode="Z"', qty),
        "R-CHILDPRED": ("codelist", "replace", "Charge/Reason", "R2", "Q", text.replace(">R2<", ">Q<")),
        "R-CTX": ("codelist", "insert", "Party/Address/Country", None,
                  "<Address><Street>A</Street><Country>QQ</Country></Address>",
                  text.replace("</Name>", "</Name><Address><Street>A</Street><Country>QQ</Country></Address>")),
        "R-DEC": ("decimal", "replace", "Amount", "100.00", "100.000", text.replace(">100.00<", ">100.000<")),
        "R-DEC-INT": ("decimal", "replace", "Net", "100", "100.000", text.replace(">100<", ">100.000<")),
        "R-DEC-NEW": ("decimal", "insert", "Tax", None, "<Tax>0.000</Tax>", text.replace("  <Party ", "  <Tax>0.000</Tax><Party ", 1)),
    }
    for rule, (family, operator, target, old, new, data) in expected.items():
        (m,) = one(rule)
        assert (m.family, m.operator, m.old, m.new) == (family, operator, old, new), (rule, m)
        assert m.target.replace("{urn:t}", "").endswith(target), (rule, m.target)
        assert m.data.decode() == data, (rule, m.data.decode())
        assert m.key == "mutants-kosit/kdocs/v.xml/%s.%s.%s.xml" % (family, operator, rule), m.key
        assert m.claims == (("synth-a", "UBL"),) + ((("synth-b", "UBL"),) if rule == "R-LIST" else ()), (rule, m.claims)
    # the third pack lists the code the first one chose, so it gets a mutant of its own
    (other,) = one("R-LIST", ".synth-c")
    assert (other.new, other.claims) == ("ZZZ", (("synth-c", "UBL"),)) and other.data.decode() == text.replace(">EUR<", ">ZZZ<"), other
    assert len(made) == len(expected) + 1, [m.key for m in made]
    # what no code or amount can be written for is counted by reason
    for reason in ("a context with a predicate", "the schema allows no code outside the list", "the schema requires the value",
                   "the edit takes the document out of the scenario"):
        assert skips[reason] == 1, (reason, sorted(skips.items()))
    assert sum(skips.values()) == 4, skips
    assert [m.key for m in made] == sorted(m.key for m in made)
    assert derive_rules([seed], _value_packs()[::-1])[0] == made, "the order of packs changed the result"
    out = os.path.join(tmp, "value-out")
    write(out, made)
    with open(os.path.join(out, "index.json"), encoding="utf-8") as f:
        index = {e["rule"]: e for e in json.load(f) if e["key"].endswith(".%s.xml" % e["rule"])}
    assert (index["R-DEC-NEW"]["family"], index["R-DEC-NEW"]["old"], index["R-DEC-NEW"]["new"]) == ("decimal", None, "<Tax>0.000</Tax>")
    assert index["R-LIST"]["claims"] == [["synth-a", "UBL"], ["synth-b", "UBL"]] and index["R-LIST"]["old"] == "EUR", index["R-LIST"]


# --- synthetic packs for attribute absence, the perturb family and the country table

BLIND_SCHEMA = """<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t"
    elementFormDefault="qualified">
  <xs:element name="Invoice" type="t:InvoiceType"/>
  <xs:complexType name="InvoiceType"><xs:sequence>
    <xs:element name="Id" type="xs:string"/>
    <xs:element name="Issued" type="xs:date"/>
    <xs:element name="Amount" type="xs:decimal"/>
    <xs:element name="Kind" type="t:KindType"/>
    <xs:element name="Note" type="xs:string" minOccurs="0"/>
    <xs:element name="Party" type="t:PartyType"/>
  </xs:sequence></xs:complexType>
  <xs:complexType name="PartyType"><xs:sequence><xs:element name="Name" type="xs:string"/></xs:sequence>
    <xs:attribute name="kind" type="xs:string"/><xs:attribute name="code" type="xs:string" use="required"/></xs:complexType>
  <xs:simpleType name="KindType"><xs:restriction base="xs:string"><xs:enumeration value="A"/><xs:enumeration value="B"/></xs:restriction></xs:simpleType>
</xs:schema>"""
BLIND_SEED = """<Invoice xmlns="urn:t">
  <Id>x1</Id>
  <Issued>2020-01-31</Issued>
  <Amount>1.25</Amount>
  <Kind>A</Kind>
  <Note>abc</Note>
  <Party kind="K" code="DE"><Name>N</Name></Party>
</Invoice>
"""


def _blind_test(tmp):
    seed = Seed("kosit", "", "kdocs/c.xml", "ubl-invoice", BLIND_SEED.encode())
    rules = _rules(
        ("assert", "t:Party", "R-ATTR-OPTIONAL", "@kind"), ("assert", "t:Party", "R-ATTR-REQUIRED", "(@code)"),
        ("assert", "t:Party", "R-ATTR-ABSENT", "@nope"), ("assert", "t:Party", "R-ATTR-TWO", "@kind or @code"),
        ("assert", "t:Invoice", "R-DECIMAL", "string-length(t:Amount) = 4"),
        ("assert", "t:Invoice", "R-DATE", "string-length(t:Issued) = 10"),
        ("assert", "t:Invoice", "R-ENUM", "string-length(t:Kind) = 1"),
        ("assert", "t:Invoice", "R-OPTIONAL", "string-length(t:Note) = 3"),
        ("assert", "t:Party", "R-REQUIRED-LEAF", "string-length(@code) = 2"),
        ("assert", "t:Invoice", "R-ABSENT-LEAF", "string-length(t:Gone) = 2"),
        ("assert", "t:Nowhere", "R-NO-CONTEXT", "string-length(t:Id) = 2"))
    pack = [("blind", {"t.xsd": BLIND_SCHEMA.encode(), "scenarios.xml": _scenarios(("A", "x1", "a.sch")), "a.sch": rules})]
    text = BLIND_SEED

    # without the blind edits only the attribute absence is planned
    made, skips, _ = derive_rules([seed], pack)
    by_rule = {m.rule: m for m in made}
    assert sorted(by_rule) == ["R-ATTR-OPTIONAL"], sorted(by_rule)
    m = by_rule["R-ATTR-OPTIONAL"]
    assert (m.family, m.operator, m.target, m.old, m.claims) == ("absence", "delete", "{urn:t}Party/@kind", 'kind="K"', (("blind", "UBL"),)), m
    assert m.data.decode() == text.replace(' kind="K"', "", 1)
    assert skips["the schema requires the attribute"] == 1 and skips["the seed lacks the attribute"] == 1, skips

    # with them every other rule that tests a value the seed holds gets one edit, claimed by no pack
    made, skips, reasons = derive_rules([seed], pack, blind=True)
    by_rule = {m.rule: m for m in made if m.family == "perturb"}
    assert sorted(by_rule) == ["R-ATTR-REQUIRED", "R-ATTR-TWO", "R-DATE", "R-DECIMAL", "R-ENUM", "R-OPTIONAL", "R-REQUIRED-LEAF"], sorted(by_rule)
    expected = {
        "R-DECIMAL": ("replace", "Amount", "1.25", "1.26"), "R-DATE": ("replace", "Issued", "2020-01-31", "2020-02-01"),
        "R-ENUM": ("replace", "Kind", "A", "B"), "R-OPTIONAL": ("delete", "Note", "<Note>abc</Note>", None),
        "R-ATTR-REQUIRED": ("replace", "Party/@code", "DE", "QE"), "R-REQUIRED-LEAF": ("replace", "Party/@code", "DE", "QE"),
        "R-ATTR-TWO": ("delete", "Party/@kind", 'kind="K"', None),
    }
    for rule, (operator, target, old, new) in expected.items():
        m = by_rule[rule]
        assert (m.operator, m.target.replace("{urn:t}", ""), m.old, m.new, m.claims) == (operator, target, old, new, ()), (rule, m)
        assert m.key == "mutants-kosit/kdocs/c.xml/perturb.%s.%s.xml" % (operator, rule) and m.rule == rule, m.key
        assert _tree(m.data) is not None and m.data != seed.data
    assert by_rule["R-DATE"].data.decode() == text.replace("2020-01-31", "2020-02-01")
    # a rule whose test reads no value of the seed or whose context the seed lacks stays without a mutant
    assert {r for r, (why, target) in ((r[2], v) for r, v in reasons.items()) if not target} == {"R-ATTR-ABSENT", "R-ABSENT-LEAF", "R-NO-CONTEXT"}, reasons
    assert [m.key for m in made] == sorted(m.key for m in made)
    assert derive_rules([seed], pack, blind=True)[0] == made
    # the unfired list names, per row, the mutant that claims it or what the planners found
    report = Report([seed], [], made, skips, reasons)
    rows = [("blind", "UBL", "R-ATTR-OPTIONAL"), ("blind", "UBL", "R-ABSENT-LEAF"), ("blind", "UBL", "R-DATE")]
    listed = {e["rule"]: e["reason"] for e in unfired(rows, report)}
    assert listed["R-ATTR-OPTIONAL"].startswith("the absence mutant mutants-kosit/kdocs/c.xml/absence.delete.R-ATTR-OPTIONAL.xml claims it")
    assert listed["R-ABSENT-LEAF"].startswith("no mutant reaches it: "), listed
    assert listed["R-DATE"].startswith("the perturb mutant that edits {urn:t}Issued does not fire it; the planners found: "), listed
    try:
        unfired([("blind", "UBL", "R-OTHER")], report)
    except RecordError as e:
        assert "R-OTHER" in str(e)
    else:
        raise AssertionError("a row of another corpus must be refused")

    # the country table sets the prefix of the supplier's VAT identifier, and skips the seed's own
    party = ("<cac:AccountingSupplierParty><cac:Party><cac:PartyTaxScheme><cbc:CompanyID>DE123456789</cbc:CompanyID>"
             "</cac:PartyTaxScheme></cac:Party></cac:AccountingSupplierParty>")
    invoice = ('<Invoice xmlns="%s" xmlns:cac="%s" xmlns:cbc="%s">%s</Invoice>'
               % (saxon.UBL_NAMESPACES[0], NS["cac"], NS["cbc"], party))
    countries = [m for m in edits(invoice.encode(), "ubl-invoice") if m.family == "country"]
    assert [m.new[:2] for m in countries] == ["EL", "GR", "IT", "NL", "NO", "SK"], [m.new for m in countries]
    assert countries[0].new == "EL123456789" and countries[0].data.decode() == invoice.replace("DE1234", "EL1234")
    assert not [m for m in edits(invoice.encode(), "cii") if m.family == "country"]


# --- synthetic packs for guarded presence and a synthesized context

GUARD_SCHEMA = """<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t"
    elementFormDefault="qualified">
  <xs:element name="Invoice" type="t:InvoiceType"/>
  <xs:complexType name="InvoiceType"><xs:sequence>
    <xs:element name="Id" type="xs:string"/>
    <xs:element name="Group" type="t:GroupType" minOccurs="0"/>
    <xs:element name="DocRef" type="t:RefType"/>
  </xs:sequence></xs:complexType>
  <xs:complexType name="GroupType"><xs:sequence><xs:element name="OtherRef" type="t:RefType"/></xs:sequence></xs:complexType>
  <xs:complexType name="RefType"><xs:sequence>
    <xs:element name="Kind" type="xs:string"/>
    <xs:element name="Uri" type="xs:string" minOccurs="0"/>
  </xs:sequence></xs:complexType>
</xs:schema>"""
GUARD_SEED = """<Invoice xmlns="urn:t">
  <Id>x1</Id>
  <Group><OtherRef><Kind>A</Kind></OtherRef></Group>
  <DocRef><Kind>A</Kind></DocRef>
</Invoice>
"""


def _guard_test(tmp):
    seed = Seed("kosit", "", "kdocs/g.xml", "ubl-invoice", GUARD_SEED.encode())
    ends = "t:*[ends-with(name(), 'Ref')]"
    rules = _rules(
        ("assert", ends, "R-SELF", "not(t:Uri) or self::t:OtherRef"),
        ("assert", ends, "R-ANCESTOR", "not(t:Uri) or (ancestor::t:Group)"),
        ("assert", ends, "R-LITERAL", "not(t:Uri) or self::t:OtherRef or (self::t:DocRef and t:Kind='B')"),
        # near misses: the guard is true for every element of the context, or is outside what is evaluated
        ("assert", ends, "R-GUARD-EVERY", "not(t:Uri) or self::t:OtherRef or self::t:DocRef"),
        ("assert", ends, "R-GUARD-ANCESTOR", "not(t:Uri) or ancestor::t:Invoice"),
        ("assert", ends, "R-GUARD-LITERAL", "not(t:Uri) or self::t:OtherRef or (self::t:DocRef and t:Kind='A')"),
        ("assert", ends, "R-GUARD-FUNCTION", "not(t:Uri) or string-length(t:Kind) = 1"),
        ("assert", ends, "R-GUARD-UNBALANCED", "not(t:Uri) or (self::t:DocRef"))
    pack = [("guard", {"t.xsd": GUARD_SCHEMA.encode(), "scenarios.xml": _scenarios(("A", "x1", "a.sch")), "a.sch": rules})]
    made, skips, reasons = derive_rules([seed], pack)
    by_rule = {m.rule: m for m in made}
    uri = "<Uri>A</Uri>"
    doc = "<DocRef><Kind>A</Kind></DocRef>"
    # the insertion goes below the first element where the guard is false, whichever step the guard names
    assert sorted(by_rule) == ["R-ANCESTOR", "R-LITERAL", "R-SELF"], (sorted(by_rule), sorted(skips.items()))
    for rule in ("R-SELF", "R-ANCESTOR", "R-LITERAL"):
        m = by_rule[rule]
        assert (m.family, m.operator, m.target.replace("{urn:t}", ""), m.new) == ("structure", "insert", "DocRef/Uri", uri), (rule, m)
        assert m.data.decode() == GUARD_SEED.replace(doc, doc.replace("</Kind>", "</Kind>" + uri)), rule
    # an element where the guard is true takes nothing: the first context element is skipped, and with no other left there is no mutant
    assert skips["the guard holds for every element of the context"] == 3, sorted(skips.items())
    assert {r[2] for r, (why, _) in reasons.items() if "guard holds" in why} == {"R-GUARD-EVERY", "R-GUARD-ANCESTOR", "R-GUARD-LITERAL"}
    for text in ("(self::t:DocRef", "string-length(t:Kind) = 1", "self::t:A and", "or self::t:A"):
        try:
            _guard(text, {"t": "urn:t"})
        except _Cannot:
            continue
        raise AssertionError("a guard that is not evaluated was accepted: " + text)
    assert _guard("self::t:A or (ancestor::t:B and t:K = 'v')", {"t": "urn:t"}) == (
        "or", ("self", ("urn:t", "A")), ("and", ("ancestor", ("urn:t", "B")), ("value", "t:K = 'v'")))


SYNTH_SCHEMA = """<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t"
    elementFormDefault="qualified">
  <xs:element name="Invoice" type="t:InvoiceType"/>
  <xs:complexType name="InvoiceType"><xs:sequence>
    <xs:element name="Id" type="xs:string"/>
    <xs:element name="Party" type="t:PartyType" minOccurs="0"/>
    <xs:element name="Line" type="t:LineType"/>
  </xs:sequence></xs:complexType>
  <xs:complexType name="PartyType"><xs:sequence>
    <xs:element name="Name" type="xs:string"/>
    <xs:element name="Contact" type="t:ContactType" minOccurs="0"/>
  </xs:sequence></xs:complexType>
  <xs:complexType name="ContactType"><xs:sequence>
    <xs:element name="Kind" type="xs:string"/>
    <xs:element name="Phone" type="xs:string" minOccurs="0"/>
    <xs:element name="Email" type="xs:string" minOccurs="0"/>
  </xs:sequence></xs:complexType>
  <xs:complexType name="LineType"><xs:sequence><xs:element name="Qty" type="xs:decimal"/></xs:sequence></xs:complexType>
</xs:schema>"""
SYNTH_SEED = """<Invoice xmlns="urn:t">
  <Id>x1</Id>
  <Party><Name>N</Name></Party>
  <Line><Qty>1</Qty></Line>
</Invoice>
"""


def _synthesized_test(tmp):
    seed = Seed("kosit", "", "kdocs/s.xml", "ubl-invoice", SYNTH_SEED.encode())
    rules = _rules(
        ("assert", "/t:Invoice/t:Party/t:Contact", "R-SYNTH-ABSOLUTE", "not(t:Phone)"),
        ("assert", "t:Party/t:Contact", "R-SYNTH-RELATIVE", "not(t:Email)"),
        ("assert", "t:Contact", "R-SYNTH-ABSENCE", "t:Email"),
        # near misses: the minimal element already holds what the rule asks for, a predicate, another root
        ("assert", "t:Contact", "R-NEAR-REQUIRED", "t:Kind"),
        ("assert", "t:Contact[t:Kind = 'X']", "R-NEAR-PREDICATE", "not(t:Phone)"),
        ("assert", "/t:Other/t:Contact", "R-NEAR-ROOT", "not(t:Phone)"))
    pack = [("synth", {"t.xsd": SYNTH_SCHEMA.encode(), "scenarios.xml": _scenarios(("A", "x1", "a.sch")), "a.sch": rules})]
    made, skips, reasons = derive_rules([seed], pack)
    by_rule = {m.rule: m for m in made}
    assert sorted(by_rule) == ["R-SYNTH-ABSENCE", "R-SYNTH-ABSOLUTE", "R-SYNTH-RELATIVE"], (sorted(by_rule), sorted(skips.items()))
    contact = "<Contact><Kind>A</Kind>%s</Contact>"
    for rule, content in (("R-SYNTH-ABSOLUTE", "<Phone>A</Phone>"), ("R-SYNTH-RELATIVE", "<Email>A</Email>"), ("R-SYNTH-ABSENCE", "")):
        m = by_rule[rule]
        assert (m.family, m.operator, m.target.replace("{urn:t}", ""), m.new) == ("structure", "insert", "Party/Contact", contact % content), (rule, m)
        assert m.data.decode() == SYNTH_SEED.replace("</Name>", "</Name>" + contact % content), (rule, m.data.decode())
    assert {r[2]: why for r, (why, _) in reasons.items()} == {
        "R-NEAR-REQUIRED": "the schema requires the value", "R-NEAR-PREDICATE": "a context with a predicate",
        "R-NEAR-ROOT": "the root of the seed is not the root of the context"}, reasons


def _self_test(tmp):
    _structure_test(tmp)
    _value_test(tmp)
    _blind_test(tmp)
    _guard_test(tmp)
    _synthesized_test(tmp)
    # --- the target table
    for syntax, targets in TABLE.items():
        slugs = [(t.family, t.operator, slug(t), t.kind) for t in targets]
        assert len(set(slugs)) == len(slugs), "%s: two targets share a name" % syntax
    assert set(TABLE) == {"ubl-invoice", "ubl-creditnote", "cii"} and set(NS) == {"cac", "cbc", "rsm", "ram"}, TABLE.keys()
    assert not any("InvoiceLine" in t.text or "InvoicedQuantity" in t.text or "InvoiceTypeCode" in t.text
                   for t in TABLE["ubl-creditnote"]), "credit note targets name invoice elements"
    assert slug(Target("codes", "replace", "cac:A/cbc:B/@c", "currency")) == "A.B._c"
    # the category family swaps the line, subtotal and document allowance codes to each other code of the VAT families
    for syntax in TABLE:
        places = {t.text for t in TABLE[syntax] if t.family == "category"}
        assert len(places) == 3 and {t.kind for t in TABLE[syntax] if t.family == "category"} == set(CATEGORY_CODES), syntax

    # --- operators over single documents
    seen = {}
    for syntax, (text, head) in (("ubl-invoice", _ubl()), ("ubl-creditnote", _ubl("CreditNote")), ("cii", _cii())):
        seed = text.encode()
        found = edits(seed, syntax)
        assert {m.family for m in found} == {"totals", "fields", "codes", "category"}, (syntax, {m.family for m in found})
        for m in found:
            _one_edit(seed, head.encode(), Mutant(None, None, syntax, m.family, m.operator, m.target, m.old, m.new, m.data))
        seen[syntax] = {(m.family, m.operator, m.target, m.old, m.new) for m in found}
    ubl = seen["ubl-invoice"]
    assert ("totals", "add-one", "cac:LegalMonetaryTotal/cbc:LineExtensionAmount", "-5.00", "-4.00") in ubl, ubl
    assert ("totals", "add-one", "cac:LegalMonetaryTotal/cbc:PayableAmount", "12", "13") in ubl, ubl
    assert ("codes", "replace", "cac:InvoiceLine/cbc:InvoicedQuantity/@unitCode", "C62", "QQQ") in ubl, ubl
    assert ("codes", "replace", "cac:LegalMonetaryTotal/cbc:PayableAmount/@currencyID", "EUR", "QQQ") in ubl, ubl
    assert ("fields", "delete", "cbc:CustomizationID", None, None) in ubl, ubl
    line = "cac:InvoiceLine/cac:Item/cac:ClassifiedTaxCategory/cbc:ID"
    subtotal = "cac:TaxTotal/cac:TaxSubtotal/cac:TaxCategory/cbc:ID"
    assert ("category", "replace", line, "S", "AE") in ubl and ("category", "replace", subtotal, "S", "Z") in ubl, ubl
    assert not any(f == "category" and (old == new or "AllowanceCharge" in t) for f, _, t, old, new in ubl), "own code or absent place"
    assert sum(f == "category" for f, _, _, _, _ in ubl) == 2 * (len(CATEGORY_CODES) - 1), ubl
    plain_text = _ubl()[0]
    (swapped,) = [m for m in edits(plain_text.encode(), "ubl-invoice") if (m.family, m.target, m.new) == ("category", line, "AE")]
    assert swapped.data.decode() == plain_text.replace("<cac:ClassifiedTaxCategory><cbc:ID>S<", "<cac:ClassifiedTaxCategory><cbc:ID>AE<", 1)
    (swapped,) = [m for m in edits(plain_text.encode(), "ubl-invoice") if (m.family, m.target, m.new) == ("category", subtotal, "Z")]
    assert swapped.data.decode() == plain_text.replace("<cac:TaxCategory><cbc:ID>S<", "<cac:TaxCategory><cbc:ID>Z<", 1)
    assert any(t.startswith("cac:CreditNoteLine/") for _, _, t, _, _ in seen["ubl-creditnote"]), seen["ubl-creditnote"]
    assert not any("/@" in t for _, _, t, _, _ in seen["cii"] if t.startswith("cac")), seen["cii"]
    assert any(t.endswith("ram:BilledQuantity/@unitCode") for _, _, t, _, _ in seen["cii"]), seen["cii"]
    # a prefixed document and the default-namespace one match the same targets, and the prefixes stay
    other, other_head = _ubl(style="prefixed")
    prefixed = edits(other.encode(), "ubl-invoice")
    assert {(m.family, m.operator, m.target) for m in prefixed} == {x[:3] for x in seen["ubl-invoice"]}
    for m in prefixed:
        _one_edit(other.encode(), other_head.encode(), Mutant(None, None, "", m.family, m.operator, m.target, m.old, m.new, m.data))
    # a byte order mark and a single-byte encoding keep their bytes
    latin = _ubl()[0].replace("Seller", "Säller").replace("UTF-8", "ISO-8859-1").encode("latin-1")
    marked = b"\xef\xbb\xbf" + _ubl()[0].encode()
    assert all(m.data.startswith(b"\xef\xbb\xbf") for m in edits(marked, "ubl-invoice"))
    amounts = [m for m in edits(latin, "ubl-invoice") if m.family == "totals"]
    assert amounts and all(b"S\xe4ller" in m.data for m in amounts)
    # no mutant: a missing target, a total that is no decimal, a code already holding the replacement
    text, _ = _ubl(currency="QQQ")
    no_decimal = text.replace(">12<", ">twelve<").replace("<cac:TaxTotal>", "<!-- c --><cac:TaxTotal>")
    got = {(m.family, m.target) for m in edits(no_decimal.encode(), "ubl-invoice")}
    assert ("totals", "cac:LegalMonetaryTotal/cbc:PayableAmount") not in got, got
    assert ("codes", "cbc:DocumentCurrencyCode") not in got, got
    assert ("codes", "cac:LegalMonetaryTotal/cbc:PayableAmount/@currencyID") not in got, got
    assert ("totals", "cac:LegalMonetaryTotal/cbc:TaxExclusiveAmount") in got
    assert ("totals", "cac:LegalMonetaryTotal/cbc:PrepaidAmount") not in got, "absent element"
    padded = _ubl()[0].replace(">12<", ">\n  12 \n<").encode()
    (payable,) = [m for m in edits(padded, "ubl-invoice") if m.target == "cac:LegalMonetaryTotal/cbc:PayableAmount"]
    assert (payable.old, payable.new) == ("12", "13") and b">\n  13 \n<" in payable.data, payable
    entity = _ubl()[0].replace(">12<", ">&#49;2<")
    assert ("totals", "cac:LegalMonetaryTotal/cbc:PayableAmount") not in {(m.family, m.target) for m in edits(entity.encode(), "ubl-invoice")}

    # --- seeds, index and layout over the fixture corpus
    root, manifest, sha, expected, not_seeds, named = _fixture(tmp)
    saved_manifest, saved_packs = fetch.MANIFEST, read_packs
    fetch.MANIFEST = manifest
    globals()["read_packs"] = lambda root: []
    try:
        found, skipped = find_seeds(root, fetch.load_manifest(manifest), sha)
        assert sorted(s.key for s in found) == sorted(expected), sorted(s.key for s in found)
        assert sorted(k for k, _ in skipped) == sorted(named), skipped
        out = os.path.join(tmp, "out")
        status, stdout, stderr = _cli(["--corpus", root, "--out", out])
        assert status == 0, stderr
        for key in named:
            assert "skipped %s:" % key in stderr, (key, stderr)
        with open(os.path.join(out, "index.json"), encoding="utf-8") as f:
            text = f.read()
        index = json.loads(text)
        assert [e["key"] for e in index] == sorted(e["key"] for e in index) and index, "index not sorted by key"
        fields = {"key", "seed", "syntax", "family", "operator", "target", "old", "new", "rule", "claims"}
        assert all(set(e) == fields for e in index), index[0]
        assert {e["seed"] for e in index} <= set(expected) and not {e["seed"] for e in index} & set(not_seeds)
        assert text == json.dumps(index, indent=2, sort_keys=True, ensure_ascii=False) + "\n"
        by_seed = {}
        for e in index:
            by_seed.setdefault(e["seed"], []).append(e)
            assert e["key"] == "mutants-%s/%s/%s.%s.%s.xml" % (
                {"kdocs": "kosit", "samples": "mustang", FNFE_ENTRY: "fnfe"}.get(e["seed"].split("/")[0], "phive"), e["seed"],
                e["family"], e["operator"], e["target"].replace("cac:", "").replace("cbc:", "").replace("ram:", "")
                .replace("rsm:", "").replace("/@", "/_").replace("/", ".") + ("." + e["new"] if e["family"] == "category" else ""))
            assert (e["old"] is None) == (e["new"] is None) == (e["operator"] == "delete"), e
            assert e["rule"] is None and e["claims"] == [], e
        # one mutant per target within a group: the second UBL seed of the scenario keeps what the first lacks
        assert [e["target"] for e in by_seed["kdocs/b-prefixed.xml"]] == ["cac:LegalMonetaryTotal/cbc:PrepaidAmount"]
        assert "samples/valid.xml" in by_seed and "samples/notice.xml" in by_seed, "another profile is a group of its own"
        french_seed = FNFE_ENTRY + "/" + FNFE_EXAMPLES + "a.xml"
        assert french_seed in by_seed and all(e["key"].startswith("mutants-fnfe/") for e in by_seed[french_seed]), "an unrecorded example is a seed"
        assert os.path.isdir(os.path.join(out, "mutants-fnfe")), "the fnfe tree is written"
        assert "peppol-bis3-3.1.0/rules/unit-UBL-X/set.xml/test-1" not in by_seed
        assert {e["syntax"] for e in by_seed["peppol-bis3-3.1.0/rules/examples/cn.xml"]} == {"ubl-creditnote"}
        listed = {}
        for reference in OUTPUTS:
            directory = os.path.join(out, "mutants-" + reference)
            assert os.path.isdir(directory), directory
            listed[reference] = sorted(k for k, _ in saxon.directory_documents(directory))
        assert sorted(sum(listed.values(), [])) == sorted(e["key"] for e in index), "index and files differ"
        for reference, keys in listed.items():
            assert all(k.startswith("mutants-%s/" % reference) for k in keys), keys
        printed = stdout.splitlines()
        assert "seeds %d" % len(expected) in printed and "mutants %d" % len(index) in printed, printed
        assert any(line.startswith("ubl-creditnote totals: ") for line in printed), printed
        # every derived mutant is its seed with one edit
        seed_of = {s.key: s for s in found}
        derived = derive(found)
        assert sorted(m.key for m in derived) == sorted(e["key"] for e in index)
        for m in derived:
            data = seed_of[m.seed].data
            _one_edit(data, data[:data.index(b">\n", data.index(b"xmlns"))], m)

        # --- determinism: another mtime, reversed listings, no clock or random source
        for d, _, files in os.walk(root):
            for f in files:
                os.utime(os.path.join(d, f), (1, 1))
        real_walk, real_listdir = os.walk, os.listdir

        def walk(top, *a, **k):
            for d, dirs, files in real_walk(top, *a, **k):
                dirs.reverse()
                files.reverse()
                yield d, dirs, files

        os.walk, os.listdir = walk, lambda p=".": real_listdir(p)[::-1]
        try:
            again = os.path.join(tmp, "again")
            assert _cli(["--corpus", root, "--out", again])[0] == 0
        finally:
            os.walk, os.listdir = real_walk, real_listdir
        assert saxon._tree(out) == saxon._tree(again), "two runs differ"
        with open(os.path.abspath(__file__), encoding="utf-8") as f:
            source_text = f.read()
        assert not re.search(r"^\s*(import|from)\s+(time|datetime|random|uuid)\b", source_text, re.M), "clock or random import"

        # --- failures and usage errors
        before = saxon._tree(out)
        _recording(root, "kosit", "kdocs/a-default.xml", "0" * 64, "accept", scenario="UBL")
        status, _, stderr = _cli(["--corpus", root, "--out", out])
        assert status == 1 and stderr.startswith("error: ") and "kdocs/a-default.xml.json" in stderr, (status, stderr)
        assert saxon._tree(out) == before and not os.path.exists(out + ".part"), "a failed run changed the previous tree"
        _recording(root, "kosit", "kdocs/a-default.xml", sha, "accept", ["warning"], scenario="UBL")
        saved = globals()["edits"]
        globals()["edits"] = lambda data, syntax: [Mutant(None, None, syntax, "totals", "add-one", "x", "1", "2", data)]
        try:
            status, _, stderr = _cli(["--corpus", root, "--out", out])
        finally:
            globals()["edits"] = saved
        assert status == 1 and "identical" in stderr, (status, stderr)
        assert saxon._tree(out) == before and not os.path.exists(out + ".part"), "a defect changed the previous tree"
        with _env(NOTAR_CORPUS=None):
            status, _, stderr = _cli(["--out", os.path.join(tmp, "never")])
        assert status == 2 and "NOTAR_CORPUS" in stderr and not os.path.exists(os.path.join(tmp, "never")), stderr
        for refused in (root, os.path.dirname(root), os.path.join(root, "expectations")):
            status, _, stderr = _cli(["--corpus", root, "--out", refused])
            assert status == 2 and "would replace" in stderr, (refused, status, stderr)
        assert os.path.isdir(os.path.join(root, "kdocs")), "a refused run removed corpus files"
    finally:
        fetch.MANIFEST, globals()["read_packs"] = saved_manifest, saved_packs


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        _self_test(tmp)
    print("self-test ok")


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
