//! Seller report staging contracts and reconciliation decisions.
#![forbid(unsafe_code)]
pub mod compliance;
pub mod reconciliation;
pub mod report;
pub mod sdk_module;

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_bytes};

/// A report cannot be staged until the indicated input is corrected.
pub fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.validation.invalid_payload", detail.to_string())
        .with_hint("Check the source report and retry the same page.")
}

use aifina_ports::{EgressHttpMethod, EgressPort, EgressRequest, EgressResponse};
use serde::Serialize;

/// Credentialed route resolved from the authenticated cabinet catalog.
pub struct SellerCabinet<P> {
    /// Owning organization.
    pub org: OrgId,
    /// Cabinet identifier and gateway credential selector.
    pub id: PrefixedUlid,
    /// Deployment-managed TLS pin.
    pub tls_pin: String,
    /// Provider configuration.
    pub profile: P,
    /// Earliest permitted request (epoch seconds).
    pub next_at: i64,
    /// Profile's source column aliases (uploaded/API name to SDK field).
    pub columns: std::collections::BTreeMap<String, String>,
    /// Supplier operation code to normalized event.
    pub operations: std::collections::BTreeMap<String, String>,
}
impl<P> SellerCabinet<P> {
    /// Check the trusted tenant and report selection before handling a source.
    pub fn check_scope(&self, ctx: &TenantCtx, id: &str) -> Result<(), ProblemDetails> {
        if self.org != ctx.org_id {
            return Err(invalid("unauthorized cabinet").with_status(403));
        }
        let valid = !id.trim().is_empty() && !id.contains('|');
        require(valid, "invalid report ID")
    }
    /// Fetch one bounded, replay-protected page from a profile-selected endpoint.
    pub async fn fetch(
        &self,
        port: &dyn EgressPort,
        cursor: &impl Serialize,
        target_uri: String,
        body: Option<&impl Serialize>,
        limit: usize,
    ) -> Result<EgressResponse, ProblemDetails> {
        let key = aifina_core::jcs_sha256_hex(&(&self.org, &self.id, cursor, &target_uri, &body))
            .map_err(invalid)?;
        let method = if body.is_some() {
            EgressHttpMethod::Post
        } else {
            EgressHttpMethod::Get
        };
        let body_bytes = body
            .map(canonicalize_jcs_bytes)
            .transpose()
            .map_err(invalid)?;
        let req = EgressRequest {
            org_id: self.org.clone(),
            connector_key: self.id.to_string(),
            method,
            body_bytes,
            target_uri,
            headers: [
                ("Idempotency-Key".into(), key),
                ("X-Max-Response-Bytes".into(), limit.to_string()),
            ]
            .into(),
            enforce_draft_only_payload_guard: false,
            tls_pin_sha256: Some(self.tls_pin.clone()),
        };
        let response = port.send_signed_or_pinned_request(&req).await?;
        if response.body_bytes.len() > limit
            || !matches!(response.status_code, 200 | 201 | 202 | 204)
        {
            return Err(invalid(format!(
                "provider HTTP {} or oversized page",
                response.status_code
            )));
        }
        Ok(response)
    }
}

/// Validate a source fact, preserving the report's retry hint.
pub fn require(ok: bool, detail: &str) -> Result<(), ProblemDetails> {
    ok.then_some(()).ok_or_else(|| invalid(detail))
}
