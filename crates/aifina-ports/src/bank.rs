//! Port 4: Bank connector port (`BankConnectorPort`) with Money Execution Ban (0 auto-debit).

use aifina_core::{BusinessDate, DateRange, Money, OrgId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::{BoxFuture, HumanActorProof};

/// Bank connection identifier (`pay_...` or prefixed ULID).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BankConnectionId(pub PrefixedUlid);

/// Settlement status of a bank statement transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum BankStatementEntryStatus {
    /// Intraday unconfirmed hold.
    PendingHold,
    /// Settled / posted operational day entry.
    PostedSettled,
}

/// Settlement network reported by the provider for a posted entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SettledRail {
    /// Faster payments network.
    Sbp,
    /// Central bank digital ruble platform.
    DigitalRuble,
}

/// Single bank statement line for 5-level `StatementDedup`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawBankStatementEntry {
    /// Bank-assigned entry/document ID.
    pub external_entry_id: String,
    /// Provider can replace this ID between the preliminary and final statement.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provider_tx_id_mutable: bool,
    /// Retrieval reference number, preserving leading zeros.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rrn: Option<String>,
    /// Faster payments transaction identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sbp_trx_id: Option<String>,
    /// Settlement network, when identified by the provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_rail: Option<SettledRail>,
    /// Intraday hold vs posted settled.
    pub status: BankStatementEntryStatus,
    /// Booking date.
    pub booking_date: BusinessDate,
    /// Unsigned transaction amount in exact minor units.
    pub amount: Money,
    /// `true` for incoming credit, `false` for outgoing debit.
    pub is_credit: bool,
    /// Counterparty name.
    pub counterparty_name: String,
    /// Counterparty INN.
    pub counterparty_inn: String,
    /// Payment purpose text.
    pub purpose: String,
    /// Per-page deterministic occurrence sequence.
    pub occurrence_seq: u64,
}

/// Batch of raw bank statement entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawBankStatementBatch {
    /// 20-digit bank account number.
    pub account20: String,
    /// Statement period.
    pub period: DateRange,
    /// Statement entries.
    pub entries: Vec<RawBankStatementEntry>,
}

/// Single acquiring or SBP slip for two-stage account 57.03 reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcquiringSlip {
    /// Slip identifier.
    pub slip_id: String,
    /// Gross transaction amount.
    pub gross_amount: Money,
    /// Acquiring commission fee.
    pub fee_amount: Money,
    /// VAT rate scaled by `10^9` (`220_000_000` for 22%, `0` for SBP).
    pub vat_rate_nano: i64,
    /// `true` for SBP.
    pub is_sbp: bool,
}

/// Registry of acquiring slips for a settlement date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcquiringSlipRegistry {
    /// Settlement date.
    pub settlement_date: BusinessDate,
    /// Slips in this settlement registry.
    pub slips: Vec<AcquiringSlip>,
}

/// Validated 58n payment order draft (never signed or auto-executed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidatedPaymentOrder58n {
    /// Internal payment order prefixed ULID (`pay_...`).
    pub order_id: PrefixedUlid,
    /// Payment order number.
    pub document_number: String,
    /// Payment order date.
    pub document_date: BusinessDate,
    /// Payer 20-digit account.
    pub payer_account20: String,
    /// Payee 20-digit account.
    pub payee_account20: String,
    /// Payee 9-digit BIK.
    pub payee_bik9: String,
    /// Payee INN.
    pub payee_inn: String,
    /// Payee name.
    pub payee_name: String,
    /// Exact payment amount.
    pub amount: Money,
    /// VAT code/rate marker.
    pub vat_code: String,
    /// Payment purpose text.
    pub purpose: String,
    /// Payment priority (`1..=5` per Civil Code art. 855).
    pub priority_58n: u8,
}

/// Receipt returned after uploading an unsigned payment order draft (`for-sign`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BankDraftUploadReceipt {
    /// Bank-side draft identifier.
    pub bank_draft_id: String,
    /// Bank HTTPS URL for interactive sign-off.
    pub bank_signoff_url: String,
    /// Strictly `"for-sign"` or `"CREATED"`.
    pub bank_status: String,
    /// Upload timestamp in Unix epoch seconds.
    pub uploaded_at_epoch_seconds: i64,
}

/// Dynamic SBP QR ticket registered with NSPK.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SbpDynamicQrTicket {
    /// NSPK QR identifier.
    pub qr_id: String,
    /// QR payload URL (`https://qr.nspk.ru/...`).
    pub payload_url: String,
    /// Exact payment amount.
    pub exact_amount: Money,
    /// Expiration timestamp in Unix epoch seconds.
    pub expires_at_epoch_seconds: i64,
}

/// Port 4: Bank connector port enforcing the Money Execution Ban (zero auto-debit methods!).
pub trait BankConnectorPort: Send + Sync {
    /// Fetches intraday (`PENDING_HOLD`) and settled (`POSTED_SETTLED`) statement lines.
    fn fetch_statement<'a>(
        &'a self,
        org_id: &'a OrgId,
        connection_id: &'a BankConnectionId,
        account20: &'a str,
        period: DateRange,
    ) -> BoxFuture<'a, Result<RawBankStatementBatch, ProblemDetails>>;

    /// Fetches acquiring and SBP slip registry for 57.03 reconciliation.
    fn fetch_acquiring_registry<'a>(
        &'a self,
        org_id: &'a OrgId,
        connection_id: &'a BankConnectionId,
        settlement_date: BusinessDate,
    ) -> BoxFuture<'a, Result<AcquiringSlipRegistry, ProblemDetails>>;

    /// Uploads an unsigned payment order draft strictly in `for-sign` / `CREATED` status.
    /// Requires [`HumanActorProof`] (`ai_forbidden = true`).
    fn push_payment_order_draft<'a>(
        &'a self,
        org_id: &'a OrgId,
        connection_id: &'a BankConnectionId,
        human_proof: &'a HumanActorProof,
        order: &'a ValidatedPaymentOrder58n,
    ) -> BoxFuture<'a, Result<BankDraftUploadReceipt, ProblemDetails>>;

    /// Registers a dynamic B2B / B2C SBP QR code in NSPK.
    fn create_sbp_dynamic_qr<'a>(
        &'a self,
        org_id: &'a OrgId,
        connection_id: &'a BankConnectionId,
        exact_amount: Money,
        payment_purpose: &'a str,
        ttl_seconds: u64,
    ) -> BoxFuture<'a, Result<SbpDynamicQrTicket, ProblemDetails>>;
}
