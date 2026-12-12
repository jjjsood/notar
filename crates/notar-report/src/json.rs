use serde::Serialize;

use crate::Report;

/// The version of the JSON schema in `report.schema.json`, written first in every report.
const SCHEMA_VERSION: &str = "1.1";

#[derive(Serialize)]
struct Versioned<'a> {
    schema_version: &'static str,
    #[serde(flatten)]
    report: &'a Report,
}

impl<'a> Versioned<'a> {
    fn new(report: &'a Report) -> Self {
        Versioned {
            schema_version: SCHEMA_VERSION,
            report,
        }
    }
}

/// Named reports as JSON Lines: one compact line `{"document": <name>, "report": <report>}` per
/// document, in the given order, each ended by a line feed. The report is the value of
/// [`Report::to_json`].
pub fn json_lines(documents: &[(&str, &Report)]) -> String {
    #[derive(Serialize)]
    struct Line<'a> {
        document: &'a str,
        report: Versioned<'a>,
    }
    let mut out = String::new();
    for (document, report) in documents {
        let line = Line {
            document,
            report: Versioned::new(report),
        };
        out.push_str(
            &serde_json::to_string(&line)
                .expect("a report holds only strings, enumerations and lists, which all serialize"),
        );
        out.push('\n');
    }
    out
}

impl Report {
    /// The report as indented JSON of schema version 1.1, which `report.schema.json` describes.
    /// The SVRL is not part of it.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(&Versioned::new(self))
            .expect("a report holds only strings, enumerations and lists, which all serialize")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::SCHEMA_VERSION;
    use crate::tests::{finding, step};
    use crate::{Diagnostic, Finding, PackId, Property, Report, Severity, Stage, Verdict};

    fn report(verdict: Verdict, scenario: Option<&str>, findings: Vec<Finding>) -> Report {
        Report {
            verdict,
            stage: Stage::Rules,
            scenario: scenario.map(Into::into),
            pack: None,
            findings,
            svrl: vec![step(vec![])],
        }
    }

    fn pack_id() -> PackId {
        PackId {
            name: "p-1.2".into(),
            version: "1.2".into(),
        }
    }

    fn parsed_json(report: &Report) -> Value {
        serde_json::from_str(&report.to_json()).expect("the output is JSON")
    }

    /// One finding of every severity, with and without a rule, a cause, a position and the
    /// detail of an SVRL assertion.
    fn every_shape() -> Vec<Finding> {
        use Severity::{Error, Fatal, Information, Warning};
        let mut findings: Vec<Finding> = [Fatal, Error, Warning, Information]
            .map(|severity| finding(Some("R-1"), severity, "/a[1]", "t"))
            .into();
        findings.push(finding(None, Error, "", ""));
        findings[4].cause = Some("why".into());
        (findings[0].line, findings[0].column) = (Some(3), Some(14));
        let mut detailed = finding(Some("R-2"), Severity::Warning, "/a[2]", "t");
        detailed.rule_severity = Some(Severity::Error);
        detailed.role = Some(String::new());
        detailed.phase = Some("ph".into());
        detailed.business_terms = vec!["BT-10".into(), "BG-4".into()];
        detailed.diagnostics = vec![Diagnostic {
            id: "d1".into(),
            text: "dt".into(),
        }];
        detailed.properties = vec![
            Property {
                id: "p1".into(),
                role: Some("r".into()),
                scheme: Some("s".into()),
                text: "pt".into(),
            },
            Property {
                id: "p2".into(),
                role: None,
                scheme: None,
                text: String::new(),
            },
        ];
        findings.push(detailed);
        findings
    }

    #[test]
    fn json_has_the_version_1_shape() {
        let mut found = report(Verdict::Invalid, Some("name"), every_shape());
        found.pack = Some(pack_id());
        let entry = |severity: &str| json!({"rule": "R-1", "severity": severity, "location": "/a[1]", "text": "t", "message": "t"});
        assert_eq!(
            parsed_json(&found),
            json!({
                "schema_version": SCHEMA_VERSION,
                "verdict": "invalid",
                "stage": "rules",
                "scenario": "name",
                "pack": {"name": "p-1.2", "version": "1.2"},
                "findings": [
                    {"rule": "R-1", "severity": "fatal", "location": "/a[1]", "text": "t", "message": "t", "line": 3, "column": 14},
                    entry("error"),
                    entry("warning"),
                    entry("information"),
                    {"rule": null, "severity": "error", "location": "", "text": "", "message": "", "cause": "why"},
                    {
                        "rule": "R-2", "severity": "warning", "rule_severity": "error",
                        "location": "/a[2]", "text": "t", "message": "t", "role": "", "phase": "ph",
                        "business_terms": ["BT-10", "BG-4"],
                        "diagnostics": [{"id": "d1", "text": "dt"}],
                        "properties": [
                            {"id": "p1", "role": "r", "scheme": "s", "text": "pt"},
                            {"id": "p2", "text": ""},
                        ],
                    },
                ],
            })
        );
        assert!(
            found
                .to_json()
                .starts_with(&format!("{{\n  \"schema_version\": \"{SCHEMA_VERSION}\"")),
            "the version comes first"
        );
        for (verdict, spelled) in [
            (Verdict::Valid, "valid"),
            (Verdict::ValidWithWarnings, "valid_with_warnings"),
        ] {
            assert_eq!(
                parsed_json(&report(verdict, None, Vec::new())),
                json!({"schema_version": SCHEMA_VERSION, "verdict": spelled, "stage": "rules", "scenario": null, "pack": null, "findings": []})
            );
        }
        for (stage, spelled) in [
            (Stage::WellFormedness, "well_formedness"),
            (Stage::Scenario, "scenario"),
            (Stage::Schema, "schema"),
            (Stage::Rules, "rules"),
        ] {
            let mut found = report(Verdict::Invalid, None, Vec::new());
            found.stage = stage;
            assert_eq!(parsed_json(&found)["stage"], spelled);
        }
    }

    #[test]
    fn json_strings_round_trip() {
        let text = "\"quoted\" \\back\\ \0\u{1}\u{8}\t\n\r\u{1f}\u{7f} äß€\u{2028}\u{1F600}";
        let mut found = finding(Some(text), Severity::Error, text, text);
        found.message = text.into();
        found.cause = Some(text.into());
        found.role = Some(text.into());
        found.phase = Some(text.into());
        found.business_terms = vec![text.into()];
        found.diagnostics = vec![Diagnostic {
            id: text.into(),
            text: text.into(),
        }];
        found.properties = vec![Property {
            id: text.into(),
            role: Some(text.into()),
            scheme: Some(text.into()),
            text: text.into(),
        }];
        let found = parsed_json(&report(Verdict::Invalid, Some(text), vec![found]));
        assert_eq!(found["scenario"], text);
        let found = &found["findings"][0];
        for key in [
            "rule", "location", "text", "message", "cause", "role", "phase",
        ] {
            assert_eq!(found[key], text, "{key}");
        }
        assert_eq!(found["business_terms"], json!([text]));
        assert_eq!(found["diagnostics"], json!([{"id": text, "text": text}]));
        assert_eq!(
            found["properties"],
            json!([{"id": text, "role": text, "scheme": text, "text": text}])
        );
    }

    #[test]
    fn json_lines_is_one_line_per_document() {
        let first = report(Verdict::Invalid, Some("s"), every_shape());
        let second = report(Verdict::Valid, None, Vec::new());
        let name = "a \"quoted\"\nname\u{2028}.xml";
        let written = super::json_lines(&[(name, &first), ("b.xml", &second), (name, &first)]);
        assert!(written.ends_with('\n'), "{written:?}");
        let lines: Vec<&str> = written.lines().collect();
        assert_eq!(lines.len(), 3, "{written:?}");
        let values: Vec<Value> = lines
            .iter()
            .map(|line| serde_json::from_str(line).expect("a line is JSON"))
            .collect();
        for (value, (name, report)) in
            values
                .iter()
                .zip([(name, &first), ("b.xml", &second), (name, &first)])
        {
            assert_eq!(value["document"], name);
            assert_eq!(value["report"], parsed_json(report));
            assert_eq!(value.as_object().expect("an object").len(), 2);
        }
        assert_eq!(super::json_lines(&[]), "");
    }

    #[test]
    fn json_message_follows_text_and_may_differ() {
        let mut translated = finding(Some("R-1"), Severity::Error, "/a", "English");
        translated.message = "Deutsch".into();
        let written = report(Verdict::Invalid, None, vec![translated]).to_json();
        let at = |key: &str| written.find(key).expect(key);
        assert!(at("\"text\"") < at("\"message\""), "message follows text");
        let found: Value = serde_json::from_str(&written).expect("the output is JSON");
        assert_eq!(found["findings"][0]["text"], "English");
        assert_eq!(found["findings"][0]["message"], "Deutsch");
    }

    #[test]
    fn json_business_terms_listed_and_omitted_when_empty() {
        let mut mapped = finding(Some("R-1"), Severity::Error, "/a", "t");
        mapped.business_terms = vec!["BG-5".into(), "BT-1".into()];
        let plain = finding(Some("R-2"), Severity::Error, "/a", "t");
        assert!(plain.business_terms.is_empty());
        let found = parsed_json(&report(Verdict::Invalid, None, vec![mapped, plain]));
        assert_eq!(
            found["findings"][0]["business_terms"],
            json!(["BG-5", "BT-1"])
        );
        assert!(found["findings"][1].get("business_terms").is_none());
    }

    /// Fails for a key of `value` that `schema` does not declare, a required key `value` lacks, a
    /// value that differs from its `const` and a string outside the `enum` of its schema. A `$ref`
    /// of `#` resolves to `root`.
    fn assert_declared(value: &Value, schema: &Value, root: &Value) {
        let schema = if schema["$ref"] == "#" { root } else { schema };
        if !schema["const"].is_null() {
            assert_eq!(value, &schema["const"]);
        }
        match value {
            Value::Object(object) => {
                assert_eq!(schema["additionalProperties"], false, "{schema}");
                for (key, value) in object {
                    let declared = &schema["properties"][key];
                    assert!(declared.is_object(), "undeclared key {key}");
                    assert_declared(value, declared, root);
                }
                for key in schema["required"].as_array().expect("required keys") {
                    let key = key.as_str().expect("a key");
                    assert!(object.contains_key(key), "required key {key} not written");
                }
            }
            Value::Array(entries) => {
                for entry in entries {
                    assert_declared(entry, &schema["items"], root);
                }
            }
            _ => {
                if let Some(values) = schema["enum"].as_array() {
                    assert!(values.contains(value), "{value} not in {values:?}");
                }
            }
        }
    }

    fn current_schema() -> Value {
        serde_json::from_str(include_str!("../report.schema.json")).expect("the schema is JSON")
    }

    #[test]
    fn json_schema_covers_output() {
        let schema = current_schema();
        assert_eq!(
            schema["$schema"],
            "https://json-schema.org/draft/2020-12/schema"
        );
        assert_eq!(
            schema["properties"]["schema_version"]["const"],
            SCHEMA_VERSION
        );
        let mut written = Vec::new();
        for verdict in [Verdict::Valid, Verdict::Invalid, Verdict::ValidWithWarnings] {
            for stage in [
                Stage::WellFormedness,
                Stage::Scenario,
                Stage::Schema,
                Stage::Rules,
            ] {
                let mut found = report(verdict, Some("s"), every_shape());
                found.stage = stage;
                found.pack = Some(pack_id());
                assert_declared(&parsed_json(&found), &schema, &schema);
                written.push(found);
            }
        }
        let empty = report(Verdict::Valid, None, Vec::new());
        assert_declared(&parsed_json(&empty), &schema, &schema);
        written.push(empty);
        let documents: Vec<(&str, &Report)> =
            written.iter().map(|found| ("a.xml", found)).collect();
        let lines = super::json_lines(&documents);
        assert_eq!(lines.lines().count(), written.len());
        for line in lines.lines() {
            let line: Value = serde_json::from_str(line).expect("a line is JSON");
            assert_declared(&line, &schema["$defs"]["line"], &schema);
        }
    }

    /// Every property a schema node declares, at any depth, with its path.
    fn declared_properties<'a>(node: &'a Value, path: &str, out: &mut Vec<(String, &'a Value)>) {
        for (child_path, child) in children(node, path) {
            if child_path[path.len()..].starts_with("/properties/") {
                out.push((child_path.clone(), child));
            }
            declared_properties(child, &child_path, out);
        }
    }

    #[test]
    fn json_schema_describes_every_field() {
        let schema = current_schema();
        let mut properties = Vec::new();
        declared_properties(&schema, "", &mut properties);
        assert!(
            properties.len() > 20,
            "{} properties found",
            properties.len()
        );
        for (path, property) in properties {
            if property["const"].is_null() && property["enum"].is_null() {
                assert!(
                    property["description"]
                        .as_str()
                        .is_some_and(|text| !text.is_empty()),
                    "{path} has no description"
                );
            }
        }
    }

    type Change = Box<dyn Fn(&mut Value)>;

    fn frozen_schema() -> Value {
        serde_json::from_str(include_str!("../report-1.1.schema.json"))
            .expect("the frozen schema is JSON")
    }

    const KEYWORDS: [&str; 13] = [
        "$schema",
        "$defs",
        "$ref",
        "title",
        "description",
        "type",
        "additionalProperties",
        "required",
        "properties",
        "const",
        "enum",
        "items",
        "minimum",
    ];

    /// The `(major, minor)` of the `schema_version` const of a schema.
    fn version_of(schema: &Value) -> Result<(u32, u32), String> {
        let text = schema["properties"]["schema_version"]["const"]
            .as_str()
            .ok_or("schema_version: no const")?;
        let (major, minor) = text
            .split_once('.')
            .ok_or("schema_version: not major.minor")?;
        match (major.parse(), minor.parse()) {
            (Ok(major), Ok(minor)) => Ok((major, minor)),
            _ => Err(format!("schema_version: {text} is not major.minor")),
        }
    }

    /// The child schemas of a node with their paths: its `properties`, `$defs` and `items`.
    fn children<'a>(node: &'a Value, path: &str) -> Vec<(String, &'a Value)> {
        let mut found = Vec::new();
        for group in ["properties", "$defs"] {
            for (key, child) in node[group].as_object().into_iter().flatten() {
                found.push((format!("{path}/{group}/{key}"), child));
            }
        }
        if node["items"].is_object() {
            found.push((format!("{path}/items"), &node["items"]));
        }
        found
    }

    /// A keyword value as a set: a string stands for itself, an array for its members.
    fn members(value: &Value) -> Vec<&Value> {
        match value {
            Value::Array(entries) => entries.iter().collect(),
            Value::Null => Vec::new(),
            single => vec![single],
        }
    }

    /// Fails for a keyword outside `KEYWORDS` anywhere in `node`.
    fn known_keywords(node: &Value, path: &str) -> Result<(), String> {
        for key in node.as_object().into_iter().flat_map(|node| node.keys()) {
            if !KEYWORDS.contains(&key.as_str()) {
                return Err(format!("{path}: unknown keyword {key}"));
            }
        }
        children(node, path)
            .into_iter()
            .try_for_each(|(path, child)| known_keywords(child, &path))
    }

    /// Whether `current` accepts everything `frozen` accepts, at the node of `path`.
    fn node_is_additive(frozen: &Value, current: &Value, path: &str) -> Result<(), String> {
        for keyword in ["$schema", "$ref", "additionalProperties", "const"] {
            let kept = frozen[keyword] == current[keyword];
            if !kept && path != "/properties/schema_version" {
                return Err(format!("{path}: {keyword} changed"));
            }
        }
        for keyword in ["type", "enum", "required"] {
            for value in members(&frozen[keyword]) {
                if !members(&current[keyword]).contains(&value) {
                    return Err(format!("{path}: {keyword} lost {value}"));
                }
            }
        }
        for keyword in ["type", "enum", "items", "minimum"] {
            if frozen[keyword].is_null() && !current[keyword].is_null() {
                return Err(format!("{path}: {keyword} added"));
            }
        }
        if let (Some(old), Some(new)) = (frozen["minimum"].as_f64(), current["minimum"].as_f64())
            && new > old
        {
            return Err(format!("{path}: minimum raised"));
        }
        for (child_path, child) in children(frozen, path) {
            let kept = current
                .pointer(&child_path[path.len()..])
                .ok_or_else(|| format!("{child_path}: removed"))?;
            node_is_additive(child, kept, &child_path)?;
        }
        Ok(())
    }

    /// Ok when `current` is an additive extension of `frozen`: a change needs a higher minor
    /// version of the same major, nothing a reader relies on disappears or narrows, and every
    /// keyword is one this check knows. The error names the JSON path.
    fn additive(frozen: &Value, current: &Value) -> Result<(), String> {
        known_keywords(current, "")?;
        if frozen == current {
            return Ok(());
        }
        let (old, new) = (version_of(frozen)?, version_of(current)?);
        if old.0 != new.0 {
            return Err("schema_version: the major version changed".into());
        }
        if new.1 <= old.1 {
            return Err("schema_version: the schema changed without a higher version".into());
        }
        node_is_additive(frozen, current, "")
    }

    #[test]
    fn json_schema_changes_only_additively() {
        let frozen = frozen_schema();
        assert_eq!(additive(&frozen, &current_schema()), Ok(()));
        assert_eq!(
            frozen["properties"]["schema_version"]["const"], "1.1",
            "the frozen copy is the 1.1 schema"
        );
    }

    /// The frozen schema with `version` as its `schema_version` and `change` applied.
    fn mutated(version: &str, change: impl Fn(&mut Value)) -> Value {
        let mut schema = frozen_schema();
        schema["properties"]["schema_version"]["const"] = json!(version);
        change(&mut schema);
        schema
    }

    fn at<'a>(schema: &'a mut Value, pointer: &str) -> &'a mut Value {
        schema
            .pointer_mut(pointer)
            .unwrap_or_else(|| panic!("{pointer} exists"))
    }

    #[test]
    fn additive_check_refuses_every_break() {
        const FINDING: &str = "/properties/findings/items";
        let rows: Vec<(&str, &str, &str, Change)> = vec![
            (
                "removed finding property",
                "1.2",
                "/properties/findings/items/properties/cause",
                Box::new(|schema| {
                    at(schema, "/properties/findings/items/properties")
                        .as_object_mut()
                        .expect("an object")
                        .remove("cause");
                }),
            ),
            (
                "renamed top-level property",
                "1.2",
                "/properties/scenario",
                Box::new(|schema| {
                    let properties = at(schema, "/properties").as_object_mut().expect("object");
                    let scenario = properties.remove("scenario").expect("scenario");
                    properties.insert("scenario_name".into(), scenario);
                }),
            ),
            (
                "narrowed type",
                "1.2",
                "/properties/scenario",
                Box::new(|schema| *at(schema, "/properties/scenario/type") = json!("string")),
            ),
            (
                "dropped enum value",
                "1.2",
                "/properties/findings/items/properties/rule_severity",
                Box::new(|schema| {
                    let values = at(
                        schema,
                        "/properties/findings/items/properties/rule_severity/enum",
                    );
                    let values = values.as_array_mut().expect("an array");
                    values.retain(|value| value != "information");
                }),
            ),
            (
                "required key made optional",
                "1.2",
                FINDING,
                Box::new(|schema| {
                    let required = at(schema, "/properties/findings/items/required");
                    required
                        .as_array_mut()
                        .expect("an array")
                        .retain(|key| key != "message");
                }),
            ),
            (
                "raised minimum",
                "1.2",
                "/properties/findings/items/properties/line",
                Box::new(|schema| {
                    *at(schema, "/properties/findings/items/properties/line/minimum") = json!(2)
                }),
            ),
            (
                "const added in a nested object",
                "1.2",
                "/properties/pack/properties/name",
                Box::new(|schema| {
                    at(schema, "/properties/pack/properties/name")["const"] = json!("p");
                }),
            ),
            (
                "changed schema, unchanged version",
                "1.1",
                "schema_version",
                Box::new(|schema| {
                    *at(schema, "/properties/scenario/description") = json!("another text");
                }),
            ),
            (
                "raised major version",
                "2.0",
                "schema_version",
                Box::new(|_| {}),
            ),
            (
                "unknown keyword on an existing property",
                "1.2",
                "/properties/findings/items/properties/location",
                Box::new(|schema| {
                    at(schema, "/properties/findings/items/properties/location")["pattern"] =
                        json!("^/");
                }),
            ),
            (
                "unknown keyword on a new property",
                "1.2",
                "/properties/findings/items/properties/extra",
                Box::new(|schema| {
                    at(schema, "/properties/findings/items/properties")["extra"] =
                        json!({"description": "d", "type": "string", "format": "uri"});
                }),
            ),
            (
                "removed $defs entry",
                "1.2",
                "/$defs/line",
                Box::new(|schema| {
                    at(schema, "/$defs")
                        .as_object_mut()
                        .expect("an object")
                        .remove("line");
                }),
            ),
        ];
        let frozen = frozen_schema();
        for (name, version, path, change) in rows {
            let broken = mutated(version, change);
            let error = additive(&frozen, &broken).expect_err(name);
            assert!(error.contains(path), "{name}: {error}");
        }
    }

    #[test]
    fn additive_check_accepts_additions() {
        let frozen = frozen_schema();
        let changes: Vec<(&str, Change)> = vec![
            (
                "an optional finding property",
                Box::new(|schema| {
                    at(schema, "/properties/findings/items/properties")["extra"] =
                        json!({"description": "d", "type": ["string", "null"]});
                }),
            ),
            (
                "a stage value",
                Box::new(|schema| {
                    at(schema, "/properties/stage/enum")
                        .as_array_mut()
                        .expect("an array")
                        .push(json!("transform"));
                }),
            ),
            (
                "a $defs entry",
                Box::new(|schema| {
                    at(schema, "/$defs")["extra"] = json!({"description": "d", "type": "object", "additionalProperties": false});
                }),
            ),
            (
                "a type in a type set",
                Box::new(|schema| {
                    *at(schema, "/properties/scenario/type") = json!(["string", "null", "integer"]);
                }),
            ),
            (
                "a lowered minimum",
                Box::new(|schema| {
                    *at(schema, "/properties/findings/items/properties/line/minimum") = json!(0)
                }),
            ),
        ];
        for (name, change) in changes {
            assert_eq!(additive(&frozen, &mutated("1.2", change)), Ok(()), "{name}");
        }
        assert_eq!(
            additive(&frozen, &frozen),
            Ok(()),
            "an unchanged schema keeps its version"
        );
    }
}
