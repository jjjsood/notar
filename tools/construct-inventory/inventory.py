#!/usr/bin/env python3
"""Inventory of the XPath, XSLT, Schematron and XSD constructs in the pinned rule artefacts.

Usage: inventory.py [ARTEFACT_DIR]   (default: $NOTAR_CORPUS)
       inventory.py --seeds DIR [ARTEFACT_DIR]
       inventory.py --self-test

ARTEFACT_DIR holds <id>/<file> for an archive and <id>/ for a checkout, as the fetch
script lays them out. The artefacts and their hashes come from ../corpus/manifest.json;
selection.json beside this script lists, per manifest id, the member globs that are read.
Every artefact is verified before it is read: an archive by its file SHA-256, a checkout
by its tree hash, and only tracked files of a checkout are read. The output is one
tab-separated row per (category, construct, artefact path, count), sorted by code point;
rows of category `location` carry a line number instead of a count. Nothing is written
to stdout unless every artefact was read.

Expressions are tokenised by a small XPath 3.1 lexer (XSLT, Schematron, XSD and
scenario sources) and classified from the token stream; there is no parse tree,
so the classification is lexical: function calls with their arity, operators,
axes, kind tests, types, name-test wildcards and pattern forms.
"""
import collections
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import zipfile
from xml.parsers import expat

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.join(HERE, "..", "corpus"))
import fetch  # noqa: E402


class InventoryError(Exception):
    pass


NS_XSL = "http://www.w3.org/1999/XSL/Transform"
NS_SCH = "http://purl.oclc.org/dsdl/schematron"
NS_XSD = "http://www.w3.org/2001/XMLSchema"
NS_SC = "http://www.xoev.de/de/validator/framework/1/scenarios"

# Namespace URI -> prefix used in the output; "" means the default function namespace.
CANON = {
    NS_XSL: "xsl",
    NS_SCH: "sch",
    NS_XSD: "xs",
    NS_SC: "sc",
    "http://www.w3.org/2005/xpath-functions": "",
    "http://www.w3.org/2005/xpath-functions/math": "math",
    "http://www.w3.org/2005/xpath-functions/map": "map",
    "http://www.w3.org/2005/xpath-functions/array": "array",
    "http://purl.oclc.org/dsdl/svrl": "svrl",
    "http://www.w3.org/2001/XMLSchema-instance": "xsi",
    "http://www.w3.org/XML/1998/namespace": "xml",
    "http://saxon.sf.net/": "saxon",
    "https://doi.org/10.5281/zenodo.1495494": "schxslt",
}

SEP = "\x1f"  # cannot occur in an XML name or URI

# --- XPath lexer ---------------------------------------------------------------

_NC = r"[^\W\d][\w.\-·]*"
_TOKEN = re.compile(
    r"""(?P<ws>\s+)
  | (?P<num>(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?)
  | (?P<str>"(?:[^"]|"")*"|'(?:[^']|'')*')
  | (?P<eq>Q\{[^{}]*\}NC)
  | (?P<var>\$\s*(?:NC:)?NC)
  | (?P<name>NC:NC|NC:\*|\*:NC|NC)
  | (?P<sym>::|:=|//|\.\.|!=|<=|>=|<<|>>|\|\||=>|[-+*/|=<>@.,()\[\]{}?!#])
""".replace("NC", _NC),
    re.X,
)


def lex(s, i=0, until_brace=False):
    """Tokens of the XPath text s from i. In until_brace mode, stops before the unmatched `}`."""
    toks, depth, n = [], 0, len(s)
    while i < n:
        if s.startswith("(:", i):
            level, i = 1, i + 2
            while level:
                a, b = s.find("(:", i), s.find(":)", i)
                if b < 0:
                    raise InventoryError("unterminated comment in XPath: %r" % s[:60])
                if 0 <= a < b:
                    level, i = level + 1, a + 2
                else:
                    level, i = level - 1, b + 2
            continue
        m = _TOKEN.match(s, i)
        if not m:
            raise InventoryError("unreadable XPath at offset %d: %r" % (i, s[i : i + 40]))
        kind = m.lastgroup
        if kind == "sym" and m.group() in "{}":
            if m.group() == "}" and depth == 0 and until_brace:
                return toks, i
            depth += 1 if m.group() == "{" else -1
        if kind != "ws":
            toks.append((kind, m.group()))
        i = m.end()
    if until_brace:
        raise InventoryError("unterminated attribute value template: %r" % s[:60])
    return toks, i


# --- classification --------------------------------------------------------------

KIND_TESTS = {
    "node", "text", "comment", "processing-instruction", "document-node", "element", "attribute",
    "schema-element", "schema-attribute", "namespace-node", "item", "empty-sequence",
    "function", "map", "array",
}
OP_KW = {
    "and", "or", "div", "idiv", "mod", "union", "intersect", "except", "to", "eq", "ne", "lt",
    "le", "gt", "ge", "is", "then", "else", "return", "satisfies", "in",
}
TYPE_OPS = {"instance": "of", "treat": "as", "cast": "as", "castable": "as"}
AXES = {
    "child", "descendant", "attribute", "self", "descendant-or-self", "following-sibling",
    "following", "namespace", "parent", "ancestor", "preceding-sibling", "preceding",
    "ancestor-or-self",
}
SYM_OPS = {"|", "||", "!=", "=", "<", "<=", ">", ">=", "<<", ">>", "!", "=>", ":=", "/"}


def _norm(qname, resolve):
    """Output form of a QName or EQName: default function namespace bare, known namespaces by
    their fixed prefix, other namespaces as {uri}local, an unbound prefix as ?prefix:local."""
    if qname.startswith("Q{"):
        uri, local = qname[2:].split("}", 1)
    elif ":" in qname:
        prefix, local = qname.split(":", 1)
        uri = resolve(prefix)
        if uri is None:
            return "?" + qname
    else:
        return qname
    c = CANON.get(uri)
    return local if c == "" else (c + ":" + local if c else "{%s}%s" % (uri, local))


def _match(toks, i):
    """Index of the `)` closing the `(` at toks[i]."""
    depth = 0
    for j in range(i, len(toks)):
        if toks[j][0] == "sym":
            depth += toks[j][1] == "("
            depth -= toks[j][1] == ")"
            if depth == 0:
                return j
    raise InventoryError("unbalanced parentheses in XPath")


def _arity(toks, i):
    """Number of arguments of the call whose `(` is toks[i]."""
    j = _match(toks, i)
    if j == i + 1:
        return 0
    depth, commas = 0, 0
    for k in range(i + 1, j):
        t = toks[k]
        if t[0] == "sym":
            if t[1] in "([{":
                depth += 1
            elif t[1] in ")]}":
                depth -= 1
            elif t[1] == "," and depth == 0:
                commas += 1
    return commas + 1


def classify(expr, mode, resolve):
    """Rows (category, construct) for the XPath text expr. mode: expr, pattern or type."""
    toks, _ = lex(expr)
    return _classify_tokens(toks, mode, resolve)


def _classify_tokens(toks, mode, resolve):
    out = []
    emit = lambda cat, con: out.append((cat, con))
    n = len(toks)
    kind = lambda k: toks[k][0] if k < n else None
    text = lambda k: toks[k][1] if k < n else None
    is_sym = lambda k, s: kind(k) == "sym" and text(k) == s

    def seqtype(i):
        if kind(i) not in ("name", "eq"):
            return i
        t = text(i)
        if is_sym(i + 1, "("):
            j = _match(toks, i + 1)
            emit("xpath-kind-test", t + "()")
            if t in ("function", "map", "array"):
                k = i + 2
                while k < j:
                    k = seqtype(k)
                    k += is_sym(k, ",")
                    if k < j and kind(k) == "sym" and text(k) == "*":
                        k += 1
                i = j + 1
                if t == "function" and kind(i) == "name" and text(i) == "as":
                    return seqtype(i + 1)
            else:
                i = j + 1
        else:
            emit("xpath-type", _norm(t, resolve))
            i += 1
        if kind(i) == "sym" and text(i) in ("?", "*", "+"):
            i += 1
        return i

    if mode == "type":
        seqtype(0)
        return out
    if mode == "pattern":
        out.extend(_pattern_forms(toks))

    for k, t in toks:
        if k == "num":
            emit("xpath-literal", "double" if re.search("[eE]", t) else "decimal" if "." in t else "integer")
        elif k == "str":
            emit("xpath-literal", "string")

    ctx = ["top"]
    end = False  # the previous token ends an operand
    step_axis = False  # the next node test follows an axis or `@`
    i = 0
    while i < n:
        k, t = toks[i]
        if k in ("num", "str", "var"):
            end, i = True, i + 1
            continue
        if k in ("name", "eq"):
            nxt = text(i + 1) if kind(i + 1) == "sym" else None
            if t.endswith(":*") or t.startswith("*:"):
                emit("xpath-name-test", re.sub(r"^[^*:]+", "ns", t) if t.endswith(":*") else t)
                if not step_axis:
                    emit("xpath-axis", "child (implicit)")
                end, step_axis, i = True, False, i + 1
            elif end and t in OP_KW:
                emit("xpath-operator", t)
                end, i = False, i + 1
            elif end and t in TYPE_OPS and kind(i + 1) == "name" and text(i + 1) == TYPE_OPS[t]:
                emit("xpath-operator", "%s %s" % (t, TYPE_OPS[t]))
                end, i = True, seqtype(i + 2)
            elif end and t == "as":
                end, i = True, seqtype(i + 1)
            elif t in ("if", "typeswitch", "switch") and nxt == "(":
                emit("xpath-operator", t)
                end, i = False, i + 1
            elif t in ("for", "some", "every", "let") and kind(i + 1) == "var":
                emit("xpath-operator", t)
                end, i = False, i + 1
            elif t in ("map", "array") and nxt == "{":
                emit("xpath-operator", t + "-constructor")
                end, i = False, i + 1
            elif nxt == "(" and t == "function":
                emit("xpath-operator", "inline-function")
                ctx.append("pending-params")
                end, i = False, i + 1
            elif nxt == "(" and t in KIND_TESTS:
                emit("xpath-kind-test", t + "()")
                if not step_axis:
                    emit("xpath-axis", "child (implicit)")
                end, step_axis, i = True, False, _match(toks, i + 1) + 1
            elif nxt == "(":
                extra = 1 if is_sym(i - 1, "=>") else 0
                name = _norm(t, resolve)
                emit("xpath-function", "%s/%d" % (name, _arity(toks, i + 1) + extra))
                if name.startswith("xs:"):
                    emit("xpath-type", name)
                ctx.append("pending-call")
                end, i = False, i + 1
            elif nxt == "::":
                if t not in AXES:
                    raise InventoryError("unknown axis %r" % t)
                emit("xpath-axis", t)
                end, step_axis, i = False, True, i + 2
            elif nxt == "#" and kind(i + 2) == "num":
                emit("xpath-function", "%s/%s" % (_norm(t, resolve), text(i + 2)))
                emit("xpath-operator", "#")
                end, i = True, i + 3
            else:
                if not step_axis:
                    emit("xpath-axis", "child (implicit)")
                end, step_axis, i = True, False, i + 1
            continue
        # symbols
        if t == "(":
            top = ctx[-1]
            if top in ("pending-call", "pending-params"):
                ctx[-1] = top[8:]
            elif end:
                emit("xpath-operator", "dynamic-call")
                ctx.append("call")
            else:
                ctx.append("group")
            end = False
        elif t in (")", "]", "}"):
            if len(ctx) < 2:
                raise InventoryError("unbalanced %r in XPath" % t)
            ctx.pop()
            end = True
        elif t == "[":
            emit("xpath-operator", "predicate" if end else "array-constructor")
            ctx.append("pred" if end else "array")
            end = False
        elif t == "{":
            ctx.append("block")
            end = False
        elif t == ",":
            if ctx[-1] in ("top", "group", "pred", "block"):
                emit("xpath-operator", ",")
            end = False
        elif t == "//":
            emit("xpath-axis", "//")
            end = False
        elif t == "@":
            emit("xpath-axis", "@")
            end, step_axis = False, True
        elif t == "..":
            emit("xpath-axis", "..")
            end = True
        elif t == ".":
            emit("xpath-operator", ".")
            end = True
        elif t == "*":
            if end:
                emit("xpath-operator", "*")
                end = False
            else:
                emit("xpath-name-test", "*")
                if not step_axis:
                    emit("xpath-axis", "child (implicit)")
                end, step_axis = True, False
        elif t in ("+", "-"):
            emit("xpath-operator", t if end else "unary" + t)
            end = False
        elif t == "?":
            if end or not (is_sym(i + 1, ",") or is_sym(i + 1, ")")):
                emit("xpath-operator", "lookup")
                if kind(i + 1) in ("name", "num") or is_sym(i + 1, "*"):
                    i += 1
                end = True
            else:
                emit("xpath-operator", "argument-placeholder")
                end = False
        elif t in SYM_OPS:
            emit("xpath-operator", t)
            end = False
        else:
            raise InventoryError("unexpected %r in XPath" % t)
        i += 1
    return out


def _pattern_forms(toks):
    first = toks[0] if toks else ("", "")
    if first[1] in ("/", "//"):
        forms = {"absolute"}
    elif first[0] == "var":
        forms = {"variable-start"}
    elif first[0] == "name" and len(toks) > 1 and toks[1][1] == "(" and first[1] not in KIND_TESTS:
        forms = {"function-start"}
    else:
        forms = {"relative"}
    depth = 0
    for j, (k, t) in enumerate(toks):
        if k == "sym":
            depth += t in "([{"
            depth -= t in ")]}"
            if t == "[":
                forms.add("predicate")
            elif t == "//" and j > 0:
                forms.add("descendant-step")
        if depth == 0 and (t == "|" or (k == "name" and t == "union")):
            forms.add("union")
    return [("xpath-pattern", f) for f in sorted(forms)]


def avt_classify(value, resolve):
    """Rows for the expressions inside the attribute value template value."""
    out, i, n = [], 0, len(value)
    while i < n:
        c = value[i]
        if c in "{}" and value.startswith(c * 2, i):
            i += 2
        elif c == "{":
            toks, end = lex(value, i + 1, until_brace=True)
            out.extend(_classify_tokens(toks, "expr", resolve))
            i = end + 1
        elif c == "}":
            raise InventoryError("unmatched } in attribute value template: %r" % value[:60])
        else:
            i += 1
    return out


# --- XML walk ---------------------------------------------------------------------

XSL_EXPR = {
    "select", "test", "use", "group-by", "group-adjacent", "use-when", "xpath", "context-item",
    "namespace-context", "with-params",
}
XSL_EXPR_BY_ELEM = {("number", "value"), ("accumulator", "initial-value"), ("map-entry", "key")}
XSL_PATTERN = {"match", "count", "from", "group-starting-with", "group-ending-with"}
XSL_TYPE = {"as"}
XSL_AVT = {
    "element": {"name", "namespace"},
    "attribute": {"name", "namespace", "separator"},
    "namespace": {"name"},
    "processing-instruction": {"name"},
    "number": {"format", "lang", "letter-value", "ordinal", "grouping-separator", "grouping-size"},
    "sort": {"lang", "order", "collation", "stable", "case-order", "data-type"},
    "message": {"terminate"},
    "analyze-string": {"regex", "flags"},
    "value-of": {"separator"},
    "result-document": {"format", "href", "method", "indent", "encoding"},
    "for-each-group": {"collation"},
    "key": {"collation"},
}
SCH_EXPR = {
    ("let", "value"), ("value-of", "select"), ("assert", "test"), ("report", "test"),
    ("assert", "subject"), ("report", "subject"), ("rule", "subject"), ("name", "path"),
    ("key", "path"), ("pattern", "documents"),
}
SCH_PATTERN = {("rule", "context"), ("key", "match")}
XSD_EXPR = {
    ("selector", "xpath"), ("field", "xpath"), ("assert", "test"), ("assertion", "test"),
    ("alternative", "test"),
}
XSD_TYPE_ATTRS = {"type", "base", "itemType", "memberTypes", "ref"}
VALUE_ATTRS = {
    "version", "method", "queryBinding", "schemaVersion", "defaultPhase", "use", "form",
    "elementFormDefault", "attributeFormDefault", "processContents", "maxOccurs", "minOccurs",
    "mixed", "nillable", "abstract", "final", "block",
}
XSD_PARTICLES = {"all", "any", "choice", "element", "group", "sequence"}
LOCATION_FUNCTIONS = {
    "document", "key", "doc", "doc-available", "collection", "uri-collection", "unparsed-text",
    "unparsed-text-lines", "unparsed-text-available", "current-date", "current-dateTime",
    "current-time", "implicit-timezone",
}
LOCATION_ELEMENTS = {
    (NS_XSL, "key"), (NS_XSL, "function"), (NS_XSL, "import"), (NS_XSL, "include"),
    (NS_XSL, "import-schema"), (NS_SCH, "include"),
}


def _clean(v):
    return re.sub(r"\s+", " ", v.strip())


def _xsd_defaults(local, is_global):
    """(attribute, value) an XSD element reads when it does not carry the attribute."""
    if local in ("any", "anyAttribute"):
        yield "processContents", "strict"
        yield "namespace", "##any"
    if local in XSD_PARTICLES and not is_global:
        yield "minOccurs", "1"
        yield "maxOccurs", "1"
    if local == "attribute" and not is_global:
        yield "use", "optional"
    if local == "complexType":
        yield "mixed", "false"
        yield "abstract", "false"


def scan_xml(data, name, seeds=None):
    """(Counter of (category, construct), [(construct, line)]) for one XML document.

    A set passed as `seeds` collects the text of every XPath expression and pattern read."""
    rows, locs = collections.Counter(), []
    stack = [{}]  # prefix -> uri
    parents = [("", "")]  # (uri, local) of the open elements
    pending = {}
    fallback = {}  # prefix -> uri from sch:ns
    resolve = lambda p: stack[-1].get(p, fallback.get(p))
    xsl_depth = [0]
    cap = []  # [element, line, text parts]
    p = expat.ParserCreate(namespace_separator=SEP)
    p.SetParamEntityParsing(expat.XML_PARAM_ENTITY_PARSING_NEVER)

    def add(cat, con, n=1):
        rows[(cat, con)] += n

    def expr(label, value, mode, line):
        if seeds is not None and mode in ("expr", "pattern"):
            seeds.add(_clean(value))
        if mode != "avt" or "{" in value:
            add("xpath-source", label)
        try:
            found = classify(value, mode, resolve) if mode != "avt" else avt_classify(value, resolve)
        except InventoryError as e:
            raise InventoryError("%s:%d: %s in %s" % (name, line, e, label))
        for cat, con in found:
            add(cat, con)
            if cat == "xpath-function":
                base = con.rsplit("/", 1)[0]
                if base in LOCATION_FUNCTIONS:
                    locs.append((base + "()", line))

    def split(qn):
        return tuple(qn.split(SEP, 1)) if SEP in qn else ("", qn)

    def tag(uri, local):
        return _norm("Q{%s}%s" % (uri, local), resolve) if uri else local

    def start_ns(prefix, uri):
        pending[prefix or ""] = uri or ""

    def start(qn, attrs):
        if pending:
            scope = dict(stack[-1])
            scope.update(pending)
            pending.clear()
            stack.append(scope)
        else:
            stack.append(stack[-1])
        line = p.CurrentLineNumber
        uri, local = split(qn)
        et = tag(uri, local)
        parent = parents[-1]
        parents.append((uri, local))
        attrs = {split(a): v for a, v in attrs.items()}
        if (uri, local) in LOCATION_ELEMENTS:
            locs.append((et, line))
        if uri == NS_XSL:
            xsl_depth[0] += 1
            add("xslt-element", et)
            for (au, al), v in attrs.items():
                if au:
                    add("xslt-attribute", "%s/@%s" % (et, tag(au, al)))
                    continue
                add("xslt-attribute", "%s/@%s" % (et, al))
                lab = "%s/@%s" % (et, al)
                if al in VALUE_ATTRS:
                    add("xslt-value", "%s=%s" % (lab, _clean(v)))
                if al in XSL_EXPR or (local, al) in XSL_EXPR_BY_ELEM:
                    expr(lab, v, "expr", line)
                elif al in XSL_PATTERN:
                    expr(lab, v, "pattern", line)
                elif al in XSL_TYPE:
                    expr(lab, v, "type", line)
                elif al in XSL_AVT.get(local, ()):
                    expr("avt:" + lab, v, "avt", line)
        elif uri == NS_SCH:
            add("schematron-element", et)
            if local == "ns":
                fallback[attrs.get(("", "prefix"), "")] = attrs.get(("", "uri"), "")
            for (au, al), v in attrs.items():
                lab = "%s/@%s" % (et, tag(au, al))
                add("schematron-attribute", lab)
                if al in VALUE_ATTRS:
                    add("schematron-value", "%s=%s" % (lab, _clean(v)))
                if (local, al) in SCH_EXPR:
                    expr(lab, v, "expr", line)
                elif (local, al) in SCH_PATTERN:
                    expr(lab, v, "pattern", line)
        elif uri == NS_XSD:
            add("xsd-element", et)
            if local in ("extension", "restriction"):
                add("xsd-context", "%s/%s" % (tag(*parent), et))
            for al, v in _xsd_defaults(local, parent == (NS_XSD, "schema")):
                if ("", al) not in attrs:
                    add("xsd-value", "%s/@%s=%s" % (et, al, v))
            for (au, al), v in attrs.items():
                lab = "%s/@%s" % (et, tag(au, al))
                add("xsd-attribute", lab)
                wildcard_namespace = al == "namespace" and local in ("any", "anyAttribute")
                if al in VALUE_ATTRS or wildcard_namespace:
                    add("xsd-value", "%s=%s" % (lab, _clean(v)))
                if (local, al) in XSD_EXPR:
                    expr(lab, v, "expr", line)
                if not au and al in XSD_TYPE_ATTRS and al != "ref":
                    for qn_ in v.split():
                        norm = _norm(qn_, resolve)
                        if norm.startswith("xs:"):
                            add("xsd-builtin-type", norm)
        elif uri == NS_SC:
            add("scenarios-element", et)
            for (au, al), v in attrs.items():
                add("scenarios-attribute", "%s/@%s" % (et, tag(au, al)))
            if local in ("match", "acceptMatch"):
                cap.append([et, line, []])
        elif xsl_depth[0]:
            add("xslt-literal-result-element", et)
            for (au, al), v in attrs.items():
                if au == NS_XSL:
                    add("xslt-attribute", "lre/@xsl:%s" % al)
                    if al in XSL_EXPR:
                        expr("lre/@xsl:%s" % al, v, "expr", line)
                else:
                    add("xslt-literal-result-attribute", tag(au, al))
                    expr("avt:lre/@%s" % tag(au, al), v, "avt", line)
        else:
            add("other-element", et)

    def end(qn):
        stack.pop()
        parents.pop()
        uri, local = split(qn)
        if uri == NS_XSL:
            xsl_depth[0] -= 1
        if cap and uri == NS_SC and local in ("match", "acceptMatch"):
            label, line, parts = cap.pop()
            expr(label, "".join(parts), "expr", line)

    def chars(d):
        if cap:
            cap[-1][2].append(d)

    def doctype(dname, sysid, pubid, has_subset):
        if sysid or pubid:
            raise InventoryError("%s: DOCTYPE names an external DTD (%s)" % (name, sysid or pubid))
        add("xml", "doctype")
        if has_subset:
            add("xml", "doctype-internal-subset")

    def entity(ename, is_param, value, base, sysid, pubid, notation):
        if sysid or pubid:
            raise InventoryError("%s: external entity %r declared (%s)" % (name, ename, sysid or pubid))
        add("xml", "entity-decl")

    p.StartNamespaceDeclHandler = start_ns
    p.StartElementHandler = start
    p.EndElementHandler = end
    p.CharacterDataHandler = chars
    p.StartDoctypeDeclHandler = doctype
    p.EntityDeclHandler = entity
    p.AttlistDeclHandler = lambda *a: add("xml", "attlist-decl")
    p.ElementDeclHandler = lambda *a: add("xml", "element-decl")
    try:
        p.Parse(data, True)
    except expat.ExpatError as e:
        raise InventoryError("%s: not well-formed XML (%s)" % (name, e))
    return rows, locs


# --- artefacts ----------------------------------------------------------------------


def _glob(pattern):
    out, i = [], 0
    while i < len(pattern):
        if pattern.startswith("**/", i):
            out.append("(?:.*/)?")
            i += 3
        elif pattern[i] == "*":
            out.append("[^/]*")
            i += 1
        elif pattern[i] == "?":
            out.append("[^/]")
            i += 1
        else:
            out.append(re.escape(pattern[i]))
            i += 1
    return re.compile("".join(out) + r"\Z")


def _select(artefact, globs, names):
    """Members of names matched by the globs; a glob matching nothing is an error."""
    chosen = set()
    for g in globs:
        hit = [m for m in names if _glob(g).match(m)]
        if not hit:
            raise InventoryError("%s: include %r matches nothing" % (artefact, g))
        chosen.update(hit)
    return sorted(chosen)


def _zip(source, label):
    """The archive and the names of its files."""
    try:
        z = zipfile.ZipFile(source)
    except zipfile.BadZipFile as e:
        raise InventoryError("%s: not a zip archive (%s)" % (label, e))
    return z, [n for n in z.namelist() if not n.endswith("/")]


def members(entry, globs, root):
    """Yield (member, bytes) for one manifest entry after verifying its hash.

    A glob `<zip member>.zip/<glob>` reads from the archive inside an archive."""
    base = os.path.join(root, entry["id"])
    if entry["access"] != "git-commit":
        name = entry.get("file") or fetch.direct_name(entry)
        path = os.path.join(base, name)
        label = "%s/%s" % (entry["id"], name)
        if not os.path.isfile(path):
            raise InventoryError("%s: file not found" % label)
        actual = fetch.sha256_file(path)
        if actual != entry["sha256"]:
            raise InventoryError("%s: SHA-256 %s differs from the pin %s" % (label, actual, entry["sha256"]))
        z, names = _zip(path, label)
        direct, nested = [], collections.defaultdict(list)
        for g in globs:
            outer, found, inner = g.partition(".zip/")
            if found:
                nested[outer + ".zip"].append(inner)
            else:
                direct.append(g)
        for m in _select(label, direct, names):
            yield m, z.read(m)
        for outer, inner_globs in nested.items():
            for m in _select(label, [outer], names):
                deeper_label = "%s/%s" % (label, m)
                deeper, deeper_names = _zip(io.BytesIO(z.read(m)), deeper_label)
                for n in _select(deeper_label, inner_globs, deeper_names):
                    yield "%s/%s" % (m, n), deeper.read(n)
        return
    if not os.path.exists(os.path.join(base, ".git")):
        raise InventoryError("%s/: not a git checkout" % entry["id"])
    sub = entry.get("path_in_repo", "")
    try:
        actual = fetch.tree_hash(os.path.join(base, sub))
    except fetch.EntryError as e:
        raise InventoryError("%s/: %s" % (entry["id"], e))
    if actual != entry["sha256"]:
        raise InventoryError("%s/: tree hash %s differs from the pin %s" % (entry["id"], actual, entry["sha256"]))
    # Tracked files only: the tree hash covers exactly those.
    listing = subprocess.run(["git", "-C", base, "ls-files", "-z", "--", sub or "."], capture_output=True)
    if listing.returncode != 0:
        raise InventoryError("%s/: git ls-files failed" % entry["id"])
    names = [n.decode("utf-8", "surrogateescape") for n in listing.stdout.split(b"\0") if n]
    for m in _select("%s/" % entry["id"], globs, [n[len(sub):] for n in names if n.startswith(sub)]):
        with open(os.path.join(base, sub, m), "rb") as f:
            yield m, f.read()


def run(root, manifest, selection, seeds=None):
    """The complete inventory text for the artefact directory root; see scan_xml for `seeds`."""
    entries = {e["id"]: e for e in manifest["artefacts"]}
    rows = []
    for art_id, globs in selection.items():
        if art_id not in entries:
            raise InventoryError("%s: not in the manifest" % art_id)
        for member, raw in members(entries[art_id], globs, root):
            art = "%s/%s" % (art_id, member)
            counts, locs = scan_xml(raw, art, seeds)
            rows += [(c, k, art, n) for (c, k), n in counts.items()]
            rows += [("location", k, art, line) for k, line in locs]
    rows.sort()
    return "".join("%s\t%s\t%s\t%d\n" % r for r in rows)


def write_seeds(directory, texts):
    """One file per text in directory, named by the SHA-1 of its content; returns the count."""
    os.makedirs(directory, exist_ok=True)
    for text in texts:
        data = text.encode("utf-8")
        with open(os.path.join(directory, hashlib.sha1(data).hexdigest()), "wb") as f:
            f.write(data)
    return len(texts)


def main(argv):
    if argv[1:] == ["--self-test"]:
        self_test()
        return 0
    args = argv[1:]
    seed_dir = None
    if args[:1] == ["--seeds"] and len(args) > 1:
        seed_dir, args = args[1], args[2:]
    root = args[0] if args else os.environ.get("NOTAR_CORPUS")
    if not root or len(args) > 1:
        print("usage: inventory.py [ARTEFACT_DIR] | --seeds DIR [ARTEFACT_DIR] | --self-test"
              "  (default dir: $NOTAR_CORPUS)", file=sys.stderr)
        return 2
    try:
        manifest = fetch.load_manifest(fetch.MANIFEST)
    except ValueError as e:
        print("error: %s: %s" % (fetch.MANIFEST, e), file=sys.stderr)
        return 1
    try:
        with open(os.path.join(HERE, "selection.json"), encoding="utf-8") as f:
            selection = json.load(f)
    except (OSError, ValueError) as e:
        print("error: selection.json: %s" % e, file=sys.stderr)
        return 1
    seeds = set() if seed_dir else None
    try:
        text = run(root, manifest, selection, seeds)
        if seed_dir:
            print("%d expressions" % write_seeds(seed_dir, seeds))
    except (InventoryError, OSError) as e:
        print("error: %s" % e, file=sys.stderr)
        return 1
    if not seed_dir:
        sys.stdout.buffer.write(text.encode("utf-8"))
    return 0


# --- self-test ---------------------------------------------------------------

_NS = {"xs": "http://www.w3.org/2001/XMLSchema", "fn": "http://www.w3.org/2005/xpath-functions"}


def _rows(expr, mode="expr"):
    return set(classify(expr, mode, _NS.get))


def _avt(value):
    return set(avt_classify(value, _NS.get))


def _scan(xml, name="t.xml"):
    rows, locs = scan_xml(xml if isinstance(xml, bytes) else xml.encode("utf-8"), name)
    return set(rows), locs


def _counts(xml):
    return scan_xml(xml.encode("utf-8"), "t.xml")[0]


def _refused(xml, needle):
    try:
        scan_xml(xml.encode("utf-8"), "t.xml")
    except InventoryError as e:
        assert "t.xml" in str(e) and needle in str(e), str(e)
        return
    raise AssertionError("not refused: " + xml)


def _git(cwd, *args):
    cmd = ["git", "-c", "user.name=t", "-c", "user.email=t@example.org", "-C", cwd] + list(args)
    subprocess.run(cmd, check=True, capture_output=True)


def _fails(root, manifest, selection, *needles):
    try:
        run(root, manifest, selection)
    except InventoryError as e:
        assert all(n in str(e) for n in needles), str(e)
        return
    raise AssertionError("not refused: %r" % (needles,))


def _artefact_test():
    """Only selected, tracked, hash-verified members are read; every failure names its path."""
    with tempfile.TemporaryDirectory() as root:
        zdir, gdir = os.path.join(root, "z"), os.path.join(root, "g")
        os.makedirs(zdir)
        os.makedirs(os.path.join(gdir, "rules"))
        zpath = os.path.join(zdir, "pack.zip")
        inner = io.BytesIO()
        with zipfile.ZipFile(inner, "w") as z:
            z.writestr("x/c.xsd", "<c/>")
            z.writestr("x/d.txt", "d")
        with zipfile.ZipFile(zpath, "w") as z:
            z.writestr("keep/a.xml", "<a><b/></a>")
            z.writestr("other/b.xml", "<b/>")
            z.writestr("deep/in ner (1).zip", inner.getvalue())
            z.writestr("deep/broken.zip", "not a zip")
        _git(gdir, "init", "-q")
        for name in ("a.sch", "b.sch"):
            with open(os.path.join(gdir, "rules", name), "w") as f:
                f.write("<a/>")
        _git(gdir, "add", "rules/a.sch")
        _git(gdir, "commit", "-q", "-m", "one")
        manifest = {"references": [], "artefacts": [
            {"id": "z", "access": "direct", "url": "https://example.invalid/d/pack.zip", "sha256": fetch.sha256_file(zpath)},
            {"id": "g", "access": "git-commit", "sha256": fetch.tree_hash(gdir)},
        ]}
        selection = {"z": ["keep/*.xml"], "g": ["rules/*.sch"]}
        paths = {line.split("\t")[2] for line in run(root, manifest, selection).splitlines()}
        assert paths == {"z/keep/a.xml", "g/rules/a.sch"}, paths
        nested = {"z": ["deep/in ner (1).zip/**/*.xsd"]}
        paths = {line.split("\t")[2] for line in run(root, manifest, nested).splitlines()}
        assert paths == {"z/deep/in ner (1).zip/x/c.xsd"}, paths
        _fails(root, manifest, {"z": ["deep/in ner (1).zip/*.none"]}, "z/pack.zip", "matches nothing")
        _fails(root, manifest, {"z": ["deep/gone.zip/*"]}, "deep/gone.zip", "matches nothing")
        _fails(root, manifest, {"z": ["deep/broken.zip/*"]}, "deep/broken.zip", "not a zip")
        _fails(root, manifest, {**selection, "nope": ["*"]}, "nope", "not in the manifest")
        with open(os.path.join(gdir, "rules", "a.sch"), "w") as f:
            f.write("<a x='1'/>")
        _fails(root, manifest, selection, "g/", "differs")
        _git(gdir, "checkout", "-q", "--", "rules/a.sch")
        run(root, manifest, selection)
        with open(zpath, "r+b") as f:
            f.seek(30)
            f.write(b"\x00")
        _fails(root, manifest, selection, "z/pack.zip", "differs")
        os.remove(zpath)
        _fails(root, manifest, selection, "z/pack.zip", "file not found")


def self_test():
    F, K, O, A, T = "xpath-function", "xpath-kind-test", "xpath-operator", "xpath-axis", "xpath-type"
    r = _rows("a/text()")
    assert (K, "text()") in r and (F, "text/0") not in r, r
    r = _rows("node()[element(x)]")
    assert (K, "node()") in r and (K, "element()") in r and not any(c == F for c, _ in r), r
    r = _rows("if (a) then b else c")
    assert (O, "if") in r and (F, "if/1") not in r, r
    assert (F, "concat/2") in _avt("x{concat(a,b)}y")
    assert not any(c == F for c, _ in _avt("{{concat(a,b)}}"))
    assert (F, "concat/2") in _avt("{{lit}}{concat(a,b)}")
    assert (F, "concat/2") in _avt("{concat('}', b)}")
    r = _rows("sum(x) div 2")
    assert (F, "sum/1") in r and (O, "div") in r, r
    r = _rows("a/*")
    assert ("xpath-name-test", "*") in r and (O, "*") not in r, r
    r = _rows("2 * 3")
    assert (O, "*") in r and ("xpath-name-test", "*") not in r, r
    assert not any(c == F for c, _ in _rows("(: count( :) 1"))
    r = _rows("'it''s count(' = 'x'")
    assert not any(c == F for c, _ in r) and ("xpath-literal", "string") in r, r
    r = _rows("child::a/@b/../c//d")
    assert (A, "child") in r and (A, "@") in r and (A, "..") in r and (A, "//") in r, r
    r = _rows("$x instance of xs:integer? and xs:date('2020-01-01') cast as xs:string")
    assert (O, "instance of") in r and (O, "cast as") in r and (O, "and") in r, r
    assert (T, "xs:integer") in r and (T, "xs:date") in r and (T, "xs:string") in r, r
    assert (F, "xs:date/1") in r, r
    r = _rows("xs:integer*", "type")
    assert (T, "xs:integer") in r, r
    r = _rows("/a/b[c = 1] | d", "pattern")
    assert ("xpath-pattern", "absolute") in r and ("xpath-pattern", "union") in r and ("xpath-pattern", "predicate") in r, r
    r = _rows("tokenize(x, ',') => count()")
    assert (F, "tokenize/2") in r and (F, "count/1") in r and (O, "=>") in r, r
    sc = (
        '<scenarios xmlns="http://www.xoev.de/de/validator/framework/1/scenarios"><scenario>'
        "<match>exists(/a:B[. = 'x'])</match></scenario></scenarios>"
    )
    rows, locs = _scan(sc)
    assert ("xpath-function", "exists/1") in rows and ("xpath-source", "sc:match") in rows, rows
    rows, locs = _scan('<a xmlns:xsl="http://www.w3.org/1999/XSL/Transform">\n<xsl:key name="k" match="b" use="@c"/>\n<xsl:value-of select="document(\'x\')"/></a>')
    assert ("xsl:key", 2) in locs and ("document()", 3) in locs, locs
    _refused('<!DOCTYPE a SYSTEM "http://example.org/a.dtd"><a/>', "external")
    _refused('<!DOCTYPE a [<!ENTITY e SYSTEM "file:///etc/passwd">]><a/>', "external")
    rows, _ = _scan('<!DOCTYPE a [<!ENTITY e "v"><!ATTLIST a x CDATA #FIXED "y">]><a/>')
    assert ("xml", "doctype-internal-subset") in rows and ("xml", "entity-decl") in rows, rows
    rows, _ = _scan('<?xml version="1.0" encoding="ISO-8859-1"?><a>\xe4</a>'.encode("iso-8859-1"))
    assert rows, rows
    seeds = set()
    scan_xml(
        b'<a xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:value-of select=" x +\n 1 "/>'
        b'<xsl:value-of select="x + 1"/><b c="{avt()}"/></a>',
        "t.xml",
        seeds,
    )
    assert seeds == {"x + 1"}, seeds
    with tempfile.TemporaryDirectory() as d:
        assert write_seeds(d, seeds) == 1 and write_seeds(d, seeds) == 1
        assert len(os.listdir(d)) == 1
    xs = 'xmlns:xs="http://www.w3.org/2001/XMLSchema"'
    rows = _counts(
        "<xs:schema %s>"
        '<xs:element name="e"/>'
        '<xs:attribute name="g"/>'
        '<xs:complexType name="t"><xs:complexContent><xs:restriction base="xs:anyType">'
        '<xs:sequence minOccurs="0"><xs:any/><xs:element ref="e"/></xs:sequence>'
        '<xs:attribute name="a"/><xs:anyAttribute namespace="##other"/>'
        "</xs:restriction></xs:complexContent></xs:complexType>"
        '<xs:simpleType name="s"><xs:restriction base="xs:string"/></xs:simpleType>'
        "</xs:schema>" % xs
    )
    for value in (
        "xs:any/@processContents=strict", "xs:any/@namespace=##any", "xs:any/@minOccurs=1",
        "xs:any/@maxOccurs=1", "xs:anyAttribute/@processContents=strict",
        "xs:anyAttribute/@namespace=##other", "xs:sequence/@minOccurs=0",
        "xs:sequence/@maxOccurs=1", "xs:element/@minOccurs=1",
        "xs:attribute/@use=optional", "xs:complexType/@mixed=false",
        "xs:complexType/@abstract=false",
    ):
        assert rows[("xsd-value", value)] == 1, (value, rows)
    for absent in ("xs:any/@processContents", "xs:any/@namespace", "xs:attribute/@use"):
        assert ("xsd-attribute", absent) not in rows, (absent, rows)
    assert rows[("xsd-attribute", "xs:anyAttribute/@namespace")] == 1, rows
    assert rows[("xsd-context", "xs:complexContent/xs:restriction")] == 1, rows
    assert rows[("xsd-context", "xs:simpleType/xs:restriction")] == 1, rows
    rows = _counts(
        '<xs:schema %s><xs:complexType name="t"><xs:simpleContent><xs:extension base="xs:string">'
        '<xs:anyAttribute namespace="##local" processContents="lax"/>'
        "</xs:extension></xs:simpleContent></xs:complexType></xs:schema>" % xs
    )
    assert ("xsd-context", "xs:simpleContent/xs:extension") in rows, rows
    assert ("xsd-value", "xs:anyAttribute/@namespace=##local") in rows, rows
    assert ("xsd-value", "xs:anyAttribute/@namespace=##any") not in rows, rows
    assert ("xsd-value", "xs:anyAttribute/@processContents=strict") not in rows, rows
    _artefact_test()
    print("self-test ok")


if __name__ == "__main__":
    sys.exit(main(sys.argv))
