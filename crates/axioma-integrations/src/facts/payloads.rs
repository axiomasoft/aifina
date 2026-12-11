//! Strongly-typed, zero-float, product-agnostic payloads for all 9 canonical v1 fact topics.

use aifina_core::{
    BusinessDate, CustomRecordId, DocumentId, ExtensionId, PrefixedUlid, ProblemDetails, QtyMicro,
    WireMoney,
};
use serde::{Deserialize, Serialize};

use super::{FactTopic, invalid_fact, require_sha256_hex};

/// `urn:axioma:fact:operational.shift.closed@v1`: operational register shift closure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OperationalShiftClosedFact {
    /// Source shift identifier.
    pub shift_id: ExtensionId,
    /// Opaque register/terminal identifier.
    pub register_code: String,
    /// Local economic date of the shift (or split part).
    pub economic_date: BusinessDate,
    /// Shift closing timestamp (`Unix epoch milliseconds`).
    pub closed_at_utc_ms: i64,
    /// Gross sales across all lines.
    pub gross_sales: WireMoney,
    /// Total refunds reversed on the shift.
    pub refunds_total: WireMoney,
    /// Net cash tender amount.
    pub net_cash: WireMoney,
    /// Net card acquiring tender amount.
    pub net_card: WireMoney,
    /// Net instant-pay / QR tender amount.
    pub net_instant_pay: WireMoney,
    /// Canonical source SHA-256 fingerprint.
    pub source_digest_sha256: String,
}

/// One natural-quantity inventory line issued in [`InventoryConsumptionCommittedFact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InventoryConsumptionLine {
    /// Catalog item identifier.
    pub item_id: CustomRecordId,
    /// Strictly positive quantity in millionths (`10^6`).
    pub qty_micro: QtyMicro,
}

/// `urn:axioma:fact:inventory.consumption.committed@v1`: committed warehouse/production issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InventoryConsumptionCommittedFact {
    /// Issuing warehouse identifier.
    pub warehouse_id: CustomRecordId,
    /// Immutable custody reference to the source document.
    pub original_doc_ref: String,
    /// Economic date of consumption.
    pub committed_on: BusinessDate,
    /// Non-empty positive natural quantity lines.
    pub lines: Vec<InventoryConsumptionLine>,
}

/// `urn:axioma:fact:edo.document.received@v1`: verified inbound e-document persisted to WORM custody.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EdoDocumentReceivedFact {
    /// Registered operator plugin code.
    pub operator_code: String,
    /// Owning mailbox identifier.
    pub mailbox_id: String,
    /// Operator envelope reference.
    pub envelope_ref: String,
    /// Optional local document identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<DocumentId>,
    /// Immutable WORM custody blob reference.
    pub custody_blob_ref: String,
    /// SHA-256 hex digest of the stored raw payload.
    pub payload_sha256: String,
    /// Receipt timestamp (`Unix epoch milliseconds`).
    pub received_at_utc_ms: i64,
}

/// `urn:axioma:fact:bank.statement.settled@v1`: settled bank statement entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BankStatementSettledFact {
    /// Bank connection identifier.
    pub connection_id: PrefixedUlid,
    /// Account reference string (scheme-qualified or opaque).
    pub account_ref: String,
    /// Provider external statement entry identifier.
    pub external_entry_id: String,
    /// Settlement booking date.
    pub booking_date: BusinessDate,
    /// Exact unsigned settlement amount (`{"minor":"...","currency":"..."}`).
    pub amount: WireMoney,
    /// `true` for incoming credit, `false` for outgoing debit.
    pub is_credit: bool,
    /// Optional payment rail code (e.g. `"card_acquiring"`, `"instant_qr"`, `"sepa_inst"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rail_code: Option<String>,
    /// Optional rail reference (`RRN`, `EndToEndId`, `UETR`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rail_reference: Option<String>,
    /// Optional counterparty tax identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counterparty_tax_id: Option<String>,
}

/// `urn:axioma:fact:bank.acquiring.reconciled@v1`: reconciled acquiring settlement batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BankAcquiringReconciledFact {
    /// Bank connection identifier.
    pub connection_id: PrefixedUlid,
    /// Settlement business date.
    pub settlement_date: BusinessDate,
    /// Gross matched electronic slip total.
    pub gross_matched: WireMoney,
    /// Acquirer fee deducted from gross.
    pub fee_total: WireMoney,
    /// Net settled amount credited to bank account (`gross_matched - fee_total`).
    pub net_settled: WireMoney,
    /// Count of matched acquiring slips.
    pub matched_slip_count: u64,
    /// Count of unmatched/disputed slips flagged for review.
    pub unmatched_slip_count: u64,
}

/// `urn:axioma:fact:commerce.settlement_report.ingested@v1`: marketplace/aggregator settlement report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommerceSettlementReportIngestedFact {
    /// Connector key that ingested the report.
    pub connector_key: String,
    /// Provider report identifier.
    pub report_ref: String,
    /// Inclusive period start date.
    pub period_start: BusinessDate,
    /// Inclusive period end date.
    pub period_end: BusinessDate,
    /// Control total payable to seller.
    pub for_pay: WireMoney,
    /// Control bank payout amount.
    pub bank_payout: WireMoney,
    /// Normalized report line count.
    pub line_count: u64,
    /// Custody blob reference for the archived raw report.
    pub custody_blob_ref: String,
}

/// `urn:axioma:fact:billing.capture.admitted@v1`: admitted external billing/subledger capture fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BillingCaptureAdmittedFact {
    /// Provisioned external billing system namespace.
    pub external_system: String,
    /// Producer capture/event reference.
    pub capture_ref: String,
    /// Monotonic ordered feed cursor sequence (`>= 1`).
    pub cursor_seq: i64,
    /// Economic date of the billing capture.
    pub economic_date: BusinessDate,
    /// Gross billed or captured amount.
    pub gross_amount: WireMoney,
    /// Optional tax component when provided.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tax_amount: Option<WireMoney>,
    /// Canonical source SHA-256 digest.
    pub source_digest_sha256: String,
}

/// `urn:axioma:fact:hr.attendance.approved@v1`: approved attendance/timesheet batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HrAttendanceApprovedFact {
    /// Provisioned external workforce/timeclock namespace.
    pub external_system: String,
    /// Source batch identifier (UUIDv7 or stable string).
    pub batch_id: String,
    /// Calendar period month (`YYYY-MM`).
    pub period_month: String,
    /// Positive revision number (`>= 1`).
    pub revision_no: i64,
    /// Batch aggregation mode tag.
    pub mode: String,
    /// Last calendar day covered by the batch.
    pub period_end: BusinessDate,
    /// Canonical source SHA-256 digest.
    pub source_digest_sha256: String,
}

/// `urn:axioma:fact:crm.deal.milestone_reached@v1`: deal/contract/project milestone event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CrmDealMilestoneReachedFact {
    /// Provisioned external CRM/project system namespace.
    pub external_system: String,
    /// External deal or contract identifier.
    pub deal_ref: String,
    /// Milestone classification code (e.g. `"INVOICE_CREATED"`, `"ADVANCE_LOCKED"`, `"STAGE_ACCEPTED"`).
    pub milestone_code: String,
    /// Effective business date of the milestone.
    pub effective_on: BusinessDate,
    /// Optional monetary value bound to the milestone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub amount: Option<WireMoney>,
    /// Optional local document identifier linked to the milestone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_document_id: Option<DocumentId>,
    /// Canonical source SHA-256 digest.
    pub source_digest_sha256: String,
}

/// Discriminated union of all 9 canonical v1 fact payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CanonicalFactPayload {
    /// `operational.shift.closed@v1`
    OperationalShiftClosed(OperationalShiftClosedFact),
    /// `inventory.consumption.committed@v1`
    InventoryConsumptionCommitted(InventoryConsumptionCommittedFact),
    /// `edo.document.received@v1`
    EdoDocumentReceived(EdoDocumentReceivedFact),
    /// `bank.statement.settled@v1`
    BankStatementSettled(BankStatementSettledFact),
    /// `bank.acquiring.reconciled@v1`
    BankAcquiringReconciled(BankAcquiringReconciledFact),
    /// `commerce.settlement_report.ingested@v1`
    CommerceSettlementReportIngested(CommerceSettlementReportIngestedFact),
    /// `billing.capture.admitted@v1`
    BillingCaptureAdmitted(BillingCaptureAdmittedFact),
    /// `hr.attendance.approved@v1`
    HrAttendanceApproved(HrAttendanceApprovedFact),
    /// `crm.deal.milestone_reached@v1`
    CrmDealMilestoneReached(CrmDealMilestoneReachedFact),
}

impl CanonicalFactPayload {
    /// Returns the canonical [`FactTopic`] matching this payload variant.
    #[must_use]
    pub const fn topic(&self) -> FactTopic {
        match self {
            Self::OperationalShiftClosed(_) => FactTopic::OperationalShiftClosed,
            Self::InventoryConsumptionCommitted(_) => FactTopic::InventoryConsumptionCommitted,
            Self::EdoDocumentReceived(_) => FactTopic::EdoDocumentReceived,
            Self::BankStatementSettled(_) => FactTopic::BankStatementSettled,
            Self::BankAcquiringReconciled(_) => FactTopic::BankAcquiringReconciled,
            Self::CommerceSettlementReportIngested(_) => {
                FactTopic::CommerceSettlementReportIngested
            }
            Self::BillingCaptureAdmitted(_) => FactTopic::BillingCaptureAdmitted,
            Self::HrAttendanceApproved(_) => FactTopic::HrAttendanceApproved,
            Self::CrmDealMilestoneReached(_) => FactTopic::CrmDealMilestoneReached,
        }
    }

    /// Validates structural, currency, quantity, and SHA-256 invariants on the payload.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        match self {
            Self::OperationalShiftClosed(f) => {
                require_nonempty("registerCode", &f.register_code)?;
                require_sha256_hex("sourceDigestSha256", &f.source_digest_sha256)?;
                let ccy = f.gross_sales.currency;
                for m in [
                    f.gross_sales,
                    f.refunds_total,
                    f.net_cash,
                    f.net_card,
                    f.net_instant_pay,
                ] {
                    if m.currency != ccy {
                        return Err(invalid_fact("shift amounts must share one currency"));
                    }
                }
                Ok(())
            }
            Self::InventoryConsumptionCommitted(f) => {
                require_nonempty("originalDocRef", &f.original_doc_ref)?;
                if f.lines.is_empty() || f.lines.iter().any(|l| l.qty_micro.raw() <= 0) {
                    return Err(invalid_fact(
                        "inventory consumption requires positive line quantities",
                    ));
                }
                Ok(())
            }
            Self::EdoDocumentReceived(f) => {
                require_nonempty("operatorCode", &f.operator_code)?;
                require_nonempty("mailboxId", &f.mailbox_id)?;
                require_nonempty("envelopeRef", &f.envelope_ref)?;
                require_nonempty("custodyBlobRef", &f.custody_blob_ref)?;
                require_sha256_hex("payloadSha256", &f.payload_sha256)
            }
            Self::BankStatementSettled(f) => {
                require_nonempty("accountRef", &f.account_ref)?;
                require_nonempty("externalEntryId", &f.external_entry_id)?;
                if f.amount.minor < 0 {
                    return Err(invalid_fact("bank statement amount must be non-negative"));
                }
                Ok(())
            }
            Self::BankAcquiringReconciled(f) => {
                let ccy = f.gross_matched.currency;
                if f.fee_total.currency != ccy || f.net_settled.currency != ccy {
                    return Err(invalid_fact("acquiring amounts must share one currency"));
                }
                if f.gross_matched.minor < 0 || f.fee_total.minor < 0 {
                    return Err(invalid_fact("acquiring gross/fee must be non-negative"));
                }
                let expected_net = f
                    .gross_matched
                    .minor
                    .checked_sub(f.fee_total.minor)
                    .ok_or_else(|| invalid_fact("acquiring net underflow"))?;
                if expected_net != f.net_settled.minor {
                    return Err(invalid_fact("acquiring net_settled != gross - fee"));
                }
                Ok(())
            }
            Self::CommerceSettlementReportIngested(f) => {
                require_nonempty("connectorKey", &f.connector_key)?;
                require_nonempty("reportRef", &f.report_ref)?;
                require_nonempty("custodyBlobRef", &f.custody_blob_ref)?;
                if f.period_start > f.period_end {
                    return Err(invalid_fact("settlement report period_start > period_end"));
                }
                if f.for_pay.currency != f.bank_payout.currency {
                    return Err(invalid_fact(
                        "settlement report control totals must share one currency",
                    ));
                }
                Ok(())
            }
            Self::BillingCaptureAdmitted(f) => {
                require_nonempty("externalSystem", &f.external_system)?;
                require_nonempty("captureRef", &f.capture_ref)?;
                require_sha256_hex("sourceDigestSha256", &f.source_digest_sha256)?;
                if f.cursor_seq < 1 {
                    return Err(invalid_fact("billing capture cursor_seq must be >= 1"));
                }
                if let Some(tax) = f.tax_amount
                    && tax.currency != f.gross_amount.currency
                {
                    return Err(invalid_fact("billing capture tax currency mismatch"));
                }
                Ok(())
            }
            Self::HrAttendanceApproved(f) => {
                require_nonempty("externalSystem", &f.external_system)?;
                require_nonempty("batchId", &f.batch_id)?;
                require_nonempty("periodMonth", &f.period_month)?;
                require_nonempty("mode", &f.mode)?;
                require_sha256_hex("sourceDigestSha256", &f.source_digest_sha256)?;
                if f.revision_no < 1 {
                    return Err(invalid_fact("attendance revision_no must be >= 1"));
                }
                Ok(())
            }
            Self::CrmDealMilestoneReached(f) => {
                require_nonempty("externalSystem", &f.external_system)?;
                require_nonempty("dealRef", &f.deal_ref)?;
                require_nonempty("milestoneCode", &f.milestone_code)?;
                require_sha256_hex("sourceDigestSha256", &f.source_digest_sha256)
            }
        }
    }
}

fn require_nonempty(field: &str, value: &str) -> Result<(), ProblemDetails> {
    if value.trim().is_empty() {
        return Err(invalid_fact(format!("{field} must be non-empty")));
    }
    Ok(())
}
