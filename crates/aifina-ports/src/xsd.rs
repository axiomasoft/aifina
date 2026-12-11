//! XSD validation port (`XsdValidator`, Material #25 §2.1).

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

/// Single XSD validation error with exact line and column coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XsdViolation {
    /// 1-based line number in the XML document.
    pub line: u32,
    /// 1-based column number in the XML document.
    pub column: u32,
    /// Engine-specific XSD error code.
    pub code: i32,
    /// Diagnostic violation message.
    pub message: String,
}

/// Result of validating an XML document against a registered XSD schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XsdValidationReport {
    /// Whether the document satisfied the schema with zero violations.
    pub valid: bool,
    /// Schema identifier validated against.
    pub schema_id: String,
    /// `libxml2-2.15.4-patched` identifies the verified vendored build,
    /// `libxml2-system` the system library, and `uppsala-0.12.1-shadow` the CI validator.
    pub engine: String,
    /// Validation latency in milliseconds.
    pub elapsed_ms: u64,
    /// Violations discovered (empty when `valid == true`).
    pub violations: Vec<XsdViolation>,
}

/// Port for offline sandboxed XSD 1.0 schema validation (`v2/01 §5`).
pub trait XsdValidator: Send + Sync {
    /// Validates `xml_bytes` against `schema_id` inside an isolated parser sandbox.
    fn validate(
        &self,
        xml_bytes: &[u8],
        schema_id: &str,
    ) -> Result<XsdValidationReport, ProblemDetails>;
}
