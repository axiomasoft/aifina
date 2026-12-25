//! Executable wire-contract DTOs and canonical compatibility examples for
//! interactive (`v2`) vs legacy (`bank.statements.import_file`) bank imports.

use super::{
    AccountAttemptResult, AttemptLineSummary, AttemptSourceKind, AttemptState, CoverageStatus,
    CurrencyTotals, EntryDisposition, INTERACTIVE_IMPORT_VERSION, ImportAttemptView,
    LEGACY_IMPORT_COMMAND,
};
use aifina_core::{BusinessDate, CurrencyCode, DateRange, PaymentId, WireMoney};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Explicit legacy immediate import request (`bank.statements.import_file` only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegacyImportRequest {
    /// Explicit legacy command key (`"bank.statements.import_file"`).
    pub command_key: String,
    /// Bank connection owning the imported accounts.
    pub connection_id: PaymentId,
    /// Input format code (`"CLIENT_BANK"` or `"CAMT"`).
    pub format: String,
    /// Inclusive booking period.
    pub period: DateRange,
    /// Base64-encoded file bytes.
    pub file_base64: String,
}

/// Explicit legacy immediate import response committing immediately without preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegacyImportResponse {
    /// Bank connection aggregate ID.
    pub aggregate_id: PaymentId,
    /// Immediately committed `bnk_statement_import` receipt IDs.
    pub imports: Vec<PaymentId>,
    /// Unrecognized account numbers skipped during immediate import.
    pub unknown_accounts: Vec<String>,
}

/// Interactive `v2` acceptance request binding selected positions to a preview version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptAttemptRequest {
    /// Negotiated interactive schema version (`"2"`).
    pub contract_version: String,
    /// Originating bank connection ID.
    pub connection_id: PaymentId,
    /// Internal account ID being accepted.
    pub account_id: PaymentId,
    /// Caller idempotent intent key for recovery after response loss.
    pub intent_key: String,
    /// Monotonic preview version the user reviewed before clicking Accept.
    pub expected_preview_version: u64,
    /// Canonical SHA-256 digest of the staged source batch.
    pub source_sha256: String,
    /// Inclusive requested statement period.
    pub period: DateRange,
    /// Zero-based source line indices explicitly selected for acceptance.
    pub selected_line_indices: Vec<u32>,
}

/// Source line position preserved in an acceptance receipt for post-drop auditability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptedSourcePosition {
    /// Zero-based position inside the original parsed source.
    pub line_index: u32,
    /// Account number owning this line.
    pub account20: String,
    /// Booking date in the agreed bank timezone.
    pub booking_date: BusinessDate,
    /// Exact immutable bank amount encoded as a decimal string.
    pub amount: WireMoney,
    /// Direction (`true` credit / inflow, `false` debit / outflow).
    pub is_credit: bool,
    /// Mutually exclusive disposition recorded at acceptance time.
    pub disposition: EntryDisposition,
    /// Durable `bnk_statement_tx` ID created or matched as duplicate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_tx_id: Option<PaymentId>,
}

/// Durable interactive `v2` acceptance receipt recoverable by `intent_key` after rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptAttemptReceipt {
    /// Contract version recorded when committed.
    pub contract_version: String,
    /// Originating attempt ID.
    pub attempt_id: PaymentId,
    /// Originating bank connection ID.
    pub connection_id: PaymentId,
    /// Internal account ID accepted.
    pub account_id: PaymentId,
    /// Scoped idempotency / recovery key.
    pub intent_key: String,
    /// Durable acceptance receipt ID.
    pub receipt_id: PaymentId,
    /// Preview version verified at commit time.
    pub preview_version: u64,
    /// Resulting confirmed version after commit.
    pub last_confirmed_version: u64,
    /// Canonical SHA-256 digest of the source batch.
    pub source_sha256: String,
    /// Newly created `bnk_statement_tx` IDs.
    pub added_ids: Vec<PaymentId>,
    /// Matched existing `bnk_statement_tx` IDs (zero new debits).
    pub duplicate_ids: Vec<PaymentId>,
    /// Currency-partitioned committed totals (never mixing new vs duplicate).
    pub totals_by_currency: BTreeMap<String, CurrencyTotals>,
    /// Original source positions mapped to durable movement IDs.
    pub source_positions: Vec<AcceptedSourcePosition>,
    /// Guaranteed `false`: interactive acceptance never fell back to legacy immediate import.
    pub legacy_fallback_used: bool,
}

/// Paired contract example comparing legacy immediate import with interactive `v2` flow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompatibilityExamplePair {
    /// Legacy immediate import request.
    pub legacy_request: LegacyImportRequest,
    /// Legacy immediate import response.
    pub legacy_response: LegacyImportResponse,
    /// Interactive `v2` staged preview before commit.
    pub preview_attempt: ImportAttemptView,
    /// Interactive `v2` acceptance request bound to `preview_attempt.preview_version`.
    pub accept_request: AcceptAttemptRequest,
    /// Interactive `v2` acceptance receipt recovered by `intent_key`.
    pub accept_receipt: AcceptAttemptReceipt,
}

/// Build the canonical paired Z119/Z129 compatibility example (R and U, 70 000 RUB each).
///
/// # Errors
/// Returns an error only if the built-in date literals fail validation.
pub fn z119_z129_compatibility_pair()
-> Result<CompatibilityExamplePair, aifina_core::ProblemDetails> {
    let day = BusinessDate::parse("2026-12-21").map_err(|e| {
        aifina_core::ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
    })?;
    let period = DateRange::new(day, day).map_err(|e| {
        aifina_core::ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
    })?;
    let conn_id = PaymentId::from_parts(1, 0, 9);
    let acc_id = PaymentId::from_parts(1, 0, 10);
    let attempt_id = PaymentId::from_parts(1, 0, 20);
    let receipt_id = PaymentId::from_parts(1, 0, 30);
    let tx_r = PaymentId::from_parts(1, 0, 101);
    let tx_u = PaymentId::from_parts(1, 0, 102);
    let digest = "a".repeat(64);
    let intent_key = "intent-z119-ru".to_owned();

    let mut totals = BTreeMap::new();
    totals.insert(
        "RUB".to_owned(),
        CurrencyTotals {
            new_inflow: WireMoney::new(0, CurrencyCode::RUB),
            new_outflow: WireMoney::new(14_000_000, CurrencyCode::RUB),
            duplicate_inflow: WireMoney::new(0, CurrencyCode::RUB),
            duplicate_outflow: WireMoney::new(0, CurrencyCode::RUB),
        },
    );

    let preview_attempt = ImportAttemptView {
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
        attempt_id: attempt_id.clone(),
        intent_key: intent_key.clone(),
        preview_version: 2,
        state: AttemptState::Reviewed,
        source_kind: AttemptSourceKind::ApiPoll,
        period,
        connection_id: Some(conn_id.clone()),
        bank_timezone: Some("Europe/Moscow".to_owned()),
        source_sha256: Some(digest.clone()),
        source_version: 1,
        supersedes_attempt_id: None,
        accounts: vec![AccountAttemptResult {
            account_id: Some(acc_id.clone()),
            account20: "40702810200000000001".to_owned(),
            unknown_account: false,
            coverage: CoverageStatus::Complete,
            totals_by_currency: totals.clone(),
            items: vec![
                AttemptLineSummary {
                    line_index: 0,
                    disposition: EntryDisposition::New,
                    selected: true,
                    reason_code: None,
                    statement_tx_id: None,
                },
                AttemptLineSummary {
                    line_index: 1,
                    disposition: EntryDisposition::New,
                    selected: true,
                    reason_code: None,
                    statement_tx_id: None,
                },
            ],
            receipt_id: None,
        }],
        legacy_fallback_used: false,
    };

    let accept_request = AcceptAttemptRequest {
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
        connection_id: conn_id.clone(),
        account_id: acc_id.clone(),
        intent_key: intent_key.clone(),
        expected_preview_version: 2,
        source_sha256: digest.clone(),
        period,
        selected_line_indices: vec![0, 1],
    };

    let accept_receipt = AcceptAttemptReceipt {
        contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
        attempt_id,
        connection_id: conn_id.clone(),
        account_id: acc_id,
        intent_key,
        receipt_id,
        preview_version: 2,
        last_confirmed_version: 3,
        source_sha256: digest,
        added_ids: vec![tx_r.clone(), tx_u.clone()],
        duplicate_ids: Vec::new(),
        totals_by_currency: totals,
        source_positions: vec![
            AcceptedSourcePosition {
                line_index: 0,
                account20: "40702810200000000001".to_owned(),
                booking_date: day,
                amount: WireMoney::new(7_000_000, CurrencyCode::RUB),
                is_credit: false,
                disposition: EntryDisposition::New,
                statement_tx_id: Some(tx_r),
            },
            AcceptedSourcePosition {
                line_index: 1,
                account20: "40702810200000000001".to_owned(),
                booking_date: day,
                amount: WireMoney::new(7_000_000, CurrencyCode::RUB),
                is_credit: false,
                disposition: EntryDisposition::New,
                statement_tx_id: Some(tx_u),
            },
        ],
        legacy_fallback_used: false,
    };

    Ok(CompatibilityExamplePair {
        legacy_request: LegacyImportRequest {
            command_key: LEGACY_IMPORT_COMMAND.to_owned(),
            connection_id: conn_id.clone(),
            format: "CLIENT_BANK".to_owned(),
            period,
            file_base64: "MUNDbGllbnRCYW5rRXhjaGFuZ2U=".to_owned(),
        },
        legacy_response: LegacyImportResponse {
            aggregate_id: conn_id,
            imports: vec![PaymentId::from_parts(1, 0, 50)],
            unknown_accounts: Vec::new(),
        },
        preview_attempt,
        accept_request,
        accept_receipt,
    })
}
