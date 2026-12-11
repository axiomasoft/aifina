//! T-Bank Business plugin (`tbank`, `CREATED` drafts, nightly mutable TX ID window).

use std::ops::Range;

use aifina_core::{BusinessDate, DateRange, ProblemDetails};
use aifina_ports::{BankConnectionId, BoxFuture, HumanActorProof};
use axioma_banking::{
    AcquiringSlipBatch, BankAccountRef, BankDataError, BankDraftReceipt, BankProviderPlugin,
    BankTransportCtx, DraftStatus, DynamicQrRequest, DynamicQrTicket, NormalizedStatementBatch,
    NormalizedStatementEntry, StatementEntryStatus, ValidatedPaymentDraft,
};
use jiff::civil::Time;

use crate::RuStatementLine;
use crate::proxyma::{
    ProxymaConfig, create_nspk_qr_via_proxyma, fetch_acquiring_via_proxyma,
    fetch_statement_via_proxyma, push_draft_via_proxyma,
};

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
