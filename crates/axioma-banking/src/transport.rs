//! Controlled banking egress client enforcing HTTPS-only targets, TLS SPKI pinning,
//! `enforce_draft_only_payload_guard = true`, and task-local interactive [`DraftApproval`].

use std::collections::BTreeMap;

use aifina_authz::TrustedMfaEvidence;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_bytes, scan_json_strict};
use aifina_ports::{EgressHttpMethod, EgressPort, EgressRequest, EgressResponse, HumanActorProof};
use serde::{Serialize, de::DeserializeOwned};

use crate::domain::ValidatedPaymentDraft;
use crate::draft_only_enforcer::verify_human_draft_proof;

/// Trusted interactive human approval evidence scoped to an admitted draft upload.
#[derive(Clone)]
pub struct DraftApproval {
    /// Verified interactive human actor proof (`ActorKind::Human`, `ai_forbidden = true`).
    pub proof: HumanActorProof,
    /// Trusted MFA evidence retained by the issuer.
    pub evidence: TrustedMfaEvidence,
    /// Deployment-managed payee preflight snapshot directory.
    pub registry_dir: std::path::PathBuf,
}

tokio::task_local! {
    /// Task-local interactive draft approval retained across commit and post-commit dispatch.
    pub static DRAFT_APPROVAL: Option<DraftApproval>;
}

/// Extracts and verifies the task-local [`DraftApproval`] against `ctx` and `validated`.
pub fn require_draft_approval(
    ctx: &TenantCtx,
    validated: &ValidatedPaymentDraft,
    now_epoch_secs: i64,
) -> Result<DraftApproval, ProblemDetails> {
    let approval = DRAFT_APPROVAL
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "interactive draft approval required",
            )
            .with_status(403)
        })?;
    verify_human_draft_proof(
        ctx,
        &approval.proof,
        Some(&approval.evidence),
        validated,
        now_epoch_secs,
    )?;
    Ok(approval)
}

/// Constructs a 502 upstream bank error.
#[must_use]
pub fn upstream_error() -> ProblemDetails {
    ProblemDetails::from_code("axioma.bank.upstream", "unconfirmed bank response").with_status(502)
}

/// Validates that `raw` is a clean HTTPS URL with host, zero credentials, and zero fragment.
pub fn verify_https_url(raw: &str) -> Result<url::Url, ProblemDetails> {
    let parsed = url::Url::parse(raw).map_err(|_| upstream_error())?;
    if parsed.scheme() != "https"
        || parsed.host().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
    {
        return Err(upstream_error());
    }
    Ok(parsed)
}

/// Strictly decodes a 2xx JSON response body via `scan_json_strict`.
pub fn decode_egress_json<T: DeserializeOwned>(
    response: &EgressResponse,
) -> Result<T, ProblemDetails> {
    if !(200..300).contains(&response.status_code) {
        return Err(upstream_error());
    }
    scan_json_strict(&response.body_bytes).map_err(|_| upstream_error())?;
    serde_json::from_slice(&response.body_bytes).map_err(|_| upstream_error())
}

/// Controlled banking egress client that unconditionally sets
/// `EgressRequest.enforce_draft_only_payload_guard = true` on every outbound bank call.
pub struct BankEgressClient<'a> {
    egress: &'a dyn EgressPort,
    endpoint: &'a str,
    tls_pin_sha256: &'a str,
}

impl<'a> BankEgressClient<'a> {
    /// Constructs a validated egress client bound to an HTTPS endpoint and SHA-256 TLS pin.
    pub fn new(
        egress: &'a dyn EgressPort,
        endpoint: &'a str,
        tls_pin_sha256: &'a str,
    ) -> Result<Self, ProblemDetails> {
        verify_https_url(endpoint)?;
        if tls_pin_sha256.trim().is_empty() {
            return Err(upstream_error());
        }
        Ok(Self {
            egress,
            endpoint,
            tls_pin_sha256,
        })
    }

    /// Sends a canonical RFC 8785 JCS POST request with `enforce_draft_only_payload_guard = true`.
    pub async fn post_jcs<P: Serialize>(
        &self,
        ctx: &TenantCtx,
        connector_key: &str,
        idempotency_key: &str,
        payload: &P,
    ) -> Result<EgressResponse, ProblemDetails> {
        let body = canonicalize_jcs_bytes(payload).map_err(|_| upstream_error())?;
        let mut headers = BTreeMap::new();
        headers.insert("Idempotency-Key".to_owned(), idempotency_key.to_owned());
        let request = EgressRequest {
            org_id: ctx.org_id.clone(),
            connector_key: connector_key.to_owned(),
            method: EgressHttpMethod::Post,
            target_uri: self.endpoint.to_owned(),
            headers,
            body_bytes: Some(body),
            enforce_draft_only_payload_guard: true,
            tls_pin_sha256: Some(self.tls_pin_sha256.to_owned()),
        };
        self.egress
            .send_signed_or_pinned_request(&request)
            .await
            .map_err(|_| upstream_error())
    }
}
