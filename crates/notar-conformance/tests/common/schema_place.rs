//! The place of a schema finding, as the parity tests compare it.

/// The `line:column` of a schema finding. Only the schema stage reports fatal findings. A
/// Schematron finding has a position too, but the recordings place it by its XPath.
pub fn schema_place(finding: &notar::Finding) -> Option<String> {
    match (finding.severity, finding.line, finding.column) {
        (notar::Severity::Fatal, Some(line), Some(column)) => Some(format!("{line}:{column}")),
        _ => None,
    }
}
