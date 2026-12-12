//! T-Bank Business plugin (`tbank`, `CREATED` drafts, nightly mutable TX ID window).

use std::ops::Range;

use aifina_core::{BusinessDate, DateRange, Money, ProblemDetails, scan_json_strict};
use aifina_ports::{BankConnectionId, BoxFuture, HumanActorProof};
use axioma_banking::{
    AcquiringSlipBatch, BankAccountRef, BankDataError, BankDraftReceipt, BankProviderPlugin,
    BankTransportCtx, DraftStatus, DynamicQrRequest, DynamicQrTicket, NormalizedStatementBatch,
    NormalizedStatementEntry, StatementEntryStatus, ValidatedPaymentDraft,
};
use jiff::civil::{Time, time};
use serde::Deserialize;

use crate::proxyma::{
    ProxymaConfig, create_nspk_qr_via_proxyma, fetch_acquiring_via_proxyma,
    fetch_statement_via_proxyma, push_draft_via_proxyma,
};
use crate::{RuStatementLine, WireDecodeError};

/// T-Bank Business plugin implementing [`BankProviderPlugin`].
#[derive(Clone, Debug)]
pub struct TbankPlugin {
    config: ProxymaConfig,
}

impl TbankPlugin {
    /// Creates a T-Bank plugin backed by controlled egress `config`.
    #[must_use]
    pub const fn new(config: ProxymaConfig) -> Self {
        Self { config }
    }
}

/// Standard T-Bank Moscow nightly technical window `[22:00, 03:00)`.
#[must_use]
pub const fn moscow_night_window() -> Range<Time> {
    time(22, 0, 0, 0)..time(3, 0, 0, 0)
}

/// Normalizes a T-Bank statement line, marking `provider_tx_id_mutable = true` when
/// `bank_local_time` falls inside the half-open nightly processing window (may cross midnight).
pub fn statement_line(
    line: RuStatementLine,
    occurrence_seq: u64,
    status: StatementEntryStatus,
    bank_local_time: Time,
    night_window: Range<Time>,
) -> Result<NormalizedStatementEntry, BankDataError> {
    let mut entry = line.normalize(status, occurrence_seq)?;
    entry.provider_tx_id_mutable = if night_window.start > night_window.end {
        bank_local_time >= night_window.start || bank_local_time < night_window.end
    } else {
        night_window.contains(&bank_local_time)
    };
    Ok(entry)
}

/// Typed T-Bank Business statement operation wire record.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TbankWireOperation {
    /// T-Bank operation identifier (may mutate during the nightly window).
    pub operation_id: String,
    /// `"Authorization"` (hold) or `"Transaction"` (posted).
    pub operation_status: String,
    /// Booking date.
    pub operation_date: BusinessDate,
    /// Exact operation amount.
    pub operation_amount: Money,
    /// `"Credit"` or `"Debit"`.
    pub type_of_operation: String,
    /// Counterparty display name.
    pub counterparty_name: String,
    /// Counterparty INN.
    pub counterparty_inn: String,
    /// Remittance purpose.
    pub payment_purpose: String,
    /// Optional retrieval reference number.
    pub rrn: Option<String>,
    /// Moscow bank-local wall time of the operation (`HH:MM` or `HH:MM:SS`).
    pub moscow_time: String,
}

/// Decodes a T-Bank wire operation JSON payload and normalizes it through [`statement_line`].
pub fn decode_wire_operation(
    raw: &[u8],
    occurrence_seq: u64,
) -> Result<NormalizedStatementEntry, WireDecodeError> {
    scan_json_strict(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    let wire: TbankWireOperation =
        serde_json::from_slice(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    let status = match wire.operation_status.as_str() {
        "Authorization" => StatementEntryStatus::PendingHold,
        "Transaction" => StatementEntryStatus::PostedSettled,
        other => return Err(WireDecodeError::UnknownStatus(other.to_owned())),
    };
    let is_credit = match wire.type_of_operation.as_str() {
        "Credit" => true,
        "Debit" => false,
        other => return Err(WireDecodeError::UnknownStatus(other.to_owned())),
    };
    let moscow_time: Time = wire
        .moscow_time
        .parse()
        .map_err(|_| WireDecodeError::MalformedPayload)?;
    let line = RuStatementLine {
        external_entry_id: wire.operation_id,
        booking_date: wire.operation_date,
        amount: wire.operation_amount,
        is_credit,
        counterparty_name: wire.counterparty_name,
        counterparty_inn: wire.counterparty_inn,
        purpose: wire.payment_purpose,
        rrn: wire.rrn,
    };
    Ok(statement_line(
        line,
        occurrence_seq,
        status,
        moscow_time,
        moscow_night_window(),
    )?)
}

impl BankProviderPlugin for TbankPlugin {
    fn provider_code(&self) -> &str {
        "tbank"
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
