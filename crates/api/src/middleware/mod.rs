//! Strictly ordered 9-Barrier Tower/Axum Pipeline (`S03.01 §1.1`, `P1.5 §3.3`):
//!
//! 1. `OtelTraceLayer` — W3C `traceparent` + `CorrelationId` (`cmd_...`)
//! 2. `DeadlineAndSizeLayer` — streaming `<= 4 MiB` cap (chunked-safe -> `413`) + `<= 25s` deadline (`504`)
//! 3. `AuthnContextLayer` — OAuth 2.1 Bearer, `X-Sibling-Token`, `X-Axioma-Wire-Signature`
//! 4. `PersonaContextLayer` — `|active_persona| == 1`, `policy_epoch` (`409`), `staff_epoch` (`403`)
//! 5. `PdpAndRlsPrologueLayer` — lexical JSON scan, recursive Boundary-Free Payload Law (`400`),
//!    `ai_forbidden` (`403`), 8-GUC transaction prologue
//! 6. `IdempotencyReplayProbeLayer` — **STRICTLY BEFORE Barrier 7!** Read-only `cmd_receipt` probe
//!    (`422` mismatch; completed replay `200/201` with `idempotencyReplayed: true` even if KillSwitch
//!    or `EXPIRED_READ_EXPORT_ONLY` is active!)
//! 7. `KillSwitchAndLicenseGateLayer` — `ArcSwap<KillSwitchSnapshot>` (`< 5 ms` -> `503`) +
//!    5-state `.axlic` license (`EXPIRED_READ_EXPORT_ONLY` blocks new mutations with `402`, keeps `GET`/export `200`)
//! 8. `IdempotencyClaimLayer` — `TX1` claim/steal expired lease with `lease_token` (`409` + `Retry-After: 2`)
//! 9. `Handler` — `CommandBus` / `SemanticQuery` / `rmcp` + `TX2` co-commit with `lease_token` CAS.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod admission;
pub(crate) mod authentication;
mod authorized;
#[cfg(test)]
pub(crate) async fn dispatch_authorized_for_test(
    state: Arc<ApiState>,
    request: Request,
    next: axum::middleware::Next,
    ctx: PipelineRequestContext,
    route_template: String,
    preserved_fenced_claim: Option<ActiveIdempotencyClaim>,
    now_secs: i64,
) -> Response<Body> {
    authorized::dispatch(
        state,
        request,
        next,
        ctx,
        route_template,
        preserved_fenced_claim,
        now_secs,
    )
    .await
}
mod replay_response;
use admission::execute_barriers_2_to_9;
use authentication::authenticate_and_verify_persona;
use replay_response::{build_replayed_response, parse_pg_stored_receipt_outcome};
pub mod fenced_write_retry;
pub(crate) mod inv_bill2_bypass;
pub mod killswitch_guard;
pub mod pdp_and_rls_prologue;
pub mod persona_and_entitlement;
pub mod placement_and_rate_limit;
pub mod placement_guard;

pub use fenced_write_retry::{
    FencedRetryableHint, FencedWriteRetryLayer, PreservedFencedClaim, RawCasChunkBytes,
};
pub use pdp_and_rls_prologue::RlsPrologue8Guc;

use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{EntitlementMode, HumanActorProof};
use aifina_store_pg::{IdempotentClaimOutcome, PgStoreError, with_pg_custody_context};
use axum::body::{Body, Bytes};
use axum::extract::{FromRequestParts, MatchedPath, Path, Request, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::{HeaderValue, Method, Response, StatusCode};
use axum::middleware::Next;
use http_body_util::BodyExt;
use serde_json::Value;

use crate::idempotency::{
    DEFAULT_LEASE_TTL_SECONDS, IN_PROGRESS_RETRY_AFTER_SECONDS, ReplayProbeResult,
    RequestTupleFingerprint, StoredReceiptOutcome, canonicalize_query_map,
    compute_request_fingerprint, required_key,
};
use crate::router::ApiState;
use crate::wire::{
    JSON_CONTENT_TYPE, check_boundary_free_json, check_boundary_free_query,
    is_boundary_exempt_route, jcs_problem_response, jcs_problem_response_with_headers,
    next_correlation_id, parse_json_body_strict, verify_axioma_wire_signature,
};

/// Hard streaming HTTP request body ceiling (`4 MiB`).
pub const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Default request deadline (`25 s`).
pub const DEFAULT_REQUEST_DEADLINE_SECS: u64 = 25;

/// In-memory lock-free Kill-Switch snapshot swapped atomically via `ArcSwap` (`< 5 ms` SLA).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KillSwitchSnapshot {
    /// Whether mutation traffic is currently halted by Kill-Switch.
    pub engaged: bool,
    /// Machine reason (`ADMIN_PARK`, `COMPAT_GATE`, `SECURITY_REVOKED`).
    pub reason: String,
    /// Whether callers may safely retry with the same `Idempotency-Key`.
    pub retryable: bool,
}

/// Validated request context injected by Barriers 1..8 into Barrier 9 handlers.
#[derive(Debug, Clone)]
pub struct PipelineRequestContext {
    /// Verified server-derived tenant/org/persona context.
    pub tenant_ctx: TenantCtx,
    /// Prepared 8-GUC transaction prologue.
    pub rls_prologue: RlsPrologue8Guc,
    /// Strictly scanned parsed JSON body (`Value::Null` when empty).
    pub parsed_body: Value,
    /// Canonical W3C `traceparent`.
    pub traceparent: String,
    /// Active `TX1` idempotency claim (present on mutating endpoints).
    pub idempotency_claim: Option<ActiveIdempotencyClaim>,
    /// Validated interactive human confirmation proof (present on `ai_forbidden` routes).
    pub human_actor_proof: Option<HumanActorProof>,
    /// `true` iff middleware already acquired and holds a Shared-Pod `PerOrgTokenBucket` permit.
    /// `false` if admitted on a `DEDICATED_DB` (or without router), so any retry onto a
    /// `SHARED_POD` MUST acquire a permit before touching PG.
    pub held_shared_pod_permit: bool,
    /// Optional partner session binding for B2B2C outsourcer requests (`P2.7`).
    pub partner_binding: Option<crate::router::PartnerSessionBinding>,
    /// Verified active partner mandate/lane context (derived from `X-Partner-Assertion` or
    /// `PartnerSessionBinding`, propagated via task-local to `CommandBus`/`SemanticQuery`/`TX2`).
    pub partner_context: Option<crate::partner_runtime::ActivePartnerContext>,
    /// Verified distributed `(policy_epoch, staff_epoch)` pairs for OIDC / BFF sessions.
    pub distributed_epochs: Option<(aifina_store_pg::EpochPair, aifina_store_pg::EpochPair)>,
}

impl PipelineRequestContext {
    fn dispatch_span(&self) -> tracing::Span {
        tracing::info_span!("cqrs.dispatch",
            org_id = %self.tenant_ctx.org_id,
            tenant_id = %self.tenant_ctx.tenant_id,
            correlation_id = %self.tenant_ctx.correlation_id,
            cmd_receipt_id = self.idempotency_claim.as_ref().map(|c| c.cmd_receipt_id.as_str()))
    }
}

fn trace_header(headers: &axum::http::HeaderMap, correlation: &CommandReceiptId) -> String {
    use sha2::{Digest, Sha256};
    let mut values = headers.get_all("traceparent").iter();
    let valid =
        |v: &str, len| v.len() == len && v.bytes().all(|b| matches!(b,b'0'..=b'9' | b'a'..=b'f'));
    if let Some(raw) = values.next().and_then(|v| v.to_str().ok())
        && values.next().is_none()
        && let Some(rest) = raw.strip_prefix("00-")
        && let Some((trace, rest)) = rest.split_once('-')
        && let Some((span, flags)) = rest.split_once('-')
        && valid(trace, 32)
        && valid(span, 16)
        && valid(flags, 2)
        && !trace.trim_matches('0').is_empty()
        && !span.trim_matches('0').is_empty()
    {
        return raw.to_owned();
    }
    let digest = hex::encode(Sha256::digest(correlation.as_str().as_bytes()));
    format!("00-{}-{}-01", &digest[..32], &digest[32..48])
}

#[test]
fn trace_identity_is_request_scoped_and_only_valid_parents_are_echoed() {
    let mut h = axum::http::HeaderMap::new();
    let id = next_correlation_id();
    let first = trace_header(&h, &id);
    assert_ne!(first, trace_header(&h, &next_correlation_id()));
    h.insert(
        "traceparent",
        HeaderValue::from_static("00-00000000000000000000000000000000-0011223344556677-01"),
    );
    assert_eq!(first, trace_header(&h, &id));
    h.insert("traceparent", HeaderValue::from_str(&first).unwrap());
    assert_eq!(first, trace_header(&h, &next_correlation_id()));
    h.append("traceparent", HeaderValue::from_static("invalid"));
    assert_ne!(first, trace_header(&h, &next_correlation_id()));
}

/// Active `TX1` idempotency lease held across Barrier 9 handler execution.
#[derive(Debug, Clone)]
pub struct ActiveIdempotencyClaim {
    /// Logical command key (route template + method).
    pub command_key: String,
    /// Client-provided `Idempotency-Key`.
    pub idempotency_key: String,
    /// Receipt ID (`cmd_...`).
    pub cmd_receipt_id: CommandReceiptId,
    /// Unique `lease_token` required for `TX2` CAS commit.
    pub lease_token: String,
}

/// Returns current Unix epoch seconds (or overridden test clock from `ApiState`).
pub(crate) fn current_epoch_secs(state: &ApiState) -> i64 {
    if let Some(fixed) = state.clock_override_epoch_secs() {
        return fixed;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0i64, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Returns whether either the canonical `X-Axioma-Sibling-Token` or transitional
/// `X-Sibling-Token` header is present on the request.
pub(crate) fn has_sibling_token_header(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key(aifina_bridges::sibling::SIBLING_TOKEN_HEADER)
        || headers.contains_key("X-Sibling-Token")
}

/// Extracts the credentials of an `Authorization: Bearer <token>` header. The scheme name is
/// case-insensitive (RFC 9110 §11.1), so `bearer` and `BEARER` are accepted too.
pub(crate) fn strip_bearer_scheme(header_value: &str) -> Option<&str> {
    let (scheme, rest) = header_value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("Bearer").then_some(rest)
}

pub(crate) fn is_public_route(path: &str) -> bool {
    path == "/healthz"
        || matches!(
            path,
            "/llms.txt"
                | "/llms-full.txt"
                | "/skills/aifina-sdk/SKILL.md"
                | "/.well-known/api-catalog"
        )
        || path == "/readyz"
        || path == "/ws/v1/intents"
        || path == "/api/v1/openapi.json"
        || path == "/api/v1/auth/bff/session"
}

pub(crate) fn is_f1_read_only_post_route(method: &Method, path: &str) -> bool {
    *method == Method::POST
        && aifina_bridges::sibling::delegated_read_operation(method.as_str(), path).is_some()
}

fn is_mutating_idempotent_route(method: &Method, path: &str) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) && !is_f1_read_only_post_route(method, path)
        && !crate::routes::federated_reads::is_read_only_federated_post(method, path)
        && path != "/mcp/v1"
        && path != "/api/v1/ai/mcp"
        && !(path.starts_with("/api/v1/ai/runs/") && path.ends_with("/cancel"))
        && path != "/api/v1/assistant/report"
        && path != "/api/v1/auth/bff/logout"
        && path != "/api/v1/personas/ws-ticket"
        && path != "/api/v1/reports/fls-ledger"
        && path != "/api/v1/analytics/grid-window"
        && path != "/api/v1/ui/form-preview"
        && path != "/api/v1/ui/command-palette/search"
        && path != "/api/v1/analytics/query"
        && !matches!(
            path,
            crate::routes::migration::REPORT | crate::routes::migration::DIFF
        )
        && path != "/api/v1/reports/query"
        && !(path.starts_with("/api/v1/sdk/reports/") && path.ends_with("/run"))
        && !path.starts_with("/api/v1/sdk/print/")
        && !path.starts_with(crate::routes::catering::PREFIX)
        && !path.starts_with("/api/v1/cas/uploads")
        && path != "/api/v1/sync/push"
        && path != "/api/v1/authority/claim-dr-writer"
        && path != "/api/v1/partner/assertions/issue"
        && path != "/api/v1/partner/whitelabel/theme"
        && path != crate::routes::reghub::CAPABILITY_MINT_PATH
        && path != crate::routes::reghub::CAPABILITY_VERIFY_PATH
        && !(path.starts_with("/api/v1/partner/staff/") && path.ends_with("/revoke-instant"))
        && !(path.starts_with("/api/v1/partner/clients/") && path.ends_with("/handover"))
}

fn is_export_route(path: &str) -> bool {
    matches!(
        path,
        "/api/v1/reports/export/xlsx"
            | "/api/v1/reports/export/pdf"
            | "/api/v1/reports/export/stream"
            | "/api/v1/reports/export/reconciliation"
    )
}

fn route_ability_for_human_proof(path: &str) -> Option<&'static str> {
    if path.ends_with("/push-draft") || path.ends_with("/push-unsigned") {
        Some("bank.draft.push_unsigned")
    } else if path.starts_with("/api/v1/treasury/requests/")
        && (path.ends_with("/approve")
            || path.ends_with("/reject-escalation")
            || path.ends_with("/re-review")
            || path.ends_with("/replace"))
    {
        Some(aifina_treasury::adapters::sql::treasury_requests::APPROVE)
    } else if path == "/api/v1/partner/tax/batch-sign" {
        Some("tax.declaration.sign_submit")
    } else if path.ends_with("/batch-sign") || path.ends_with("/sign-send") {
        Some("bank.payment.sign_send")
    } else if path.ends_with("/handover") {
        Some("partner.engagement.handover")
    } else if path.ends_with("/decide") {
        Some("authz.approval.decide")
    } else if path == "/api/v1/authz/roles/grant" {
        Some("authz.role.grant")
    } else if path == "/api/v1/authz/roles/clone" {
        Some("authz.role.clone_edit")
    } else if path == "/api/v1/edo/mchd/validate" {
        Some("edo.mchd.manage")
    } else if path.starts_with("/api/v1/edo/envelopes/")
        && (path.ends_with("/prepare-sign") || path.ends_with("/submit-signature"))
    {
        Some(aifina_store_sqlite::engines::ukep::SUBMIT)
    } else if path.ends_with("/submit") || path.ends_with("/submit-signature") {
        Some("tax.declaration.sign_submit")
    } else if path.ends_with("/sign-ukep") {
        Some("edo.document.sign_ukep")
    } else if path.ends_with("/seal-year") {
        Some("ledger.period.hard_seal")
    } else if path.ends_with("/shred") {
        Some("pii.subject.shred")
    } else if path.ends_with("/activate-axlic") {
        Some("lic.envelope.override")
    } else if path.ends_with("/claim-dr-writer") {
        Some("authority.claim_dr_writer")
    } else {
        None
    }
}

fn is_ai_forbidden_route(method: &Method, path: &str) -> bool {
    *method == Method::POST
        && ((path.starts_with("/api/v1/treasury/requests/")
            && (path.ends_with("/approve")
                || path.ends_with("/reject-escalation")
                || path.ends_with("/re-review")
                || path.ends_with("/replace")))
            || path.ends_with("/push-draft")
            || path.ends_with("/push-unsigned")
            || path.ends_with("/batch-sign")
            || path == "/api/v1/edo/mchd/validate"
            || path.ends_with("/prepare-sign")
            || path.ends_with("/submit-signature")
            || path.ends_with("/submit")
            || path.ends_with("/seal-year")
            || path.ends_with("/activate-axlic")
            || path.ends_with("/revoke")
            || path == "/api/v1/org/pii/retention-mandates"
            || path.ends_with("/claim-dr-writer")
            || path == "/api/v1/authz/roles/grant"
            || path.ends_with("/shred")
            || path.ends_with("/sign-ukep")
            || path.ends_with("/sign-send")
            || path.ends_with("/handover"))
}

fn extract_route_params(route_template: &str, actual_path: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (t_seg, a_seg) in route_template.split('/').zip(actual_path.split('/')) {
        if let Some(name) = t_seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            map.insert(name.to_owned(), a_seg.to_owned());
        }
    }
    map
}

/// Incrementally streams request body frames enforcing a hard non-buffered ceiling (`<= 4 MiB`),
/// preventing chunked OOM attacks (`P1.5 §3.3 Barrier 2`).
async fn read_body_bounded_streaming(
    mut body: Body,
    max_bytes: usize,
) -> Result<Bytes, ProblemDetails> {
    let mut acc = Vec::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|_| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "error reading HTTP request body stream",
            )
        })?;
        if let Ok(chunk) = frame.into_data() {
            if acc.len().saturating_add(chunk.len()) > max_bytes {
                return Err(ProblemDetails::from_code(
                    "aifina.http.payload_too_large",
                    format!("streaming HTTP request body exceeded hard cap of {max_bytes} bytes"),
                ));
            }
            acc.extend_from_slice(&chunk);
        }
    }
    Ok(Bytes::from(acc))
}

/// Unified 9-Barrier middleware layer executing Barriers 1..8 in exact canonical order before
/// handing off to Barrier 9 (`next.run(req)`).
pub async fn nine_barrier_pipeline(
    State(state): State<Arc<ApiState>>,
    req: Request,
    next: Next,
) -> Response<Body> {
    // --- BARRIER 1: OtelTraceLayer (W3C traceparent + CorrelationId) ---
    let correlation_id = next_correlation_id();
    let traceparent = trace_header(req.headers(), &correlation_id);

    let deadline = Duration::from_millis(state.config.request_deadline_ms);
    // Boxed so the barrier future lives on the heap rather than in this frame.
    let fut = Box::pin(execute_barriers_2_to_9(
        Arc::clone(&state),
        req,
        next,
        correlation_id.clone(),
        traceparent.clone(),
    ));

    let fut = crate::wire::REQUEST_CORRELATION_ID.scope(correlation_id.clone(), fut);
    let mut resp = match tokio::time::timeout(deadline, fut).await {
        Ok(r) => r,
        Err(_) => jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.http.request_timeout",
                format!(
                    "request exceeded deadline of {}ms",
                    state.config.request_deadline_ms
                ),
            )
            .with_correlation_id(correlation_id.to_string()),
        ),
    };

    if let Ok(hv) = HeaderValue::from_str(correlation_id.as_str()) {
        resp.headers_mut().insert("X-Correlation-Id", hv);
    }
    if let Ok(hv) = HeaderValue::from_str(&traceparent) {
        resp.headers_mut().insert("traceparent", hv);
    }
    killswitch_guard::enforce_no_null_cors(&mut resp);
    resp
}

#[cfg(test)]
mod bearer_scheme_tests {
    use super::strip_bearer_scheme;

    #[test]
    fn scheme_is_case_insensitive_and_token_is_kept_verbatim() {
        assert_eq!(strip_bearer_scheme("Bearer abc.DEF"), Some("abc.DEF"));
        assert_eq!(strip_bearer_scheme("bearer abc"), Some("abc"));
        assert_eq!(strip_bearer_scheme("BEARER abc"), Some("abc"));
        assert_eq!(strip_bearer_scheme("Basic abc"), None);
        assert_eq!(strip_bearer_scheme("Bearerabc"), None);
    }
}
