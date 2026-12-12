#!/usr/bin/env python3
"""Write crates/notar-conformance/unreachable.json: the rules no schema-valid invoice can make fire.

Usage: unreachable.py [--corpus DIR] [--out FILE]
       unreachable.py --check [--corpus DIR]
       unreachable.py --self-test

The packs are read from crates/notar-rules/packs (the embedded ones) and DIR/packs/*.pack (default DIR:
$NOTAR_CORPUS). For every pack version and invoice syntax, each assert and report of the rule files
that the scenarios of that syntax name is judged against the XML schema of each scenario that uses the
file. A schema error ends validation before any Schematron step, so a rule is listed only when every
one of its occurrences is one of
  - a constant test (an assert on true(), a report on false()),
  - a test the schema decides: an assert that holds in every document the schema accepts, a report that
    holds in none (an element the schema does not allow under the context, a count that the
    occurrence bounds fix, a required attribute),
  - a context no element of the schema matches,
  - a rule an earlier rule of the same pattern always takes: a compiled template of lower priority, or
    a source rule that follows, in the same mode and SchXslt pattern or the same pattern, whose context
    is a single element name `N` or `//N` without predicate, while every alternative of this rule's
    context ends in the element step `N`,
  - an assert on the value the scenario's match fixes to literals: `P = 'a' or P = 'b'` under a context
    that is the document element, P the pinned path, each pinned literal accepted,
  - an assert `normalize-space(P) != ''` where the schema requires P in every element of the context
    and its type (not a list or a union) is a date, a number or another type with no empty value,
  - an assert `contains(' A B ', concat(' ', normalize-space(.), ' '))` on the context element's own value
    (optionally guarded by `not(contains(normalize-space(.), ' '))`) where the schema types every element
    the context matches as a string enumeration (not a list or a union) whose codes, none holding a blank,
    all lie in the list.
An occurrence that cannot be resolved (an expression outside the subset below, a wildcard in the
content model, a prefix the file does not bind) keeps its rule off the list. A type counts as every type
derived from it, since an instance may name one with xsi:type.

--check regenerates the list in memory and fails when it differs from the file at --out (default
crates/notar-conformance/unreachable.json). Exit status: 0 written or equal, 1 differs or failure,
2 usage error.
"""
import argparse
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(HERE, "..", "packs"))
import build  # noqa: E402
import rulefiles  # noqa: E402


# --- the XPath subset ------------------------------------------------------------
#
# Boolean combinations (and, or, not), true(), false(), count(P) compared with a number, exists(P),
# P alone, and P compared with a value, where P is a path of child, attribute, parent and self steps,
# `//` and predicates, or a union of such. Everything else is `opaque`: it proves nothing.

TOKEN = re.compile(r"""\s*(?:(?P<string>'[^']*'|"[^"]*")|(?P<number>\d+(?:\.\d+)?)|(?P<variable>\$[\w.-]+)
    |(?P<name>(?:[A-Za-z_][\w.-]*:)?(?:[A-Za-z_][\w.-]*|\*)|\*)|(?P<symbol>//|\.\.|!=|<=|>=|[/|()\[\],@=<>.+*-]))""",
                   re.X)
COMPARISONS = ("=", "!=", "<", "<=", ">", ">=")
OPAQUE = ("opaque",)
STEP_OPENERS = ("/", "[")


class Unsupported(Exception):
    """An expression outside the subset."""


def tokenize(text):
    tokens, at = [], 0
    while text[at:].strip():
        m = TOKEN.match(text, at)
        if not m:
            raise Unsupported(text)
        tokens.append((m.lastgroup, m.group(m.lastgroup)))
        at = m.end()
    return tokens


class Parser:
    def __init__(self, text):
        self.tokens, self.at = tokenize(text), 0

    def peek(self, offset=0):
        i = self.at + offset
        return self.tokens[i] if i < len(self.tokens) else (None, None)

    def take(self, value=None):
        token = self.peek()
        if token[0] is None or (value is not None and token[1] != value):
            raise Unsupported(value)
        self.at += 1
        return token

    def at_symbol(self, *values):
        kind, value = self.peek()
        return kind == "symbol" and value in values

    def done(self):
        return self.at == len(self.tokens)

    def expression(self):
        left = self.conjunction()
        while self.peek() == ("name", "or"):
            self.take()
            left = ("or", left, self.conjunction())
        return left

    def conjunction(self):
        left = self.comparison()
        while self.peek() == ("name", "and"):
            self.take()
            left = ("and", left, self.comparison())
        return left

    def comparison(self):
        left = self.union()
        if self.at_symbol(*COMPARISONS):
            operator = self.take()[1]
            return ("compare", operator, left, self.union())
        return left

    def union(self):
        parts = [self.primary()]
        while self.at_symbol("|"):
            self.take()
            parts.append(self.primary())
        if len(parts) == 1:
            return parts[0]
        if any(p[0] != "path" for p in parts):
            raise Unsupported("union")
        return ("union", parts)

    def primary(self):
        kind, value = self.peek()
        if kind in ("string", "number"):
            self.take()
            return ("literal", value)
        if kind == "variable":
            self.take()
            return OPAQUE
        if self.at_symbol("("):
            self.take()
            inner = self.expression()
            self.take(")")
            if self.at_symbol(*STEP_OPENERS):
                if inner[0] not in ("path", "union"):
                    raise Unsupported("steps after a parenthesis")
                return self.path(inner)
            return inner
        if kind == "name" and self.peek(1) == ("symbol", "(") and value not in ("text", "node"):
            return self.call()
        return self.path(None)

    def call(self):
        name = self.take()[1]
        self.take("(")
        if name in ("true", "false"):
            self.take(")")
            return ("constant", name == "true")
        if name in ("not", "count", "exists"):
            inner = self.expression()
            self.take(")")
            if name == "not":
                return ("not", inner)
            if inner[0] not in ("path", "union"):
                raise Unsupported(name)
            return ("count", inner) if name == "count" else inner
        depth = 1
        while depth:
            depth += {"(": 1, ")": -1}.get(self.take()[1], 0)
        if self.at_symbol(*STEP_OPENERS):
            raise Unsupported("steps after a call")
        return OPAQUE

    def path(self, base):
        """('path', start, base, steps): start is '' (relative), '/' or '//'; a step is (descendant, kind,
        name, predicated), kind child, attribute, parent or self."""
        start = ""
        if base is None and self.at_symbol("/", "//"):
            start = self.take()[1]
            if start == "/" and not (self.peek()[0] == "name" or self.at_symbol("@", "..", ".")):
                raise Unsupported("the document node")
        steps, descendant = [], start == "//"
        first = base is None
        while True:
            if not first:
                if not self.at_symbol("/", "//"):
                    break
                descendant = self.take()[1] == "//"
            first = False
            if self.at_symbol("@"):
                self.take()
                if self.peek()[0] != "name":
                    raise Unsupported("attribute name")
                step = (descendant, "attribute", self.take()[1], False)
            elif self.at_symbol(".."):
                self.take()
                step = (descendant, "parent", None, False)
            elif self.at_symbol("."):
                self.take()
                step = (descendant, "self", None, False)
            elif self.peek()[0] == "name" and self.peek(1) != ("symbol", "("):
                step = (descendant, "child", self.take()[1], False)
            else:
                raise Unsupported("step")
            while self.at_symbol("["):
                self.take()
                depth = 1
                while depth:
                    depth += {"[": 1, "]": -1}.get(self.take()[1], 0)
                step = step[:3] + (True,)
            steps.append(step)
        return ("path", start, base, steps)


def parse(text):
    """The syntax tree of an expression of the subset, OPAQUE for any other."""
    try:
        parser = Parser(text)
        tree = parser.expression()
        return tree if parser.done() else OPAQUE
    except Unsupported:
        return OPAQUE


# --- what the schema decides --------------------------------------------------


class Nodes:
    """The nodes a path selects from one context element: the declarations they can have and bounds on
    their number; `unknown` when the content model cannot say. `notes` are the facts it rests on."""

    def __init__(self, decls, lo, hi, notes=(), unknown=False):
        self.decls, self.lo, self.hi, self.notes, self.unknown = frozenset(decls), lo, hi, tuple(notes), unknown


UNKNOWN = Nodes((), 0, rulefiles.INF, unknown=True)


def show(n):
    return "unbounded" if n == rulefiles.INF else str(n)


def labels(decls):
    return ", ".join(sorted({d.type.label for d in decls})[:3])


class Judge:
    """Decides tests against one XML schema and the prefixes of one rule file."""

    def __init__(self, schema, namespaces):
        self.schema, self.namespaces = schema, namespaces
        self.open_decls = [d for d in schema.decls if d.type.open_children]
        self.file = schema.path.rpartition("/")[2]

    def name_test(self, text):
        """A predicate on expanded names for the name test `text`, None when its prefix is unbound."""
        prefix, _, local = text.rpartition(":")
        if prefix and self.namespaces.get(prefix) is None:
            return None
        namespace = self.namespaces[prefix] if prefix else None
        if namespace == "http://www.w3.org/2001/XMLSchema-instance":
            return None
        if local == "*":
            return lambda q: not prefix or q[0] == namespace
        return lambda q: q == (namespace, local)

    def closure(self, decls):
        seen, todo = set(), list(decls)
        while todo:
            d = todo.pop()
            if d not in seen:
                seen.add(d)
                todo += [c for _, _, c in d.type.children.values()]
        return seen

    def nodes(self, path, context):
        _, start, base, steps = path
        if base is not None:
            current = self.union(base, context)
        else:
            current = None if start else Nodes([context], 1, 1)
        for index, (descendant, kind, name, predicated) in enumerate(steps):
            if current is not None and current.unknown:
                return UNKNOWN
            if kind == "attribute":
                if index != len(steps) - 1 or current is None:
                    return UNKNOWN
                current = self.attribute_step(current, name)
            elif kind == "child":
                current = self.child_step(current, name, descendant)
            elif kind == "parent":
                if current is None or descendant or self.open_decls:
                    return UNKNOWN
                parents = set().union(*(self.schema.parents.get(d, set()) for d in current.decls))
                current = Nodes(parents, 0, current.hi, current.notes)
            elif descendant or current is None:
                return UNKNOWN
            if predicated and not current.unknown:
                current = Nodes(current.decls, 0, current.hi, current.notes)
        return UNKNOWN if current is None else current

    def union(self, tree, context):
        parts = [tree] if tree[0] == "path" else tree[1]
        results = [self.nodes(p, context) for p in parts]
        if any(r.unknown for r in results):
            return UNKNOWN
        return Nodes(set().union(*(r.decls for r in results)), max(r.lo for r in results), sum(r.hi for r in results),
                     [n for r in results for n in r.notes])

    def child_step(self, current, name, descendant):
        match = self.name_test(name)
        if match is None or self.open_decls and current is None:
            return UNKNOWN
        if current is None:
            found = [d for d in self.schema.decls if match(d.name) and (descendant or d.is_global)]
            notes = [] if found else ["the schema %s has no element %s" % (self.file, name)]
            return Nodes(found, 0, (rulefiles.INF if descendant else 1) if found else 0, notes)
        sources = self.closure(current.decls) if descendant else current.decls
        if any(d.type.open_children for d in sources):
            return UNKNOWN
        found, low, high = set(), rulefiles.INF, 0
        for d in sources:
            hit = [v for q, v in d.type.children.items() if match(q)]
            found |= {c for _, _, c in hit}
            low, high = min(low, sum(v[0] for v in hit)), max(high, sum(v[1] for v in hit))
        if not sources:
            return Nodes((), 0, 0, current.notes)
        where = labels(current.decls)
        if not found:
            note = "no element %s in %s" % (name, where)
        elif descendant:
            low, high = 0, rulefiles.INF
            note = "%s below %s" % (name, where)
        else:
            note = "%s occurs %s to %s times in %s" % (name, show(low), show(high), where)
        return Nodes(found, rulefiles.mul(current.lo, low), rulefiles.mul(current.hi, high), current.notes + (note,))

    def attribute_step(self, current, name):
        match = self.name_test(name)
        if match is None or name.endswith("*") or any(d.type.open_attributes for d in current.decls):
            return UNKNOWN
        if not current.decls:
            return Nodes((), 0, 0, current.notes)
        low, high = rulefiles.INF, 0
        for d in current.decls:
            uses = [use for q, use in d.type.attributes.items() if match(q)]
            low, high = min(low, 1 if "required" in uses else 0), max(high, 1 if uses else 0)
        where = labels(current.decls)
        if high == 0:
            note = "no attribute %s in %s" % (name, where)
        else:
            note = "attribute %s is %s in %s" % (name, "required" if low else "optional", where)
        return Nodes((), rulefiles.mul(current.lo, low), rulefiles.mul(current.hi, high), current.notes + (note,))

    def selected(self, tree, context):
        return self.union(tree, context) if tree[0] == "union" else self.nodes(tree, context)

    def truth(self, tree, context):
        """(proof that the expression is always true, proof that it is always false); each a tuple of notes
        or None."""
        kind = tree[0]
        if kind == "constant":
            return (("constant true()",), None) if tree[1] else (None, ("constant false()",))
        if kind == "not":
            true, false = self.truth(tree[1], context)
            return false, true
        if kind in ("and", "or"):
            (t1, f1), (t2, f2) = self.truth(tree[1], context), self.truth(tree[2], context)
            both = lambda a, b: a + b if a and b else None
            either = lambda a, b: a or b
            return (both(t1, t2), either(f1, f2)) if kind == "and" else (either(t1, t2), both(f1, f2))
        if kind in ("path", "union"):
            found = self.selected(tree, context)
            if found.unknown:
                return None, None
            notes = found.notes or ("the node set",)
            return (notes if found.lo >= 1 else None), (notes if found.hi == 0 else None)
        if kind == "compare":
            return self.compare(tree, context)
        return None, None

    def compare(self, tree, context):
        _, operator, left, right = tree
        if left[0] == "literal" and right[0] != "literal":
            left, right = right, left
            operator = {"<": ">", "<=": ">=", ">": "<", ">=": "<="}.get(operator, operator)
        if left[0] == "count" and right[0] == "literal" and re.fullmatch(r"\d+", right[1]):
            found = self.selected(left[1], context)
            if found.unknown:
                return None, None
            n, lo, hi = int(right[1]), found.lo, found.hi
            table = {"=": (lo == hi == n, n < lo or n > hi), "!=": (n < lo or n > hi, lo == hi == n),
                     "<": (hi < n, lo >= n), "<=": (hi <= n, lo > n), ">": (lo > n, hi <= n), ">=": (lo >= n, hi < n)}
            true, false = table[operator]
            notes = found.notes or ("the count",)
            return (notes if true else None), (notes if false else None)
        # a comparison with an empty node set is false, whatever the operator and the other side
        for side in (left, right):
            if side[0] in ("path", "union"):
                found = self.selected(side, context)
                if not found.unknown and found.hi == 0:
                    return None, found.notes or ("the node set",)
        return None, None

    def context_decls(self, pattern):
        """The declarations whose elements a rule context can match, or None when that is not decided."""
        try:
            parser = Parser(pattern)
            alternatives = [parser.primary()]
            while parser.at_symbol("|"):
                parser.take()
                alternatives.append(parser.primary())
            if not parser.done():
                return None
        except Unsupported:
            return None
        found = set()
        for alternative in alternatives:
            matched = self.match_pattern(alternative)
            if matched is None:
                return None
            found |= matched
        return found

    def match_pattern(self, path):
        """The declarations that can be matched by the location path pattern `path`, None if undecided."""
        if path[0] != "path" or path[2] is not None or any(s[1] != "child" for s in path[3]):
            return None
        steps = [(s[0], self.name_test(s[2])) for s in path[3]]
        if any(match is None for _, match in steps):
            return None
        absolute = path[1] == "/"
        # an element no declaration covers may sit where a wildcard allows it, so only declared ones count
        if self.open_decls and any(not d.is_global for d in self.schema.decls if steps[-1][1](d.name)):
            return None

        def parents_of(decl):
            return self.schema.parents.get(decl, set()) | set(self.open_decls)

        def ancestors(decl):
            seen, todo = set(), [decl]
            while todo:
                for p in parents_of(todo.pop()):
                    if p not in seen:
                        seen.add(p)
                        todo.append(p)
            return seen

        def fits(decl, index):
            descendant, match = steps[index]
            if not match(decl.name):
                return False
            if index == 0:
                return decl.is_global or not absolute
            return any(fits(p, index - 1) for p in (ancestors(decl) if descendant else parents_of(decl)))

        return {d for d in self.schema.decls if fits(d, len(steps) - 1)}


def schema_proof(judge, occurrence):
    """The notes that prove `occurrence` never fires in a document the schema of `judge` accepts, or None."""
    decls = judge.context_decls(occurrence.context)
    if decls is None:
        return None
    if not decls:
        # with a wildcard in the schema an element it does not declare can still be a document's
        return None if judge.open_decls else ("no element of the schema %s matches the context" % judge.file,)
    tree = parse(occurrence.test)
    proofs = []
    for decl in decls:
        true, false = judge.truth(tree, decl)
        proof = true if occurrence.kind == "assert" else false
        if not proof:
            return None
        proofs.append(proof)
    notes = sorted({note for proof in proofs for note in proof})
    return tuple(notes if len(notes) <= 3 else notes[:3] + ["and %d more facts of that kind" % (len(notes) - 3)])


def top_level(text, separator):
    """`text` split at `separator` outside brackets, parentheses and quotes."""
    parts, depth, quote, start = [], 0, None, 0
    for at, char in enumerate(text):
        if quote:
            quote = None if char == quote else quote
        elif char in "'\"":
            quote = char
        elif char in "[(":
            depth += 1
        elif char in "])":
            depth -= 1
        elif char == separator and depth == 0:
            parts.append(text[start:at])
            start = at + 1
    return parts + [text[start:]]


NAME = re.compile(r"[A-Za-z_][\w.-]*(?::[A-Za-z_][\w.-]*)?")


def last_element_step(alternative):
    """The element name an alternative of a rule context ends in, None when its last step is not a plain
    name step (an attribute, a wildcard, an axis, a function)."""
    text = alternative.strip()
    while text.endswith("]"):
        depth = 0
        for at in range(len(text) - 1, -1, -1):
            depth += {"]": 1, "[": -1}.get(text[at], 0)
            if depth == 0:
                text = text[:at].rstrip()
                break
        else:
            return None
    step = top_level(text, "/")[-1].strip()
    return step if NAME.fullmatch(step) else None


def shadow_proof(occurrence, siblings):
    """The notes that prove an earlier rule of the same pattern takes every node `occurrence`'s context
    matches, or None. `siblings` are the occurrences of the same rule file."""
    names = {last_element_step(alternative) for alternative in top_level(occurrence.context, "|")}
    if len(names) != 1 or None in names:
        return None
    name = names.pop()
    for early in siblings:
        context = early.context.strip()
        if (early.pattern == occurrence.pattern and early.rank > occurrence.rank
                and context in (name, "//" + name)):
            return ("an earlier rule of the same pattern with the context %s takes every %s element" % (context, name),)
    return None


# --- what the scenario and the schema fix

STEPS = r"[\w.-]+:[\w.-]+(?:/[\w.-]+:[\w.-]+)*"
PIN = re.compile(r"exists\(\s*/(%s)\s*\[\s*(?:(%s)/text\(\)|\.)\s*=\s*(.*?)\s*\]\s*\)" % (STEPS, STEPS))
QUOTED = re.compile(r"""'([^']*)'|"([^"]*)\"""")
LITERAL = r"""(?:'[^']*'|"[^"]*")"""
NONEMPTY = re.compile(r"\(*\s*(?:normalize-space\(\s*({s})\s*\)|({s}))\s*!=\s*''\s*\)*".format(s=STEPS))
EQUALS = re.compile(r"\(*\s*({s})\s*=\s*{l}(?:\s+or\s+\1\s*=\s*{l})*\s*\)*".format(s=STEPS, l=LITERAL))
NO_EMPTY_VALUE = {"date", "dateTime", "time", "decimal", "integer", "int", "long", "short", "byte", "float", "double",
                  "positiveInteger", "nonNegativeInteger", "boolean", "gYear", "gYearMonth", "anyURI"}


def expanded(steps, namespaces):
    """The tuple of (namespace, local name) of each step of `p:a/p:b`, None when a prefix is unbound."""
    found = tuple((namespaces.get(prefix), local) for prefix, _, local in (s.partition(":") for s in steps.split("/")))
    return None if any(ns is None for ns, _ in found) else found


def pinned_values(scenario):
    """(path from the document element, set of literals): the text the scenario's match fixes at that path in
    every document it takes, None for any other match."""
    m = PIN.fullmatch(" ".join((scenario.match or "").split()))
    if not m:
        return None
    path, inside, values = m.groups()
    names = expanded(path + ("/" + inside if inside else ""), scenario.namespaces)
    literals = {a or b for a, b in QUOTED.findall(values)}
    leftover = QUOTED.sub("", values).replace("(", "").replace(")", "").replace(",", "").strip()
    return None if names is None or not literals or leftover else (names, literals)


def pinned_proof(scenario, occurrence):
    """The notes that prove that the assert `P = 'a' or P = 'b'`, whose context is the document element, only
    reads the value the scenario's match fixes and accepts each of them; None otherwise."""
    pins = pinned_values(scenario)
    test = " ".join(occurrence.test.split())
    if occurrence.kind != "assert" or pins is None:
        return None
    alternatives = [a.strip() for a in top_level(occurrence.context, "|")]
    if not all(re.fullmatch(r"/[\w.-]+:[\w.-]+", a) for a in alternatives):
        return None
    if pins[0][:1] not in {expanded(a[1:], occurrence.namespaces) for a in alternatives}:
        return None
    m = EQUALS.fullmatch(test)
    if not m:
        return None
    path, accepted = m.group(1), {a or b for a, b in QUOTED.findall(test)}
    if expanded(path, occurrence.namespaces) != pins[0][1:] or not pins[1] <= accepted:
        return None
    return ("the scenario's match fixes %s to %s, which the test accepts" % (path, ", ".join(sorted(map(repr, pins[1])))),)


def required_value_proof(judge, occurrence):
    """The notes that prove the assert `normalize-space(P) != ''` holds in every document the schema accepts:
    P is required in every element the context matches and its type is a date, a number or another type with
    no empty value; None otherwise."""
    m = NONEMPTY.fullmatch(" ".join(occurrence.test.split()))
    decls = judge.context_decls(occurrence.context)
    if occurrence.kind != "assert" or not m or not decls:
        return None
    tree = parse(m.group(1) or m.group(2))
    notes = []
    for decl in decls:
        found = judge.selected(tree, decl)
        types = [d.type.simple for d in found.decls]
        if (found.unknown or found.lo < 1 or not found.decls or None in types
                or any(t.base not in NO_EMPTY_VALUE or "variety" in t.facets for t in types)):
            return None
        notes += found.notes
    return tuple(sorted(set(notes)) + ["its type admits no empty value"])


LISTED = re.compile(r"\(*\s*(?:not\(\s*contains\(\s*normalize-space\(\s*\.\s*\)\s*,\s*' '\s*\)\s*\)\s+and\s+)?"
                    r"contains\(\s*'( [^']*)'\s*,\s*concat\(\s*' '\s*,\s*normalize-space\(\s*\.\s*\)\s*,\s*' '\s*\)\s*\)\s*\)*")
STRING_BASES = {"string", "token", "normalizedString"}


def enumerated_proof(judge, occurrence):
    """The notes that prove the assert on a literal code list over the context element's own value
    (`contains(' A B ', concat(' ', normalize-space(.), ' '))`, optionally guarded against a blank in the value)
    holds in every document the schema accepts: the type of every element the context matches enumerates codes
    without blanks, all inside the list, and is a string type (an enumerated number compares by value, not by
    spelling) that is neither a list nor a union; None otherwise."""
    m = LISTED.fullmatch(" ".join(occurrence.test.split()))
    decls = judge.context_decls(occurrence.context)
    if occurrence.kind != "assert" or not m or not decls:
        return None
    listed, notes = m.group(1), []
    for decl in decls:
        simple = decl.type.simple
        codes = simple.facets.get("enumeration") if simple else None
        if (not codes or simple.base not in STRING_BASES or "variety" in simple.facets
                or any(not c or " " in c or "\n" in c or "\t" in c or " %s " % c not in listed for c in codes)):
            return None
        notes.append("%s enumerates only %d codes, all in the list" % (decl.type.label, len(codes)))
    return tuple(sorted(set(notes))[:3])


# --- the list -----------------------------------------------------------------


def pack_entries(name, files):
    """The entries of one pack: {"pack", "syntax", "rule", "reason"} for each rule that is unreachable in
    every occurrence, sorted by syntax and rule."""
    scenarios = rulefiles.read_scenarios(files)
    schemas, occurrences, proofs = {}, {}, {}
    for scenario in scenarios:
        if scenario.schema not in schemas:
            schemas[scenario.schema] = rulefiles.Schema(files, scenario.schema)
        for path in scenario.rule_files:
            if path not in occurrences:
                occurrences[path] = rulefiles.read_occurrences(files, path)
    reasons = {}   # (syntax, rule) -> {(kind, test, notes): rule files}, None once an occurrence is not proven
    for scenario in scenarios:
        for path in scenario.rule_files:
            for occurrence in occurrences[path]:
                key = (scenario.syntax, occurrence.id)
                if reasons.setdefault(key, {}) is None:
                    continue
                cache = (scenario.schema, path, occurrence.context, occurrence.test, occurrence.kind,
                         occurrence.pattern, occurrence.rank, scenario.match)
                if cache not in proofs:
                    judge = Judge(schemas[scenario.schema], occurrence.namespaces)
                    proofs[cache] = (schema_proof(judge, occurrence) or shadow_proof(occurrence, occurrences[path])
                                     or required_value_proof(judge, occurrence) or enumerated_proof(judge, occurrence)
                                     or pinned_proof(scenario, occurrence))
                if proofs[cache] is None:
                    reasons[key] = None
                    continue
                test = " ".join(occurrence.test.split())
                held = reasons[key].setdefault((occurrence.kind, test if len(test) <= 160 else test[:157] + "...", proofs[cache]), [])
                if path.rpartition("/")[2] not in held:
                    held.append(path.rpartition("/")[2])
    return [{"pack": name, "syntax": syntax, "rule": rule,
             "reason": "; ".join("the %s %s never fires: %s (%s)" % (kind, test, "; ".join(notes), ", ".join(files))
                                 for (kind, test, notes), files in sorted(groups.items()))}
            for (syntax, rule), groups in sorted(reasons.items()) if groups]


def render(entries):
    return json.dumps(entries, indent=2, ensure_ascii=False) + "\n"


def difference(text, entries):
    """What the unreachable list `text` lacks or holds against the generated `entries`, None when equal."""
    try:
        held = json.loads(text)
    except ValueError as e:
        return "the list is not JSON: %s" % e
    key = lambda e: (e.get("pack"), e.get("syntax"), e.get("rule"))
    have, want = {key(e): e for e in held}, {key(e): e for e in entries}
    for k in sorted(set(have) | set(want), key=str):
        if k not in have:
            return "entry %s is missing from the list" % (k,)
        if k not in want:
            return "entry %s is in the list but is not unreachable" % (k,)
        if have[k] != want[k]:
            return "entry %s differs from the generated one" % (k,)
    return None if text == render(entries) else "the list is the generated one in other formatting"


# --- self-test ---------------------------------------------------------------

SCHEMA = """<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:t="urn:t" targetNamespace="urn:t"
    elementFormDefault="qualified">
  <xs:element name="%(root)s" type="t:RootType"/>
  <xs:element name="Head" type="t:HeadType"/>
  <xs:element name="Line" type="t:LineType"/>
  %(wildcard_element)s
  <xs:element name="Left" type="xs:string"/>
  <xs:element name="Right" type="xs:string"/>
  <xs:element name="Id" type="xs:string"/>
  <xs:element name="Note" type="xs:string"/>
  <xs:element name="Extra" type="xs:string"/>
  <xs:element name="Qty" type="xs:string"/>
  <xs:element name="Plus" type="xs:string"/>
  <xs:element name="Code" type="t:AbType"/>
  <xs:element name="Wide" type="t:AbcType"/>
  <xs:element name="Mixed" type="t:UnionCodeType"/>
  <xs:element name="Number" type="t:NumberType"/>
  <xs:simpleType name="AbType"><xs:restriction base="xs:token"><xs:enumeration value="A"/><xs:enumeration value="B"/></xs:restriction></xs:simpleType>
  <xs:simpleType name="AbcType"><xs:restriction base="xs:token"><xs:enumeration value="A"/><xs:enumeration value="B"/><xs:enumeration value="C"/></xs:restriction></xs:simpleType>
  <xs:simpleType name="UnionCodeType"><xs:union><xs:simpleType><xs:restriction base="xs:token"><xs:enumeration value="A"/></xs:restriction></xs:simpleType><xs:simpleType><xs:restriction base="xs:string"/></xs:simpleType></xs:union></xs:simpleType>
  <xs:simpleType name="NumberType"><xs:restriction base="xs:decimal"><xs:enumeration value="1"/><xs:enumeration value="2"/></xs:restriction></xs:simpleType>
  <xs:element name="Issued" type="xs:date"/>
  <xs:element name="Due" type="xs:date"/>
  <xs:element name="Either" type="t:EitherType"/>
  <xs:simpleType name="EitherType"><xs:union memberTypes="xs:date xs:string"/></xs:simpleType>
  <xs:complexType name="HeadPlusType"><xs:complexContent><xs:extension base="t:HeadType">
    <xs:sequence><xs:element ref="t:Plus" minOccurs="0"/></xs:sequence><xs:attribute name="flag" type="xs:string"/>
  </xs:extension></xs:complexContent></xs:complexType>
  <xs:complexType name="RootType"><xs:sequence>
    <xs:element ref="t:Head"/>
    <xs:element ref="t:Line" minOccurs="0" maxOccurs="unbounded"/>
    %(wildcard)s
    <xs:choice minOccurs="0"><xs:element ref="t:Left"/><xs:element ref="t:Right"/></xs:choice>
  </xs:sequence></xs:complexType>
  <xs:complexType name="HeadType"><xs:sequence>
    <xs:element ref="t:Id"/>
    <xs:element ref="t:Issued"/>
    <xs:element ref="t:Either"/>
    <xs:element ref="t:Due" minOccurs="0"/>
    <xs:element ref="t:Note" minOccurs="0" maxOccurs="2"/>
    %(extra)s
  </xs:sequence>
    <xs:attribute name="code" type="xs:string" use="required"/><xs:attribute name="mode" type="xs:string"/>
  </xs:complexType>
  <xs:complexType name="LineType"><xs:sequence><xs:element ref="t:Qty"/></xs:sequence></xs:complexType>
</xs:schema>"""

SCENARIOS = """<scenarios xmlns="http://www.xoev.de/de/validator/framework/1/scenarios">
  <scenario><name>UBL</name>
    <namespace prefix="t">urn:t</namespace>
    <match>exists(/t:Invoice[ t:Head/t:Id/text() = ('a1', 'a2') ])</match>
    <validateWithXmlSchema><resource><name>x</name><location>ubl.xsd</location></resource></validateWithXmlSchema>
    <validateWithSchematron><resource><name>r</name><location>ubl.sch</location></resource></validateWithSchematron>
  </scenario>
  <scenario><name>CII</name>
    <match>exists(/t:CrossIndustryInvoice[ t:Head ])</match>
    <validateWithXmlSchema><resource><name>x</name><location>cii.xsd</location></resource></validateWithXmlSchema>
    <validateWithSchematron><resource><name>r</name><location>cii.xsl</location></resource></validateWithSchematron>
    <validateWithSchematron><resource><name>r</name><location>cii-skeleton.xslt</location></resource></validateWithSchematron>
  </scenario>
</scenarios>"""

UBL_SCH = """<schema xmlns="http://purl.oclc.org/dsdl/schematron" queryBinding="xslt2">
  <ns prefix="t" uri="urn:t"/>
  <pattern abstract="true" id="no-child">
    <rule context="$ctx"><assert id="U-ABSTRACT" test="not($child)">m</assert></rule>
  </pattern>
  <pattern is-a="no-child"><param name="ctx" value="t:Line"/><param name="child" value="t:Gone2"/></pattern>
  <include href="more/inc.sch"/>
  <pattern>
    <rule context="t:Invoice">
      <assert id="U-CONST" test="true()">m</assert>
      <report id="U-CONST-REPORT" test="false()">m</report>
      <assert id="Z-SAME" test="true()">m</assert>
      <assert id="U-UNBOUNDED" test="count(t:Line) &lt;= 5">m</assert>
      <assert id="U-CHOICE" test="count(t:Left) &lt;= 1">m</assert>
      <assert id="U-CHOICE-MIN" test="t:Left">m</assert>
      <assert id="U-MIXED" test="true()">m</assert>
      <assert test="not(t:Nothing)">no id: ignored</assert>
    </rule>
    <rule context="t:Line"><assert id="U-ABSENT" test="not(t:Gone)">m</assert></rule>
    <rule context="t:Line[t:Qty = '1']"><assert id="U-PRED-CONTEXT" test="not(t:Gone)">m</assert></rule>
    <rule context="t:Head">
      <assert id="U-ONCE" test="count(t:Id) = 1">m</assert>
      <assert id="U-BOUND" test="(count(t:Note) &lt;= 2)">m</assert>
      <assert id="U-REQUIRED" test="@code">m</assert>
      <assert id="U-ALLOWED" test="not(t:Note)">m</assert>
      <assert id="U-OPAQUE" test="string-length(t:Id) &gt; 3">m</assert>
      <assert id="U-PRED" test="count(t:Id[. = 'x']) = 1">m</assert>
      <assert id="U-OPTIONAL-ATTRIBUTE" test="@mode">m</assert>
      <assert id="X-BOTH" test="not(t:Extra)">m</assert>
      <report id="U-NO-ATTRIBUTE" test="@nope">m</report>
      <assert id="U-DERIVED-ELEMENT" test="not(t:Plus)">m</assert>
      <report id="U-DERIVED-ATTRIBUTE" test="@flag">m</report>
    </rule>
    <rule context="t:Ext"><assert id="U-WILDCARD" test="not(t:Anything)">m</assert></rule>
    <rule context="t:Nowhere | t:Elsewhere"><assert id="U-NO-CONTEXT" test="t:Id">m</assert></rule>
  </pattern>
  <pattern>
    <rule context="t:Invoice"><assert id="U-MIXED" test="not(t:Left)">m</assert></rule>
  </pattern>
  <pattern>
    <rule context="t:Qty"><assert id="U-TAKES" test="t:Id">m</assert></rule>
    <rule context="t:Line/t:Qty | //t:Qty[. = 'x']"><assert id="U-TAKEN" test="t:Id">m</assert></rule>
    <rule context="t:Line[t:Qty]"><assert id="U-ENDS-IN-OTHER-NAME" test="t:Id">m</assert></rule>
  </pattern>
  <pattern>
    <rule context="t:Line/t:Qty"><assert id="U-NARROW-FIRST" test="t:Id">m</assert></rule>
    <rule context="t:Qty"><assert id="U-WIDE-LATER" test="t:Id">m</assert></rule>
  </pattern>
  <pattern>
    <rule context="t:Qty[. = 'x']"><assert id="U-PREDICATED-FIRST" test="t:Id">m</assert></rule>
    <rule context="t:Line/t:Qty"><assert id="U-AFTER-PREDICATED" test="t:Id">m</assert></rule>
  </pattern>
  <pattern>
    <rule context="t:Line/t:Qty"><assert id="U-OTHER-PATTERN" test="t:Id">m</assert></rule>
  </pattern>
  <pattern>
    <rule context="/t:Invoice">
      <assert id="U-PINNED-NONEMPTY" test="normalize-space(t:Head/t:Id) != ''">m</assert>
      <assert id="U-PINNED-SUPERSET" test="t:Head/t:Id = 'a1' or t:Head/t:Id = 'a2' or t:Head/t:Id = 'a3'">m</assert>
      <assert id="U-PINNED-LITERALS" test="t:Head/t:Id = 'a1' or t:Head/t:Id = 'a2'">m</assert>
      <assert id="U-PINNED-ONE-LITERAL" test="t:Head/t:Id = 'a1'">m</assert>
      <assert id="U-PINNED-OTHER-PATH" test="normalize-space(t:Head/t:Note) != ''">m</assert>
    </rule>
  </pattern>
  <pattern>
    <rule context="/t:Other"><assert id="U-PINNED-OTHER-ROOT" test="normalize-space(t:Head/t:Id) != ''">m</assert></rule>
  </pattern>
  <pattern>
    <rule context="t:Code"><assert id="U-ENUM-IN-LIST" test="((not(contains(normalize-space(.), ' ')) and contains(' A B C ', concat(' ', normalize-space(.), ' '))))">m</assert></rule>
    <rule context="t:Wide"><assert id="U-ENUM-OUTSIDE" test="contains(' A B ', concat(' ', normalize-space(.), ' '))">m</assert></rule>
    <rule context="t:Mixed"><assert id="U-ENUM-UNION" test="contains(' A B ', concat(' ', normalize-space(.), ' '))">m</assert></rule>
    <rule context="t:Number"><assert id="U-ENUM-NUMBER" test="contains(' 1 2 ', concat(' ', normalize-space(.), ' '))">m</assert></rule>
    <rule context="t:Id"><assert id="U-ENUM-NONE" test="contains(' A B ', concat(' ', normalize-space(.), ' '))">m</assert></rule>
  </pattern>
  <pattern>
    <rule context="t:Head">
      <assert id="U-DATE-NONEMPTY" test="normalize-space(t:Issued) != ''">m</assert>
      <assert id="U-STRING-NONEMPTY" test="normalize-space(t:Id) != ''">m</assert>
      <assert id="U-OPTIONAL-NONEMPTY" test="normalize-space(t:Due) != ''">m</assert>
      <assert id="U-UNION-NONEMPTY" test="normalize-space(t:Either) != ''">m</assert>
    </rule>
  </pattern>
</schema>"""

INCLUDED = """<pattern xmlns="http://purl.oclc.org/dsdl/schematron">
  <rule context="t:Invoice"><assert id="U-INCLUDED" test="true()">m</assert></rule>
</pattern>"""

# What SchXslt writes: the assert test negated in an xsl:if, the test copied into an attribute.
CII_XSL = """<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:t="urn:t" version="2.0">
  <xsl:template match="//t:Head" priority="10" mode="m">
    <xsl:if test="not(not(t:Gone))">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-ABSENT">
        <xsl:attribute name="test">not(t:Gone)</xsl:attribute>
      </svrl:failed-assert>
    </xsl:if>
    <xsl:if test="not(not(t:Extra))">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="X-BOTH">
        <xsl:attribute name="test">not(t:Extra)</xsl:attribute>
      </svrl:failed-assert>
    </xsl:if>
    <xsl:if test="@mode">
      <svrl:successful-report xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-REPORT-MODE" test="@mode"/>
    </xsl:if>
    <xsl:if test="not(true())">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="Z-SAME" test="true()"/>
    </xsl:if>
  </xsl:template>
  <xsl:template match="t:Line/t:Qty" priority="40" mode="m">
    <xsl:if test="not(t:Id)">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-NARROW-FIRST" test="t:Id"/>
    </xsl:if>
  </xsl:template>
  <xsl:template match="t:Qty" priority="20" mode="m">
    <xsl:if test="not(t:Id)">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-TAKES" test="t:Id"/>
    </xsl:if>
  </xsl:template>
  <xsl:template match="/t:CrossIndustryInvoice/t:Line/t:Qty" priority="10" mode="m">
    <xsl:if test="not(t:Id)">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-TAKEN" test="t:Id"/>
    </xsl:if>
  </xsl:template>
  <xsl:template match="//t:Qty" priority="5" mode="m">
    <xsl:if test="not(t:Id)">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-TAKEN-WIDE" test="t:Id"/>
    </xsl:if>
  </xsl:template>
  <xsl:template match="t:Qty" priority="5" mode="other">
    <xsl:if test="not(t:Id)">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-OTHER-MODE" test="t:Id"/>
    </xsl:if>
  </xsl:template>
  <xsl:template match="t:Note[. = 'x']" priority="30" mode="m">
    <xsl:if test="not(t:Id)">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-PREDICATED-FIRST" test="t:Id"/>
    </xsl:if>
  </xsl:template>
  <xsl:template match="t:Head/t:Note" priority="3" mode="m">
    <xsl:if test="not(t:Id)">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-AFTER-PREDICATED" test="t:Id"/>
    </xsl:if>
  </xsl:template>
  <xsl:template match="t:Head/t:Id" priority="4" mode="m">
    <xsl:if test="not(t:Id)">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-OTHER-NAME" test="t:Id"/>
    </xsl:if>
  </xsl:template>
  <xsl:template match="t:Nowhere" priority="9" mode="m">
    <xsl:if test="not(t:Id)">
      <svrl:failed-assert xmlns:svrl="http://purl.oclc.org/dsdl/svrl" id="C-NO-CONTEXT" test="t:Id"/>
    </xsl:if>
  </xsl:template>
</xsl:stylesheet>"""

# What the skeleton writes: the id in an xsl:attribute, an empty xsl:when on the test.
CII_SKELETON = """<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:t="urn:t" version="2.0"
    xmlns:svrl="http://purl.oclc.org/dsdl/svrl">
  <xsl:template match="t:CrossIndustryInvoice" mode="M5" priority="1000">
    <xsl:choose>
      <xsl:when test="true()"/>
      <xsl:otherwise>
        <svrl:failed-assert test="true()"><xsl:attribute name="id">C-SKELETON</xsl:attribute></svrl:failed-assert>
      </xsl:otherwise>
    </xsl:choose>
    <xsl:choose>
      <xsl:when test="count(t:Head) = 1"/>
      <xsl:otherwise>
        <svrl:failed-assert test="count(t:Head) = 1"><xsl:attribute name="id">C-SKELETON-ONCE</xsl:attribute></svrl:failed-assert>
      </xsl:otherwise>
    </xsl:choose>
  </xsl:template>
</xsl:stylesheet>"""


def synthetic_pack():
    """The files of a pack with one UBL and one CII scenario: each class of rule, and the cases that stay off."""
    extra = '<xs:element ref="t:Extra" minOccurs="0"/>'
    wildcard = '<xs:element ref="t:Ext" minOccurs="0"/>'
    ext = '<xs:element name="Ext"><xs:complexType><xs:sequence><xs:any/></xs:sequence></xs:complexType></xs:element>'
    return {
        "scenarios.xml": SCENARIOS.encode(),
        "ubl.xsd": (SCHEMA % {"root": "Invoice", "extra": "", "wildcard": wildcard, "wildcard_element": ext}).encode(),
        "cii.xsd": (SCHEMA % {"root": "CrossIndustryInvoice", "extra": extra, "wildcard": "", "wildcard_element": ""}).encode(),
        "ubl.sch": UBL_SCH.encode(),
        "more/inc.sch": INCLUDED.encode(),
        "cii.xsl": CII_XSL.encode(),
        "cii-skeleton.xslt": CII_SKELETON.encode(),
    }


def listed(entries):
    return sorted((e["syntax"], e["rule"]) for e in entries)


def self_test():
    files = synthetic_pack()
    entries = pack_entries("synthetic", files)
    ubl = {
        "U-ABSENT", "U-ABSTRACT", "U-BOUND", "U-CHOICE", "U-CONST", "U-CONST-REPORT", "U-INCLUDED", "U-NO-ATTRIBUTE",
        "U-ONCE", "U-PRED-CONTEXT", "U-REQUIRED", "X-BOTH", "Z-SAME", "U-TAKEN", "U-PINNED-SUPERSET", "U-PINNED-LITERALS",
        "U-DATE-NONEMPTY", "U-ENUM-IN-LIST",
    }
    cii = {"C-ABSENT", "C-NO-CONTEXT", "C-SKELETON", "C-SKELETON-ONCE", "Z-SAME", "C-TAKEN", "C-TAKEN-WIDE"}
    expected = sorted([("UBL", r) for r in ubl] + [("CII", r) for r in cii])
    assert listed(entries) == expected, (sorted(set(listed(entries)) ^ set(expected)))
    assert all(e["pack"] == "synthetic" and e["reason"] for e in entries)
    by_rule = {(e["syntax"], e["rule"]): e["reason"] for e in entries}
    assert "t:Gone" in by_rule[("UBL", "U-ABSENT")] and "LineType" in by_rule[("UBL", "U-ABSENT")]
    assert "constant" in by_rule[("UBL", "U-CONST")]
    assert "code" in by_rule[("UBL", "U-REQUIRED")]
    assert "matches the context" in by_rule[("CII", "C-NO-CONTEXT")]
    assert "earlier rule of the same pattern with the context t:Qty" in by_rule[("UBL", "U-TAKEN")]
    assert "earlier rule of the same pattern with the context t:Qty" in by_rule[("CII", "C-TAKEN")]
    assert "fixes t:Head/t:Id to 'a1', 'a2'" in by_rule[("UBL", "U-PINNED-SUPERSET")]
    assert "fixes t:Head/t:Id to 'a1', 'a2'" in by_rule[("UBL", "U-PINNED-LITERALS")]
    assert "occurs 1 to 1 times in" in by_rule[("UBL", "U-DATE-NONEMPTY")] and "admits no empty value" in by_rule[("UBL", "U-DATE-NONEMPTY")]
    assert "AbType enumerates only 2 codes, all in the list" in by_rule[("UBL", "U-ENUM-IN-LIST")]
    assert entries == sorted(entries, key=lambda e: (e["pack"], e["syntax"], e["rule"]))
    # --check: equal list passes, one entry less or a changed reason names the first difference
    text = render(entries)
    assert difference(text, entries) is None
    assert "U-ABSENT" in difference(render([e for e in entries if e["rule"] != "U-ABSENT"]), entries)
    changed = [dict(e, reason="other") if e["rule"] == "C-ABSENT" else e for e in entries]
    assert "C-ABSENT" in difference(render(changed), entries)
    assert difference("[]", entries) is not None
    # a construct the reader does not model is an error, not a silent gap
    broken = dict(files, **{"ubl.sch": UBL_SCH.replace('<include href="more/inc.sch"/>', '<include href="gone.sch"/>').encode()})
    try:
        pack_entries("synthetic", broken)
    except rulefiles.RuleFileError as e:
        assert "gone.sch" in str(e)
    else:
        raise AssertionError("a missing include must be refused")
    print("self-test ok")


# --- packs and command line ------------------------------------------------------

REPO = os.path.normpath(os.path.join(HERE, "..", ".."))
EMBEDDED = os.path.join(REPO, "crates", "notar-rules", "packs")
LIST = os.path.join(REPO, "crates", "notar-conformance", "unreachable.json")
# The pack versions that are loaded from <corpus>/packs, the ones the rule coverage test reads.
LOAD_ONLY = (
    "en16931-1.3.6a+kosit-2021-11-15", "en16931-1.3.7+kosit-2022-11-15", "en16931-1.3.9+kosit-2023-05-12",
    "xrechnung-2.1.1+kosit-2021-11-15", "xrechnung-2.2.0+kosit-2022-11-15", "xrechnung-2.3.1+kosit-2023-05-12",
    "facturx-1.0.05", "facturx-1.0.06", "facturx-1.07.3", "facturx-1.09.2-xrechnung-1.2-2.3", "fr-ctc-1.4.0.04",
    "peppol-bis3-3.0.22", "peppol-bis3-3.1.0",
)


def embedded_packs():
    """(name, files) of each pack below crates/notar-rules/packs."""
    for name in sorted(os.listdir(EMBEDDED)):
        root = os.path.join(EMBEDDED, name)
        if os.path.isdir(root):
            files = {}
            for directory, _, names in os.walk(root):
                for file in names:
                    path = os.path.join(directory, file)
                    with open(path, "rb") as f:
                        files[os.path.relpath(path, root).replace(os.sep, "/")] = f.read()
            yield name, files


def loaded_packs(corpus):
    for name in LOAD_ONLY:
        path = os.path.join(corpus, "packs", name + ".pack")
        try:
            with open(path, "rb") as f:
                yield name, dict(build.read_pack_file(f.read()))
        except (OSError, ValueError) as e:
            raise rulefiles.RuleFileError("%s: %s (write it with `python3 tools/packs/build.py --load-only`)" % (path, e))


def all_entries(corpus):
    entries = []
    for name, files in list(embedded_packs()) + list(loaded_packs(corpus)):
        entries += pack_entries(name, files)
    return sorted(entries, key=lambda e: (e["pack"], e["syntax"], e["rule"]))


def main(argv):
    parser = argparse.ArgumentParser(prog="unreachable.py", description="Write the list of rules no schema-valid "
                                     "invoice can make fire.")
    parser.add_argument("--corpus", help="fetched corpus (default: $NOTAR_CORPUS)")
    parser.add_argument("--out", default=LIST, help="the list (default: crates/notar-conformance/unreachable.json)")
    parser.add_argument("--check", action="store_true", help="fail when the list differs from a regeneration")
    parser.add_argument("--self-test", action="store_true")
    try:
        args = parser.parse_args(argv)
    except SystemExit as e:
        return e.code
    if args.self_test:
        self_test()
        return 0
    corpus = args.corpus or os.environ.get("NOTAR_CORPUS")
    if not corpus:
        print("usage: NOTAR_CORPUS is not set and --corpus is not given", file=sys.stderr)
        return 2
    try:
        entries = all_entries(corpus)
        if args.check:
            with open(args.out, encoding="utf-8") as f:
                problem = difference(f.read(), entries)
            if problem:
                print("error: %s: %s; regenerate it with `python3 tools/mutate/unreachable.py`" % (args.out, problem),
                      file=sys.stderr)
                return 1
            print("OK: %s holds the %d unreachable rules" % (args.out, len(entries)))
            return 0
        with open(args.out, "w", encoding="utf-8") as f:
            f.write(render(entries))
    except (rulefiles.RuleFileError, OSError) as e:
        print("error: %s" % e, file=sys.stderr)
        return 1
    print("wrote %d entries to %s" % (len(entries), args.out))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
