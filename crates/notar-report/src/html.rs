use crate::{Report, Severity, Stage, Verdict};

/// The words of the page in one language.
struct Labels {
    lang: &'static str,
    title: &'static str,
    verdict: &'static str,
    scenario: &'static str,
    pack: &'static str,
    stage: &'static str,
    none: &'static str,
    findings: &'static str,
    no_findings: &'static str,
    disclaimer: &'static str,
    rule: &'static str,
    severity: &'static str,
    location: &'static str,
    position: &'static str,
    terms: &'static str,
    message: &'static str,
    /// Valid, invalid, valid with warnings.
    verdicts: [&'static str; 3],
    /// Fatal, error, warning, information.
    severities: [&'static str; 4],
    /// Well-formedness, scenario, schema, rules.
    stages: [&'static str; 4],
}

const ENGLISH: Labels = Labels {
    lang: "en",
    title: "Validation report",
    verdict: "Verdict",
    scenario: "Scenario",
    pack: "Rule pack",
    stage: "Stage",
    none: "none",
    findings: "Findings",
    no_findings: "No findings.",
    disclaimer: "Notar makes a technical statement about conformance with published rules, not a legally binding or tax statement.",
    rule: "Rule",
    severity: "Severity",
    location: "Location",
    position: "Line:column",
    terms: "BT/BG",
    message: "Message",
    verdicts: ["Valid", "Invalid", "Valid with warnings"],
    severities: ["Fatal", "Error", "Warning", "Information"],
    stages: [
        "Well-formedness",
        "Scenario selection",
        "Schema validation",
        "Rules",
    ],
};

const GERMAN: Labels = Labels {
    lang: "de",
    title: "Prüfbericht",
    verdict: "Ergebnis",
    scenario: "Szenario",
    pack: "Regelpaket",
    stage: "Prüfstufe",
    none: "keines",
    findings: "Befunde",
    no_findings: "Keine Befunde.",
    disclaimer: "Notar trifft eine technische Aussage über die Übereinstimmung mit veröffentlichten Regeln, keine rechtsverbindliche oder steuerliche Aussage.",
    rule: "Regel",
    severity: "Schweregrad",
    location: "Fundstelle",
    position: "Zeile:Spalte",
    terms: "BT/BG",
    message: "Meldung",
    verdicts: ["Gültig", "Ungültig", "Gültig mit Warnungen"],
    severities: ["Fatal", "Fehler", "Warnung", "Information"],
    stages: [
        "Wohlgeformtheit",
        "Szenarioauswahl",
        "Schemaprüfung",
        "Regelprüfung",
    ],
};

const STYLE: &str = "body{font-family:sans-serif;margin:2em;max-width:70em}\
dt{font-weight:bold;float:left;clear:left;width:10em}dd{margin-left:10em}\
table{border-collapse:collapse;width:100%}\
th,td{border:1px solid #999;padding:.3em .6em;text-align:left;vertical-align:top}\
th{background:#eee}.cause{color:#555}";

/// Appends `text` as page text: markup characters become entities and control characters other
/// than tab, line feed and carriage return become U+FFFD.
fn escape(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c.is_control() => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
}

/// Appends `<tag>text</tag>`; `tag` is one of the page's own, `text` is escaped.
fn element(out: &mut String, tag: &str, text: &str) {
    out.push('<');
    out.push_str(tag);
    out.push('>');
    escape(out, text);
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
}

/// The labels for `language`: German for `de`, English for any other tag.
fn labels(language: &str) -> &'static Labels {
    if language == "de" { &GERMAN } else { &ENGLISH }
}

/// The page up to and including its `<h1>`.
fn page_start(l: &Labels) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n\
         <title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<h1>{}</h1>\n",
        l.lang, l.title, l.title
    )
}

/// Appends the list of the verdict, scenario, rule pack and stage of `report`.
fn summary(out: &mut String, report: &Report, l: &Labels) {
    out.push_str("<dl>\n");
    let verdict = match report.verdict {
        Verdict::Valid => l.verdicts[0],
        Verdict::Invalid => l.verdicts[1],
        Verdict::ValidWithWarnings => l.verdicts[2],
    };
    let stage = match report.stage {
        Stage::WellFormedness => l.stages[0],
        Stage::Scenario => l.stages[1],
        Stage::Schema => l.stages[2],
        Stage::Rules => l.stages[3],
    };
    let pack = report
        .pack
        .as_ref()
        .map(|pack| format!("{} {}", pack.name, pack.version));
    for (name, value) in [
        (l.verdict, verdict),
        (l.scenario, report.scenario.as_deref().unwrap_or(l.none)),
        (l.pack, pack.as_deref().unwrap_or(l.none)),
        (l.stage, stage),
    ] {
        out.push_str(&format!("<dt>{name}</dt>"));
        element(out, "dd", value);
        out.push('\n');
    }
    out.push_str("</dl>\n");
}

/// Appends the findings of `report` under a heading of the element `heading`, as a table.
fn findings(out: &mut String, report: &Report, l: &Labels, heading: &str) {
    out.push_str(&format!("<{heading}>{}</{heading}>\n", l.findings));
    if report.findings.is_empty() {
        out.push_str(&format!("<p>{}</p>\n", l.no_findings));
        return;
    }
    out.push_str("<table>\n<tr>");
    for head in [
        l.rule, l.severity, l.location, l.position, l.terms, l.message,
    ] {
        out.push_str(&format!("<th>{head}</th>"));
    }
    out.push_str("</tr>\n");
    for finding in &report.findings {
        let severity = match finding.severity {
            Severity::Fatal => l.severities[0],
            Severity::Error => l.severities[1],
            Severity::Warning => l.severities[2],
            Severity::Information => l.severities[3],
        };
        let position = match (finding.line, finding.column) {
            (Some(line), Some(column)) => format!("{line}:{column}"),
            (Some(line), None) => line.to_string(),
            _ => String::new(),
        };
        out.push_str("<tr>");
        element(out, "td", finding.rule.as_deref().unwrap_or(""));
        element(out, "td", severity);
        element(out, "td", &finding.location);
        element(out, "td", &position);
        element(out, "td", &finding.business_terms.join(", "));
        out.push_str("<td>");
        escape(out, &finding.message);
        if let Some(cause) = &finding.cause {
            out.push_str("<div class=\"cause\">");
            escape(out, cause);
            out.push_str("</div>");
        }
        out.push_str("</td></tr>\n");
    }
    out.push_str("</table>\n");
}

/// Named reports as one self-contained HTML page: a section per document, in the given order,
/// under the escaped name. `language` is a language tag: `de` gives the German page, any other
/// tag the English one.
pub fn html_page(documents: &[(&str, &Report)], language: &str) -> String {
    let l = labels(language);
    let mut out = page_start(l);
    out.push_str(&format!("<p>{}</p>\n", l.disclaimer));
    for (name, report) in documents {
        element(&mut out, "h2", name);
        out.push('\n');
        summary(&mut out, report, l);
        findings(&mut out, report, l, "h3");
    }
    out.push_str("</body>\n</html>\n");
    out
}

impl Report {
    /// The report as one self-contained HTML page. `language` is a language tag: `de` gives the
    /// German page, any other tag the English one.
    pub fn to_html(&self, language: &str) -> String {
        let l = labels(language);
        let mut out = page_start(l);
        summary(&mut out, self, l);
        out.push_str(&format!("<p>{}</p>\n", l.disclaimer));
        findings(&mut out, self, l, "h2");
        out.push_str("</body>\n</html>\n");
        out
    }
}

#[cfg(test)]
mod tests {
    use crate::tests::finding;
    use crate::{Finding, PackId, Report, Severity, Stage, Verdict};

    fn report(stage: Stage, findings: Vec<Finding>) -> Report {
        Report {
            verdict: Verdict::Invalid,
            stage,
            scenario: Some("XRechnung UBL".into()),
            pack: Some(PackId {
                name: "xrechnung".into(),
                version: "3.0.2".into(),
            }),
            findings,
            svrl: Vec::new(),
        }
    }

    /// Every `<...>` of the page, in order.
    fn tags(page: &str) -> Vec<&str> {
        let mut tags = Vec::new();
        let mut rest = page;
        while let Some(start) = rest.find('<') {
            let end = rest[start..].find('>').expect("a tag closes") + start;
            tags.push(&rest[start..=end]);
            rest = &rest[end + 1..];
        }
        tags
    }

    fn detailed() -> Finding {
        let mut f = finding(
            Some("BR-DE-15"),
            Severity::Error,
            "/Invoice/cbc:ID",
            "original",
        );
        f.message = "translated".into();
        f.cause = Some("the cause".into());
        f.line = Some(12);
        f.column = Some(7);
        f.business_terms = vec!["BT-10".into(), "BG-4".into()];
        f
    }

    #[test]
    fn html_shows_every_report_field() {
        let mut findings = vec![detailed()];
        for (severity, name) in [
            (Severity::Fatal, "Fatal"),
            (Severity::Warning, "Warning"),
            (Severity::Information, "Information"),
        ] {
            findings.push(finding(None, severity, "/a", name));
        }
        let mut line_only = finding(Some("R-LINE"), Severity::Error, "/b", "t");
        line_only.line = Some(3);
        findings.push(line_only);
        let page = report(Stage::Rules, findings).to_html("en");
        assert!(page.starts_with("<!DOCTYPE html>"), "{page}");
        for expected in [
            "Invalid",
            "XRechnung UBL",
            "xrechnung 3.0.2",
            "Rules",
            "Notar makes a technical statement about conformance with published rules, not a legally binding or tax statement.",
            "BR-DE-15",
            "Error",
            "/Invoice/cbc:ID",
            "12:7",
            "BT-10, BG-4",
            "translated",
            "the cause",
            "Fatal",
            "Warning",
            "Information",
            "R-LINE",
            "<td>3</td>",
        ] {
            assert!(page.contains(expected), "{expected}: {page}");
        }
        assert!(!page.contains("original"), "{page}");
        assert!(!page.contains("No findings"), "{page}");
        // Report order.
        let at = |needle: &str| page.find(needle).expect(needle);
        assert!(at("BR-DE-15") < at("R-LINE"));

        for (stage, label) in [
            (Stage::WellFormedness, "Well-formedness"),
            (Stage::Scenario, "Scenario selection"),
            (Stage::Schema, "Schema validation"),
            (Stage::Rules, "Rules"),
        ] {
            assert!(
                report(stage, vec![]).to_html("en").contains(label),
                "{label}"
            );
        }

        let mut bare = report(Stage::Scenario, vec![]);
        bare.scenario = None;
        bare.pack = None;
        let page = bare.to_html("en");
        assert!(page.contains("No findings"), "{page}");
        assert!(page.contains("none"), "{page}");
        assert!(!page.contains("XRechnung"), "{page}");
    }

    #[test]
    fn html_escapes_every_report_string() {
        let hostile =
            "<script>alert(1)</script><a href=\"x\">&amp;'\"]]>\u{0}\u{7}\u{1b}\u{85}\ttab";
        let build = |s: &str| {
            let mut f = finding(Some(s), Severity::Error, s, s);
            f.message = s.into();
            f.cause = Some(s.into());
            f.line = Some(1);
            f.business_terms = vec![s.into(), s.into()];
            Report {
                verdict: Verdict::Invalid,
                stage: Stage::Rules,
                scenario: Some(s.into()),
                pack: Some(PackId {
                    name: s.into(),
                    version: s.into(),
                }),
                findings: vec![f],
                svrl: Vec::new(),
            }
        };
        let page = build(hostile).to_html("en");
        assert_eq!(tags(&page), tags(&build("x").to_html("en")), "{page}");
        assert!(!page.contains("<script"), "{page}");
        assert!(page.contains("&lt;script&gt;"), "{page}");
        assert!(page.contains("&amp;amp;&#39;&quot;]]&gt;"), "{page}");
        assert!(
            page.contains("\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}\ttab"),
            "{page}"
        );
        assert!(
            page.chars()
                .all(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r')),
            "{page:?}"
        );
    }

    #[test]
    fn html_page_lists_every_document_in_order() {
        let valid = Report {
            verdict: Verdict::Valid,
            ..report(Stage::Rules, vec![])
        };
        let invalid = report(Stage::Rules, vec![detailed()]);
        let name = "z&<b>\"'.xml";
        let page = super::html_page(
            &[(name, &invalid), ("a.xml", &valid), (name, &invalid)],
            "en",
        );
        assert!(page.starts_with("<!DOCTYPE html>"), "{page}");
        assert_eq!(page.matches("<style>").count(), 1, "{page}");
        assert_eq!(page.matches("<title>").count(), 1, "{page}");
        let escaped = "z&amp;&lt;b&gt;&quot;&#39;.xml";
        assert_eq!(
            page.matches(&format!("<h2>{escaped}</h2>")).count(),
            2,
            "{page}"
        );
        assert!(!page.contains("z&<b>"), "{page}");
        // Given order, not sorted: z, a, z.
        let first = page.find(escaped).expect("the first name");
        let second = page.find("<h2>a.xml</h2>").expect("the second name");
        let third = page.rfind(escaped).expect("the third name");
        assert!(first < second && second < third, "{page}");
        // The findings of the invalid ones, the verdict of both.
        assert_eq!(page.matches("BR-DE-15").count(), 2, "{page}");
        assert_eq!(page.matches("No findings.").count(), 1, "{page}");
        assert!(page.contains("<dd>Valid</dd>"), "{page}");
        assert!(page.contains("<dd>Invalid</dd>"), "{page}");
        assert!(page.contains("<h3>Findings</h3>"), "{page}");
        assert!(super::html_page(&[("a.xml", &valid)], "de").contains("<html lang=\"de\">"));
    }

    #[test]
    fn html_page_keeps_the_markup_of_hostile_names_out() {
        let hostile = "<script>alert(1)</script>\u{0}\u{1b}";
        let page = super::html_page(&[(hostile, &report(Stage::Rules, vec![]))], "en");
        assert!(!page.contains("<script"), "{page}");
        assert!(
            page.chars()
                .all(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r')),
            "{page:?}"
        );
    }

    #[test]
    fn html_single_page_is_unchanged() {
        // One document's page, byte for byte.
        let page = report(Stage::Rules, vec![detailed()]).to_html("en");
        let expected = concat!(
            "<h1>Validation report</h1>\n<dl>\n",
            "<dt>Verdict</dt><dd>Invalid</dd>\n<dt>Scenario</dt><dd>XRechnung UBL</dd>\n",
            "<dt>Rule pack</dt><dd>xrechnung 3.0.2</dd>\n<dt>Stage</dt><dd>Rules</dd>\n",
            "</dl>\n<p>Notar makes a technical statement about conformance with published rules, ",
            "not a legally binding or tax statement.</p>\n<h2>Findings</h2>\n<table>\n<tr>",
            "<th>Rule</th><th>Severity</th><th>Location</th><th>Line:column</th><th>BT/BG</th>",
            "<th>Message</th></tr>\n<tr><td>BR-DE-15</td><td>Error</td><td>/Invoice/cbc:ID</td>",
            "<td>12:7</td><td>BT-10, BG-4</td><td>translated<div class=\"cause\">the cause</div>",
            "</td></tr>\n</table>\n</body>\n</html>\n",
        );
        assert!(page.contains("<body>\n"), "{page}");
        assert!(page.ends_with(expected), "{page}");
    }

    #[test]
    fn html_is_self_contained() {
        let page = report(Stage::Rules, vec![detailed()]).to_html("de");
        for forbidden in ["<script", "src=", "href=", "url(", "@import"] {
            assert!(!page.contains(forbidden), "{forbidden}: {page}");
        }
        assert_eq!(page.matches("<style>").count(), 1, "{page}");
    }

    #[test]
    fn html_follows_the_chosen_language() {
        let r = report(Stage::Schema, vec![detailed()]);
        let german = r.to_html("de");
        assert!(german.contains("<html lang=\"de\">"), "{german}");
        for expected in ["Ungültig", "Fehler", "Schemaprüfung", "translated"] {
            assert!(german.contains(expected), "{expected}: {german}");
        }
        assert!(!german.contains("Schema validation"), "{german}");
        for tag in ["en", "fr"] {
            let page = r.to_html(tag);
            assert!(page.contains("<html lang=\"en\">"), "{tag}: {page}");
            for expected in ["Invalid", "Error", "Schema validation", "translated"] {
                assert!(page.contains(expected), "{tag} {expected}: {page}");
            }
            assert!(!page.contains("Ungültig"), "{tag}: {page}");
        }
        let hostile = r.to_html("\"><script>");
        assert!(hostile.contains("<html lang=\"en\">"), "{hostile}");
    }
}
