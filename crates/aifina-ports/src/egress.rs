//! Port 10: Controlled SSRF-safe, TLS-pinned outbound HTTP egress port (`EgressPort`).

use std::collections::BTreeMap;

use aifina_core::{OrgId, ProblemDetails};
use serde::{Deserialize, Serialize};

use crate::BoxFuture;

/// HTTP method supported by the controlled egress proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EgressHttpMethod {
    /// HTTP GET.
    Get,
    /// HTTP POST.
    Post,
    /// HTTP PUT.
    Put,
}

/// Outbound request routed through controlled egress with SSRF and draft-only guards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EgressRequest {
    /// Tenant organization identifier.
    pub org_id: OrgId,
    /// Named connector/allowlist key (e.g. `diadoc`, `sber_business`).
    pub connector_key: String,
    /// HTTP method.
    pub method: EgressHttpMethod,
    /// Destination HTTPS URI string (RFC 1918, loopback, and link-local are blocked).
    pub target_uri: String,
    /// Request headers.
    pub headers: BTreeMap<String, String>,
    /// Optional raw request body.
    pub body_bytes: Option<Vec<u8>>,
    /// Enables `DraftOnlyPayloadGuard` to strip signature/execution fields.
    pub enforce_draft_only_payload_guard: bool,
    /// Optional pinned SPKI/certificate SHA-256 hex fingerprint.
    pub tls_pin_sha256: Option<String>,
}

/// Response returned from controlled egress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EgressResponse {
    /// HTTP status code.
    pub status_code: u16,
    /// Response headers.
    pub headers: BTreeMap<String, String>,
    /// Raw response body bytes.
    pub body_bytes: Vec<u8>,
}

/// Port 10: SSRF-safe, TLS-pinned, draft-guarded outbound HTTP egress.
pub trait EgressPort: Send + Sync {
    /// Sends a signed or TLS-pinned outbound request via the controlled egress gateway.
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        request: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>>;

    /// Read the gateway's durable provider acknowledgement by the original organization and
    /// delivery key. This operation must never initiate or repeat external delivery.
    fn lookup_delivery_receipt<'a>(
        &'a self,
        _org: &'a OrgId,
        _delivery_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<EgressResponse>, ProblemDetails>> {
        Box::pin(async { Ok(None) })
    }
}
