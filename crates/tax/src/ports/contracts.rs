//! Typed command, query and receipt contracts shared by both engine transports.
use aifina_core::{BusinessDate, Money, TaxId};
use serde::{Deserialize, Serialize};
/// External metadata files, separated from the pack archive.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BundleMetadata {
    /// Consecutive root replacements in wire order.
    pub roots: Vec<String>,
    /// Signed timestamp.
    pub timestamp: String,
    /// Signed snapshot.
    pub snapshot: String,
    /// Top-level targets metadata.
    pub targets: String,
    /// Optional delegated targets filename (without extension) and metadata bytes.
    pub delegated: Option<(String, String)>,
    /// Signed export time and archive digest for offline import.
    pub export: String,
}
/// Signed external bundle transport.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct InstallRequest {
    /// TUF target path.
    pub target: String,
    /// Base64 ZIP file.
    pub archive: String,
    /// Separately delivered base64 country component.
    pub module: Option<String>,
    /// External role envelopes.
    pub metadata: BundleMetadata,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Reverse {
    pub(crate) event_id: TaxId,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct AsOf {
    pub(crate) as_of_date: BusinessDate,
}
/// Immutable input references supplied by a caller.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct TaxContext {
    /// Filing entity selected by the operator.
    pub filing_unit_id: TaxId,
    /// Document whose stored amounts and business date drive this calculation.
    pub source_doc_id: aifina_core::DocumentId,
}
pub use crate::domain::return_inputs::{
    AppliedRuleRef, ClassifiedReturnRequest, ConstituentMonthInput, LEGACY_CLOSE_ORIGIN_UNKNOWN,
    LEGACY_RETURN_SCHEMA_V1, PackInputPin, RETURN_INPUTS_SCHEMA_V2, ReturnInputBundleV2,
    ReturnInputOrigin, ReturnInputReceiptV2, ReturnOperationKind, ReturnOutcomeKind,
    ShiftHandoffBoundary, SourcePositionRef, classify_return_request, expected_constituent_months,
    legacy_snapshot_receipt, select_effective_rule,
};

/// Pinned filing form and period.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ReturnRequest {
    /// Scoped filing unit.
    pub filing_unit_id: TaxId,
    /// Window being compiled.
    pub period: String,
    /// Signed form code.
    pub form_code: String,
    /// Immutable snapshot to reproduce with its original pack and source data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_snapshot_id: Option<TaxId>,
}
/// Return snapshot or a durable control refusal.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReturnReceipt {
    /// Immutable snapshot identifier.
    pub aggregate_id: TaxId,
    /// Whether all critical controls passed.
    pub outcome: String,
    /// Compiled file digest.
    pub content_sha256: String,
}
/// Requested filing window and signed preset.
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ProvisionRequest {
    /// Installed pack.
    pub pack_code: String,
    /// Signed onboarding preset.
    pub preset: String,
    /// Period identifier.
    pub period: String,
    /// First business date.
    pub start: BusinessDate,
    /// Last business date.
    pub end: BusinessDate,
}
/// Posting or correction outcome.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventReceipt {
    /// New event or amendment identifier.
    pub aggregate_id: TaxId,
    /// True when the original filing is sealed.
    pub amendment: bool,
}
/// Install result committed with the command receipt. Refusal is surfaced after outer commit.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallReceipt {
    /// Stored install or refusal-log ID.
    pub aggregate_id: TaxId,
    /// Logical activation result.
    pub outcome: String,
}
/// Turnover and count for one registered window.
#[derive(Serialize, serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ThresholdEvaluation {
    pub(crate) window_key: String,
    pub(crate) filing_unit_id: String,
    pub(crate) rule_id: String,
    pub(crate) gross: Money,
    pub(crate) tx_count: i64,
    pub(crate) status: String,
}
