//! Pack-driven report mapping configuration parsed from `.atcp` `report_mappings.json`.
use aifina_core::{CurrencyCode, ProblemDetails};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Entry inside `.atcp` `report_mappings.json` keyed by form or report code.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportMappingEntry {
    /// Procedure or projection identifier.
    pub procedure: String,
    /// Format version.
    pub version: String,
    /// Relative XSD or template schema path inside the `.atcp` archive.
    pub schema: String,
    /// Optional section -> cell -> tag/account mapping.
    #[serde(default)]
    pub cells: BTreeMap<String, BTreeMap<String, String>>,
    /// Optional CEL control predicates keyed by rule code.
    #[serde(default)]
    pub controls: BTreeMap<String, String>,
}

/// Parsed `.atcp` `report_mappings.json` dictionary.
pub type ReportMappings = BTreeMap<String, ReportMappingEntry>;

/// Parse `.atcp` `report_mappings.json` bytes/text into a typed mapping dictionary.
pub fn parse_report_mappings(raw_json: &str) -> Result<ReportMappings, ProblemDetails> {
    serde_json::from_str(raw_json).map_err(|e| {
        ProblemDetails::from_code("aifina.analytics.invalid_statement", e.to_string())
            .with_status(422)
    })
}

/// Jurisdiction-agnostic runtime specification for an annual statutory financial statement.
pub struct StatementSpec<'a> {
    /// Semantic view key of the unpaginated statutory source projection.
    pub view_key: &'a str,
    /// Book scope code (e.g. `"RSBU"`).
    pub book_code: &'a str,
    /// Statutory form code (e.g. `"0710099"`).
    pub form_code: &'a str,
    /// Jurisdiction ISO code (e.g. `"RU"`).
    pub iso_code: &'a str,
    /// Reporting and functional currency.
    pub currency: CurrencyCode,
    /// CEL control predicates for statement validation.
    pub controls: Vec<String>,
    /// Account code -> statement line code mapper.
    pub map_account: &'a (dyn Fn(&str) -> Option<String> + Sync),
    /// Gross receipt and payment codes keyed by the opposing ledger account.
    pub cash_flows: &'a (dyn Fn(&str, bool) -> Option<String> + Sync),
    /// Cash line code (must not allow negative gross decrease without cash-flow split).
    pub cash_line: &'a str,
    /// Capital line code.
    pub capital_line: &'a str,
    /// Plug line code for rounding balance reconciliation.
    pub plug_line: &'a str,
}
