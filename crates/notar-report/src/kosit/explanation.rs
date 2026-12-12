//! The `rep:explanation` of a KoSIT report: the XHTML rendering of the report and of the input.

use notar_xml::{Document, Error, NodeId, NodeKind, TreeBuilder};

use super::{Input, Message, Scope, StepResult, collapse, custom_level, is_fallback};

const XHTML: &str = "http://www.w3.org/1999/xhtml";
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

type Attributes<'a> = &'a [(&'a str, &'a str)];

fn open(tree: &mut TreeBuilder, name: &str, attributes: Attributes<'_>) -> Result<(), Error> {
    tree.start_element(name, Some(XHTML), &[])?;
    for (attribute, value) in attributes {
        tree.attribute(attribute, None, value)?;
    }
    Ok(())
}

/// An element holding `text` alone.
fn leaf(
    tree: &mut TreeBuilder,
    name: &str,
    attributes: Attributes<'_>,
    text: &str,
) -> Result<(), Error> {
    open(tree, name, attributes)?;
    tree.text(text)?;
    tree.end_element();
    Ok(())
}

/// A paragraph that starts with the bold `label`.
fn labelled(tree: &mut TreeBuilder, class: &str, label: &str, text: &str) -> Result<(), Error> {
    open(tree, "p", &[("class", class)])?;
    leaf(tree, "b", &[], label)?;
    tree.text(text)?;
    tree.end_element();
    Ok(())
}

/// The explanation HTML, written into the open `rep:explanation`: the report's `steps`, the
/// parsed input of `input`, and `data` where the report names the seller, number and date.
pub(super) fn write(
    tree: &mut TreeBuilder,
    input: &Input<'_>,
    steps: &[StepResult<'_>],
    data: Option<&[(&str, String)]>,
) -> Result<(), Error> {
    let (matched, custom) = match &input.scope {
        Scope::Matched(matched) => (Some(matched.name), matched.custom_levels),
        _ => (None, &[][..]),
    };
    let error = match &input.scope {
        Scope::Unreadable { message, .. } => Some(*message),
        _ => None,
    };
    let messages: Vec<&Message<'_>> = steps.iter().flat_map(|s| &s.messages).collect();

    open(tree, "html", &[("data-report-type", "report")])?;
    open(tree, "head", &[])?;
    leaf(tree, "title", &[], "Prüfbericht")?;
    open(tree, "meta", &[("charset", "utf-8")])?;
    tree.end_element();
    leaf(tree, "style", &[], STYLE)?;
    tree.end_element();
    open(tree, "body", &[])?;
    leaf(tree, "h1", &[], "Prüfbericht")?;
    metadata(tree, input, matched, data)?;
    if let Some(message) = error {
        processing_errors(tree, message)?;
    }
    conformance(tree, matched, error.is_some(), &messages)?;
    if !messages.is_empty() {
        results(tree, steps, custom)?;
    }
    assessment(tree, matched, error.is_some(), &messages, custom)?;
    content(tree, input)?;
    open(tree, "p", &[("class", "info")])?;
    tree.text("Dieser Prüfbericht wurde erstellt mit ")?;
    tree.text(input.engine)?;
    tree.text(".")?;
    tree.end_element();
    tree.end_element();
    tree.end_element();
    Ok(())
}

/// `timestamp` as `[D].[M].[Y] [H]:[m]:[s]` in its own zone; text that is not an `xs:dateTime` as
/// given.
fn printed(timestamp: &str) -> String {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let layout = || {
        let (date, time) = timestamp.split_once('T')?;
        let [year, month, day] = date.split('-').collect::<Vec<_>>()[..] else {
            return None;
        };
        let clock = time.get(..8)?;
        let [hour, minute, second] = clock.split(':').collect::<Vec<_>>()[..] else {
            return None;
        };
        let zone = &time[8..];
        let fields = [year, month, day, hour, minute, second];
        let zone_ok = zone.is_empty() || zone.starts_with(['.', 'Z', '+', '-']);
        if !zone_ok || !fields.iter().all(|field| digits(field)) {
            return None;
        }
        let number = |field: &str| field.parse::<u32>().ok();
        Some(format!(
            "{}.{}.{} {}:{minute}:{second}",
            number(day)?,
            number(month)?,
            number(year)?,
            number(hour)?
        ))
    };
    layout().unwrap_or_else(|| timestamp.to_owned())
}

fn metadata(
    tree: &mut TreeBuilder,
    input: &Input<'_>,
    scenario: Option<&str>,
    data: Option<&[(&str, String)]>,
) -> Result<(), Error> {
    open(tree, "div", &[("class", "metadata")])?;
    leaf(
        tree,
        "p",
        &[("class", "important")],
        "Angaben zum geprüften Dokument",
    )?;
    open(tree, "dl", &[])?;
    leaf(tree, "dt", &[], "Referenz:")?;
    leaf(tree, "dd", &[], input.reference)?;
    leaf(tree, "dt", &[], "Zeitpunkt der Prüfung:")?;
    leaf(tree, "dd", &[], &printed(input.timestamp))?;
    leaf(tree, "dt", &[], "Erkannter Dokumenttyp:")?;
    open(tree, "dd", &[])?;
    match scenario {
        Some(name) => tree.text(&collapse(name))?,
        None => leaf(tree, "b", &[("class", "error")], "unbekannt")?,
    }
    tree.end_element();
    tree.end_element();
    if let Some(data) = data {
        open(tree, "dl", &[])?;
        for (field, text) in data {
            let label = match *field {
                "seller" => "Erkannter Rechnungssteller:",
                "id" => "Erkannte Rechnungsnummer:",
                _ => "Erkanntes Rechnungsdatum:",
            };
            leaf(tree, "dt", &[], label)?;
            leaf(tree, "dd", &[], text)?;
        }
        tree.end_element();
    }
    tree.end_element();
    Ok(())
}

fn processing_errors(tree: &mut TreeBuilder, message: &str) -> Result<(), Error> {
    open(tree, "div", &[("class", "processing-errors")])?;
    labelled(
        tree,
        "important error",
        "Verarbeitungsfehler: ",
        "Bei der Validierung sind Verarbeitungsfehler aufgetreten. \
         Das Ergebnis ist unvollständig und nicht verwertbar.",
    )?;
    open(tree, "ul", &[])?;
    leaf(tree, "li", &[], message)?;
    tree.end_element();
    tree.end_element();
    Ok(())
}

fn count(messages: &[&Message<'_>], level: &str) -> usize {
    messages.iter().filter(|m| m.level == level).count()
}

fn conformance(
    tree: &mut TreeBuilder,
    scenario: Option<&str>,
    processing_error: bool,
    messages: &[&Message<'_>],
) -> Result<(), Error> {
    const LABEL: &str = "Konformitätsprüfung: ";
    let (errors, warnings) = (count(messages, "error"), count(messages, "warning"));
    if processing_error {
        return labelled(
            tree,
            "important error",
            LABEL,
            "Die Konformitätsprüfung konnte aufgrund eines Verarbeitungsfehlers nicht \
             vollständig durchgeführt werden. Eine Aussage zur Konformität ist daher nicht möglich.",
        );
    }
    open(tree, "p", &[("class", "important")])?;
    leaf(tree, "b", &[], LABEL)?;
    if scenario.is_none() {
        tree.text("Das geprüfte Dokument entspricht keinem zulässigen Dokumenttyp und ist damit ")?;
    } else if errors + warnings == 0 {
        tree.text(
            "Das geprüfte Dokument enthält weder Fehler noch Warnungen. \
             Es ist konform zu den formalen Vorgaben.",
        )?;
        tree.end_element();
        return Ok(());
    } else {
        tree.text(&format!(
            "Das geprüfte Dokument enthält {errors} Fehler / {warnings} Warnungen. Es ist "
        ))?;
    }
    leaf(tree, "b", &[], "nicht konform")?;
    tree.text(" zu den formalen Vorgaben.")?;
    tree.end_element();
    Ok(())
}

/// The level of `message` as the scenario's `customLevel` elements set it.
fn adjusted<'a>(custom: &'a [(String, String)], message: &Message<'a>) -> &'a str {
    custom_level(custom, message.code).unwrap_or(message.level)
}

fn results(
    tree: &mut TreeBuilder,
    steps: &[StepResult<'_>],
    custom: &[(String, String)],
) -> Result<(), Error> {
    leaf(tree, "p", &[], "Übersicht der Validierungsergebnisse:")?;
    open(tree, "table", &[("class", "tbl-errors")])?;
    open(tree, "thead", &[])?;
    open(tree, "tr", &[])?;
    for title in ["Prüfschritt", "Fehler", "Warnungen", "Informationen"] {
        leaf(tree, "th", &[], title)?;
    }
    tree.end_element();
    tree.end_element();
    open(tree, "tbody", &[])?;
    for step in steps {
        open(tree, "tr", &[])?;
        let name = step.resource.map_or("", |resource| resource.name);
        leaf(tree, "td", &[], &format!("{name} ({})", step.id))?;
        for level in ["error", "warning", "information"] {
            let found = step.messages.iter().filter(|m| m.level == level).count();
            leaf(tree, "td", &[("style", "width: 30mm;")], &found.to_string())?;
        }
        tree.end_element();
    }
    tree.end_element();
    tree.end_element();

    leaf(tree, "p", &[], "Validierungsergebnisse im Detail:")?;
    open(tree, "table", &[("class", "tbl-errors")])?;
    open(tree, "thead", &[])?;
    open(tree, "tr", &[])?;
    for (title, width) in [
        ("Pos", Some("30")),
        ("Code", Some("25")),
        ("Adj. Grad", Some("25")),
        ("Text", None),
    ] {
        match width {
            Some(width) => {
                let style = format!("width: {width}mm;");
                leaf(tree, "th", &[("style", style.as_str())], title)?;
            }
            None => leaf(tree, "th", &[], title)?,
        }
    }
    tree.end_element();
    tree.end_element();
    open(tree, "tbody", &[])?;
    for message in steps.iter().flat_map(|step| &step.messages) {
        let level = adjusted(custom, message);
        let mut position = String::new();
        if let Some(location) = message.location {
            position = format!("Pfad: {location}");
        }
        for (label, number) in [(" Zeile: ", message.line), (" Spalte: ", message.column)] {
            if let Some(number) = number {
                position.push_str(&format!("{label}{number}"));
            }
        }
        open(tree, "tr", &[("class", level)])?;
        for text in [message.id.as_str(), message.code, level] {
            leaf(tree, "td", &[("rowspan", "2")], text)?;
        }
        leaf(tree, "td", &[], &collapse(message.text))?;
        tree.end_element();
        open(tree, "tr", &[("class", level)])?;
        leaf(tree, "td", &[], &position)?;
        tree.end_element();
    }
    tree.end_element();
    tree.end_element();
    Ok(())
}

fn assessment(
    tree: &mut TreeBuilder,
    scenario: Option<&str>,
    processing_error: bool,
    messages: &[&Message<'_>],
    custom: &[(String, String)],
) -> Result<(), Error> {
    let original = count(messages, "error");
    let raised = messages
        .iter()
        .filter(|m| adjusted(custom, m) == "error")
        .count();
    let (class, text) = if processing_error {
        (
            "important error",
            "Die Validierung konnte nicht vollständig durchgeführt werden. \
             Das Dokument sollte nicht automatisiert angenommen werden.",
        )
    } else if scenario.is_none_or(is_fallback) {
        (
            "important error",
            "Es wird empfohlen das Dokument zurückzuweisen. Da kein Pruefszenario gegriffen hat.",
        )
    } else if original == 0 && raised == 0 {
        (
            "important",
            "Es wird empfohlen das Dokument anzunehmen und weiter zu verarbeiten.",
        )
    } else if raised == 0 {
        (
            "important",
            "Es wird empfohlen das Dokument anzunehmen und zu verarbeiten, \
             da die vorhandenen Fehler derzeit toleriert werden.",
        )
    } else {
        (
            "important error",
            "Es wird empfohlen das Dokument zurückzuweisen.",
        )
    };
    leaf(
        tree,
        "p",
        &[("class", class)],
        &format!("Bewertung: {text}"),
    )
}

/// The table of the elements of the input: one row per element in document order, which for
/// input that is not read as XML holds its parse message.
fn content(tree: &mut TreeBuilder, input: &Input<'_>) -> Result<(), Error> {
    if let Scope::Unreadable { message, .. } = &input.scope {
        content_table(tree, |tree| {
            row(tree, 1, 1, "error-message", |tree| {
                leaf(tree, "div", &[("class", "val")], message)
            })
        })
    } else if let Some(doc) = input.parsed {
        content_table(tree, |tree| rows(tree, doc))
    } else {
        Ok(())
    }
}

fn content_table(
    tree: &mut TreeBuilder,
    rows: impl FnOnce(&mut TreeBuilder) -> Result<(), Error>,
) -> Result<(), Error> {
    leaf(
        tree,
        "p",
        &[("class", "important")],
        "Inhalt des Rechnungsdokuments:",
    )?;
    open(tree, "table", &[("class", "document")])?;
    rows(tree)?;
    tree.end_element();
    Ok(())
}

/// A row numbered `number` (at least four digits) of an element at `depth` titled `title`.
fn row(
    tree: &mut TreeBuilder,
    number: usize,
    depth: usize,
    title: &str,
    cell: impl FnOnce(&mut TreeBuilder) -> Result<(), Error>,
) -> Result<(), Error> {
    let id = format!("{number:04}");
    open(tree, "tr", &[("class", "row"), ("id", id.as_str())])?;
    leaf(tree, "td", &[("class", "pos")], &id)?;
    let class = format!("element level{depth}");
    open(tree, "td", &[("class", class.as_str()), ("title", title)])?;
    cell(tree)?;
    tree.end_element();
    tree.end_element();
    Ok(())
}

fn rows(tree: &mut TreeBuilder, doc: &Document) -> Result<(), Error> {
    let elements = |node: NodeId, depth: usize| {
        let children = doc
            .children(node)
            .filter(|&child| doc.kind(child) == NodeKind::Element);
        children
            .map(move |child| (child, depth))
            .collect::<Vec<_>>()
    };
    let mut pending = elements(doc.root(), 1);
    pending.reverse();
    let mut number = 0;
    while let Some((node, depth)) = pending.pop() {
        number += 1;
        let title = doc.local_name(node).expect("an element has a name");
        row(tree, number, depth, title, |tree| {
            for text in doc
                .children(node)
                .filter(|&c| doc.kind(c) == NodeKind::Text)
            {
                let value = doc.value(text).expect("a text node has a value");
                leaf(tree, "div", &[("class", "val")], value)?;
            }
            for attribute in doc.attributes(node) {
                let name = doc.local_name(attribute).expect("an attribute has a name");
                if name == "schemaLocation" && doc.namespace_uri(attribute) == Some(XSI) {
                    continue;
                }
                let value = doc.value(attribute).expect("an attribute has a value");
                leaf(
                    tree,
                    "div",
                    &[("class", "attribute"), ("title", name)],
                    value,
                )?;
            }
            Ok(())
        })?;
        let mut below = elements(node, depth + 1);
        below.reverse();
        pending.extend(below);
    }
    Ok(())
}

/// The `style` text of the report stylesheet.
const STYLE: &str = r#"
        body {
          font-family: Calibri;
          width: 230mm;
        }
        
        .metadata dt {
          float: left;
          width: 230px;
          clear: left;
        }
        
        .metadata dd {
          margin-left: 250px;
        }
        
        table {
          border-collapse: collapse;
          width: 100%;
        }
        
        table.tbl-errors {
          font-size: smaller;
        }
        
        table.document {
          font-size: smaller;
        }
        
        table.document td {
          vertical-align: top;
        }
        
        .tbl-errors td {
          border: 1px solid lightgray;
          padding: 2px;
          vertical-align: top;
        }
        
        thead {
          font-weight: bold;
          background-color: #f0f0f0;
          padding-top: 6pt;
          padding-bottom: 2pt;
        }
        
        .tbl-meta td {
          padding-right: 1em;
        }
        
        td.pos {
          padding-left: 3pt;
          width: 5%;
          color: gray
        }
        
        td.element {
          width: 95%;
          word-wrap: break-word;
        }
        
        
        td.element:before {
          content: attr(title);
          color: gray;
        }
        
        
        div.attribute {
          display: inline;
          font-style: italic;
          color: gray;
        }
        div.attribute:before {
          content: attr(title) '=';
        }
        div.val {
          display: inline;
          font-weight: bold;
        }
        
        td.level1 {
          padding-left: 2mm;
        }
        
        td.level2 {
          padding-left: 5mm;
        }
        
        td.level3 {
          padding-left: 10mm;
        }
        
        td.level4 {
          padding-left: 15mm;
        }
        
        td.level5 {
          padding-left: 20mm;
        }
        td.level6 {
          padding-left: 25mm;
        }
        
        tr {
          vertical-align: bottom;
          border-bottom: 1px solid #c0c0c0;
        }
        
        .error {
          color: red;
        }
        
        .warning {
        }
        
        p.important {
          font-weight: bold;
          text-align: left;
          background-color: #e0e0e0;
          padding: 3pt;
        }
        
        td.right {
          text-align: right
        }"#;

#[cfg(test)]
mod tests {
    use super::super::tests::{asserted, at, outline, parse, resource, scenario, sch};
    use super::super::{Input, Matched, SchemaStep, Scope, report};
    use crate::tests::{finding, step};
    use notar_xml::{Document, NodeId, NodeKind};

    const TIMESTAMP: &str = "2026-12-11T10:00:00Z";

    fn report_of(timestamp: &str, scope: Scope<'_>, parsed: Option<&Document>) -> Document {
        let input = Input {
            engine: "Notar 1",
            timestamp,
            document: b"abc",
            reference: "docs/a.xml",
            parsed,
            scope,
        };
        report(&input, 1_000_000).expect("within the limit")
    }

    /// The `body` of the explanation of `doc`, outlined.
    fn body_of(doc: &Document) -> String {
        let assessment = at(doc, &["rep:report", "rep:assessment"]);
        let verdict = doc.children(assessment).next().expect("a verdict");
        let html = doc
            .children(doc.children(verdict).next().expect("an explanation"))
            .next()
            .expect("an html element");
        let body = doc
            .children(html)
            .find(|&n| doc.name(n) == Some("body"))
            .expect("a body");
        outline(doc, body)
    }

    fn explained(scope: Scope<'_>, parsed: Option<&Document>) -> String {
        body_of(&report_of(TIMESTAMP, scope, parsed))
    }

    fn within<'a>(text: &'a str, from: &str, to: &str) -> &'a str {
        let start = text
            .find(from)
            .unwrap_or_else(|| panic!("no {from} in {text}"));
        let end = text[start..].find(to).expect("an end") + start + to.len();
        &text[start..end]
    }

    /// The `table class="document"` of the explanation of the invoice `xml`.
    fn content_of(xml: &str) -> String {
        let invoice = parse(xml);
        let body = explained(Scope::Unmatched, Some(&invoice));
        within(&body, "<table class=\"document\">", "</table>").to_owned()
    }

    fn row(id: &str, level: u32, title: &str, cell: &str) -> String {
        format!(
            "<tr class=\"row\" id=\"{id}\"><td class=\"pos\">{id}</td>\
             <td class=\"element level{level}\" title=\"{title}\">{cell}</td></tr>"
        )
    }

    #[test]
    fn rows_number_every_element_in_document_order_by_depth() {
        let content = content_of("<a x=\"1\"><b>t</b><c><d/></c><e/></a>");
        let expected = [
            row(
                "0001",
                1,
                "a",
                "<div class=\"attribute\" title=\"x\">1</div>",
            ),
            row("0002", 2, "b", "<div class=\"val\">t</div>"),
            row("0003", 2, "c", ""),
            row("0004", 3, "d", ""),
            row("0005", 2, "e", ""),
        ]
        .concat();
        assert_eq!(
            content,
            format!("<table class=\"document\">{expected}</table>")
        );
    }

    #[test]
    fn numbers_past_9999_have_five_digits() {
        let xml = format!("<a>{}</a>", "<b/>".repeat(10_000));
        let content = content_of(&xml);
        assert!(content.contains(&row("9999", 2, "b", "")));
        assert!(content.contains(&row("10000", 2, "b", "")));
        assert!(content.contains(&row("10001", 2, "b", "")));
        assert!(!content.contains("id=\"010000\""));
    }

    #[test]
    fn each_text_child_is_a_val_before_the_attributes() {
        let content = content_of("<a b=\"1\" c=\"2\">x<!--n-->y<e/> </a>");
        let cell = "<div class=\"val\">x</div><div class=\"val\">y</div><div class=\"val\"> </div>\
                    <div class=\"attribute\" title=\"b\">1</div><div class=\"attribute\" title=\"c\">2</div>";
        let expected = [row("0001", 1, "a", cell), row("0002", 2, "e", "")].concat();
        assert_eq!(
            content,
            format!("<table class=\"document\">{expected}</table>")
        );
    }

    #[test]
    fn schema_location_in_the_xsi_namespace_is_left_out_under_any_prefix() {
        let xsi = "http://www.w3.org/2001/XMLSchema-instance";
        for prefix in ["xsi", "x"] {
            let content = content_of(&format!(
                "<a xmlns:{prefix}=\"{xsi}\" xmlns:y=\"urn:y\" {prefix}:schemaLocation=\"u v\" \
                 {prefix}:noNamespaceSchemaLocation=\"n\" y:schemaLocation=\"z\" q=\"r\"/>"
            ));
            let cell = "<div class=\"attribute\" title=\"noNamespaceSchemaLocation\">n</div>\
                        <div class=\"attribute\" title=\"schemaLocation\">z</div>\
                        <div class=\"attribute\" title=\"q\">r</div>";
            assert_eq!(
                content,
                format!(
                    "<table class=\"document\">{}</table>",
                    row("0001", 1, "a", cell)
                ),
                "{prefix}"
            );
        }
    }

    fn metadata_dates(timestamp: &str) -> String {
        let doc = report_of(timestamp, Scope::Unmatched, None);
        let body = body_of(&doc);
        within(&body, "<dt>Zeitpunkt", "</dd>").to_owned()
    }

    #[test]
    fn the_time_is_printed_in_its_own_zone_without_padding_of_day_month_and_hour() {
        for (timestamp, printed) in [
            ("1970-01-01T00:00:00Z", "1.1.1970 0:00:00"),
            ("2026-03-05T07:04:09.5+01:00", "5.3.2026 7:04:09"),
            ("2026-03-15T10:30:00-05:00", "15.3.2026 10:30:00"),
            ("2026-12-31T23:59:58", "31.12.2026 23:59:58"),
            ("yesterday", "yesterday"),
            ("2026-03-05", "2026-03-05"),
        ] {
            assert_eq!(
                metadata_dates(timestamp),
                format!("<dt>Zeitpunkt der Prüfung:</dt><dd>{printed}</dd>"),
                "{timestamp}"
            );
        }
    }

    #[test]
    fn metadata_names_the_reference_and_the_scenario_collapsed() {
        let sc = scenario("<name>S</name>");
        let matched = sc.matched("  Two\n  words ");
        let invoice = parse("<a/>");
        let body = explained(Scope::Matched(matched), Some(&invoice));
        assert!(body.starts_with(
            "<body><h1>Prüfbericht</h1><div class=\"metadata\"><p class=\"important\">Angaben zum geprüften Dokument</p>\
             <dl><dt>Referenz:</dt><dd>docs/a.xml</dd><dt>Zeitpunkt der Prüfung:</dt><dd>11.12.2026 10:00:00</dd>\
             <dt>Erkannter Dokumenttyp:</dt><dd>Two words</dd></dl></div>"
        ));
        let body = explained(Scope::Unmatched, Some(&invoice));
        assert!(
            body.contains("<dd><b class=\"error\">unbekannt</b></dd></dl></div>"),
            "{body}"
        );
    }

    const UBL: &str = "<Invoice xmlns=\"urn:oasis:names:specification:ubl:schema:xsd:Invoice-2\" \
         xmlns:cac=\"urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2\" \
         xmlns:cbc=\"urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2\">\
         <cbc:ID>INV-1</cbc:ID><cbc:IssueDate>2026-01-02</cbc:IssueDate>\
         <cac:AccountingSupplierParty><cac:Party><cac:PartyLegalEntity>\
         <cbc:RegistrationName>Seller</cbc:RegistrationName></cac:PartyLegalEntity></cac:Party>\
         </cac:AccountingSupplierParty></Invoice>";

    #[test]
    fn the_second_list_follows_the_report_data() {
        let invoice = parse(UBL);
        let sc = scenario("<name>S</name>");
        let with = Matched {
            document_data: true,
            ..sc.matched("S")
        };
        let body = explained(Scope::Matched(with), Some(&invoice));
        assert!(
            body.contains(
                "</dl><dl><dt>Erkannter Rechnungssteller:</dt><dd>Seller</dd>\
                 <dt>Erkannte Rechnungsnummer:</dt><dd>INV-1</dd>\
                 <dt>Erkanntes Rechnungsdatum:</dt><dd>2026-01-02</dd></dl></div>"
            ),
            "{body}"
        );
        let other = parse("<other/>");
        let with = Matched {
            document_data: true,
            ..sc.matched("S")
        };
        let body = explained(Scope::Matched(with), Some(&other));
        assert!(body.contains("</dl><dl></dl></div>"), "{body}");
        let without = sc.matched("S");
        let body = explained(Scope::Matched(without), Some(&invoice));
        assert!(
            body.contains("</dl></div>") && !body.contains("<dl><dt>Erkannter R"),
            "{body}"
        );
        assert_eq!(body.matches("<dl>").count(), 1);
    }

    fn cell(count: usize) -> String {
        format!("<td style=\"width: 30mm;\">{count}</td>")
    }

    #[test]
    fn counts_use_the_original_level_and_rows_the_custom_level() {
        let output = step(vec![
            asserted(Some("A"), Some("error"), None, "/a", "  two\n  words "),
            asserted(Some("B"), Some("warning"), None, "/b", "raised"),
            asserted(Some("C"), Some("information"), None, "/c", "info"),
            asserted(Some("PROCESSING_ERROR"), Some("error"), None, "/d", "fixed"),
        ]);
        let sc = scenario("<name>S</name>");
        let levels = [
            ("A", "warning"),
            ("B", "error"),
            ("PROCESSING_ERROR", "warning"),
        ]
        .map(|(code, level)| (code.to_owned(), level.to_owned()));
        let matched = Matched {
            steps: vec![sch("a.xsl", Some(&output))],
            custom_levels: &levels,
            ..sc.matched("S")
        };
        let invoice = parse("<a/>");
        let body = explained(Scope::Matched(matched), Some(&invoice));
        let overview = within(&body, "<table class=\"tbl-errors\">", "</table>");
        assert_eq!(
            overview,
            format!(
                "<table class=\"tbl-errors\"><thead><tr><th>Prüfschritt</th><th>Fehler</th><th>Warnungen</th>\
                 <th>Informationen</th></tr></thead><tbody>\
                 <tr><td>Rules (val-sch.1)</td>{}{}{}</tr><tr><td> (val-xml)</td>{}{}{}</tr></tbody></table>",
                cell(2),
                cell(1),
                cell(1),
                cell(0),
                cell(0),
                cell(0)
            )
        );
        let detail = |class: &str, id: &str, code: &str, text: &str, position: &str| {
            format!(
                "<tr class=\"{class}\"><td rowspan=\"2\">{id}</td><td rowspan=\"2\">{code}</td>\
                 <td rowspan=\"2\">{class}</td><td>{text}</td></tr><tr class=\"{class}\"><td>{position}</td></tr>"
            )
        };
        let expected = [
            detail("warning", "val-sch.1.1", "A", "two words", "Pfad: /a"),
            detail("error", "val-sch.1.2", "B", "raised", "Pfad: /b"),
            detail("information", "val-sch.1.3", "C", "info", "Pfad: /c"),
            detail(
                "error",
                "val-sch.1.4",
                "PROCESSING_ERROR",
                "fixed",
                "Pfad: /d",
            ),
        ]
        .concat();
        assert!(
            body.contains(&format!("<tbody>{expected}</tbody>")),
            "{body}"
        );
        assert!(body.contains("<p>Validierungsergebnisse im Detail:</p>"));
    }

    #[test]
    fn position_cells_name_the_attributes_present() {
        let findings = [
            (Some(3), Some(14)),
            (Some(5), None),
            (None, Some(2)),
            (None, None),
        ]
        .map(|(line, column)| {
            let mut found = finding(Some("cvc"), crate::Severity::Error, "/", "bad");
            (found.line, found.column) = (line, column);
            found
        });
        let sc = scenario("<name>S</name>");
        let matched = Matched {
            schema: Some(SchemaStep {
                resource: resource("Schema", "a.xsd"),
                findings: &findings,
            }),
            ..sc.matched("S")
        };
        let body = explained(Scope::Matched(matched), Some(&parse("<a/>")));
        let rows: Vec<&str> = body.split("</tr>").collect();
        let seconds: Vec<&str> = rows
            .iter()
            .filter(|r| r.starts_with("<tr class=\"error\"><td"))
            .filter(|r| !r.contains("rowspan"))
            .copied()
            .collect();
        assert_eq!(
            seconds,
            [
                "<tr class=\"error\"><td> Zeile: 3 Spalte: 14</td>",
                "<tr class=\"error\"><td> Zeile: 5</td>",
                "<tr class=\"error\"><td> Spalte: 2</td>",
                "<tr class=\"error\"><td></td>",
            ]
        );
    }

    #[test]
    fn both_tables_are_absent_without_a_message() {
        let sc = scenario("<name>S</name>");
        let empty = step(vec![]);
        let matched = Matched {
            steps: vec![sch("a.xsl", Some(&empty))],
            ..sc.matched("S")
        };
        let body = explained(Scope::Matched(matched), Some(&parse("<a/>")));
        assert!(
            !body.contains("tbl-errors") && !body.contains("Übersicht"),
            "{body}"
        );
    }

    const WITHOUT_ERRORS: &str = "<p class=\"important\"><b>Konformitätsprüfung: </b>Das geprüfte Dokument enthält \
         weder Fehler noch Warnungen. Es ist konform zu den formalen Vorgaben.</p>";
    const NO_TYPE: &str = "<p class=\"important\"><b>Konformitätsprüfung: </b>Das geprüfte Dokument entspricht \
         keinem zulässigen Dokumenttyp und ist damit <b>nicht konform</b> zu den formalen Vorgaben.</p>";
    const PROCESSING: &str = "<p class=\"important error\"><b>Konformitätsprüfung: </b>Die Konformitätsprüfung konnte \
         aufgrund eines Verarbeitungsfehlers nicht vollständig durchgeführt werden. Eine Aussage zur Konformität ist daher nicht möglich.</p>";

    fn counts_sentence(errors: usize, warnings: usize) -> String {
        format!(
            "<p class=\"important\"><b>Konformitätsprüfung: </b>Das geprüfte Dokument enthält \
             {errors} Fehler / {warnings} Warnungen. Es ist <b>nicht konform</b> zu den formalen Vorgaben.</p>"
        )
    }

    fn assessed(
        name: &str,
        entries: Vec<notar_schematron::Entry>,
        levels: &[(&str, &str)],
    ) -> String {
        let output = step(entries);
        let levels: Vec<_> = levels
            .iter()
            .map(|(code, level)| ((*code).to_owned(), (*level).to_owned()))
            .collect();
        let sc = scenario("<name>S</name>");
        let matched = Matched {
            steps: vec![sch("a.xsl", Some(&output))],
            custom_levels: &levels,
            ..sc.matched(name)
        };
        explained(Scope::Matched(matched), Some(&parse("<a/>")))
    }

    #[test]
    fn the_conformance_sentence_follows_the_counts_the_scenario_and_the_processing_error() {
        let error = || asserted(Some("E"), Some("error"), None, "/", "t");
        let warning = || asserted(Some("W"), Some("warning"), None, "/", "t");
        let info = || asserted(Some("I"), Some("information"), None, "/", "t");
        assert!(assessed("S", vec![info()], &[]).contains(WITHOUT_ERRORS));
        assert!(assessed("S", vec![], &[]).contains(WITHOUT_ERRORS));
        assert!(
            assessed("S", vec![error(), warning(), warning()], &[])
                .contains(&counts_sentence(1, 2))
        );
        // Counts follow the original level, whatever a customLevel makes of it.
        assert!(assessed("S", vec![error()], &[("E", "warning")]).contains(&counts_sentence(1, 0)));
        let body = explained(Scope::Unmatched, Some(&parse("<a/>")));
        assert!(body.contains(NO_TYPE), "{body}");
        let unreadable = Scope::Unreadable {
            message: "m",
            line: None,
            column: None,
        };
        assert!(explained(unreadable, None).contains(PROCESSING));
    }

    #[test]
    fn the_assessment_sentence_follows_original_and_custom_errors() {
        let error = || asserted(Some("E"), Some("error"), None, "/", "t");
        let warning = || asserted(Some("W"), Some("warning"), None, "/", "t");
        let sentence =
            |class: &str, text: &str| format!("<p class=\"{class}\">Bewertung: {text}</p>");
        let accept = sentence(
            "important",
            "Es wird empfohlen das Dokument anzunehmen und weiter zu verarbeiten.",
        );
        let tolerated = sentence(
            "important",
            "Es wird empfohlen das Dokument anzunehmen und zu verarbeiten, da die vorhandenen Fehler derzeit toleriert werden.",
        );
        let reject = sentence(
            "important error",
            "Es wird empfohlen das Dokument zurückzuweisen.",
        );
        let no_scenario = sentence(
            "important error",
            "Es wird empfohlen das Dokument zurückzuweisen. Da kein Pruefszenario gegriffen hat.",
        );
        let processing = sentence(
            "important error",
            "Die Validierung konnte nicht vollständig durchgeführt werden. Das Dokument sollte nicht automatisiert angenommen werden.",
        );
        assert!(assessed("S", vec![warning()], &[]).contains(&accept));
        assert!(assessed("S", vec![error()], &[("E", "warning")]).contains(&tolerated));
        assert!(assessed("S", vec![error()], &[]).contains(&reject));
        assert!(assessed("S", vec![warning()], &[("W", "error")]).contains(&reject));
        assert!(assessed("A FallBack scenario", vec![], &[]).contains(&no_scenario));
        assert!(explained(Scope::Unmatched, Some(&parse("<a/>"))).contains(&no_scenario));
        let unreadable = Scope::Unreadable {
            message: "m",
            line: None,
            column: None,
        };
        assert!(explained(unreadable, None).contains(&processing));
    }

    #[test]
    fn the_epilog_names_the_engine_and_the_head_holds_the_title() {
        let doc = report_of(TIMESTAMP, Scope::Unmatched, Some(&parse("<a/>")));
        let body = body_of(&doc);
        assert!(body.ends_with(
            "<p class=\"info\">Dieser Prüfbericht wurde erstellt mit Notar 1.</p></body>"
        ));
        let html = outline(
            &doc,
            at(
                &doc,
                &[
                    "rep:report",
                    "rep:assessment",
                    "rep:reject",
                    "rep:explanation",
                    "html",
                ],
            ),
        );
        assert!(html.starts_with(
            "<html data-report-type=\"report\"><head><title>Prüfbericht</title><meta charset=\"utf-8\"></meta><style>\n"
        ));
        assert!(html.contains("</style></head><body><h1>"));
    }

    fn descendants(doc: &Document, node: NodeId, names: &mut Vec<String>) {
        for child in doc.children(node) {
            if doc.kind(child) == NodeKind::Element {
                names.push(doc.name(child).expect("a name").to_owned());
                descendants(doc, child, names);
            }
        }
    }

    #[test]
    fn escapes_markup_in_values_into_character_data() {
        let invoice = parse(
            "<a v=\"&lt;script&gt;&quot;&amp;\" w=\"]]&gt;\">&lt;script&gt;x&lt;/script&gt; &amp; ]]&gt; \"q\"</a>",
        );
        let doc = report_of(TIMESTAMP, Scope::Unmatched, Some(&invoice));
        let text = notar_xml::serialize(&doc);
        let back =
            notar_xml::parse(text.as_bytes(), &notar_xml::Options::default()).expect("well-formed");
        assert_eq!(back, doc);
        let mut names = Vec::new();
        descendants(&back, back.root(), &mut names);
        assert!(!names.iter().any(|name| name == "script"), "{names:?}");
        let cell = "<div class=\"val\"><script>x</script> & ]]> \"q\"</div>\
                    <div class=\"attribute\" title=\"v\"><script>\"&</div>\
                    <div class=\"attribute\" title=\"w\">]]></div>";
        assert_eq!(
            within(&body_of(&back), "<table class=\"document\">", "</table>"),
            format!(
                "<table class=\"document\">{}</table>",
                row("0001", 1, "a", cell)
            )
        );
    }

    #[test]
    fn escapes_a_message_and_a_scenario_name() {
        let output = step(vec![asserted(
            Some("E"),
            None,
            None,
            "/a[@b=\"<\"]",
            "<script>&",
        )]);
        let sc = scenario("<name>S</name>");
        let matched = Matched {
            steps: vec![sch("a.xsl", Some(&output))],
            ..sc.matched("<i>&")
        };
        let doc = report_of(TIMESTAMP, Scope::Matched(matched), Some(&parse("<a/>")));
        let text = notar_xml::serialize(&doc);
        let back =
            notar_xml::parse(text.as_bytes(), &notar_xml::Options::default()).expect("well-formed");
        assert_eq!(back, doc);
        let body = body_of(&back);
        assert!(
            body.contains("<dd><i>&</dd>") && body.contains("<td><script>&</td>"),
            "{body}"
        );
        let mut names = Vec::new();
        descendants(&back, back.root(), &mut names);
        assert!(
            !names.iter().any(|name| name == "script" || name == "i"),
            "{names:?}"
        );
    }

    fn unreadable(line: Option<u32>, column: Option<u32>) -> String {
        let scope = Scope::Unreadable {
            message: "mismatched <tag>",
            line,
            column,
        };
        explained(scope, None)
    }

    #[test]
    fn unreadable_input_has_a_processing_error_and_one_error_message_row() {
        for (line, column, position) in
            [(Some(2), Some(7), " Zeile: 2 Spalte: 7"), (None, None, "")]
        {
            let body = unreadable(line, column);
            assert!(
                body.contains(
                    "<dd><b class=\"error\">unbekannt</b></dd></dl></div>\
                     <div class=\"processing-errors\"><p class=\"important error\"><b>Verarbeitungsfehler: </b>\
                     Bei der Validierung sind Verarbeitungsfehler aufgetreten. Das Ergebnis ist unvollständig und nicht verwertbar.</p>\
                     <ul><li>mismatched <tag></li></ul></div>"
                ) && body.contains(PROCESSING),
                "{body}"
            );
            assert!(
                body.contains(&format!(
                    "<tr class=\"error\"><td rowspan=\"2\">val-xml.1</td><td rowspan=\"2\">generic-error</td>\
                     <td rowspan=\"2\">error</td><td>mismatched <tag></td></tr><tr class=\"error\"><td>{position}</td></tr>"
                )),
                "{body}"
            );
            assert!(body.contains("<td> (val-xml)</td>"));
            let content = format!(
                "<p class=\"important\">Inhalt des Rechnungsdokuments:</p><table class=\"document\">{}</table>",
                row(
                    "0001",
                    1,
                    "error-message",
                    "<div class=\"val\">mismatched <tag></div>"
                )
            );
            assert!(body.contains(&content), "{body}");
            assert!(body.contains("Bewertung: Die Validierung konnte nicht vollständig"));
        }
    }

    #[test]
    fn a_readable_document_without_a_scenario_has_no_processing_error_and_its_content() {
        let invoice = parse("<a>t</a>");
        let body = explained(Scope::Unmatched, Some(&invoice));
        assert!(!body.contains("processing-errors"));
        assert!(body.contains(&row("0001", 1, "a", "<div class=\"val\">t</div>")));
        assert_eq!(body.matches("<dl>").count(), 1);
    }
}
