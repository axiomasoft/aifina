//! Controlled Proxyma Open Banking transport and shared RU `BankProviderPlugin` wire adapter.

use std::fmt;

use erp_sdk_banking::{
    AcquiringSlipBatch, BankAccountRef, BankAccountRefExt, BankDataError, BankDraftReceipt,
    BankEgressClient, BankProviderPlugin, BankTransportCtx, DraftOnlyEgressEnforcer, DraftStatus,
    DynamicQrRequest, DynamicQrTicket, NormalizedStatementBatch, ValidatedPaymentDraft,
    draft_only_enforcer::verify_human_draft_proof,
    transport::{decode_egress_json, upstream_error, verify_https_url},
};
use aifina_core::{BusinessDate, DateRange, ProblemDetails, scan_json_strict};
use aifina_ports::{BankConnectionId, BoxFuture, HumanActorProof};
use serde::{Serialize, de::DeserializeOwned};

use crate::nspk_qr::NspkQrRegistration;

/// Errors raised when decoding or mapping a provider-native bank wire payload.
#[derive(Debug, PartialEq, Eq)]
pub enum WireDecodeError {
    /// Strict JSON or schema mismatch (including wrong-profile bodies).
    MalformedPayload,
    /// Missing or invalid provider request identifier.
    InvalidRequestId,
    /// Unknown or unsupported provider status or direction token.
    UnknownStatus(String),
    /// Domain normalization rejected the decoded fields.
    Domain(BankDataError),
}

impl fmt::Display for WireDecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MalformedPayload => f.write_str("malformed provider wire payload"),
            Self::InvalidRequestId => f.write_str("invalid provider request identifier"),
            Self::UnknownStatus(s) => write!(f, "unknown provider status: {s}"),
            Self::Domain(err) => err.fmt(f),
        }
    }
}
impl std::error::Error for WireDecodeError {}
impl From<BankDataError> for WireDecodeError {
    fn from(err: BankDataError) -> Self {
        Self::Domain(err)
    }
}

pub(crate) fn decode_strict_wire<T: DeserializeOwned>(raw: &[u8]) -> Result<T, WireDecodeError> {
    scan_json_strict(raw).map_err(|_| WireDecodeError::MalformedPayload)?;
    serde_json::from_slice(raw).map_err(|_| WireDecodeError::MalformedPayload)
}

pub(crate) fn parse_direction(
    raw: &str,
    credit: &str,
    debit: &str,
) -> Result<bool, WireDecodeError> {
    if raw == credit {
        Ok(true)
    } else if raw == debit {
        Ok(false)
    } else {
        Err(WireDecodeError::UnknownStatus(raw.to_owned()))
    }
}

/// Deployment-supplied HTTPS endpoint and SHA-256 TLS pin for the Proxyma gateway.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxymaConfig {
    /// Fixed HTTPS Proxyma gateway endpoint (no credentials, query, or fragment).
    pub endpoint: String,
    /// Pinned SPKI/certificate SHA-256 hex fingerprint.
    pub tls_pin_sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProxymaEnvelope<'a, D: Serialize> {
    operation: &'a str,
    provider: &'a str,
    connection_id: &'a str,
    secret_ref: &'a str,
    data: &'a D,
}

/// Executes a controlled Proxyma wire call for `provider_code` with
/// `EgressRequest.enforce_draft_only_payload_guard = true`.
pub(crate) async fn call_proxyma<D: Serialize, R: serde::de::DeserializeOwned>(
    config: &ProxymaConfig,
    ctx: &BankTransportCtx<'_>,
    provider_code: &str,
    connection_id: &BankConnectionId,
    operation: &str,
    data: &D,
) -> Result<R, ProblemDetails> {
    let client = BankEgressClient::new(ctx.egress, &config.endpoint, &config.tls_pin_sha256)?;
    let envelope = ProxymaEnvelope {
        operation,
        provider: provider_code,
        connection_id: connection_id.0.as_str(),
        secret_ref: ctx.secret_ref,
        data,
    };
    let response = client
        .post_jcs(ctx.tenant, provider_code, ctx.idempotency_key, &envelope)
        .await?;
    decode_egress_json(&response)
}

pub(crate) async fn fetch_statement_via_proxyma(
    config: &ProxymaConfig,
    ctx: &BankTransportCtx<'_>,
    provider_code: &str,
    connection_id: &BankConnectionId,
    account: &BankAccountRef,
    period: DateRange,
) -> Result<NormalizedStatementBatch, ProblemDetails> {
    account.validate()?;
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct FetchReq<'a> {
        account_scheme: &'a str,
        account_number: &'a str,
        routing_code: Option<&'a str>,
        period: DateRange,
    }
    let batch: NormalizedStatementBatch = call_proxyma(
        config,
        ctx,
        provider_code,
        connection_id,
        "statement.fetch",
        &FetchReq {
            account_scheme: account.scheme_code(),
            account_number: account.account_number(),
            routing_code: account.routing_code(),
            period,
        },
    )
    .await?;
    for entry in &batch.entries {
        if entry.external_entry_id.trim().is_empty() || entry.amount.minor < 0 {
            return Err(upstream_error());
        }
        crate::tochka::validate_settlement_reference(entry).map_err(|_| upstream_error())?;
    }
    Ok(batch)
}

pub(crate) async fn fetch_acquiring_via_proxyma(
    config: &ProxymaConfig,
    ctx: &BankTransportCtx<'_>,
    provider_code: &str,
    connection_id: &BankConnectionId,
    settlement_date: BusinessDate,
) -> Result<AcquiringSlipBatch, ProblemDetails> {
    call_proxyma(
        config,
        ctx,
        provider_code,
        connection_id,
        "acquiring.registry",
        &settlement_date,
    )
    .await
}

pub(crate) async fn push_draft_via_proxyma(
    config: &ProxymaConfig,
    ctx: &BankTransportCtx<'_>,
    provider_code: &str,
    draft_status: DraftStatus,
    connection_id: &BankConnectionId,
    human_proof: &HumanActorProof,
    draft: &ValidatedPaymentDraft,
) -> Result<BankDraftReceipt, ProblemDetails> {
    verify_human_draft_proof(
        ctx.tenant,
        human_proof,
        ctx.mfa_evidence,
        draft,
        ctx.now_ms / 1000,
    )?;
    let url = verify_https_url(&config.endpoint)?;
    if url.query().is_some() {
        return Err(upstream_error());
    }
    let prepared_bytes =
        DraftOnlyEgressEnforcer::prepare(url.path(), draft.canonical_jcs.as_bytes(), draft_status)
            .map_err(|_| upstream_error())?;
    let data: serde_json::Value =
        serde_json::from_slice(&prepared_bytes).map_err(|_| upstream_error())?;
    let receipt: BankDraftReceipt = call_proxyma(
        config,
        ctx,
        provider_code,
        connection_id,
        "draft.upload",
        &data,
    )
    .await?;
    verify_https_url(&receipt.bank_signoff_url)?;
    if receipt.bank_draft_id.trim().is_empty()
        || !DraftStatus::is_allowed_wire_status(&receipt.bank_status)
    {
        return Err(upstream_error());
    }
    Ok(receipt)
}

pub(crate) async fn create_nspk_qr_via_proxyma(
    config: &ProxymaConfig,
    ctx: &BankTransportCtx<'_>,
    provider_code: &str,
    connection_id: &BankConnectionId,
    req: &DynamicQrRequest,
) -> Result<DynamicQrTicket, ProblemDetails> {
    let registration: NspkQrRegistration = call_proxyma(
        config,
        ctx,
        provider_code,
        connection_id,
        "qr.register",
        req,
    )
    .await?;
    registration
        .into_ticket(req.amount, ctx.now_ms / 1000)
        .map_err(|_| upstream_error())
}

/// Proxyma Open Banking aggregator plugin implementing [`BankProviderPlugin`].
#[derive(Clone, Debug)]
pub struct ProxymaPlugin {
    config: ProxymaConfig,
}

impl ProxymaPlugin {
    /// Creates a Proxyma aggregator plugin bound to `config`.
    #[must_use]
    pub const fn new(config: ProxymaConfig) -> Self {
        Self { config }
    }
}

impl BankProviderPlugin for ProxymaPlugin {
    fn provider_code(&self) -> &str {
        "proxyma"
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
