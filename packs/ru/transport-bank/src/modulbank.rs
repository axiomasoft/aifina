//! Modulbank plugin (`modulbank`, `for-sign` unsigned draft queue).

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

/// Encodes an unsigned `for-sign` JCS draft payload for Modulbank's human sign-off queue.
pub fn draft_payload(draft: &ValidatedPaymentDraft) -> Result<Vec<u8>, BankDataError> {
    RuBankProfile::Modulbank.draft_payload(draft)
}

/// Maps Modulbank wire operation statuses (`SendToBank` hold; `Executed|Received|PayReceived` posted).
#[must_use]
pub fn parse_operation_status(raw: &str) -> Option<StatementEntryStatus> {
    match raw {
        "SendToBank" => Some(StatementEntryStatus::PendingHold),
        "Executed" | "Received" | "PayReceived" => Some(StatementEntryStatus::PostedSettled),
        _ => None,
    }
}

/// Typed Modulbank `operation-history` wire record.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModulbankWireOperation {
    /// Modulbank ABS/IBSO operation identifier (preserving leading zeros).
    pub abs_id: String,
    /// Modulbank status (`SendToBank`, `Executed`, `Received`, or `PayReceived`).
    pub status: String,
    /// Execution date.
    pub executed_date: BusinessDate,
    /// Exact operation amount.
    pub amount: Money,
    /// `"Credit"` (incoming) or `"Debit"` (outgoing).
    pub direction: String,
    /// Counterparty display name.
    pub contragent_name: String,
    /// Counterparty INN.
    pub contragent_inn: String,
    /// Remittance purpose.
    pub payment_purpose: String,
    /// Optional retrieval reference number.
    pub rrn: Option<String>,
}

/// Decodes a Modulbank wire operation JSON payload and normalizes it via [`RuStatementLine::normalize`].
pub fn decode_wire_operation(
    raw: &[u8],
    occurrence_seq: u64,
) -> Result<NormalizedStatementEntry, WireDecodeError> {
    scan_json_strict(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    let wire: ModulbankWireOperation =
        serde_json::from_slice(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    let status = parse_operation_status(&wire.status)
        .ok_or_else(|| WireDecodeError::UnknownStatus(wire.status.clone()))?;
    let is_credit = match wire.direction.as_str() {
        "Credit" => true,
        "Debit" => false,
        other => return Err(WireDecodeError::UnknownStatus(other.to_owned())),
    };
    let line = RuStatementLine {
        external_entry_id: wire.abs_id,
        booking_date: wire.executed_date,
        amount: wire.amount,
        is_credit,
        counterparty_name: wire.contragent_name,
        counterparty_inn: wire.contragent_inn,
        purpose: wire.payment_purpose,
        rrn: wire.rrn,
    };
    Ok(line.normalize(status, occurrence_seq)?)
}

/// Modulbank plugin implementing [`BankProviderPlugin`].
#[derive(Clone, Debug)]
pub struct ModulbankPlugin {
    config: ProxymaConfig,
}

impl ModulbankPlugin {
    /// Creates a Modulbank plugin backed by controlled egress `config`.
    #[must_use]
    pub const fn new(config: ProxymaConfig) -> Self {
        Self { config }
    }
}

impl BankProviderPlugin for ModulbankPlugin {
    fn provider_code(&self) -> &str {
        "modulbank"
    }

    fn draft_status(&self) -> DraftStatus {
        DraftStatus::ForSign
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
