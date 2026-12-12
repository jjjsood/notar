"""The rule files and XML schemas of a rule pack, read for static analysis.

A pack is a {pack-relative path: bytes} mapping. `read_scenarios` lists its scenarios (invoice syntax,
schema, rule files, match expression), `read_occurrences` every assert and report of one rule file
with its rule context and test, and `Schema` the content model of an XML schema: which elements a type
holds (with their occurrence bounds), in which order and choice branches, which attributes, and the
built-in type and facets of simple values. The reader refuses what it does not model with a
`RuleFileError` instead of skipping it.
"""
import io
import itertools
import posixpath
import re
import xml.etree.ElementTree as ET
from collections import namedtuple

XS = "{http://www.w3.org/2001/XMLSchema}"
XSL = "{http://www.w3.org/1999/XSL/Transform}"
SVRL = "{http://purl.oclc.org/dsdl/svrl}"
SCHXSLT = "{https://doi.org/10.5281/zenodo.1495494}"
SCH = "{http://purl.oclc.org/dsdl/schematron}"
SCENARIOS = "{http://www.xoev.de/de/validator/framework/1/scenarios}"
XML_NAMESPACE = "http://www.w3.org/XML/1998/namespace"
XS_NAMESPACE = XS[1:-1]
INF = float("inf")


class RuleFileError(ValueError):
    """A pack file that is not well-formed or uses a construct the reader does not model."""


# kind is "assert" (fires when the test is false) or "report" (fires when it is true); `namespaces`
# maps the prefixes of the file to URIs (None for a prefix the file binds twice); `lets` is the rule's
# own variables as ((name, expression), ...). `pattern` names the group of rules in which a node is
# taken by one rule only and `rank` orders them: of the rules of one pattern that match a node, the one
# with the greatest rank fires (a compiled template's priority, a source rule's position negated).
Occurrence = namedtuple("Occurrence", "kind id context test namespaces file lets pattern rank")
# `match` is the scenario's match expression, `namespaces` the prefixes its namespace elements bind.
Scenario = namedtuple("Scenario", "name syntax schema rule_files match namespaces")
# One element or wildcard (name None) of a content model in schema order: the occurrence bounds of one
# instance of its type (the lower bound without the enclosing choices, the upper one with them), and one
# (choice id, branch, the choice's own minimum) per enclosing xs:choice, outermost first.
Particle = namedtuple("Particle", "name decl lo hi choices")
# The XSD built-in a simple value derives from and its facets: {"enumeration": [value], "pattern":
# [[alternative]] (one list per derivation step), "length", "minLength", "maxLength", "minInclusive": str}.
Simple = namedtuple("Simple", "base facets")


def _iter(element, *tags):
    """The descendants of `element` with one of the tags (ElementTree's own iter takes a single tag)."""
    return (e for e in element.iter() if e.tag in tags)


def _file(files, path):
    if path not in files:
        raise RuleFileError("%s: no such file in the pack" % path)
    return files[path]


def _parse(files, path):
    """(root element, {prefix: URI}) of the XML file at `path`."""
    namespaces, conflicts, root = {"xml": XML_NAMESPACE}, set(), None
    try:
        for event, value in ET.iterparse(io.BytesIO(_file(files, path)), events=("start-ns", "end")):
            if event == "start-ns":
                if namespaces.setdefault(value[0], value[1]) != value[1]:
                    conflicts.add(value[0])
            else:
                root = value
    except ET.ParseError as e:
        raise RuleFileError("%s: %s" % (path, e))
    for prefix in conflicts:
        namespaces[prefix] = None
    return root, namespaces


def _location(files, base, href):
    target = posixpath.normpath(posixpath.join(posixpath.dirname(base), href))
    if target not in files:
        raise RuleFileError("%s: %s is not a file of the pack" % (base, href))
    return target


# --- scenarios ---------------------------------------------------------------


def syntax_of(match):
    """UBL or CII from the root element of a scenario's match expression, as `exists(/prefix:Root[...`."""
    step = re.split(r"[/\[)]", match)[1:2]
    root = step[0].partition(":")[2] if step else ""
    if root in ("Invoice", "CreditNote"):
        return "UBL"
    if root == "CrossIndustryInvoice":
        return "CII"
    raise RuleFileError("no UBL or CII document element in %r" % match)


def read_scenarios(files):
    """The scenarios of a pack's scenarios.xml."""
    root, _ = _parse(files, "scenarios.xml")
    scenarios = []
    for scenario in root.iter(SCENARIOS + "scenario"):
        namespaces = {n.get("prefix"): (n.text or "").strip() for n in scenario.findall(SCENARIOS + "namespace")}
        locations = lambda step: [e.text.strip() for e in scenario.findall(
            "%s%s/%sresource/%slocation" % (SCENARIOS, step, SCENARIOS, SCENARIOS))]
        schemas = locations("validateWithXmlSchema")
        if len(schemas) != 1:
            raise RuleFileError("scenarios.xml: scenario %r needs one XML schema" % scenario.findtext(SCENARIOS + "name"))
        scenarios.append(Scenario(scenario.findtext(SCENARIOS + "name"), syntax_of(scenario.findtext(SCENARIOS + "match")),
                                  schemas[0], locations("validateWithSchematron"),
                                  scenario.findtext(SCENARIOS + "match"), namespaces))
    return scenarios


# --- rule files --------------------------------------------------------------


def read_occurrences(files, path):
    """Every assert and report with an ID of the rule file at `path`: a SchXslt or skeleton stylesheet
    or a Schematron source."""
    root, namespaces = _parse(files, path)
    if root.tag in (XSL + "stylesheet", XSL + "transform"):
        if root.get("xpath-default-namespace"):
            raise RuleFileError("%s: xpath-default-namespace is not modelled" % path)
        return _compiled(root, namespaces, path)
    if root.tag == SCH + "schema":
        return _source(files, root, path)
    raise RuleFileError("%s: neither a stylesheet nor a Schematron schema" % path)


def _written(element, name):
    """Attribute `name` of a failed-assert or successful-report, literal or written by xsl:attribute."""
    if element.get(name) is not None:
        return element.get(name).strip()
    for child in element.findall(XSL + "attribute"):
        if child.get("name") == name:
            return (child.text or "").strip()
    return None


def _compiled(root, namespaces, path):
    parent = {child: element for element in root.iter() for child in element}
    found = []
    for element in _iter(root, SVRL + "failed-assert", SVRL + "successful-report"):
        rule_id, test = _written(element, "id"), _written(element, "test")
        if not rule_id:
            continue
        template = element
        while template in parent and not (template.tag == XSL + "template" and template.get("match")):
            template = parent[template]
        if template not in parent or test is None:
            raise RuleFileError("%s: rule %s has no template context or test" % (path, rule_id))
        kind = "assert" if element.tag == SVRL + "failed-assert" else "report"
        lets = tuple((v.get("name"), v.get("select")) for v in template.findall(XSL + "variable") if v.get("select"))
        rule = element
        while rule is not template and rule.tag != SCHXSLT + "rule":
            rule = parent[rule]
        pattern = (template.get("mode"), rule.get("pattern") if rule is not template else None)
        found.append(Occurrence(kind, rule_id, template.get("match"), test, namespaces, path, lets, pattern,
                                float(template.get("priority") or 0)))
    return found


def _inline(files, element, path, depth=0):
    """Replaces each `include` below `element` by the root of the file it names."""
    if depth > 16:
        raise RuleFileError("%s: includes nest too deep" % path)
    for index, child in enumerate(list(element)):
        if child.tag == SCH + "include":
            href = child.get("href") or ""
            if "#" in href:
                raise RuleFileError("%s: include of a fragment (%s) is not modelled" % (path, href))
            target = _location(files, path, href)
            included, _ = _parse(files, target)
            _inline(files, included, target, depth + 1)
            element[index] = included
        else:
            _inline(files, child, path, depth)


def _source(files, root, path):
    _inline(files, root, path)
    namespaces = {"xml": XML_NAMESPACE}
    namespaces.update({ns.get("prefix"): ns.get("uri") for ns in root.iter(SCH + "ns")})
    abstract = {p.get("id"): p for p in root.iter(SCH + "pattern") if p.get("abstract") == "true"}
    found = []
    for position, pattern in enumerate(root.iter(SCH + "pattern")):
        if pattern.get("abstract") == "true":
            continue
        params, rules = {}, pattern
        if pattern.get("is-a"):
            if pattern.get("is-a") not in abstract:
                raise RuleFileError("%s: no abstract pattern %s" % (path, pattern.get("is-a")))
            params = {p.get("name"): p.get("value") for p in pattern.findall(SCH + "param")}
            rules = abstract[pattern.get("is-a")]
        fill = lambda text: re.sub(r"\$[\w.-]+", lambda m: params.get(m.group()[1:], m.group()), text)
        for rank, rule in enumerate(rules.iter(SCH + "rule")):
            if rule.get("abstract") == "true" or rule.find(SCH + "extends") is not None:
                raise RuleFileError("%s: abstract rules are not modelled" % path)
            lets = tuple((v.get("name"), fill(v.get("value"))) for v in rule.findall(SCH + "let"))
            for assertion in _iter(rule, SCH + "assert", SCH + "report"):
                if assertion.get("id"):
                    found.append(Occurrence(assertion.tag[len(SCH):], assertion.get("id"), fill(rule.get("context")),
                                            fill(assertion.get("test")), namespaces, path, lets, position, -rank))
    return found


def read_codes(files, rule_file, href, list_id):
    """The values of `cl[@id=list_id]/enumeration` of the code list file `href` names, relative to the rule
    file `rule_file`."""
    root, _ = _parse(files, _location(files, rule_file, href))
    return [e.get("value") for cl in root.iter("cl") if cl.get("id") == list_id for e in cl.iter("enumeration")]


# --- XML schema --------------------------------------------------------------


def mul(a, b):
    return 0 if a == 0 or b == 0 else a * b


class Decl:
    """An element declaration: its expanded name and its type."""
    __slots__ = ("name", "type", "is_global")

    def __init__(self, name, is_global):
        self.name, self.type, self.is_global = name, None, is_global


class Type:
    """What an element of a type holds. `children` maps an expanded name to (minimum, maximum, Decl) of
    occurrences per element, `attributes` an expanded name to "required" or "optional". A wildcard, an
    undefined type or xs:anyType sets the `open_*` flags: what the model does not list may still occur.
    A base type also holds what the types derived from it hold and is open when one of them is.
    `order` is the type's own element particles in schema order (a base type's first), `simple` the value
    of a simple type or simple content, `attribute_types` the `Simple` of each attribute."""
    __slots__ = ("label", "qname", "children", "attributes", "open_children", "open_attributes", "order", "simple",
                 "attribute_types")

    def __init__(self, label, open_=False):
        self.label, self.qname, self.children, self.attributes = label, None, {}, {}
        self.order, self.simple, self.attribute_types = [], None, {}
        self.open_children = self.open_attributes = open_


class _Document:
    def __init__(self, files, path):
        self.path = path
        self.root, self.namespaces = _parse(files, path)
        self.target = self.root.get("targetNamespace")
        self.qualified = self.root.get("elementFormDefault") == "qualified"
        self.attributes_qualified = self.root.get("attributeFormDefault") == "qualified"

    def qname(self, value):
        prefix, _, local = value.rpartition(":")
        if prefix not in self.namespaces and prefix:
            raise RuleFileError("%s: unbound prefix in %r" % (self.path, value))
        return (self.namespaces.get(prefix) if prefix else self.namespaces.get(""), local)


class Schema:
    """The content model of the XML schema at `path` and of every schema it imports or includes."""

    def __init__(self, files, path):
        self.path = path
        self.decls, self.parents = [], {}
        self._docs = []
        self._load(files, path)
        self._elements, self._types, self._groups, self._attribute_groups = {}, {}, {}, {}
        self.heads, self._derived = set(), {}
        for doc in self._docs:
            for child in doc.root:
                table = {XS + "element": self._elements, XS + "complexType": self._types, XS + "simpleType": self._types,
                         XS + "group": self._groups, XS + "attributeGroup": self._attribute_groups}.get(child.tag)
                if table is not None:
                    table[(doc.target, child.get("name"))] = (doc, child)
                if child.tag in (XS + "redefine", XS + "override"):
                    raise RuleFileError("%s: %s is not modelled" % (doc.path, child.tag[len(XS):]))
            for element in doc.root.iter(XS + "element"):
                if element.get("substitutionGroup"):
                    self.heads.add(doc.qname(element.get("substitutionGroup")))
        self._built_elements, self._built_types, self._built_groups = {}, {}, {}
        self._choice_ids = itertools.count()
        for qname in sorted(self._types, key=str):
            self._type(qname)
        for qname in sorted(self._elements, key=str):
            self.element(qname)
        self._widen()
        for decl in self.decls:
            for _, _, child in decl.type.children.values():
                self.parents.setdefault(child, set()).add(decl)

    def _widen(self):
        """An instance may name, with xsi:type, any type derived from the declared one: each type then holds
        what it or any type derived from it holds (a bound loosened to the widest, an attribute required
        only where every one requires it)."""
        derived = {}
        for qname in self._built_types:
            seen, todo = [], list(self._derived.get(qname, ()))
            while todo:
                t = todo.pop(0)
                if t not in seen:
                    seen.append(t)
                    todo += self._derived.get(t.qname, ())
            derived[qname] = seen
        original = {t: (dict(t.children), dict(t.attributes), t.open_children, t.open_attributes)
                    for t in self._built_types.values()}
        for qname, type_ in self._built_types.items():
            family = [type_] + derived[qname]
            for t in family[1:]:
                children, attributes, open_children, open_attributes = original.get(t) or (t.children, t.attributes, t.open_children, t.open_attributes)
                for name, (lo, hi, decl) in children.items():
                    held = type_.children.get(name)
                    type_.children[name] = (0, hi, decl) if held is None else (min(held[0], lo), max(held[1], hi), held[2])
                for name in list(type_.children):
                    if name not in children:
                        lo, hi, decl = type_.children[name]
                        type_.children[name] = (0, hi, decl)
                for name, use in attributes.items():
                    type_.attributes[name] = use if type_.attributes.get(name) == use else "optional"
                for name in list(type_.attributes):
                    if name not in attributes:
                        type_.attributes[name] = "optional"
                type_.open_children |= open_children
                type_.open_attributes |= open_attributes

    def _load(self, files, path):
        if any(doc.path == path for doc in self._docs):
            return
        doc = _Document(files, path)
        self._docs.append(doc)
        for child in doc.root:
            if child.tag in (XS + "import", XS + "include") and child.get("schemaLocation"):
                target = _location(files, path, child.get("schemaLocation"))
                self._load(files, target)
                included = next(d for d in self._docs if d.path == target)
                if child.tag == XS + "include" and included.target != doc.target:
                    raise RuleFileError("%s: an include with another target namespace is not modelled" % path)

    def element(self, qname):
        """The global element declaration `qname`, or None."""
        if qname not in self._built_elements:
            if qname not in self._elements:
                return None
            doc, element = self._elements[qname]
            self._built_elements[qname] = self._declare(doc, element, qname, True)
        return self._built_elements[qname]

    def _declare(self, doc, element, qname, is_global):
        if element.get("nillable") == "true":
            raise RuleFileError("%s: nillable element %s is not modelled" % (doc.path, qname[1]))
        decl = Decl(qname, is_global)
        self.decls.append(decl)
        inline = element.find(XS + "complexType")
        if element.get("type"):
            decl.type = self._type(doc.qname(element.get("type")))
        elif inline is not None:
            decl.type = self._complex(doc, inline, "the anonymous type of element %s" % qname[1])
        elif element.find(XS + "simpleType") is not None:
            decl.type = Type("an anonymous simple type")
            decl.type.simple = self._simple_type(doc, element.find(XS + "simpleType"))
        else:
            decl.type = Type("the any type", open_=True)
        return decl

    def _type(self, qname):
        if qname not in self._built_types:
            if qname[0] == XS_NAMESPACE or qname not in self._types:
                built = Type("type " + qname[1], open_=qname == (XS_NAMESPACE, "anyType") or qname[0] != XS_NAMESPACE)
                if qname[0] == XS_NAMESPACE and qname[1] != "anyType":
                    built.simple = Simple(qname[1], {})
            else:
                doc, element = self._types[qname]
                built = Type("type " + qname[1])
                built.qname = qname
                self._built_types[qname] = built
                if element.tag == XS + "complexType":
                    self._fill(built, doc, element)
                else:
                    built.simple = self._simple_type(doc, element)
            built.qname = qname
            self._built_types[qname] = built
        return self._built_types[qname]

    def _complex(self, doc, element, label):
        built = Type(label)
        self._fill(built, doc, element)
        return built

    def _fill(self, built, doc, element):
        body = element
        derivation = None
        for wrapper in (XS + "simpleContent", XS + "complexContent"):
            content = element.find(wrapper)
            if content is not None:
                derivation = content.find(XS + "extension")
                if derivation is None:
                    derivation = content.find(XS + "restriction")
        children, open_children, order = {}, False, []
        if derivation is not None:
            body = derivation
            base = self._type(doc.qname(derivation.get("base")))
            self._derived.setdefault(base.qname, []).append(built)
            built.attributes.update(base.attributes)
            built.attribute_types.update(base.attribute_types)
            built.open_attributes = base.open_attributes
            if base.simple:
                built.simple = Simple(base.simple.base, self._facets(derivation, base.simple.facets))
            if derivation.tag == XS + "extension":
                children, open_children, order = dict(base.children), base.open_children, list(base.order)
        own, own_open, own_order = self._compositor(doc, body)
        built.order = order + own_order
        for name, (lo, hi, decl) in own.items():
            old = children.get(name)
            children[name] = (lo, hi, decl) if old is None else (old[0] + lo, old[1] + hi, old[2])
        built.children = children
        built.open_children = open_children or own_open
        built.open_attributes |= self._attributes(doc, body, built.attributes, built.attribute_types)

    def _simple_type(self, doc, node):
        """The `Simple` of an xs:simpleType: a restriction adds its facets to its base's, a list takes its
        item's base and a union its first member's, each marked with the facet `variety`."""
        child = next((c for c in node if c.tag in (XS + "restriction", XS + "list", XS + "union")), None)
        if child is None:
            return Simple("string", {})
        inline = child.find(XS + "simpleType")
        if child.tag == XS + "restriction":
            if child.get("base"):
                base = self._type(doc.qname(child.get("base"))).simple
            else:
                base = self._simple_type(doc, inline) if inline is not None else None
            base = base or Simple("string", {})
            return Simple(base.base, self._facets(child, base.facets))
        name = child.get("itemType") if child.tag == XS + "list" else (child.get("memberTypes") or "").partition(" ")[0]
        if name:
            found = self._type(doc.qname(name)).simple or Simple("string", {})
        else:
            found = self._simple_type(doc, inline) if inline is not None else Simple("string", {})
        # a list's element type or a union's first member stands for the whole type, which no proof may rest on
        return Simple(found.base, dict(found.facets, variety=child.tag.rpartition("}")[2]))

    @staticmethod
    def _facets(node, base):
        """`base` with the facets written directly below `node` added: a length or an enumeration replaces
        the base's, the patterns of a derivation step are alternatives and the steps are conjoined."""
        facets = dict(base)
        patterns = [c.get("value") for c in node.findall(XS + "pattern")]
        if patterns:
            facets["pattern"] = facets.get("pattern", []) + [patterns]
        values = [c.get("value") for c in node.findall(XS + "enumeration")]
        if values:
            facets["enumeration"] = values
        for name in ("length", "minLength", "maxLength", "minInclusive"):
            found = node.find(XS + name)
            if found is not None:
                facets[name] = found.get("value")
        return facets

    def _compositor(self, doc, node):
        """The first model group below `node`: ({name: (min, max, Decl)}, open, [Particle])."""
        for child in node:
            if child.tag in (XS + "sequence", XS + "choice", XS + "all", XS + "group", XS + "element", XS + "any"):
                return self._particles(doc, child)
        return {}, False, []

    def _particles(self, doc, node):
        low = int(node.get("minOccurs", "1"))
        high = INF if node.get("maxOccurs") == "unbounded" else int(node.get("maxOccurs", "1"))
        open_ = node.tag == XS + "any"
        order = []
        if node.tag == XS + "element":
            if node.get("ref"):
                qname = doc.qname(node.get("ref"))
                decl = self.element(qname)
                open_ = qname in self.heads or decl is None
                items = {} if decl is None else {qname: (1, 1, decl)}
                order = [] if decl is None else [Particle(qname, decl, 1, 1, ())]
            else:
                form = node.get("form")
                qualified = form == "qualified" or (form is None and doc.qualified)
                qname = (doc.target if qualified else None, node.get("name"))
                items = {qname: (1, 1, self._declare(doc, node, qname, False))}
                order = [Particle(qname, items[qname][2], 1, 1, ())]
        elif node.tag == XS + "group":
            qname = doc.qname(node.get("ref"))
            if qname not in self._groups:
                raise RuleFileError("%s: no group %s" % (doc.path, node.get("ref")))
            if qname not in self._built_groups:
                group_doc, group = self._groups[qname]
                self._built_groups[qname] = self._compositor(group_doc, group)
            items, open_, order = self._built_groups[qname]
        elif node.tag == XS + "any":
            items = {}
            order = [Particle(None, None, 1, 1, ())]
        else:
            parts = [self._particles(doc, child) for child in node
                     if child.tag in (XS + "sequence", XS + "choice", XS + "all", XS + "group", XS + "element", XS + "any")]
            open_ = any(flag for _, flag, _ in parts)
            items = {}
            for part, _, _ in parts:
                for name in part:
                    items.setdefault(name, part[name][2])
            if node.tag == XS + "choice":
                items = {n: (min(p.get(n, (0,))[0] for p, _, _ in parts), max(p.get(n, (0, 0))[1] for p, _, _ in parts), d)
                         for n, d in items.items()}
                choice = next(self._choice_ids)
                order = [e._replace(choices=((choice, branch, low),) + e.choices)
                         for branch, (_, _, part) in enumerate(parts) for e in part]
            else:
                items = {n: (sum(p[n][0] for p, _, _ in parts if n in p), sum(p[n][1] for p, _, _ in parts if n in p), d)
                         for n, d in items.items()}
                order = [e for _, _, part in parts for e in part]
        scaled = [e._replace(lo=e.lo if node.tag == XS + "choice" else mul(e.lo, low), hi=mul(e.hi, high)) for e in order]
        return {n: (mul(lo, low), mul(hi, high), d) for n, (lo, hi, d) in items.items()}, open_, scaled

    def _attributes(self, doc, node, attributes, types):
        """Adds the attributes declared directly below `node`, their `Simple` to `types`; True when a wildcard
        is among them."""
        open_ = False
        for child in node:
            if child.tag == XS + "attribute":
                if child.get("ref"):
                    qname = doc.qname(child.get("ref"))
                else:
                    form = child.get("form")
                    qualified = form == "qualified" or (form is None and doc.attributes_qualified)
                    qname = (doc.target if qualified else None, child.get("name"))
                if child.get("use") == "prohibited":
                    attributes.pop(qname, None)
                    types.pop(qname, None)
                else:
                    attributes[qname] = child.get("use", "optional")
                    inline = child.find(XS + "simpleType")
                    if child.get("type"):
                        types[qname] = self._type(doc.qname(child.get("type"))).simple
                    else:
                        types[qname] = self._simple_type(doc, inline) if inline is not None else Simple("string", {})
                    if child.get("fixed") is not None and types[qname] is not None:
                        types[qname] = Simple(types[qname].base, dict(types[qname].facets, enumeration=[child.get("fixed")]))
            elif child.tag == XS + "attributeGroup":
                qname = doc.qname(child.get("ref"))
                if qname not in self._attribute_groups:
                    raise RuleFileError("%s: no attribute group %s" % (doc.path, child.get("ref")))
                group_doc, group = self._attribute_groups[qname]
                open_ |= self._attributes(group_doc, group, attributes, types)
            elif child.tag == XS + "anyAttribute":
                open_ = True
        return open_
