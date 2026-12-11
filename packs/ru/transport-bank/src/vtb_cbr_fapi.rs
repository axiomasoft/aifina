//! VTB / CBR FAPI Open Banking plugin (`vtb_cbr_fapi`, `CREATED` drafts, PAR + PKCE S256).

use aifina_core::{BusinessDate, DateRange, ProblemDetails};
use aifina_ports::{BankConnectionId, BoxFuture, HumanActorProof};
use axioma_banking::{
    AcquiringSlipBatch, BankAccountRef, BankDataError, BankDraftReceipt, BankProviderPlugin,
    BankTransportCtx, DraftStatus, DynamicQrRequest, DynamicQrTicket, NormalizedStatementBatch,
    ValidatedPaymentDraft, compute_pkce_s256_challenge,
};
use serde::Serialize;

use crate::proxyma::{
    ProxymaConfig, create_nspk_qr_via_proxyma, fetch_acquiring_via_proxyma,
    fetch_statement_via_proxyma, push_draft_via_proxyma,
};

/// Back-channel Pushed Authorization Request (PAR) parameters bound via RFC 7636 PKCE S256.
/// The verifier itself never leaves the client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PushedAuthorizationRequest<'a> {
    client_id: &'a str,
    redirect_uri: &'a str,
    scope: &'a str,
    state: &'a str,
    nonce: &'a str,
    response_type: &'static str,
    code_challenge_method: &'static str,
    code_challenge: String,
}

impl<'a> PushedAuthorizationRequest<'a> {
    /// Binds an authorization code request to an RFC 7636 S256 verifier.
    pub fn new(
        client_id: &'a str,
        redirect_uri: &'a str,
        scope: &'a str,
        state: &'a str,
        nonce: &'a str,
        verifier: &str,
    ) -> Result<Self, BankDataError> {
        let pkce = compute_pkce_s256_challenge(verifier)?;
        Ok(Self {
            client_id,
            redirect_uri,
            scope,
            state,
            nonce,
            response_type: "code",
            code_challenge_method: pkce.code_challenge_method,
            code_challenge: pkce.code_challenge,
        })
    }
}

/// VTB CBR FAPI plugin implementing [`BankProviderPlugin`].
#[derive(Clone, Debug)]
pub struct VtbCbrFapiPlugin {
    config: ProxymaConfig,
}

impl VtbCbrFapiPlugin {
    /// Creates a VTB CBR FAPI plugin backed by controlled egress `config`.
    #[must_use]
    pub const fn new(config: ProxymaConfig) -> Self {
        Self { config }
    }
}

impl BankProviderPlugin for VtbCbrFapiPlugin {
    fn provider_code(&self) -> &str {
        "vtb_cbr_fapi"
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
