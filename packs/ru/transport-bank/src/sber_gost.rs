//! Sber Business GOST transport plugin (`sber_gost`, `CREATED` unsigned draft queue).

use aifina_core::{BusinessDate, DateRange, Money, ProblemDetails, scan_json_strict};
use aifina_ports::{BankConnectionId, BoxFuture, HumanActorProof};
use axioma_banking::{
    AcquiringSlipBatch, BankAccountRef, BankDataError, BankDraftReceipt, BankProviderPlugin,
    BankTransportCtx, DraftStatus, DynamicQrRequest, DynamicQrTicket, NormalizedStatementBatch,
    NormalizedStatementEntry, StatementEntryStatus, ValidatedPaymentDraft,
};
use serde::Deserialize;

use crate::proxyma::{
    ProxymaConfig, create_nspk_qr_via_proxyma, fetch_acquiring_via_proxyma,
    fetch_statement_via_proxyma, push_draft_via_proxyma,
};
use crate::{RuBankProfile, RuStatementLine, WireDecodeError};

/// Encodes an unsigned `CREATED` JCS draft payload for Sber Business GOST.
pub fn draft_payload(draft: &ValidatedPaymentDraft) -> Result<Vec<u8>, BankDataError> {
    RuBankProfile::SberGost.draft_payload(draft)
}

/// Returns `true` when `rq_uid` is a valid 32-character ASCII hexadecimal Sber `RqUID`.
#[must_use]
pub fn is_valid_rquid(rq_uid: &str) -> bool {
    rq_uid.len() == 32 && rq_uid.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Typed Sber Business GOST statement wire record.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SberGostWireTransaction {
    /// Required 32-hex Sber request identifier (`RqUID`).
    pub rq_uid: String,
    /// Sber operation identifier (preserving leading zeros).
    pub operation_id: String,
    /// Booking date.
    pub document_date: BusinessDate,
    /// Exact operation amount.
    pub amount: Money,
    /// `"CREDIT"` or `"DEBIT"`.
    pub direction: String,
    /// `"POSTED"` or `"HOLD"`.
    pub operation_status: String,
    /// Counterparty display name.
    pub correspondent_name: String,
    /// Counterparty INN.
    pub correspondent_inn: String,
    /// Remittance purpose text.
    pub purpose_text: String,
    /// Optional retrieval reference number.
    pub rrn: Option<String>,
}

/// Decodes a Sber Business GOST wire transaction after verifying its 32-hex `RqUID`.
pub fn decode_wire_transaction(
    raw: &[u8],
    occurrence_seq: u64,
) -> Result<NormalizedStatementEntry, WireDecodeError> {
    scan_json_strict(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    let wire: SberGostWireTransaction =
        serde_json::from_slice(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    if !is_valid_rquid(&wire.rq_uid) {
        return Err(WireDecodeError::InvalidRequestId);
    }
    let status = match wire.operation_status.as_str() {
        "POSTED" => StatementEntryStatus::PostedSettled,
        "HOLD" => StatementEntryStatus::PendingHold,
        other => return Err(WireDecodeError::UnknownStatus(other.to_owned())),
    };
    let is_credit = match wire.direction.as_str() {
        "CREDIT" => true,
        "DEBIT" => false,
        other => return Err(WireDecodeError::UnknownStatus(other.to_owned())),
    };
    let line = RuStatementLine {
        external_entry_id: wire.operation_id,
        booking_date: wire.document_date,
        amount: wire.amount,
        is_credit,
        counterparty_name: wire.correspondent_name,
        counterparty_inn: wire.correspondent_inn,
        purpose: wire.purpose_text,
        rrn: wire.rrn,
    };
    Ok(line.normalize(status, occurrence_seq)?)
}

/// Sber Business GOST plugin implementing [`BankProviderPlugin`].
#[derive(Clone, Debug)]
pub struct SberGostPlugin {
    config: ProxymaConfig,
}

impl SberGostPlugin {
    /// Creates a Sber GOST plugin backed by controlled egress `config`.
    #[must_use]
    pub const fn new(config: ProxymaConfig) -> Self {
        Self { config }
    }
}

impl BankProviderPlugin for SberGostPlugin {
    fn provider_code(&self) -> &str {
        "sber_gost"
    }

    fn draft_status(&self) -> DraftStatus {
        DraftStatus::Created
    }

    fn fetch_statement<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        account: &'a BankAccountRef,
        period: DateRange,
    ) -> BoxFuture<'a, Result<NormalizedStatementBatch, ProblemDetails>> {
        Box::pin(fetch_statement_via_proxyma(
            &self.config,
            ctx,
            self.provider_code(),
            connection_id,
            account,
            period,
        ))
    }

    fn fetch_acquiring_registry<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        settlement_date: BusinessDate,
    ) -> BoxFuture<'a, Result<AcquiringSlipBatch, ProblemDetails>> {
        Box::pin(fetch_acquiring_via_proxyma(
            &self.config,
            ctx,
            self.provider_code(),
            connection_id,
            settlement_date,
        ))
    }

    fn push_unsigned_payment_draft<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        human_proof: &'a HumanActorProof,
        draft: &'a ValidatedPaymentDraft,
    ) -> BoxFuture<'a, Result<BankDraftReceipt, ProblemDetails>> {
        Box::pin(push_draft_via_proxyma(
            &self.config,
            ctx,
            self.provider_code(),
            self.draft_status(),
            connection_id,
            human_proof,
            draft,
        ))
    }

    fn create_dynamic_qr<'a>(
        &'a self,
        ctx: &'a BankTransportCtx<'_>,
        connection_id: &'a BankConnectionId,
        req: &'a DynamicQrRequest,
    ) -> BoxFuture<'a, Result<DynamicQrTicket, ProblemDetails>> {
        Box::pin(create_nspk_qr_via_proxyma(
            &self.config,
            ctx,
            self.provider_code(),
            connection_id,
            req,
        ))
    }
}
