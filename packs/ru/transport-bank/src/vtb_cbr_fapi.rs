//! VTB / CBR FAPI Open Banking plugin (`vtb_cbr_fapi`, `CREATED` drafts, PAR + PKCE S256).

use aifina_core::{BusinessDate, DateRange, Money, ProblemDetails, scan_json_strict};
use aifina_ports::{BankConnectionId, BoxFuture, HumanActorProof};
use axioma_banking::{
    AcquiringSlipBatch, BankAccountRef, BankDataError, BankDraftReceipt, BankProviderPlugin,
    BankTransportCtx, DraftStatus, DynamicQrRequest, DynamicQrTicket, NormalizedStatementBatch,
    NormalizedStatementEntry, StatementEntryStatus, ValidatedPaymentDraft,
    compute_pkce_s256_challenge,
};
use serde::{Deserialize, Serialize};

use crate::{RuStatementLine, WireDecodeError};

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

/// Typed VTB / CBR FAPI Open Banking statement wire transaction.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VtbFapiWireTransaction {
    /// Required `x-fapi-interaction-id` correlation identifier.
    pub fapi_interaction_id: String,
    /// Bank entry reference (preserving leading zeros).
    pub entry_reference: String,
    /// Booking date.
    pub booking_date: BusinessDate,
    /// Exact transaction amount.
    pub amount: Money,
    /// ISO 20022 `"CRDT"` or `"DBIT"`.
    pub credit_debit_indicator: String,
    /// ISO 20022 `"BOOK"` (posted) or `"PDNG"` (hold).
    pub status: String,
    /// Counterparty display name.
    pub party_name: String,
    /// Counterparty tax identifier.
    pub party_tax_id: String,
    /// Unstructured remittance text.
    pub remittance_info: String,
    /// Optional retrieval reference number.
    pub rrn: Option<String>,
}

/// Decodes a VTB / CBR FAPI wire transaction JSON payload and normalizes it.
pub fn decode_wire_transaction(
    raw: &[u8],
    occurrence_seq: u64,
) -> Result<NormalizedStatementEntry, WireDecodeError> {
    scan_json_strict(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    let wire: VtbFapiWireTransaction =
        serde_json::from_slice(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    if wire.fapi_interaction_id.trim().is_empty() {
        return Err(WireDecodeError::InvalidRequestId);
    }
    let status = match wire.status.as_str() {
        "BOOK" => StatementEntryStatus::PostedSettled,
        "PDNG" => StatementEntryStatus::PendingHold,
        other => return Err(WireDecodeError::UnknownStatus(other.to_owned())),
    };
    let is_credit = match wire.credit_debit_indicator.as_str() {
        "CRDT" => true,
        "DBIT" => false,
        other => return Err(WireDecodeError::UnknownStatus(other.to_owned())),
    };
    let line = RuStatementLine {
        external_entry_id: wire.entry_reference,
        booking_date: wire.booking_date,
        amount: wire.amount,
        is_credit,
        counterparty_name: wire.party_name,
        counterparty_inn: wire.party_tax_id,
        purpose: wire.remittance_info,
        rrn: wire.rrn,
    };
    Ok(line.normalize(status, occurrence_seq)?)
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
