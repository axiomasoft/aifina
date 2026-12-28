//! Tochka Open API bank plugin (`tochka`, `for-sign` drafts, SBP & Digital Ruble rail normalization).

use erp_sdk_banking::{
    AcquiringSlipBatch, BankAccountRef, BankDataError, BankDraftReceipt, BankProviderPlugin,
    BankTransportCtx, DraftStatus, DynamicQrRequest, DynamicQrTicket, NormalizedStatementBatch,
    NormalizedStatementEntry, StatementEntryStatus, ValidatedPaymentDraft,
};
use aifina_core::{BusinessDate, DateRange, Money, ProblemDetails};
use aifina_ports::{BankConnectionId, BoxFuture, HumanActorProof};
use serde::Deserialize;

use crate::proxyma::{
    ProxymaConfig, create_nspk_qr_via_proxyma, decode_strict_wire, fetch_acquiring_via_proxyma,
    fetch_statement_via_proxyma, parse_direction, push_draft_via_proxyma,
};
use crate::{RuStatementLine, WireDecodeError};

/// Tochka Open API plugin implementing [`BankProviderPlugin`].
#[derive(Clone, Debug)]
pub struct TochkaPlugin {
    config: ProxymaConfig,
}

impl TochkaPlugin {
    /// Creates a Tochka plugin backed by controlled egress `config`.
    #[must_use]
    pub const fn new(config: ProxymaConfig) -> Self {
        Self { config }
    }
}

/// Returns `true` when `id` is a canonical 36-byte ASCII hex UUID (`8-4-4-4-12`).
#[must_use]
pub fn is_ascii_uuid36(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &b)| {
        if matches!(idx, 8 | 13 | 18 | 23) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

/// Validates settlement rail references on a normalized statement entry.
pub fn validate_settlement_reference(
    entry: &NormalizedStatementEntry,
) -> Result<(), BankDataError> {
    match (entry.rail_code.as_deref(), entry.rail_reference.as_deref()) {
        (Some("sbp"), Some(id))
            if id.len() == 32 && id.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            Ok(())
        }
        (Some("digital_ruble"), None) | (None, None) => Ok(()),
        (Some("digital_ruble"), Some(id)) if is_ascii_uuid36(id) => Ok(()),
        _ => Err(BankDataError::RailId),
    }
}

/// Normalizes a settled Tochka statement line, classifying SBP (32 ASCII alphanumeric) and
/// Digital Ruble (36-char UUID) settlement rail identifiers.
pub fn settled_line(
    line: RuStatementLine,
    occurrence_seq: u64,
    rail_id: Option<&str>,
) -> Result<NormalizedStatementEntry, BankDataError> {
    let mut entry = line.normalize(StatementEntryStatus::PostedSettled, occurrence_seq)?;
    if let Some(id) = rail_id {
        match id.len() {
            32 if id.bytes().all(|b| b.is_ascii_alphanumeric()) => {
                entry.rail_code = Some("sbp".to_owned());
                entry.rail_reference = Some(id.to_owned());
            }
            36 if is_ascii_uuid36(id) => {
                entry.rail_code = Some("digital_ruble".to_owned());
            }
            _ => return Err(BankDataError::RailId),
        }
    }
    Ok(entry)
}

/// Typed Tochka Open API statement transaction wire record.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TochkaWireTransaction {
    /// Tochka transaction identifier (preserving leading zeros).
    pub transaction_id: String,
    /// Booking date.
    pub document_date: BusinessDate,
    /// Exact transaction amount.
    pub amount: Money,
    /// `"Credit"` or `"Debit"`.
    pub credit_debit_indicator: String,
    /// `"Booked"` or `"Pending"`.
    pub status: String,
    /// Counterparty display name.
    pub counterparty_name: String,
    /// Counterparty INN.
    pub counterparty_inn: String,
    /// Remittance description.
    pub description: String,
    /// Optional settlement rail ID (32-char SBP or 36-char Digital Ruble UUID).
    pub trx_id: Option<String>,
    /// Optional retrieval reference number.
    pub rrn: Option<String>,
}

/// Decodes a Tochka-native wire transaction JSON payload and normalizes it through [`settled_line`].
pub fn decode_wire_transaction(
    raw: &[u8],
    occurrence_seq: u64,
) -> Result<NormalizedStatementEntry, WireDecodeError> {
    let wire: TochkaWireTransaction = decode_strict_wire(raw)?;
    let is_credit = parse_direction(&wire.credit_debit_indicator, "Credit", "Debit")?;
    let line = RuStatementLine {
        external_entry_id: wire.transaction_id,
        booking_date: wire.document_date,
        amount: wire.amount,
        is_credit,
        counterparty_name: wire.counterparty_name,
        counterparty_inn: wire.counterparty_inn,
        purpose: wire.description,
        rrn: wire.rrn,
    };
    match wire.status.as_str() {
        "Booked" => Ok(settled_line(line, occurrence_seq, wire.trx_id.as_deref())?),
        "Pending" => Ok(line.normalize(StatementEntryStatus::PendingHold, occurrence_seq)?),
        other => Err(WireDecodeError::UnknownStatus(other.to_owned())),
    }
}

impl BankProviderPlugin for TochkaPlugin {
    fn provider_code(&self) -> &str {
        "tochka"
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
