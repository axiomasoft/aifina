//! Tochka Open API bank plugin (`tochka`, `for-sign` drafts, SBP & Digital Ruble rail normalization).

use aifina_core::{BusinessDate, DateRange, ProblemDetails};
use aifina_ports::{BankConnectionId, BoxFuture, HumanActorProof};
use axioma_banking::{
    AcquiringSlipBatch, BankAccountRef, BankDataError, BankDraftReceipt, BankProviderPlugin,
    BankTransportCtx, DraftStatus, DynamicQrRequest, DynamicQrTicket, NormalizedStatementBatch,
    NormalizedStatementEntry, StatementEntryStatus, ValidatedPaymentDraft,
};

use crate::RuStatementLine;
use crate::proxyma::{
    ProxymaConfig, create_nspk_qr_via_proxyma, fetch_acquiring_via_proxyma,
    fetch_statement_via_proxyma, push_draft_via_proxyma,
};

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
            36 if id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') => {
                entry.rail_code = Some("digital_ruble".to_owned());
            }
            _ => return Err(BankDataError::RailId),
        }
    }
    Ok(entry)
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
