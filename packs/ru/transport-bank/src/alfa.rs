//! Alfa Business plugin (`alfa`, `for-sign` drafts, numeric `StatementType` wire codec).

use aifina_core::{BusinessDate, DateRange, Money, ProblemDetails, scan_json_strict};
use aifina_ports::{BankConnectionId, BoxFuture, HumanActorProof};
use axioma_banking::{
    AcquiringSlipBatch, BankAccountRef, BankDataError, BankDraftReceipt, BankProviderPlugin,
    BankTransportCtx, DraftStatus, DynamicQrRequest, DynamicQrTicket, NormalizedStatementBatch,
    NormalizedStatementEntry, StatementEntryStatus, ValidatedPaymentDraft,
};
use serde::{Deserialize, Serialize};

use crate::{RuStatementLine, WireDecodeError};

use crate::proxyma::{
    ProxymaConfig, create_nspk_qr_via_proxyma, fetch_acquiring_via_proxyma,
    fetch_statement_via_proxyma, push_draft_via_proxyma,
};

/// Checked Alfa Business `StatementType` (`0`, `1`, or `2`), independent of debit/credit direction.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8")]
pub struct StatementType(u8);

impl StatementType {
    /// Returns the validated numeric Alfa statement type wire code.
    #[must_use]
    pub const fn code(self) -> u8 {
        self.0
    }

    /// Maps Alfa `StatementType` to normalized status (`0` posted, `1` hold, `2` balance-only).
    #[must_use]
    pub const fn entry_status(self) -> Option<StatementEntryStatus> {
        match self.0 {
            0 => Some(StatementEntryStatus::PostedSettled),
            1 => Some(StatementEntryStatus::PendingHold),
            _ => None,
        }
    }
}

impl TryFrom<u8> for StatementType {
    type Error = BankDataError;

    fn try_from(code: u8) -> Result<Self, Self::Error> {
        match code {
            0..=2 => Ok(Self(code)),
            _ => Err(BankDataError::StatementType(code)),
        }
    }
}

/// Typed Alfa Business statement wire record (`StatementType` `0`, `1`, or `2`).
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AlfaWireStatementRecord {
    /// Alfa transaction UUID or balance snapshot reference.
    pub uuid: String,
    /// Numeric statement type (`0` posted, `1` hold, `2` balance-only).
    pub statement_type: StatementType,
    /// Booking date.
    pub transaction_date: BusinessDate,
    /// Exact transaction amount.
    pub amount_rub: Money,
    /// `"CREDIT"` or `"DEBIT"`.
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

/// Decodes an Alfa Business wire record; returns `Ok(None)` for balance-only (`StatementType=2`).
pub fn decode_wire_record(
    raw: &[u8],
    occurrence_seq: u64,
) -> Result<Option<NormalizedStatementEntry>, WireDecodeError> {
    scan_json_strict(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    let wire: AlfaWireStatementRecord =
        serde_json::from_slice(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    let is_credit = match wire.direction.as_str() {
        "CREDIT" => true,
        "DEBIT" => false,
        other => return Err(WireDecodeError::UnknownStatus(other.to_owned())),
    };
    let line = RuStatementLine {
        external_entry_id: wire.uuid,
        booking_date: wire.transaction_date,
        amount: wire.amount_rub,
        is_credit,
        counterparty_name: wire.contragent_name,
        counterparty_inn: wire.contragent_inn,
        purpose: wire.payment_purpose,
        rrn: wire.rrn,
    };
    match wire.statement_type.entry_status() {
        Some(status) => Ok(Some(line.normalize(status, occurrence_seq)?)),
        None => {
            if line.external_entry_id.trim().is_empty() {
                return Err(BankDataError::MissingReference.into());
            }
            if line.amount.minor < 0 {
                return Err(BankDataError::InvalidAmount.into());
            }
            Ok(None)
        }
    }
}

/// Alfa Business plugin implementing [`BankProviderPlugin`].
#[derive(Clone, Debug)]
pub struct AlfaPlugin {
    config: ProxymaConfig,
}

impl AlfaPlugin {
    /// Creates an Alfa Business plugin backed by controlled egress `config`.
    #[must_use]
    pub const fn new(config: ProxymaConfig) -> Self {
        Self { config }
    }
}

impl BankProviderPlugin for AlfaPlugin {
    fn provider_code(&self) -> &str {
        "alfa"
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
